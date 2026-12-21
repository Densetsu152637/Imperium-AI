use std::path::{Component, Path};

use super::PermissionEnvelope;

/// The longest an envelope may still have to run, counted from when it is checked.
const MAX_LIFETIME_MS: u64 = 24 * 60 * 60 * 1000;
const MAX_ENTRIES: usize = 64;
const MAX_LINE_BYTES: usize = 4096;
const GIT_ACTIONS: &[&str] = &["add", "commit", "diff", "log", "show", "status"];

impl PermissionEnvelope {
    /// Checks the envelope's scope and expiry against the supplied Unix time in milliseconds.
    ///
    /// # Errors
    ///
    /// Returns the reason an envelope is expired, lasts more than 24 hours or is malformed.
    pub fn validate(&self, now_ms: u64) -> Result<(), String> {
        if self.expires_at_ms <= now_ms {
            return Err("the permission envelope has expired".into());
        }
        if self.expires_at_ms - now_ms > MAX_LIFETIME_MS {
            return Err(
                "a permission envelope can expire at most 24 hours from now (expires_at_ms is in Unix milliseconds)"
                    .into(),
            );
        }
        if self.paths.len() + self.commands.len() + self.git_actions.len() > MAX_ENTRIES {
            return Err(
                "a permission envelope can name at most 64 paths, commands and git actions".into(),
            );
        }
        if self.paths.is_empty() && self.commands.is_empty() {
            return Err("a permission envelope needs at least one path or command".into());
        }
        if self.paths.iter().any(|path| !valid_path(path)) {
            return Err(
                "envelope paths must be relative to the working folder and contain no glob or parent segments"
                    .into(),
            );
        }
        if self.commands.iter().any(|line| {
            line.trim().is_empty()
                || line.len() > MAX_LINE_BYTES
                || line.chars().any(char::is_control)
        }) {
            return Err(
                "envelope commands must be non-empty single lines of at most 4096 bytes".into(),
            );
        }
        if self
            .git_actions
            .iter()
            .any(|git| !GIT_ACTIONS.contains(&git.as_str()))
        {
            return Err(format!(
                "git actions in an envelope must be one of {}",
                GIT_ACTIONS.join(", ")
            ));
        }
        Ok(())
    }
}

fn valid_path(path: &str) -> bool {
    !path.is_empty()
        && !path
            .chars()
            .any(|c| c.is_control() || "\\:*?\"<>|".contains(c))
        && path
            .trim_end_matches('/')
            .split('/')
            .all(|part| !part.is_empty() && part != "." && part != "..")
        && Path::new(path)
            .components()
            .all(|part| matches!(part, Component::Normal(_)))
}

#[cfg(test)]
mod tests {
    use super::{MAX_LIFETIME_MS, PermissionEnvelope};

    const NOW_MS: u64 = 1_000;

    fn valid_envelope() -> PermissionEnvelope {
        PermissionEnvelope {
            paths: vec!["docs/".into()],
            commands: vec!["git status".into()],
            git_actions: vec!["status".into()],
            expires_at_ms: NOW_MS + 1,
        }
    }

    #[test]
    fn requires_an_expiry_strictly_after_now() {
        let envelope = valid_envelope();

        assert!(envelope.validate(NOW_MS).is_ok());
        assert!(envelope.validate(NOW_MS + 1).is_err());
        assert!(envelope.validate(NOW_MS + 2).is_err());
    }

    #[test]
    fn caps_the_lifetime_from_now() {
        let mut envelope = valid_envelope();

        envelope.expires_at_ms = NOW_MS + MAX_LIFETIME_MS;
        assert!(envelope.validate(NOW_MS).is_ok());
        envelope.expires_at_ms += 1;
        assert!(envelope.validate(NOW_MS).is_err());
        envelope.expires_at_ms = u64::MAX;
        assert!(envelope.validate(NOW_MS).is_err());
    }

    #[test]
    fn caps_the_combined_entries() {
        let mut envelope = valid_envelope();
        envelope.paths = (0..62).map(|index| format!("docs/{index}.md")).collect();

        assert!(envelope.validate(NOW_MS).is_ok());
        envelope.paths.push("docs/extra.md".into());
        assert!(envelope.validate(NOW_MS).is_err());
    }

    #[test]
    fn requires_a_path_or_a_command() {
        let mut envelope = valid_envelope();

        envelope.paths.clear();
        assert!(envelope.validate(NOW_MS).is_ok());
        envelope.commands.clear();
        assert!(envelope.validate(NOW_MS).is_err());
        envelope.paths.push("README.md".into());
        assert!(envelope.validate(NOW_MS).is_ok());
    }

    #[test]
    fn paths_must_name_relative_non_glob_entries() {
        let mut envelope = valid_envelope();
        for path in [
            "",
            "/docs",
            "C:/docs",
            "docs\\report.md",
            "docs/../report.md",
            "./docs",
            "docs//report.md",
            "docs/*.md",
            "docs/report?.md",
            "docs/\t",
        ] {
            envelope.paths = vec![path.into()];
            assert!(envelope.validate(NOW_MS).is_err(), "{path:?}");
        }

        envelope.paths = vec!["docs/report.md".into(), "notes/".into()];
        assert!(envelope.validate(NOW_MS).is_ok());
    }

    #[test]
    fn commands_must_be_nonempty_single_lines_within_the_byte_limit() {
        let mut envelope = valid_envelope();

        for command in ["", "   ", "git\nstatus", "git\tstatus"] {
            envelope.commands = vec![command.into()];
            assert!(envelope.validate(NOW_MS).is_err(), "{command:?}");
        }

        let at_limit = "é".repeat(2_048);
        envelope.commands = vec![at_limit.clone()];
        assert!(envelope.validate(NOW_MS).is_ok());
        envelope.commands = vec![format!("{at_limit}a")];
        assert!(envelope.validate(NOW_MS).is_err());
    }

    #[test]
    fn git_actions_are_limited_to_the_approved_verbs() {
        let mut envelope = valid_envelope();

        envelope.git_actions = ["add", "commit", "diff", "log", "show", "status"]
            .into_iter()
            .map(str::to_owned)
            .collect();
        assert!(envelope.validate(NOW_MS).is_ok());
        for action in ["push", "Status"] {
            envelope.git_actions = vec![action.into()];
            assert!(envelope.validate(NOW_MS).is_err(), "{action:?}");
        }
    }
}
