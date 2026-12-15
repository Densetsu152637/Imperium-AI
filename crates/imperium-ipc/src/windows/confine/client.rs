//! The front's side of the broker: what a Rust front (the confinement test probe) uses. The CAS
//! front in Python speaks the same lines (`pool.py`'s `BrokerSpawner`).

use std::collections::VecDeque;
use std::fs::File;
use std::io::{self, BufRead, BufReader, Write};
use std::os::windows::io::{FromRawHandle, RawHandle};

use super::BROKER_ENV;

/// A worker's exit, as the broker reported it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExitEvent {
    /// The worker's id (`w<n>`).
    pub worker: String,
    /// The exit code.
    pub code: u32,
    /// `cpu`, `memory`, `wall`, `killed` or `none`.
    pub why: String,
}

/// A worker the broker started: its id and PID, and the pipe ends handed over (the worker's
/// standard input and output).
#[derive(Debug)]
pub struct RemoteWorker {
    /// The worker's id (`w<n>`), used to arm or kill it.
    pub id: String,
    /// The worker's process id.
    pub pid: u32,
    /// The write end of the worker's standard input.
    pub stdin: File,
    /// The read end of the worker's standard output.
    pub stdout: File,
}

/// A connection to the broker.
#[derive(Debug)]
pub struct BrokerClient {
    reader: BufReader<File>,
    writer: File,
    events: VecDeque<ExitEvent>,
}

impl BrokerClient {
    /// A client over a reply pipe and a request pipe.
    pub fn new(replies: File, requests: File) -> BrokerClient {
        BrokerClient {
            reader: BufReader::new(replies),
            writer: requests,
            events: VecDeque::new(),
        }
    }

    /// The client of the broker that started this process: the launcher put
    /// `<reply handle>,<request handle>` in `IMPERIUM_CAS_BROKER` (the values in this process).
    pub fn from_environment() -> io::Result<BrokerClient> {
        let value = std::env::var(BROKER_ENV)
            .map_err(|_| io::Error::new(io::ErrorKind::NotFound, "no broker was given"))?;
        let invalid = || io::Error::new(io::ErrorKind::InvalidData, "the broker value is invalid");
        let (replies, requests) = value.split_once(',').ok_or_else(invalid)?;
        let replies: usize = replies.parse().map_err(|_| invalid())?;
        let requests: usize = requests.parse().map_err(|_| invalid())?;
        // SAFETY: the launcher created these two handles for this process and put them in its
        // inheritable handle list under exactly these values; nothing else in this process owns
        // them, and each is wrapped once here.
        let (replies, requests) = unsafe {
            (
                File::from_raw_handle(replies as RawHandle),
                File::from_raw_handle(requests as RawHandle),
            )
        };
        Ok(BrokerClient::new(replies, requests))
    }

    /// Asks for a worker.
    pub fn spawn(&mut self) -> io::Result<RemoteWorker> {
        let reply = self.exchange(b"spawn\n")?;
        let invalid = || io::Error::new(io::ErrorKind::InvalidData, "an unexpected spawn reply");
        let parts: Vec<&str> = reply.split(' ').collect();
        let ["ok", "spawn", id, pid, stdin, stdout] = parts.as_slice() else {
            return Err(refused(&reply));
        };
        let pid: u32 = pid.parse().map_err(|_| invalid())?;
        let stdin: usize = stdin.parse().map_err(|_| invalid())?;
        let stdout: usize = stdout.parse().map_err(|_| invalid())?;
        // SAFETY: the broker duplicated these two handles into this process and reports their
        // values here; each is wrapped once.
        let (stdin, stdout) = unsafe {
            (
                File::from_raw_handle(stdin as RawHandle),
                File::from_raw_handle(stdout as RawHandle),
            )
        };
        Ok(RemoteWorker {
            id: (*id).to_owned(),
            pid,
            stdin,
            stdout,
        })
    }

    /// Hands the worker its call: sets the baseline of its limits.
    pub fn arm(&mut self, worker: &str) -> io::Result<()> {
        self.simple(&format!("arm {worker}\n"), "ok arm")
    }

    /// Kills the worker.
    pub fn kill(&mut self, worker: &str) -> io::Result<()> {
        self.simple(&format!("kill {worker}\n"), "ok kill")
    }

    /// Sends `bytes` as they are and returns the broker's next reply line: for a test of the
    /// broker's refusals. The error is the end of the pipe when the broker closed it.
    pub fn send_raw(&mut self, bytes: &[u8]) -> io::Result<String> {
        self.exchange(bytes)
    }

    /// Waits for the exit event of `worker`.
    pub fn wait_exit(&mut self, worker: &str) -> io::Result<ExitEvent> {
        loop {
            if let Some(at) = self.events.iter().position(|event| event.worker == worker) {
                return Ok(self.events.remove(at).unwrap_or_else(|| unreachable!()));
            }
            let line = self.read_line()?;
            if let Some(event) = parse_event(&line) {
                self.events.push_back(event);
            }
        }
    }

    fn simple(&mut self, request: &str, expected: &str) -> io::Result<()> {
        let reply = self.exchange(request.as_bytes())?;
        if reply == expected {
            Ok(())
        } else {
            Err(refused(&reply))
        }
    }

    /// Writes a request and returns the reply line, keeping any exit event that comes first.
    fn exchange(&mut self, request: &[u8]) -> io::Result<String> {
        self.writer.write_all(request)?;
        self.writer.flush()?;
        loop {
            let line = self.read_line()?;
            match parse_event(&line) {
                Some(event) => self.events.push_back(event),
                None => return Ok(line),
            }
        }
    }

    fn read_line(&mut self) -> io::Result<String> {
        let mut line = String::new();
        if self.reader.read_line(&mut line)? == 0 {
            return Err(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                "the broker closed the pipe",
            ));
        }
        Ok(line.trim_end_matches(['\r', '\n']).to_owned())
    }
}

fn refused(reply: &str) -> io::Error {
    io::Error::new(
        io::ErrorKind::PermissionDenied,
        format!("the broker said: {reply}"),
    )
}

fn parse_event(line: &str) -> Option<ExitEvent> {
    let parts: Vec<&str> = line.split(' ').collect();
    let ["exit", worker, code, why] = parts.as_slice() else {
        return None;
    };
    Some(ExitEvent {
        worker: (*worker).to_owned(),
        code: code.parse().ok()?,
        why: (*why).to_owned(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exit_events_parse_and_replies_do_not() {
        let event = parse_event("exit w3 1816 cpu").unwrap();
        assert_eq!(
            event,
            ExitEvent {
                worker: "w3".into(),
                code: 1816,
                why: "cpu".into()
            }
        );
        assert!(parse_event("ok arm").is_none());
        assert!(parse_event("err no such worker").is_none());
        assert!(parse_event("exit w3 x cpu").is_none());
    }
}
