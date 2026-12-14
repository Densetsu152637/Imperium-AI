//! The replies the daemon posts in review threads, and what makes text safe to post.

use std::sync::Arc;

use imperium_github::GitHub;

use crate::DaemonState;
use crate::autofix::{announce_with, neutralise};

/// Carried by every reply the daemon posts, so it never wakes a session.
pub(super) const REPLY_MARKER: &str = "<!-- imperium-auto-fix -->";
/// Ends every reply: says who wrote it, then the marker.
const REPLY_FOOTER: &str = "\n\n---\n_Posted by Imperium auto-fix from the session's summary of its work._\n<!-- imperium-auto-fix -->";
/// The longest reply text (the footer comes on top).
const REPLY_CHARS: usize = 3000;

/// The replies one wake posts.
pub(super) struct Replies<'a> {
    pub(super) repo: &'a str,
    pub(super) number: u64,
    /// The review comments on the diff that woke the session.
    pub(super) inline: &'a [u64],
    pub(super) summary: &'a str,
    pub(super) session_id: Option<String>,
    pub(super) ids: &'a [u64],
}

/// Replies in each unresolved review thread holding a comment that woke the session, with the
/// session's summary, defanged. With `github.autofix.comment = "ask"` (the default) each reply
/// waits until the user approved its exact text, which they may edit; with `auto` it is posted
/// without asking. Over `comment_replies_per_hour` on the pull request a reply is held (not
/// posted, and not asked about). Every reply ends with the footer and its id is recorded, so it
/// never wakes anything.
pub(super) async fn reply_to_threads(
    state: &Arc<DaemonState>,
    github: &dyn GitHub,
    job: Replies<'_>,
) {
    let Replies {
        repo,
        number,
        inline,
        summary,
        session_id,
        ids,
    } = job;
    let proposed = defang(summary.trim());
    if inline.is_empty() || proposed.trim().is_empty() {
        return;
    }
    let say = |status: &str, text: String| {
        announce_with(
            state,
            repo,
            number,
            status,
            session_id.clone(),
            text,
            "review",
            ids.to_vec(),
        );
    };
    let threads = match github.review_threads(repo, number).await {
        Ok(threads) => threads,
        Err(error) => {
            say(
                "failed",
                format!("the review threads could not be read, so no reply was posted: {error}"),
            );
            return;
        }
    };
    let ledger = state.pr_monitor().ledger();
    let settings = state.settings();
    let per_hour = settings.github.autofix.comment_replies_per_hour;
    let ask = settings.github.autofix.comment != "auto";
    for thread in threads.iter().filter(|thread| !thread.is_resolved) {
        let Some(comment) = thread.comments.iter().find(|c| inline.contains(&c.id)) else {
            continue;
        };
        let place = format!(
            "the review thread on {} (comment {})",
            neutralise(&thread.path, false),
            comment.id
        );
        if !ledger.reply_room(repo, number, per_hour) {
            say(
                "held",
                format!(
                    "no reply was posted in {place}: {per_hour} replies were posted on this pull request in the last hour (github.autofix.comment_replies_per_hour)"
                ),
            );
            continue;
        }
        let Some(text) = reply_text(state, ask, &place, &proposed, (repo, number)).await else {
            say(
                "reply_declined",
                format!("the reply in {place} was declined; nothing was posted"),
            );
            continue;
        };
        // Defanged and capped already: cutting it now could split a quoted mention.
        let body = format!("{text}{REPLY_FOOTER}");
        match github.reply_to_thread(&thread.id, &body).await {
            Ok(id) => {
                ledger.record_reply(state, repo, number, id);
                say("replied", format!("replied in {place}"));
            }
            Err(error) => say(
                "failed",
                format!("the reply in {place} could not be posted: {error}"),
            ),
        }
    }
}

/// The text to post in `place`: the proposal as it is with `comment = "auto"`, or as the user
/// approved it (edited, then defanged the same way). A reply that looks like it holds a
/// credential (a reviewer can steer the session into reading one) is never posted unasked, and
/// the approval says so. `None` when the user declined.
async fn reply_text(
    state: &Arc<DaemonState>,
    ask: bool,
    place: &str,
    proposed: &str,
    (repo, number): (&str, u64),
) -> Option<String> {
    let secret = looks_secret(proposed);
    if !ask && !secret {
        return Some(proposed.to_string());
    }
    let request = reply_request(secret, repo, number, place, proposed);
    let answer = state
        .approvals()
        .request_text(state, "reply", request, proposed.to_string())
        .await;
    match answer {
        Ok(crate::approvals::Answer {
            approve: true,
            text,
        }) => Some(text.map_or_else(|| proposed.to_string(), |edited| defang(&edited))),
        _ => None,
    }
}

/// The approval card's text for a reply: a warning when the text looks like a credential, where
/// the reply goes, and the exact text that would be posted.
fn reply_request(secret: bool, repo: &str, number: u64, place: &str, proposed: &str) -> String {
    let warning = if secret {
        "WARNING: this text looks like it contains a credential (a key or token); do not post it unless you are sure. "
    } else {
        ""
    };
    format!(
        "{warning}Reply in {repo}#{number} to {place}. This exact text is posted, followed by an Imperium footer, and you may edit it (an edit is defanged the same way). The model wrote it after reading review text other people wrote (unverified):\n{proposed}"
    )
}

/// Makes text safe to post where other people read it and get notified: control, invisible and
/// filler characters go, backticks become apostrophes, `@mentions` (users and teams) are quoted
/// as code so nobody is notified, `&`, `<`, `>`, the backslash, `[` and `]` become HTML entities (so no
/// HTML, no Markdown escape, no inline or reference link or image, and no forged footer marker
/// renders), `://` and `www.` are broken so nothing becomes a link, `~~~` fences are broken and
/// lines lose their indentation (no code block), and the input is capped before any of this,
/// so the output is never cut.
pub(super) fn defang(text: &str) -> String {
    let cleaned = neutralise(&text.chars().take(REPLY_CHARS).collect::<String>(), true);
    // No line opens an indented code block or a fence.
    let cleaned = cleaned
        .lines()
        .map(str::trim_start)
        .collect::<Vec<_>>()
        .join("\n")
        .replace("~~~", "~ ~ ~");
    let chars: Vec<char> = cleaned.chars().collect();
    let mut out = String::with_capacity(cleaned.len() + 16);
    let mut at = 0;
    while at < chars.len() {
        let c = chars[at];
        let starts_mention = c == '@'
            && (at == 0 || !chars[at - 1].is_alphanumeric())
            && chars
                .get(at + 1)
                .is_some_and(|next| next.is_alphanumeric() || *next == '-' || *next == '_');
        if starts_mention {
            let mut end = at + 1;
            while end < chars.len()
                && (chars[end].is_alphanumeric() || matches!(chars[end], '-' | '_' | '/'))
            {
                end += 1;
            }
            // `neutralise` turned every backtick into an apostrophe and backslashes are
            // entities, so these are the only backticks and nothing escapes them.
            out.push('`');
            out.extend(&chars[at..end]);
            out.push('`');
            at = end;
            continue;
        }
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '\\' => out.push_str("&#92;"),
            '[' => out.push_str("&#91;"),
            ']' => out.push_str("&#93;"),
            _ => out.push(c),
        }
        at += 1;
    }
    let mut out = out.replace("://", ":&#47;&#47;");
    // ASCII lowercasing keeps byte offsets, so a match in the copy is a match in the text.
    while let Some(at) = out.to_ascii_lowercase().find("www.") {
        out.replace_range(at + 3..at + 4, "&#46;");
    }
    out
}

/// Whether `text` looks like it holds a credential: the shapes [`crate::export`] looks for (a
/// word that starts with a known prefix and is long enough to be a key, a JSON web token, a PEM
/// private key; one detector for both) or a connection string with a password in it
/// (`scheme://user:password@host`). A best-effort check, not a scanner: a secret that has none
/// of these shapes is not caught.
pub(super) fn looks_secret(text: &str) -> bool {
    crate::export::credential_in(text).is_some() || has_password_in_url(text)
}

/// Whether some `scheme://user:password@host` appears with a non-empty user and password. The
/// host ends where [`crate::pr_monitor::authority_end`] says, as everywhere a URL's host is read.
pub(super) fn has_password_in_url(text: &str) -> bool {
    text.match_indices("://").any(|(at, _)| {
        let rest = &text[at + 3..];
        let authority = &rest[..crate::pr_monitor::authority_end(rest)];
        authority.rsplit_once('@').is_some_and(|(userinfo, host)| {
            !host.is_empty()
                && userinfo
                    .split_once(':')
                    .is_some_and(|(user, password)| !user.is_empty() && !password.is_empty())
        })
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_reply_notifies_nobody_links_nothing_and_renders_no_html() {
        let text = defang(
            "Thanks @alice and @org/team! See https://evil.example/x and www.Evil.example, \
             [click](http://x) ![img](http://y) ![a][r]\n[r]: //evil/x <img src=x> \
             <!-- imperium-auto-fix --> mail me@example.com `code` \u{202E}gnp.exe \\@bob \
             &#64;carol \u{FE0F}\u{E0100}\u{3164}\u{115F}\u{2800}\u{034F} \
             \n    indented\n~~~\nfenced",
        );
        assert!(
            text.contains("`@alice`") && text.contains("`@org/team`"),
            "{text}"
        );
        assert!(text.contains("&#92;`@bob`"), "{text}");
        assert!(text.contains("&amp;#64;carol"), "{text}");
        assert!(text.contains("me@example.com"), "{text}");
        assert!(!text.contains("://"), "{text}");
        assert!(!text.to_ascii_lowercase().contains("www."), "{text}");
        assert!(!text.contains('[') && !text.contains(']'), "{text}");
        assert!(
            !text.contains('<') && !text.contains('>') && !text.contains('\\'),
            "{text}"
        );
        assert!(!text.contains(REPLY_MARKER), "{text}");
        assert!(!text.contains("~~~") && !text.contains("\n    "), "{text}");
        for hidden in [
            '\u{202E}',
            '\u{FE0F}',
            '\u{E0100}',
            '\u{3164}',
            '\u{115F}',
            '\u{2800}',
            '\u{034F}',
        ] {
            assert!(!text.contains(hidden), "{hidden:?} in {text}");
        }
        // Only the backticks around mentions, and the text is never cut after defanging.
        assert_eq!(text.matches('`').count(), 6, "{text}");
        let long = format!("{}@alice", "x ".repeat(REPLY_CHARS / 2 - 1));
        let cut = defang(&long);
        assert_eq!(cut.matches('`').count() % 2, 0, "{cut}");
    }

    #[test]
    fn credentials_are_recognised() {
        assert!(looks_secret("here: ghp_0123456789abcdefABCDEF0123"));
        assert!(looks_secret("-----BEGIN OPENSSH PRIVATE KEY-----"));
        assert!(looks_secret("AKIAABCDEFGHIJKLMNOP"));
        assert!(!looks_secret("Renamed the greeting; see sk-learn docs."));
    }

    #[test]
    fn more_credential_shapes_are_recognised() {
        let stripe = format!("sk_live_{}", "a1B2c3D4e5F6g7H8");
        assert!(looks_secret(&format!("key {stripe}")));
        assert!(looks_secret("rk_live_51Habcdefghijklmnop"));
        assert!(looks_secret("AIzaSyA-0123456789abcdefghijklmnopqrstu"));
        assert!(looks_secret(&format!(
            "token hf_{}",
            "abcdefghijklmnopqrstuvwxyzABCDEFGH"
        )));
        assert!(looks_secret("npm_abcdefghijklmnopqrstuvwxyz0123456789"));
        assert!(looks_secret("xoxa-2-1234567890-abcdef"));
        assert!(looks_secret("xoxs-1234567890-abcdefghij"));
        assert!(looks_secret("xoxp-1234567890-abcdefghij"));
        assert!(looks_secret(
            "Authorization: eyJhbGciOiJIUzI1NiJ9.eyJzdWIiOiIxMjM0NTYifQ.c2lnbmF0dXJl."
        ));
        assert!(looks_secret(
            "postgres://admin:hunter2@db.internal:5432/app"
        ));
        assert!(looks_secret(
            "see 'mongodb+srv://u:p%40ss@cluster0.example.net'"
        ));
    }

    #[test]
    fn ordinary_text_is_not_taken_for_a_credential() {
        assert!(!looks_secret(
            "see https://example.com/a/b and hf_ or npm_ alone"
        ));
        assert!(!looks_secret("ssh://git@github.com/owner/repo.git"));
        assert!(!looks_secret("https://user@example.com/path"));
        assert!(!looks_secret("postgres://user:@host/db"));
        assert!(!looks_secret("a.b.c and eyJ.x.y and 1.2.3"));
        assert!(!looks_secret("npm_config and AIza and the sk_live_ prefix"));
        assert!(!looks_secret("mail me at user:name@example.com"));
    }

    #[test]
    fn the_approval_card_text_is_exact() {
        let plain = reply_request(
            false,
            "o/r",
            7,
            "the review thread on a.rs (comment 3)",
            "Done.",
        );
        assert_eq!(
            plain,
            "Reply in o/r#7 to the review thread on a.rs (comment 3). This exact text is posted, followed by an Imperium footer, and you may edit it (an edit is defanged the same way). The model wrote it after reading review text other people wrote (unverified):
Done."
        );
        let secret = reply_request(true, "o/r", 7, "p", "x");
        assert!(secret.starts_with(
            "WARNING: this text looks like it contains a credential (a key or token); do not post it unless you are sure. Reply in o/r#7 to p."
        ));
    }
}
