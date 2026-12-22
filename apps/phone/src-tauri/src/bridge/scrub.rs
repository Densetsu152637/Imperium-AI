//! The last guard before anything reaches the page: the device token is taken out of whatever a
//! computer sent. Nothing in the app puts the token there, but a computer knows it and could
//! repeat it in a result, an event or an error.

use imperium_phone_link::Token;
use serde_json::Value;

use super::error::BridgeError;

const REMOVED: &str = "<removed>";

/// The shortest start of a token that is taken out at the end of a text that was cut. A shorter
/// one says next to nothing about the token, and ordinary words could match it.
const SHORTEST_CUT: usize = 8;

fn scrub_text(text: &mut String, secret: &str) {
    if text.contains(secret) {
        *text = text.replace(secret, REMOVED);
    }
}

fn scrub(value: &mut Value, secret: &str) {
    match value {
        Value::String(text) => scrub_text(text, secret),
        Value::Array(items) => items.iter_mut().for_each(|item| scrub(item, secret)),
        Value::Object(fields) => {
            if fields.keys().any(|key| key.contains(secret)) {
                *fields = std::mem::take(fields)
                    .into_iter()
                    .map(|(key, field)| (key.replace(secret, REMOVED), field))
                    .collect();
            }
            fields.values_mut().for_each(|field| scrub(field, secret));
        }
        Value::Null | Value::Bool(_) | Value::Number(_) => {}
    }
}

/// `value` without `token`.
pub(super) fn clean_value(mut value: Value, token: &Token) -> Value {
    if !token.expose().is_empty() {
        scrub(&mut value, token.expose());
    }
    value
}

/// `text` without `token`.
pub(super) fn clean_text(mut text: String, token: &Token) -> String {
    if !token.expose().is_empty() {
        scrub_text(&mut text, token.expose());
    }
    text
}

/// `error` without `token`.
pub(super) fn clean_error(mut error: BridgeError, token: &Token) -> BridgeError {
    error.message = clean_text(error.message, token);
    if let Some(rpc) = &mut error.rpc {
        rpc.message = clean_text(std::mem::take(&mut rpc.message), token);
        rpc.data = rpc.data.take().map(|data| clean_value(data, token));
    }
    error
}

/// `error` without `token`, when its text may have been cut to a length: a token the cut went
/// through is not whole, so its start at the end of the text is taken out too.
pub(super) fn clean_cut_error(error: BridgeError, token: &Token) -> BridgeError {
    let mut error = clean_error(error, token);
    let secret = token.expose();
    let cut = (SHORTEST_CUT..secret.len())
        .rev()
        .filter_map(|length| secret.get(..length))
        .find(|start| error.message.ends_with(start));
    if let Some(start) = cut {
        error.message.truncate(error.message.len() - start.len());
        error.message.push_str(REMOVED);
    }
    error
}

#[cfg(test)]
mod tests {
    use super::super::error::ErrorKind;
    use super::*;
    use serde_json::json;

    #[test]
    fn the_token_is_taken_out_of_keys_and_values_at_any_depth() {
        let cleaned = clean_value(
            json!({"a": ["x secret y", 1, null], "secret": {"b": "secret"}}),
            &Token::new("secret"),
        );
        assert_eq!(
            cleaned,
            json!({"a": ["x <removed> y", 1, null], "<removed>": {"b": "<removed>"}})
        );
    }

    #[test]
    fn a_token_that_a_cut_went_through_is_taken_out_too() {
        let token = Token::new("0123456789abcdef");
        let cleaned = |text: &str| {
            clean_cut_error(BridgeError::new(ErrorKind::PairingRefused, text), &token).message
        };
        assert_eq!(cleaned("no 0123456789abcdef"), "no <removed>");
        assert_eq!(cleaned("no 0123456789abcde"), "no <removed>");
        assert_eq!(cleaned("no 01234567"), "no <removed>");
        assert_eq!(cleaned("wrong code 012"), "wrong code 012");
        assert_eq!(cleaned(""), "");
    }

    #[test]
    fn an_empty_token_changes_nothing() {
        assert_eq!(clean_text("abc".into(), &Token::new("")), "abc");
        assert_eq!(clean_value(json!("abc"), &Token::new("")), json!("abc"));
    }
}
