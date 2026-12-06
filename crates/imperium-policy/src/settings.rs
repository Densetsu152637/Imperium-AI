//! Which settings only the user changes (`user_only`), and which an agent may.
//!
//! A setting that widens what agents may do (a permission rule or mode, the isolation tier, a
//! hook, an MCP server, an extension, a web or browser setting, a runtime binary, ...) must never
//! be set by the agent it would widen. The daemon's `config.set` and the safety floor (an agent's
//! `imperium config set|unset`) both ask this module.
//!
//! The rule fails closed: a key is `user_only` unless it is **named** in [`AGENT_SETTABLE`], so a
//! setting added later (or a misspelt, re-cased or padded key, which the registry would not
//! accept either) is the user's until someone lists it. The listing is exact and case-sensitive,
//! because it grants; the class roots in [`USER_ONLY_ROOTS`] are matched case-insensitively,
//! because they only ever refuse. A normalised form of a key never feeds a grant.

/// The setting groups only the user changes. A root names the key itself and everything under
/// it (`web` is `web` and `web.search`; `models.local` is `models.local.enabled`).
///
/// `limits` and `hardware.ram_mb` are the user's too (they are in no [`AGENT_SETTABLE`] entry), but
/// the floor only asks about an agent's change to them (it refuses `limits.mode`), so they are
/// not roots here.
///
/// Mirrored in the desktop app's `userOnlySettings.ts` and `runtime_call.rs`.
pub const USER_ONLY_ROOTS: &[&str] = &[
    "permissions",
    "isolation",
    "hooks",
    "mcp",
    "extensions",
    "web",
    "browser",
    "runtime",
    "models.local",
    "github.session_gh",
    "github.autofix.push",
    "github.autofix.comment",
    "github.automerge.allowed",
    "github.token_source",
    "daemon",
    "phone",
    "api",
    "terminal",
    "ratio",
    "harness",
    "secrets",
    "trust",
    // A binary the voice service launches, and its arguments.
    "voice.local.binary",
    "voice.local.extra_args",
];

/// Every setting an agent may change, and no other. Checked by a test in `imperium-core`
/// against the daemon's settings table, so a key cannot be in neither list.
pub const AGENT_SETTABLE: &[&str] = &[
    "agents.max_steps",
    "agents.resume_days",
    "sessions.worktree_dir",
    "workspaces.root",
    "models.default",
    "models.folders",
    "models.download_dir",
    "models.effort",
    "models.suggest_downloads",
    "models.list_models",
    "routing.prefer",
    "routing.builtin_cpu_lane",
    "routing.max_queue_wait_s",
    "routing.long_context_tokens",
    "routing.escalation_attempts",
    "routing.knowledge_model",
    "knowledge.enabled",
    "knowledge.max_per_session",
    "knowledge.parallel_answers",
    "knowledge.answer_max_steps",
    "knowledge.max_questions_per_turn",
    "knowledge.answer_reserve",
    "knowledge.stale_threshold",
    "knowledge.default_timeout_s",
    "memory.enabled",
    "memory.write.global",
    "memory.write.environment",
    "memory.recall",
    "memory.max_index_tokens",
    "memory.max_recall_tokens",
    "memory.session_search",
    "memory.session_search_scope",
    "memory.embedding_model",
    "policy.personality",
    "workflow.enabled",
    "workflow.packs",
    "workflow.default_pack",
    "workflow.enforce",
    "github.autofix.enabled",
    "github.autofix.max_attempts_per_pr",
    "github.automerge.default_method",
    "github.autofix.poll_s",
    "github.autofix.responders",
    "github.autofix.model",
    "github.autofix.budget_usd_per_day",
    "media.image.backend",
    "media.image.endpoint",
    "media.image.model",
    "media.image.comfyui_url",
    "media.image.workflow",
    "voice.transcription",
    "voice.local.model",
    "voice.local.download",
    "voice.local.model_repo",
    "voice.local.model_file",
    "voice.local.gpu",
    "voice.local.threads",
    "voice.local.language",
    "voice.local.idle_stop_s",
    "voice.local.start_timeout_s",
    "voice.local.convert",
    "pets.enabled",
    "pets.pet",
    "pets.folders",
    "pets.sleep_after_minutes",
    "pets.fidget",
    "resume.mode",
    "resume.at_time",
    "resume.retry_every_minutes",
    "resume.max_wait_hours",
    "context.auto_compact_at",
    "sessions.auto_archive_after_days",
    "sessions.auto_archive_on_pr_close",
    "sessions.agent_state_keep",
    "sessions.checkpoints",
    "attachments.describe",
    "attachments.describe_with",
    "attachments.describe_max_tokens",
    "attachments.describe_timeout_s",
    "attachments.describe_max_images",
    "attachments.describe_max_chars",
    "sessions.attachment_max_mib",
];

/// Whether `key` is named by [`USER_ONLY_ROOTS`] (a root itself, or inside one), whatever its
/// case. Only ever used to refuse or ask.
pub fn user_only_class(key: &str) -> bool {
    let key = key.to_ascii_lowercase();
    USER_ONLY_ROOTS.iter().any(|root| {
        key == *root
            || key
                .strip_prefix(root)
                .is_some_and(|rest| rest.starts_with('.'))
    })
}

/// Whether an agent may change `key`: named exactly in [`AGENT_SETTABLE`] and in no user-only
/// root. Case and spelling are not normalised.
pub fn agent_settable(key: &str) -> bool {
    AGENT_SETTABLE.contains(&key) && !user_only_class(key)
}

/// Whether only the user changes `key`: everything an agent may not (see [`agent_settable`]), so
/// a key nobody has classified is the user's.
pub fn user_only(key: &str) -> bool {
    !agent_settable(key)
}

/// Whether the glob `key` (`perm*`, `permissions.m?de`, `*`) could name a user-only setting: its
/// literal text before the first wildcard is a start of a root, or lies inside one. A false
/// alarm only refuses a glob key, which names no real setting an agent should write.
pub fn glob_may_be_user_only(key: &str) -> bool {
    let key = key.to_ascii_lowercase();
    let Some(wild) = key.find(['*', '?', '[']) else {
        return user_only_class(&key);
    };
    let prefix = &key[..wild];
    USER_ONLY_ROOTS.iter().any(|root| {
        root.starts_with(prefix)
            || prefix
                .strip_prefix(root)
                .is_some_and(|rest| rest.starts_with('.') || rest.is_empty())
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_class_covers_what_widens_agents() {
        for key in [
            "permissions.mode",
            "permissions.default_mode",
            "permissions.auto.model",
            "isolation.tier",
            "hooks",
            "mcp.servers.x",
            "mcp.trusted_projects",
            "extensions.plugin_dirs",
            "web.search",
            "browser.cookies",
            "runtime.llamacpp.context",
            "models.local.enabled",
            "github.session_gh",
            "daemon.port",
            "phone.bind",
            "api.openai_compatible.enabled",
            "Permissions.Mode",
            "ISOLATION.TIER",
        ] {
            assert!(user_only_class(key), "{key}");
            assert!(user_only(key), "{key}");
            assert!(!agent_settable(key), "{key}");
        }
    }

    #[test]
    fn an_unlisted_key_is_the_users() {
        for key in [
            "something.new",
            "agents.max_steps ",
            " agents.max_steps",
            "Agents.max_steps",
            "AGENTS.MAX_STEPS",
            "agents.max_steps\u{0}",
            "agents.max_steps.x",
            "agents",
            "",
            ".",
            "models",
        ] {
            assert!(user_only(key), "{key:?}");
            assert!(!agent_settable(key), "{key:?}");
        }
    }

    #[test]
    fn named_keys_are_the_agents() {
        for key in [
            "agents.max_steps",
            "models.default",
            "models.effort",
            "pets.fidget",
            "github.automerge.default_method",
            "policy.personality",
            "workspaces.root",
        ] {
            assert!(agent_settable(key), "{key}");
            assert!(!user_only(key), "{key}");
        }
    }

    #[test]
    fn the_two_lists_never_overlap_and_hold_no_duplicate() {
        for key in AGENT_SETTABLE {
            assert!(!user_only_class(key), "{key}");
            assert_eq!(
                AGENT_SETTABLE.iter().filter(|other| *other == key).count(),
                1,
                "{key}"
            );
            assert_eq!(*key, key.trim(), "{key}");
        }
    }

    #[test]
    fn a_glob_that_could_name_a_user_only_key_is_told() {
        for key in [
            "*",
            "perm*",
            "permissions.m*",
            "permissions.m?de",
            "[p]ermissions.mode",
            "iso*",
            "models.l*",
            "models.*",
            "mcp.*",
            "Web.*",
            "runtime.llamacpp.*",
        ] {
            assert!(glob_may_be_user_only(key), "{key}");
        }
        for key in ["agents.*", "pets.f*", "agents.max_steps", "sessions.auto_*"] {
            assert!(!glob_may_be_user_only(key), "{key}");
        }
    }
}
