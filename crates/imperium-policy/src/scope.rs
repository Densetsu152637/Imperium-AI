//! The decision on a call scope: what a Ratio frame (a harness, a `with` block) allows of a tool
//! call, checked before every other check of the engine's dispatch.
//!
//! A frame only narrows. Its scope says which permission mode, deny and ask rules and folders
//! hold inside it; the session's own mode, rules, floor, profile and approvals still decide the
//! call afterwards, exactly as for the native loop's calls. So nothing here can let a call run
//! that the session would refuse: an allow rule of the frame counts for nothing, a frame in
//! `full` mode adds nothing, and the most a frame can say is that the call is refused, or that
//! the user must be asked even where the session would run it.
//!
//! A frame narrower than the session in any way (a stricter mode, a deny or ask rule, or
//! folders) fails closed on a call whose reach it cannot read: only a file tool's path and a
//! command line are checked against a frame, so any other tool (a script, a subagent, an MCP or
//! browser tool, whose own calls the frame would never see) is refused inside such a frame.

use imperium_api::{PermissionMode, PermissionRule, RuleAction};

use crate::permissions::{CallKind, Decision, Refusal, Target, decide_call, evaluate};

/// What a frame allows of a call.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct CallScope {
    /// The frame's permission mode.
    pub mode: PermissionMode,
    /// The frame's ask and deny rules (its allow rules widen nothing, so they are left out).
    pub rules: Vec<PermissionRule>,
    /// The folders a file tool's path must lie in, absolute with `/` separators; `None` for no
    /// confinement beyond the session's grants.
    pub folders: Option<Vec<String>>,
}

impl CallScope {
    /// Whether `absolute` (a path without `..`, `/` separators) lies in the frame's folders:
    /// always, in a frame that sets none.
    #[must_use]
    pub fn holds(&self, absolute: &str) -> bool {
        self.folders
            .as_ref()
            .is_none_or(|folders| folders.iter().any(|folder| within(absolute, folder)))
    }
}

/// What the frame says of a call.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScopeVerdict {
    /// Within the frame: the session decides.
    Within,
    /// The user must be asked first. `by_rule`: a frame's ask rule matched (asked every time,
    /// in every mode), rather than the frame's mode.
    Ask { by_rule: bool },
    /// Refused without asking.
    Refused(ScopeRefusal),
}

/// Why a frame refuses a call.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScopeRefusal {
    /// A frame's deny rule matched.
    Rule,
    /// The frame's mode refuses it (plan mode refuses what is not a read).
    Mode,
    /// The call reaches outside the frame's folders: a file tool's path outside them, or a
    /// command (which no folder confines).
    Paths,
    /// The frame is narrower than the session and the call's reach cannot be checked against
    /// it: a tool that is neither a file tool nor a command (a script, a subagent, an MCP or
    /// browser tool), whose own calls would not pass through the frame.
    Unchecked,
}

/// A rule as a frame writes it: `tool` or `tool(pattern)`, with `action`. `None` for text that
/// names no tool.
#[must_use]
pub fn rule_of(text: &str, action: RuleAction) -> Option<PermissionRule> {
    let text = text.trim();
    let (tool, pattern) = match text.split_once('(') {
        Some((tool, rest)) => (tool.trim(), rest.strip_suffix(')')?.trim()),
        None => (text, ""),
    };
    if tool.is_empty() || tool.contains(char::is_whitespace) {
        return None;
    }
    Some(PermissionRule {
        tool: tool.to_owned(),
        pattern: pattern.to_owned(),
        action,
    })
}

/// Whether `absolute` is `folder` or lies inside it (both absolute, `/` separators). Windows
/// paths compare without regard to case.
fn within(absolute: &str, folder: &str) -> bool {
    let fold = |s: &str| {
        let s = s.trim_end_matches('/');
        if s.as_bytes().get(1) == Some(&b':') {
            s.to_lowercase()
        } else {
            s.to_owned()
        }
    };
    let (path, folder) = (fold(absolute), fold(folder));
    if folder.is_empty() {
        // The root folder: every absolute path.
        return absolute.starts_with('/');
    }
    path == folder
        || path
            .strip_prefix(&folder)
            .is_some_and(|rest| rest.starts_with('/'))
}

/// Whether the frame narrows the session at all. `scope.mode` is the frame's mode as the
/// caller normalized it: [`PermissionMode::Full`] when it adds nothing to the session's own.
/// Any other mode counts as narrower, so the doubt falls on the side of refusing.
fn narrows(scope: &CallScope) -> bool {
    scope.mode != PermissionMode::Full || !scope.rules.is_empty() || scope.folders.is_some()
}

/// The frame's verdict on a call to `tool` of `kind` on `target`. Checked before every other
/// check; a verdict of [`ScopeVerdict::Within`] leaves the call to the session's own decision.
///
/// The caller passes `scope.mode` as [`PermissionMode::Full`] when the frame's mode allows all
/// that the session's mode allows at the time of the call (it adds nothing), but never for a tool
/// that runs other tools, whose calls come later. In a frame that narrows the session, a call on
/// [`Target::Other`] is refused ([`ScopeRefusal::Unchecked`]) unless a frame's deny rule
/// refuses it first, or the caller calls it read-only (`CallKind::Other { asks: false }`,
/// for a tool that reads or plans and runs no other tool).
#[must_use]
pub fn decide_scope(
    scope: &CallScope,
    tool: &str,
    kind: CallKind,
    target: &Target,
) -> ScopeVerdict {
    if scope.folders.is_some() {
        match target {
            Target::Path { absolute, .. } => {
                if !scope.holds(absolute) {
                    return ScopeVerdict::Refused(ScopeRefusal::Paths);
                }
            }
            // A command line reaches whatever it names: no folder confines it.
            Target::Command(_) => return ScopeVerdict::Refused(ScopeRefusal::Paths),
            Target::Other => {}
        }
    }
    // Only the frame's deny and ask rules count: an allow rule never widens the session.
    let rule = evaluate(&[], &scope.rules, tool, target).filter(|a| *a != RuleAction::Allow);
    // A tool the caller calls read-only (`CallKind::Other { asks: false }`: it reads or plans
    // and runs no other tool) reaches nothing a frame confines, so it is left to the mode.
    if rule != Some(RuleAction::Deny)
        && *target == Target::Other
        && kind != (CallKind::Other { asks: false })
        && narrows(scope)
    {
        return ScopeVerdict::Refused(ScopeRefusal::Unchecked);
    }
    match decide_call(scope.mode, kind, rule, false) {
        Decision::Run => ScopeVerdict::Within,
        Decision::Ask { .. } => ScopeVerdict::Ask {
            by_rule: rule == Some(RuleAction::Ask),
        },
        Decision::Refuse(Refusal::Rule) => ScopeVerdict::Refused(ScopeRefusal::Rule),
        Decision::Refuse(_) => ScopeVerdict::Refused(ScopeRefusal::Mode),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn path(p: &str) -> Target {
        Target::Path {
            absolute: p.to_owned(),
            relative: None,
        }
    }

    fn scope(mode: PermissionMode) -> CallScope {
        CallScope {
            mode,
            ..CallScope::default()
        }
    }

    #[test]
    fn a_rule_is_read_as_a_frame_writes_it() {
        let rule = rule_of("run_command(rm *)", RuleAction::Deny).expect("a rule");
        assert_eq!(rule.tool, "run_command");
        assert_eq!(rule.pattern, "rm *");
        let bare = rule_of(" write_file ", RuleAction::Ask).expect("a rule");
        assert_eq!(
            (bare.tool.as_str(), bare.pattern.as_str()),
            ("write_file", "")
        );
        assert!(rule_of("", RuleAction::Deny).is_none());
        assert!(rule_of("run_command(rm *", RuleAction::Deny).is_none());
        assert!(rule_of("two words", RuleAction::Deny).is_none());
    }

    #[test]
    fn a_frame_in_plan_mode_refuses_what_is_not_a_read() {
        let plan = scope(PermissionMode::Plan);
        let p = path("/work/a.txt");
        assert_eq!(
            decide_scope(&plan, "read_file", CallKind::Read, &p),
            ScopeVerdict::Within
        );
        assert_eq!(
            decide_scope(&plan, "write_file", CallKind::Edit, &p),
            ScopeVerdict::Refused(ScopeRefusal::Mode)
        );
        assert_eq!(
            decide_scope(
                &plan,
                "run_command",
                CallKind::Execute,
                &Target::Command("ls".into())
            ),
            ScopeVerdict::Refused(ScopeRefusal::Mode)
        );
    }

    #[test]
    fn a_frames_deny_rule_refuses_and_its_ask_rule_asks_and_its_allow_rule_widens_nothing() {
        let mut s = scope(PermissionMode::Full);
        s.rules = vec![
            rule_of("run_command(rm *)", RuleAction::Deny).unwrap(),
            rule_of("write_file", RuleAction::Ask).unwrap(),
        ];
        assert_eq!(
            decide_scope(
                &s,
                "run_command",
                CallKind::Execute,
                &Target::Command("rm -rf x".into())
            ),
            ScopeVerdict::Refused(ScopeRefusal::Rule)
        );
        assert_eq!(
            decide_scope(&s, "write_file", CallKind::Edit, &path("/w/a")),
            ScopeVerdict::Ask { by_rule: true }
        );
        // An allow rule in a default-mode frame: the edit still asks.
        let mut d = scope(PermissionMode::Default);
        d.rules = vec![rule_of("write_file", RuleAction::Allow).unwrap()];
        assert_eq!(
            decide_scope(&d, "write_file", CallKind::Edit, &path("/w/a")),
            ScopeVerdict::Ask { by_rule: false }
        );
    }

    #[test]
    fn a_frames_folders_confine_file_tools_and_refuse_commands() {
        let mut s = scope(PermissionMode::Full);
        s.folders = Some(vec!["/work".into(), "C:/Repo".into()]);
        assert_eq!(
            decide_scope(&s, "read_file", CallKind::Read, &path("/work/a/b.txt")),
            ScopeVerdict::Within
        );
        assert_eq!(
            decide_scope(&s, "read_file", CallKind::Read, &path("/work")),
            ScopeVerdict::Within
        );
        assert_eq!(
            decide_scope(&s, "read_file", CallKind::Read, &path("/workshop/a")),
            ScopeVerdict::Refused(ScopeRefusal::Paths)
        );
        assert_eq!(
            decide_scope(&s, "read_file", CallKind::Read, &path("c:/repo/x")),
            ScopeVerdict::Within
        );
        assert_eq!(
            decide_scope(
                &s,
                "run_command",
                CallKind::Execute,
                &Target::Command("ls".into())
            ),
            ScopeVerdict::Refused(ScopeRefusal::Paths)
        );
        // Folders cannot confine a tool whose reach is not a path: it is refused, unless the
        // caller calls it read-only (it reads or plans and runs no other tool).
        assert_eq!(
            decide_scope(
                &s,
                "web_search",
                CallKind::Other { asks: true },
                &Target::Other
            ),
            ScopeVerdict::Refused(ScopeRefusal::Unchecked)
        );
        assert_eq!(
            decide_scope(
                &s,
                "update_plan",
                CallKind::Other { asks: false },
                &Target::Other
            ),
            ScopeVerdict::Within
        );
    }

    #[test]
    fn a_frame_holds_the_paths_in_its_folders_and_every_path_without_any() {
        let mut s = scope(PermissionMode::Full);
        assert!(s.holds("/anywhere/a.txt"));
        s.folders = Some(vec!["/work".into(), "C:/Repo".into()]);
        assert!(s.holds("/work/a.txt"));
        assert!(s.holds("c:/repo/src/a.rs"));
        assert!(!s.holds("/workshop/a.txt"));
        assert!(!s.holds("a.txt"));
        s.folders = Some(Vec::new());
        assert!(!s.holds("/work/a.txt"), "no folder holds nothing");
    }

    #[test]
    fn a_narrowed_frame_refuses_a_tool_whose_reach_it_cannot_check() {
        let other = |s: &CallScope, tool: &str| {
            decide_scope(s, tool, CallKind::Other { asks: true }, &Target::Other)
        };
        // A frame that adds nothing to the session: the session decides.
        assert_eq!(
            other(&scope(PermissionMode::Full), "run_script"),
            ScopeVerdict::Within
        );
        // A narrower mode, an ask rule (on any tool), folders: refused.
        for mode in [
            PermissionMode::Plan,
            PermissionMode::Ask,
            PermissionMode::Default,
            PermissionMode::Auto,
            PermissionMode::AcceptEdits,
        ] {
            assert_eq!(
                other(&scope(mode), "spawn_agent"),
                ScopeVerdict::Refused(ScopeRefusal::Unchecked),
                "{mode:?}"
            );
        }
        let mut ruled = scope(PermissionMode::Full);
        ruled.rules = vec![rule_of("write_file", RuleAction::Ask).unwrap()];
        assert_eq!(
            other(&ruled, "mcp__srv__send"),
            ScopeVerdict::Refused(ScopeRefusal::Unchecked)
        );
        // A frame's deny rule naming the tool still refuses it as the rule.
        ruled.rules = vec![rule_of("mcp__srv__send", RuleAction::Deny).unwrap()];
        assert_eq!(
            other(&ruled, "mcp__srv__send"),
            ScopeVerdict::Refused(ScopeRefusal::Rule)
        );
        let mut folders = scope(PermissionMode::Full);
        folders.folders = Some(vec!["/work".into()]);
        assert_eq!(
            other(&folders, "browser_navigate"),
            ScopeVerdict::Refused(ScopeRefusal::Unchecked)
        );
        // An allow rule narrows nothing, so it is not counted (the caller leaves it out).
        assert_eq!(
            decide_scope(
                &scope(PermissionMode::Full),
                "read_file",
                CallKind::Read,
                &path("/w/a")
            ),
            ScopeVerdict::Within
        );
    }
}
