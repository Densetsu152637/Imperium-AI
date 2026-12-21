// The settings an agent may change, and no other: every key that is not listed here is the
// user's own (a new setting fails closed). The daemon answers `config.set` of the user's settings
// only to the user's own process (`USER_ONLY_SETTING`, -32013, to anyone else), so the settings
// list sends them through the app's own connection (the `runtime_user_call` command, which makes
// `config.set` for these keys and no other), never the webview's.
//
// Mirrors imperium-policy `settings.rs` `AGENT_SETTABLE` and `AGENT_SETTABLE` in
// src-tauri/src/runtime_call.rs; a test there keeps the three lists the same.

/** The settings an agent may change (imperium-policy `settings.rs` `AGENT_SETTABLE`). */
export const AGENT_SETTABLE: readonly string[] = [
  "agents.resume_days",
  "models.effort",
  "models.suggest_downloads",
  "models.list_models",
  "routing.builtin_cpu_lane",
  "routing.max_queue_wait_s",
  "routing.deadline_tokens",
  "routing.long_context_tokens",
  "routing.escalation_attempts",
  "knowledge.enabled",
  "knowledge.stale_threshold",
  "memory.enabled",
  "memory.recall",
  "memory.max_index_tokens",
  "memory.max_recall_tokens",
  "memory.session_search",
  "policy.personality",
  "github.automerge.default_method",
  "media.image.backend",
  "media.image.model",
  "voice.transcription",
  "voice.local.model",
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
  "context.auto_compact_at",
  "sessions.auto_archive_after_days",
  "sessions.auto_archive_on_pr_close",
  "sessions.agent_state_keep",
  "attachments.describe",
  "attachments.describe_max_tokens",
  "attachments.describe_timeout_s",
  "attachments.describe_max_images",
  "attachments.describe_max_chars",
  "sessions.attachment_max_mib",
];

/**
 * Whether only the user changes `key`: any key not named in `AGENT_SETTABLE`, matched exactly
 * (case and spelling are not normalised), as the daemon decides.
 */
export const userOnlySetting = (key: string): boolean => !AGENT_SETTABLE.includes(key);
