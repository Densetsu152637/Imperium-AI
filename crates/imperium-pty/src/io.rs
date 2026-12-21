//! The terminal's byte flow: the state its threads share (output ring, subscribers, exit), the
//! bounded input queue, and the reader and writer loops.

use std::collections::VecDeque;
use std::io::{Read, Write};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use crate::{Callback, Event, Exit, RING_CAPACITY, Ring, WRITE_QUEUE_CAPACITY, WriteError};

/// How long the exit waits for the reader to finish before announcing itself.
pub(crate) const DRAIN_WAIT: Duration = Duration::from_secs(1);

pub(crate) fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

pub(crate) struct State {
    pub(crate) ring: Ring,
    pub(crate) subscribers: Vec<(u64, Arc<Callback>)>,
    pub(crate) next_id: u64,
    pub(crate) exit: Option<Exit>,
    /// Whether the exit has been announced to the subscribers present at that moment; a later
    /// subscriber is handed the exit by `subscribe` instead.
    pub(crate) announced: bool,
    pub(crate) reader_done: bool,
}

pub(crate) struct Shared {
    pub(crate) state: Mutex<State>,
    pub(crate) changed: Condvar,
}

impl Shared {
    pub(crate) fn new() -> Self {
        Self {
            state: Mutex::new(State {
                ring: Ring::new(RING_CAPACITY),
                subscribers: Vec::new(),
                next_id: 0,
                exit: None,
                announced: false,
                reader_done: false,
            }),
            changed: Condvar::new(),
        }
    }

    /// Appends output to the ring and tells the subscribers. Taking the list under the same lock
    /// as the push means a subscriber that joined meanwhile either has the chunk in its replay or
    /// gets it as an event, never both and never neither.
    pub(crate) fn publish(&self, chunk: &[u8]) {
        let (seq, subscribers) = {
            let mut state = lock(&self.state);
            let seq = state.ring.end();
            state.ring.push(chunk);
            let subscribers: Vec<Arc<Callback>> = state
                .subscribers
                .iter()
                .map(|(_, callback)| Arc::clone(callback))
                .collect();
            (seq, subscribers)
        };
        for callback in subscribers {
            // A panicking subscriber must not end the reader thread (and with it the output).
            let _ = catch_unwind(AssertUnwindSafe(|| {
                callback(Event::Data { seq, bytes: chunk });
            }));
        }
    }

    pub(crate) fn reader_finished(&self) {
        lock(&self.state).reader_done = true;
        self.changed.notify_all();
    }

    pub(crate) fn set_exit(&self, exit: Exit) {
        lock(&self.state).exit = Some(exit);
        self.changed.notify_all();
    }

    #[cfg(any(target_os = "linux", windows))]
    pub(crate) fn exited(&self) -> bool {
        lock(&self.state).exit.is_some()
    }

    pub(crate) fn wait_exit(&self, timeout: Duration) -> Option<Exit> {
        let state = lock(&self.state);
        let (state, _) = self
            .changed
            .wait_timeout_while(state, timeout, |state| state.exit.is_none())
            .unwrap_or_else(PoisonError::into_inner);
        state.exit.clone()
    }

    pub(crate) fn wait_reader(&self, timeout: Duration) {
        let state = lock(&self.state);
        let _ = self
            .changed
            .wait_timeout_while(state, timeout, |state| !state.reader_done)
            .unwrap_or_else(PoisonError::into_inner);
    }

    pub(crate) fn announce(&self, exit: &Exit) {
        let subscribers: Vec<Arc<Callback>> = {
            let mut state = lock(&self.state);
            state.announced = true;
            state
                .subscribers
                .iter()
                .map(|(_, callback)| Arc::clone(callback))
                .collect()
        };
        for callback in subscribers {
            let _ = catch_unwind(AssertUnwindSafe(|| callback(Event::Exited(exit))));
        }
    }
}

/// Input waiting for the shell, a bounded queue the writer thread empties.
#[derive(Default)]
pub(crate) struct WriteQueue {
    pub(crate) state: Mutex<QueueState>,
    pub(crate) ready: Condvar,
}

#[derive(Default)]
pub(crate) struct QueueState {
    pub(crate) bytes: VecDeque<u8>,
    pub(crate) closed: bool,
}

impl WriteQueue {
    pub(crate) fn push(&self, input: &[u8]) -> Result<(), WriteError> {
        let mut state = lock(&self.state);
        if state.closed {
            return Err(WriteError::Closed);
        }
        if state.bytes.len() + input.len() > WRITE_QUEUE_CAPACITY {
            return Err(WriteError::QueueFull);
        }
        state.bytes.extend(input);
        drop(state);
        self.ready.notify_one();
        Ok(())
    }

    pub(crate) fn close(&self) {
        let mut state = lock(&self.state);
        state.closed = true;
        state.bytes.clear();
        drop(state);
        self.ready.notify_all();
    }
}

pub(crate) fn write_loop(queue: &WriteQueue, mut out: Box<dyn Write + Send>) {
    let mut chunk = Vec::with_capacity(8192);
    loop {
        {
            let mut state = lock(&queue.state);
            while state.bytes.is_empty() && !state.closed {
                state = queue
                    .ready
                    .wait(state)
                    .unwrap_or_else(PoisonError::into_inner);
            }
            if state.closed {
                return;
            }
            let count = state.bytes.len().min(8192);
            chunk.clear();
            chunk.extend(state.bytes.drain(..count));
        }
        // Outside the lock: a shell that is not reading blocks this thread, not the callers.
        if out.write_all(&chunk).and_then(|()| out.flush()).is_err() {
            lock(&queue.state).closed = true;
            return;
        }
    }
}

/// The bytes at the end of `bytes` that start a UTF-8 character which is not complete yet (at
/// most three), so a character split across two reads is delivered whole.
pub(crate) fn incomplete_tail(bytes: &[u8]) -> usize {
    let len = bytes.len();
    for back in 1..=len.min(3) {
        let byte = bytes[len - back];
        if byte & 0xC0 == 0x80 {
            // A continuation byte: the lead is further back.
            continue;
        }
        let need = match byte {
            0xC2..=0xDF => 2,
            0xE0..=0xEF => 3,
            0xF0..=0xF4 => 4,
            // ASCII or not a lead: nothing to hold.
            _ => return 0,
        };
        return if back < need { back } else { 0 };
    }
    0
}

pub(crate) fn read_loop(mut reader: Box<dyn Read + Send>, shared: &Shared) {
    let mut buffer = vec![0u8; 16 * 1024];
    let mut pending: Vec<u8> = Vec::new();
    loop {
        match reader.read(&mut buffer) {
            Ok(0) => break,
            Ok(count) => {
                pending.extend_from_slice(&buffer[..count]);
                let whole = pending.len() - incomplete_tail(&pending);
                if whole > 0 {
                    let chunk: Vec<u8> = pending.drain(..whole).collect();
                    shared.publish(&chunk);
                }
            }
            Err(error) if error.kind() == std::io::ErrorKind::Interrupted => {}
            Err(_) => break,
        }
    }
    if !pending.is_empty() {
        shared.publish(&pending);
    }
    shared.reader_finished();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_split_character_is_held_until_it_is_whole() {
        let smile = "\u{1F600}".as_bytes(); // F0 9F 98 80
        assert_eq!(incomplete_tail(b"abc"), 0);
        assert_eq!(incomplete_tail(&smile[..1]), 1);
        assert_eq!(incomplete_tail(&smile[..2]), 2);
        assert_eq!(incomplete_tail(&smile[..3]), 3);
        assert_eq!(incomplete_tail(smile), 0);
        assert_eq!(incomplete_tail("é".as_bytes()), 0);
        assert_eq!(incomplete_tail(&"é".as_bytes()[..1]), 1);
        // Invalid bytes are passed on, not held.
        assert_eq!(incomplete_tail(&[0xFF]), 0);
        assert_eq!(incomplete_tail(&[0x80, 0x80, 0x80]), 0);
        assert_eq!(incomplete_tail(b"ab\xE2\x82"), 2);
    }

    #[test]
    fn the_write_queue_is_bounded_and_refuses_after_close() {
        let queue = WriteQueue::default();
        let full: Vec<u8> = std::iter::repeat_n(0, WRITE_QUEUE_CAPACITY).collect();
        assert_eq!(queue.push(&full), Ok(()));
        assert_eq!(queue.push(b"x"), Err(WriteError::QueueFull));
        queue.close();
        assert_eq!(queue.push(b"x"), Err(WriteError::Closed));
    }
}
