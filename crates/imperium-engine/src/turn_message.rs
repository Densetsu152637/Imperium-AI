//! The user message a turn opens with, built the same way whoever drives the turn
//! (RATIO-CTX-GATE): the native loop and a Ratio harness's `context.append_turn` or
//! `context.append_task` put the same parts before the message's text, so a Ratio turn reads the
//! load manifest, recalled memories and attached files as a native turn does.

use crate::breakdown::{Category, PART_SEPARATOR, Spans, join_parts};

/// What the user is told when a model, asked again, still gave no answer.
pub(crate) const NO_ANSWER_NOTICE: &str =
    "the model gave no answer, neither text nor a tool call; send another message to continue";

/// What goes before a turn's text in its user message, in order: the harness aids (native turns
/// only), the load manifest, recalled memories and attached files' text, each already made safe.
/// `images` are a Ratio turn's attached images (`data:` URLs), kept beside the text; the native
/// loop puts its own in the message itself.
/// `defang` says whether the text itself is defanged when it joins them (task scopes are on), and
/// `from_app` that the app or another agent wrote the text, not the user.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct TurnPreamble {
    pub(crate) parts: Vec<(Category, String)>,
    pub(crate) images: Vec<String>,
    pub(crate) defang: bool,
    pub(crate) from_app: bool,
}

impl TurnPreamble {
    /// The user message for `text`: the preamble's parts, then `text`, with each part's span.
    pub(crate) fn message(&self, text: String) -> (String, Spans) {
        let mut parts = self.parts.clone();
        let author = if self.from_app {
            Category::App
        } else {
            Category::User
        };
        parts.push((author, defang_text(self.defang, text)));
        join_parts(parts)
    }

    /// As [`TurnPreamble::message`], with the `data` blocks that came with the turn after `text`.
    /// They are a part of their own: whoever wrote them, it was not the user.
    pub(crate) fn message_with_data(&self, text: String, data: &[String]) -> (String, Spans) {
        let (mut content, mut spans) = self.message(text);
        for block in data {
            content.push_str(PART_SEPARATOR);
            let start = content.len();
            content.push_str(&defang_text(self.defang, block.clone()));
            spans.push((Category::Attachments, start..content.len()));
        }
        (content, spans)
    }
}

/// `text` taken in from outside, made safe when `enabled` (task scopes are on): see
/// [`crate::scope_eject::defang`].
pub(crate) fn defang_text(enabled: bool, text: String) -> String {
    if !enabled {
        return text;
    }
    match crate::scope_eject::defang(&text) {
        std::borrow::Cow::Borrowed(_) => text,
        std::borrow::Cow::Owned(defanged) => defanged,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_message_is_the_parts_then_the_text_with_their_spans() {
        let preamble = TurnPreamble {
            parts: vec![
                (Category::Manifest, "manifest".into()),
                (Category::Memories, "memory".into()),
            ],
            ..TurnPreamble::default()
        };
        let (content, spans) = preamble.message("hello".into());
        assert_eq!(content, "manifest\n\nmemory\n\nhello");
        assert_eq!(
            spans.iter().map(|(c, _)| *c).collect::<Vec<_>>(),
            [Category::Manifest, Category::Memories, Category::User]
        );
        assert_eq!(&content[spans[2].1.clone()], "hello");
    }

    #[test]
    fn data_that_came_with_the_turn_is_not_the_users_text() {
        let data = ["one".to_owned(), "two".to_owned()];
        let (content, spans) = TurnPreamble::default().message_with_data("hello".into(), &data);
        assert_eq!(content, "hello\n\none\n\ntwo");
        let parts: Vec<_> = spans
            .into_iter()
            .map(|(category, range)| (category, &content[range]))
            .collect();
        assert_eq!(
            parts,
            [
                (Category::User, "hello"),
                (Category::Attachments, "one"),
                (Category::Attachments, "two"),
            ]
        );
    }

    #[test]
    fn an_empty_preamble_leaves_the_text_alone() {
        let (content, _) = TurnPreamble::default().message("just this".into());
        assert_eq!(content, "just this");
    }
}
