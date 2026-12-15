//! The interface between the agent loop and the tools it offers beyond its own, so web,
//! browser, media, and MCP tools (or new ones) are plugged in without the agent loop depending
//! on them. The agent runs hooks, the required-context check, and approvals around every call;
//! a provider only describes its tools, says how a call is checked, and runs it.

use std::fmt;
use std::future::Future;
use std::path::Path;
use std::pin::Pin;

use serde::de::DeserializeOwned;

use crate::ToolSpec;

/// A provider's call: the text the model sees, or an error (shown as `error: <text>`).
pub type ToolFuture<'a> = Pin<Box<dyn Future<Output = Result<String, String>> + Send + 'a>>;
/// A provider's start-up: notices for the user about anything that is unavailable.
pub type StartFuture<'a> = Pin<Box<dyn Future<Output = Vec<String>> + Send + 'a>>;

/// A prompt's reply: the text of its messages, already framed as untrusted when it came from
/// outside, or why it could not be had.
pub type PromptFuture<'a> = Pin<Box<dyn Future<Output = Result<String, String>> + Send + 'a>>;

/// One argument a prompt template declares.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PromptArgument {
    /// The argument's name.
    pub name: String,
    /// What the argument is for.
    pub description: String,
    /// Whether the prompt cannot be used without it.
    pub required: bool,
}

/// A prompt template a provider offers the user as a slash command (an MCP server's prompt).
/// Everything in it comes from outside, so it is untrusted data.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PromptInfo {
    /// What follows the `/`: `mcp__<server>__<prompt>`.
    pub command: String,
    /// The server's name in the configuration.
    pub server: String,
    /// The prompt's own name on the server.
    pub name: String,
    /// What the prompt does, as the server describes it.
    pub description: String,
    /// The arguments the prompt takes.
    pub arguments: Vec<PromptArgument>,
}

/// Where a provider's tools sit among those offered to the model.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum ToolGroup {
    /// Integrations shipped with Imperium (media, web, browser): offered after the agent's own
    /// tools and counted as built-in tools in context breakdowns.
    #[default]
    Builtin,
    /// Tools from outside servers (MCP): offered right after the file and command tools,
    /// counted as MCP tools in context breakdowns, and matched before other providers.
    External,
}

/// How the agent checks a call before the provider runs it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToolCheck {
    /// What the call does, for the approval request and the `tool_started` event.
    pub summary: String,
    /// Ask the user first, unless they allowed the tool for the session.
    pub ask: bool,
    /// Refuse the call while required workflow context is unloaded (under
    /// `required-before-action`).
    pub needs_context: bool,
    /// For a call that runs a shell command (a preview's dev server): the command line. The
    /// session then treats the call exactly like `run_command` with that command: its
    /// permission rules and "always allow" suggestions, the safety floor, and permission
    /// modes (plan mode refuses it).
    pub command: Option<String>,
}

/// One call made inside another (see [`ToolProvider::contained_calls`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ContainedCall {
    /// The tool it calls, as its own permission rules name it.
    pub name: String,
    /// Whether it asks the user by default, as its own [`ToolCheck::ask`] says.
    pub ask: bool,
}

/// One open tab of the session's browser, as reported with [`ToolEvent::BrowserView`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BrowserTabView {
    /// The tab's identifier.
    pub id: String,
    /// The page's address.
    pub url: String,
    /// The page's title.
    pub title: String,
    /// Whether this is the tab the session is acting on.
    pub active: bool,
}

/// Something a call produced that the session reports to its clients.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum ToolEvent {
    /// A media file was saved in the project (`kind` is `image` or `speech`).
    MediaCreated {
        /// The saved file's path in the project.
        path: String,
        /// What was made: `image` or `speech`.
        kind: String,
        /// The prompt it was made from.
        prompt: String,
    },
    /// The browser's page after an action, with a base64 JPEG screenshot, the tab it is and
    /// every open tab.
    BrowserView {
        /// The page's address.
        url: String,
        /// The page's title.
        title: String,
        /// A base64 JPEG screenshot of the page.
        screenshot: String,
        /// The identifier of the tab shown.
        tab: String,
        /// Every open tab.
        tabs: Vec<BrowserTabView>,
    },
    /// The live preview changed: `url` is the loopback page now shown, or `None` once it is
    /// closed. `command` is the process serving it, when the session started one.
    PreviewChanged {
        /// The loopback page now shown, or `None` once the preview is closed.
        url: Option<String>,
        /// The process serving the page, when the session started one.
        command: Option<String>,
    },
}

/// What a call may use from the session.
pub struct ToolContext<'a> {
    /// The project folder.
    pub root: &'a Path,
    /// Reports an event to the session's clients, attributed to the calling agent.
    pub emit: &'a (dyn Fn(ToolEvent) + Send + Sync),
    /// Answers a sampling request an outside server (MCP) makes while the call runs, by asking
    /// the user and then the session's model; `None` where there is no one to ask.
    pub sampler: Option<&'a dyn Sampler>,
}

/// One message of a sampling request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SamplingMessage {
    /// Written by the assistant rather than the user.
    pub assistant: bool,
    /// The message text.
    pub text: String,
}

/// What an outside server asks the session's model to continue, already bounded.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SamplingRequest {
    /// The server's name in the configuration.
    pub server: String,
    /// The system prompt the server supplied, if any.
    pub system_prompt: Option<String>,
    /// The conversation to continue.
    pub messages: Vec<SamplingMessage>,
    /// Most tokens the reply may generate.
    pub max_tokens: u32,
}

/// The model's reply to a sampling request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SamplingReply {
    /// The reply text.
    pub text: String,
    /// The model that wrote it.
    pub model: String,
    /// The reply was cut at `max_tokens`.
    pub truncated: bool,
}

/// A sampling request's outcome: the reply, or why it was refused or failed.
pub type SamplingFuture<'a> =
    Pin<Box<dyn Future<Output = Result<SamplingReply, String>> + Send + 'a>>;

/// Runs a sampling request: asks the user to approve it, checks the budgets, and calls the
/// session's model. An error is the reason it was refused.
pub trait Sampler: Send + Sync {
    /// Asks the user, checks the budgets and, if all allow it, returns the model's reply to `request`.
    fn sample<'a>(&'a self, request: SamplingRequest) -> SamplingFuture<'a>;
}

/// A set of tools offered to every agent in a session.
pub trait ToolProvider: Send + Sync + fmt::Debug {
    /// Where the tools sit among those offered; [`ToolGroup::Builtin`] unless overridden.
    fn group(&self) -> ToolGroup {
        ToolGroup::Builtin
    }

    /// Whether subagents are offered the tools too; false keeps them (and their instructions)
    /// to the root agent, the one that delegates.
    fn for_subagents(&self) -> bool {
        true
    }

    /// Whether writer subagents (which work in git worktrees of their own) are offered the
    /// tools; false keeps them to agents working in the session's own folders, for tools tied
    /// to the session's folders, such as the live preview.
    fn for_writers(&self) -> bool {
        true
    }

    /// Prepares the tools before the session's first turn (such as starting servers).
    fn start(&self) -> StartFuture<'_> {
        Box::pin(async { Vec::new() })
    }

    /// Whether the call to `name` is approved afresh every time: it asks even where the tool
    /// was allowed for the session, an allow rule covers it, the session was pre-approved or the
    /// permission mode is `full`, and offers no "always allow" rule. Deny rules and plan mode
    /// still refuse it. For a call that writes outside what a rule can describe (a download).
    fn always_asks(&self, _name: &str) -> bool {
        false
    }

    /// Whether the call to `name` only reads: it changes nothing (in files, services or the
    /// session), does not depend on a call before it in the same step, and may run at the same
    /// time as other reads when `harness.parallel_reads` is on. Off (`false`) unless overridden:
    /// a provider opts each such tool in by name. The call still passes its check, hooks and
    /// permission judge in call order; it runs ahead only when none of them would ask or
    /// change it, with no events from the tool and no sampling while it runs ahead.
    fn read_only(&self, _name: &str) -> bool {
        false
    }

    /// Instructions added to the system prompt while the tools are offered.
    fn instructions(&self) -> Option<&str> {
        None
    }

    /// The prompt templates the user may invoke as slash commands, as listed when the provider
    /// started. None unless overridden.
    fn prompts(&self) -> Vec<PromptInfo> {
        Vec::new()
    }

    /// Fills in the prompt `command` (one of [`prompts`](Self::prompts)) with `arguments`
    /// (declared name, value) and returns its messages as text for the user's turn, framed as
    /// untrusted. Never runs a tool.
    fn get_prompt<'a>(
        &'a self,
        _command: &'a str,
        _arguments: Vec<(String, String)>,
    ) -> PromptFuture<'a> {
        Box::pin(async { Err("this provider has no prompts".to_string()) })
    }

    /// The tool definitions, in the order the model sees them.
    fn specs(&self) -> Vec<ToolSpec>;

    /// Whether this provider runs the tool called `name`.
    fn handles(&self, name: &str) -> bool;

    /// The outside server (MCP) the tool called `name` comes from, by the name in the
    /// configuration, so a persistent agent's permission profile can allow some servers and not
    /// others. `None` for tools that come from no server.
    fn server_of(&self, _name: &str) -> Option<String> {
        None
    }

    /// Reads a call's arguments and says how to check it. An error goes back to the model
    /// before any hook runs.
    fn check(&self, name: &str, arguments: &str) -> Result<ToolCheck, String>;

    /// The calls a call to `name` makes inside it (a batch's actions), each judged by the
    /// permission rules as a call of its own before the call itself is asked or run: a deny rule
    /// (or anything else that would refuse one of them) refuses the whole call. Called only for
    /// a call whose [`check`](Self::check) passed; an error refuses the call, as nothing inside
    /// it could be judged. None unless overridden.
    fn contained_calls(&self, _name: &str, _arguments: &str) -> Result<Vec<ContainedCall>, String> {
        Ok(Vec::new())
    }

    /// Runs a call that passed its checks.
    fn call<'a>(
        &'a self,
        context: &'a ToolContext<'a>,
        name: &'a str,
        arguments: &'a str,
    ) -> ToolFuture<'a>;
}

/// Reads a call's JSON arguments; empty arguments are an empty object.
pub fn parse_arguments<T: DeserializeOwned>(arguments: &str) -> Result<T, String> {
    let arguments = if arguments.trim().is_empty() {
        "{}"
    } else {
        arguments
    };
    serde_json::from_str(arguments).map_err(|error| format!("invalid arguments: {error}"))
}

/// The first `limit` characters of `text`, with an ellipsis when it was longer. Any Imperium
/// key in `text` is masked first ([`mask_keys`]), so a cut never leaves part of a key's body in
/// the clear.
pub fn truncate_chars(text: &str, limit: usize) -> String {
    let text = mask_keys(text);
    if text.chars().count() <= limit {
        return text.into_owned();
    }
    let kept: String = text.chars().take(limit).collect();
    format!("{kept}…")
}

/// `text` with every Imperium Cloud key (`imk_live_…`, `imk_test_…`, whole or cut short)
/// masked: see `imperium_cloud_client::key::redact`.
pub fn mask_keys(text: &str) -> std::borrow::Cow<'_, str> {
    imperium_cloud_client::key::redact(text)
}

/// [`mask_keys`] for a window cut out of longer text, whose edges may cut a key in two: see
/// `imperium_cloud_client::key::redact_window`.
pub fn mask_keys_in_window(
    text: &str,
    cut_front: bool,
    cut_back: bool,
) -> std::borrow::Cow<'_, str> {
    imperium_cloud_client::key::redact_window(text, cut_front, cut_back)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A key cut by the truncation is masked before the cut, whatever the limit.
    #[test]
    fn truncation_masks_a_key_first() {
        let key = format!("imk_test_{}", "aB3dE5gH7jK9mN1pQ3sT5vW7yZ012345abcdef");
        let text = format!("{{\"command\":\"curl -H 'Bearer {key}'\"}}");
        for limit in 0..text.len() + 2 {
            let cut = truncate_chars(&text, limit);
            assert!(!cut.contains("aB3dE5gH7jK9mN1p"), "{limit}: {cut}");
            assert!(!cut.contains("pQ3sT5vW7yZ01234"), "{limit}: {cut}");
        }
    }

    #[test]
    fn empty_arguments_are_an_empty_object() {
        #[derive(Debug, serde::Deserialize)]
        struct Args {
            #[serde(default)]
            n: u32,
        }
        let args: Args = parse_arguments("  ").unwrap();
        assert_eq!(args.n, 0);
        assert!(
            parse_arguments::<Args>("{")
                .unwrap_err()
                .starts_with("invalid arguments")
        );
    }

    #[test]
    fn truncation_counts_characters() {
        assert_eq!(truncate_chars("héllo", 5), "héllo");
        assert_eq!(truncate_chars("héllo", 2), "hé…");
    }
}
