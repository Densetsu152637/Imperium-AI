//! Server-sent-event framing for streamed chat completions: `data: <json>` events ending in
//! `data: [DONE]`. A failure after the stream began is one more `data:` event whose JSON is an
//! [`ErrorBody`]; the stream then ends without `[DONE]`.

use serde::Serialize;

use crate::chat::ChatChunk;
use crate::error::ErrorBody;

/// The terminating event.
pub const DONE_EVENT: &str = "data: [DONE]\n\n";

/// One decoded event.
#[derive(Debug, Clone, PartialEq)]
pub enum StreamEvent {
    /// A chat chunk (the last one carries the usage).
    Chunk(ChatChunk),
    /// The gateway failed mid-stream.
    Error(ErrorBody),
    /// `[DONE]`.
    Done,
}

/// A malformed event.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum SseError {
    /// The data was not a chunk, an error body or `[DONE]`.
    #[error("malformed stream event: {0}")]
    Malformed(String),
    /// The text ended in the middle of an event.
    #[error("stream ended inside an event")]
    Truncated,
}

/// Frames `value` as one `data:` event.
pub fn encode_event<T: Serialize>(value: &T) -> String {
    let json = serde_json::to_string(value).expect("wire types serialise");
    format!("data: {json}\n\n")
}

/// Decodes a whole stream body. Fails on a malformed event or one cut short.
pub fn parse_stream(text: &str) -> Result<Vec<StreamEvent>, SseError> {
    let text = text.replace("\r\n", "\n");
    let mut events = Vec::new();
    let mut rest = text.as_str();
    while !rest.trim().is_empty() {
        let Some((block, tail)) = rest.split_once("\n\n") else {
            return Err(SseError::Truncated);
        };
        rest = tail;
        let data: Vec<&str> = block
            .lines()
            .filter(|line| !line.starts_with(':'))
            .filter_map(|line| line.strip_prefix("data:"))
            .map(|value| value.strip_prefix(' ').unwrap_or(value))
            .collect();
        if data.is_empty() {
            continue;
        }
        events.push(decode(&data.join("\n"))?);
    }
    Ok(events)
}

fn decode(data: &str) -> Result<StreamEvent, SseError> {
    if data.trim() == "[DONE]" {
        return Ok(StreamEvent::Done);
    }
    let value: serde_json::Value =
        serde_json::from_str(data).map_err(|e| SseError::Malformed(e.to_string()))?;
    if value.get("error").is_some() {
        serde_json::from_value(value)
            .map(StreamEvent::Error)
            .map_err(|e| SseError::Malformed(e.to_string()))
    } else {
        serde_json::from_value(value)
            .map(StreamEvent::Chunk)
            .map_err(|e| SseError::Malformed(e.to_string()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::error::ErrorCode;

    #[test]
    fn decodes_chunks_errors_and_done() {
        let chunk =
            r#"{"id":"c","object":"chat.completion.chunk","created":0,"model":"m","choices":[]}"#;
        let error = encode_event(&ErrorBody::new(ErrorCode::ProviderError, "upstream failed"));
        let text = format!(": keep-alive\n\ndata: {chunk}\n\n{error}{DONE_EVENT}");
        let events = parse_stream(&text).unwrap();
        assert_eq!(events.len(), 3);
        assert!(matches!(events[0], StreamEvent::Chunk(_)));
        assert!(
            matches!(&events[1], StreamEvent::Error(body) if body.error.code == ErrorCode::ProviderError)
        );
        assert_eq!(events[2], StreamEvent::Done);
    }

    #[test]
    fn truncation_and_garbage_are_errors() {
        assert_eq!(parse_stream("data: {\"id\":"), Err(SseError::Truncated));
        assert!(matches!(
            parse_stream("data: not json\n\n"),
            Err(SseError::Malformed(_))
        ));
    }
}
