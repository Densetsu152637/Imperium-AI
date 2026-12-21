use futures_util::future::BoxFuture;

use crate::credential::Token;
use crate::error::LinkError;

/// A framed, ordered duplex of JSON-RPC text frames to one computer.
pub trait Duplex: Send {
    fn send(&mut self, frame: String) -> BoxFuture<'_, Result<(), LinkError>>;
    /// The next frame, or `None` once the computer closed the link cleanly.
    fn recv(&mut self) -> BoxFuture<'_, Result<Option<String>, LinkError>>;
}

/// A way to reach one computer. An instance is made for one computer (its address and whatever
/// it trusts); `connect` opens a fresh duplex each time and presents the device token only once
/// the path is verified.
pub trait Transport: Send + Sync {
    fn connect<'a>(&'a self, token: &'a Token)
    -> BoxFuture<'a, Result<Box<dyn Duplex>, LinkError>>;
}
