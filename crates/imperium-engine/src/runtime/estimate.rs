//! How many tokens a prompt is expected to take, for a local model's reservation and for the
//! counts of a model that has no tokenizer to ask without taking a slot.
//!
//! The rule is the native loop's: an estimate carries a 1.25 margin, each message 8 tokens of
//! chat template and the whole prompt 64.

use imperium_api::ChatMessage;

use crate::breakdown::estimate_tokens;

/// The margin on every estimate.
const MARGIN: f64 = 1.25;
/// The tokens of chat template one message takes.
const MESSAGE_OVERHEAD: f64 = 8.0;
/// The tokens a whole prompt takes besides its messages and tools.
const PROMPT_OVERHEAD: f64 = 64.0;

/// The tokens one image is reserved: what a vision projector or a provider makes of one near the
/// largest size sent (1568 pixels a side, 1.15 megapixels).
const IMAGE_TOKENS: u64 = 1500;

/// A message's text estimated, and its images by number: their base64 is not text the model reads.
pub(crate) fn content_tokens(message: &ChatMessage) -> u64 {
    match message {
        ChatMessage::User { content, images } if !images.is_empty() => {
            content_tokens(&ChatMessage::user(content.as_str()))
                + IMAGE_TOKENS * images.len() as u64
        }
        message => estimate_tokens(&serde_json::to_string(message).unwrap_or_default()),
    }
}

/// What one message is expected to take.
pub(crate) fn message_tokens(message: &ChatMessage) -> f64 {
    MESSAGE_OVERHEAD + content_tokens(message) as f64 * MARGIN
}

/// What a prompt of `messages` and the tool specs `tools` (as text) is expected to take, as
/// a count the reservation can be asked for.
pub(crate) fn prompt_tokens<'a>(
    messages: &[ChatMessage],
    tools: impl IntoIterator<Item = &'a str>,
) -> f64 {
    let tools: u64 = tools.into_iter().map(estimate_tokens).sum();
    PROMPT_OVERHEAD + messages.iter().map(message_tokens).sum::<f64>() + tools as f64 * MARGIN
}

/// A prompt estimate as the whole number of tokens a request reserves.
pub(crate) fn whole(total: f64) -> u32 {
    total.ceil().min(f64::from(u32::MAX)) as u32
}

/// What a bare text is expected to take, as a count of one message.
pub(crate) fn text_tokens(text: &str) -> u64 {
    u64::from(whole(
        PROMPT_OVERHEAD + MESSAGE_OVERHEAD + estimate_tokens(text) as f64 * MARGIN,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_image_is_counted_as_an_image_and_not_as_its_base64() {
        let text = ChatMessage::user("look".to_owned());
        let with_image = ChatMessage::User {
            content: "look".into(),
            images: vec![format!("data:image/jpeg;base64,{}", "A".repeat(400_000))],
        };
        assert_eq!(
            content_tokens(&with_image),
            content_tokens(&text) + IMAGE_TOKENS
        );
    }

    #[test]
    fn an_estimate_carries_the_margin_and_the_overheads() {
        let message = ChatMessage::user("hello there".to_owned());
        let text = serde_json::to_string(&message).unwrap();
        let expected = MESSAGE_OVERHEAD + estimate_tokens(&text) as f64 * MARGIN;
        assert_eq!(message_tokens(&message), expected);
        let tool = "x".repeat(40);
        let total = prompt_tokens(&[message], [tool.as_str()]);
        assert_eq!(
            total,
            PROMPT_OVERHEAD + expected + estimate_tokens(&tool) as f64 * MARGIN
        );
        assert_eq!(whole(total), total.ceil() as u32);
        assert_eq!(whole(f64::MAX), u32::MAX);
        assert_eq!(
            text_tokens("abcd"),
            u64::from(whole(PROMPT_OVERHEAD + MESSAGE_OVERHEAD + 1.0 * MARGIN))
        );
    }
}
