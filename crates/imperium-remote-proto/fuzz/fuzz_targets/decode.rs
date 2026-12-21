//! Every decoder on arbitrary input: none may panic, and whatever decodes re-encodes to the
//! same bytes.
#![no_main]

use imperium_remote_proto::control::{LinkMessage, PushRequest};
use imperium_remote_proto::frame::RelayMessage;
use imperium_remote_proto::ticket::Ticket;
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    if let Ok(message) = LinkMessage::decode(data) {
        assert_eq!(message.encode(), data);
    }
    if let Ok(message) = RelayMessage::decode(data) {
        assert_eq!(message.encode().unwrap(), data);
    }
    let _ = Ticket::decode(data);
    let _ = PushRequest::decode(data);
});
