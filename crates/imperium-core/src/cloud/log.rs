//! Masking Imperium keys in the daemon's log.

use std::io::Write;

use tracing_subscriber::fmt::MakeWriter;

/// A log writer that masks every Imperium key (`imk_live_…`, `imk_test_…`) in what it writes,
/// whoever logged it: `tracing_subscriber::fmt().with_writer(Redacting(std::io::stderr))`. Each
/// log line is gathered whole and masked before it reaches `M`'s writer, so a key is never cut
/// in two by the writes that make up one line.
#[derive(Debug, Clone, Copy, Default)]
pub struct Redacting<M>(pub M);

impl<'a, M: MakeWriter<'a>> MakeWriter<'a> for Redacting<M> {
    type Writer = Masked<M::Writer>;

    fn make_writer(&'a self) -> Self::Writer {
        Masked {
            buffer: Vec::new(),
            inner: self.0.make_writer(),
        }
    }
}

/// One log line on its way to `W`: written, masked, when it is flushed or dropped.
#[derive(Debug)]
pub struct Masked<W: Write> {
    buffer: Vec<u8>,
    inner: W,
}

impl<W: Write> Masked<W> {
    fn emit(&mut self) -> std::io::Result<()> {
        if self.buffer.is_empty() {
            return Ok(());
        }
        let text = String::from_utf8_lossy(&self.buffer).into_owned();
        self.buffer.clear();
        self.inner
            .write_all(imperium_api::mask_keys(&text).as_bytes())?;
        self.inner.flush()
    }
}

impl<W: Write> Write for Masked<W> {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.buffer.extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        self.emit()
    }
}

impl<W: Write> Drop for Masked<W> {
    fn drop(&mut self) {
        let _ = self.emit();
    }
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

    use super::*;

    #[derive(Clone, Default)]
    struct Buffer(Arc<Mutex<Vec<u8>>>);

    impl Write for Buffer {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            self.0.lock().unwrap().extend_from_slice(bytes);
            Ok(bytes.len())
        }

        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    /// A key in a log line's message or fields, or in an error logged with it, is masked.
    #[test]
    fn a_key_never_reaches_the_log() {
        let key = ["imk_", "live_aB3dE5gH7jK9mN1pQ3sT5vW7yZ012345abcdef"].concat();
        let buffer = Buffer::default();
        let sink = buffer.clone();
        let subscriber = tracing_subscriber::fmt()
            .with_ansi(false)
            .with_writer(Redacting(move || sink.clone()))
            .finish();
        tracing::subscriber::with_default(subscriber, || {
            tracing::info!("the key is {key}");
            tracing::warn!(error = %format!("401 for {key}"), "a call failed");
        });
        let text = String::from_utf8(buffer.0.lock().unwrap().clone()).unwrap();
        assert!(text.contains("imk_live_...cdef"), "no masked key");
        assert!(!text.contains("aB3dE5gH"), "the key body shows");
        assert_eq!(text.lines().count(), 2, "line count");
    }
}
