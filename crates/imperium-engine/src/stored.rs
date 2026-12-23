//! A conversation as it is stored: each user message with the parts the engine recorded for it
//! ([`Spans`]), so after a restart who wrote what is known from that record and not from the
//! text. The parts stand beside the message's own fields, where a reader that does not know them
//! passes over them.

use std::collections::HashMap;

use imperium_api::ChatMessage;
use serde::{Deserialize, Serialize};

use crate::breakdown::{PART_SEPARATOR, Spans};

/// One message to write.
#[derive(Serialize)]
pub(crate) struct MessageToStore<'a> {
    #[serde(flatten)]
    message: &'a ChatMessage,
    #[serde(skip_serializing_if = "Option::is_none")]
    parts: Option<&'a Spans>,
}

/// One message as read back.
#[derive(Debug, Deserialize)]
pub(crate) struct StoredMessage {
    #[serde(flatten)]
    message: ChatMessage,
    /// Read on its own ([`recorded`]), so parts of a later version do not lose the message.
    #[serde(default)]
    parts: Option<serde_json::Value>,
}

/// `messages` with the parts recorded for the user messages among them (`spans`, by index).
pub(crate) fn store<'a>(
    messages: &'a [ChatMessage],
    spans: &'a HashMap<usize, Spans>,
) -> Vec<MessageToStore<'a>> {
    messages
        .iter()
        .enumerate()
        .map(|(index, message)| MessageToStore {
            message,
            parts: spans
                .get(&index)
                .filter(|_| matches!(message, ChatMessage::User { .. })),
        })
        .collect()
}

/// The messages of a stored conversation and their recorded parts, by index.
pub(crate) fn load(stored: Vec<StoredMessage>) -> (Vec<ChatMessage>, HashMap<usize, Spans>) {
    let mut messages = Vec::with_capacity(stored.len());
    let mut spans = HashMap::new();
    for StoredMessage { message, parts } in stored {
        if let ChatMessage::User { content, .. } = &message
            && let Some(parts) = parts.and_then(|parts| recorded(content, parts))
        {
            spans.insert(messages.len(), parts);
        }
        messages.push(message);
    }
    (messages, spans)
}

/// `parts` when they divide `content` as the engine does: one after another, a separator between
/// them. `None` when the text was changed since (a branch names its own folders in it): the
/// message is then read by its tags, as one stored without parts.
fn recorded(content: &str, parts: serde_json::Value) -> Option<Spans> {
    let spans: Spans = serde_json::from_value(parts).ok()?;
    let mut end = 0;
    for (index, (_, range)) in spans.iter().enumerate() {
        let gap = if index == 0 { "" } else { PART_SEPARATOR };
        if content.get(end..range.start)? != gap {
            return None;
        }
        content.get(range.clone())?;
        end = range.end;
    }
    (end == content.len()).then_some(spans)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::breakdown::{Category, join_parts};

    fn conversation() -> (Vec<ChatMessage>, HashMap<usize, Spans>) {
        let (content, parts) = join_parts(vec![
            (Category::Memories, "a memory".into()),
            (Category::App, "New review comments: é".into()),
        ]);
        let messages = vec![
            ChatMessage::System {
                content: "sys".into(),
            },
            ChatMessage::user(content),
        ];
        let system = vec![(Category::SystemBase, 0..3)];
        (messages, HashMap::from([(0, system), (1, parts)]))
    }

    #[test]
    fn the_parts_of_a_user_message_come_back_with_it() {
        let (messages, spans) = conversation();
        let text = serde_json::to_string(&store(&messages, &spans)).unwrap();
        let (read, parts) = load(serde_json::from_str(&text).unwrap());
        assert_eq!(read, messages);
        // The system prompt is made anew at every start, its parts with it.
        assert_eq!(parts, HashMap::from([(1, spans[&1].clone())]));
        // A reader that knows only the messages still reads them.
        let plain: Vec<ChatMessage> = serde_json::from_str(&text).unwrap();
        assert_eq!(plain, messages);
    }

    #[test]
    fn parts_that_do_not_fit_the_text_are_left_out_and_the_message_stays() {
        let (messages, spans) = conversation();
        let plain = serde_json::to_string(&messages).unwrap();
        assert!(load(serde_json::from_str(&plain).unwrap()).1.is_empty());

        let text = serde_json::to_string(&store(&messages, &spans)).unwrap();
        for changed in [
            text.replace("a memory", "a longer memory"),
            text.replace("\"app\"", "\"of_a_later_version\""),
            text.replace("comments: é", "comments: éé"),
        ] {
            assert_ne!(changed, text);
            let (read, parts) = load(serde_json::from_str(&changed).unwrap());
            assert_eq!(read.len(), 2, "{changed}");
            assert!(parts.is_empty(), "{changed}");
        }
    }
}
