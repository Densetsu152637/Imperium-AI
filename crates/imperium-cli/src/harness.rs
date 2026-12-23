//! `imperium harness list | check | test | replay`: the Ratio harnesses the daemon can run,
//! read-only, and a session's recorded turn run again.
//! Selecting one is `imperium run --harness`, `session.create`'s `harness` or
//! `session.control` `set_harness`; no command installs, edits or deletes a package.

use anyhow::bail;
use imperium_protocol::methods::{
    HARNESS_REPLAY_PROTOCOL, HarnessesCheck, HarnessesCheckParams, HarnessesCheckResult,
    HarnessesList, HarnessesListParams, HarnessesReplay, HarnessesReplayParams,
    HarnessesReplayResult, replays_harness_turns,
};

use crate::rpc::{block_on, connect};

/// A `.ratio` path as the daemon needs it (absolute); any other name as given.
fn spec(name: &str) -> anyhow::Result<String> {
    if name.trim().ends_with(".ratio") {
        let path = std::path::absolute(name.trim())?;
        return Ok(path.to_string_lossy().into_owned());
    }
    Ok(name.trim().to_owned())
}

/// `text` without control characters: package and profile text is the user's or a
/// plugin's, and nothing in it may drive the terminal.
fn clean(text: &str) -> String {
    text.chars().filter(|c| !c.is_control()).collect()
}

pub fn list(json: bool) -> anyhow::Result<()> {
    block_on(async {
        let (mut client, _) = connect().await?;
        let listing = client.call::<HarnessesList>(HarnessesListParams {}).await?;
        if json {
            println!("{}", serde_json::to_string_pretty(&listing)?);
            return Ok(());
        }
        println!(
            "Ratio harnesses: {} (harness.select = {})",
            if listing.enabled {
                "enabled"
            } else {
                "off (set [ratio] enabled = true in your config.toml)"
            },
            clean(&listing.select)
        );
        println!("\nPackages:");
        for package in &listing.packages {
            let state = match (&package.diagnostics, package.active) {
                (Some(_), _) if package.hash.is_none() => "does not compile",
                (Some(_), _) => "cannot run a session",
                (None, false) => "replaced by your folder",
                (None, true) if package.has_turn => "can run a session",
                (None, true) => "no @turn entry",
            };
            println!(
                "  {:<24} {:<8} {:<15} {}{}  {}",
                clean(&package.name),
                clean(package.version.as_deref().unwrap_or("-")),
                clean(&package.source),
                package
                    .hash
                    .as_deref()
                    .map_or_else(|| "-".to_owned(), |h| h.chars().take(12).collect()),
                if package.offered { " offered" } else { "" },
                state
            );
        }
        println!("\nProfiles:");
        for profile in &listing.profiles {
            println!(
                "  {:<24} {:<24} {}",
                clean(&profile.name),
                clean(&profile.harness),
                clean(&profile.origin)
            );
        }
        Ok(())
    })
}

fn checked(name: &str, test: bool) -> anyhow::Result<HarnessesCheckResult> {
    let harness = spec(name)?;
    block_on(async {
        let (mut client, _) = connect().await?;
        Ok(client
            .call::<HarnessesCheck>(HarnessesCheckParams {
                harness,
                test,
                session_id: None,
            })
            .await?)
    })
}

/// `imperium harness check <name|path>`: prints the result as JSON; fails when it does not
/// compile or cannot be selected.
pub fn check(name: &str) -> anyhow::Result<()> {
    let result = checked(name, false)?;
    println!("{}", serde_json::to_string_pretty(&result)?);
    if !result.ok {
        bail!("{} cannot be selected", clean(name));
    }
    Ok(())
}

/// `imperium harness test <name|path>`: runs the package's `test` blocks against Ratio's
/// testing host; fails when one fails or they cannot run.
pub fn test(name: &str) -> anyhow::Result<()> {
    let result = checked(name, true)?;
    if !result.ok
        && let Some(why) = &result.diagnostics
    {
        eprintln!("note: {} cannot be selected: {}", clean(name), clean(why));
    }
    if let Some(error) = &result.tests_error {
        bail!("the tests did not run: {}", clean(error));
    }
    let Some(report) = &result.tests else {
        bail!("the daemon ran no tests");
    };
    for test in &report.tests {
        println!(
            "{:<8} {}{}",
            test.outcome,
            clean(&test.name),
            test.message
                .as_deref()
                .map(|m| format!(": {}", clean(m)))
                .unwrap_or_default()
        );
    }
    println!("{} passed, {} failed", report.passed, report.failed);
    if report.failed > 0 {
        bail!("{} test(s) failed", report.failed);
    }
    Ok(())
}

/// Runs turn `turn` of `session` again from its tape: an error when it does not go as recorded.
pub fn replay(session: String, turn: u32, json: bool) -> anyhow::Result<()> {
    let result = block_on(async {
        let (mut client, _) = connect().await?;
        let protocol = client.daemon().protocol;
        if !replays_harness_turns(protocol) {
            bail!(
                "the daemon speaks protocol {protocol}, but `imperium harness replay` needs \
                 {HARNESS_REPLAY_PROTOCOL} or later: restart or upgrade the daemon"
            );
        }
        let params = HarnessesReplayParams {
            session_id: session,
            turn,
        };
        Ok(client.call::<HarnessesReplay>(params).await?)
    })?;
    if json {
        println!("{}", serde_json::to_string_pretty(&result)?);
    } else {
        for line in replayed(&result) {
            println!("{line}");
        }
    }
    if !result.ok {
        bail!("turn {turn} did not replay as it was recorded");
    }
    Ok(())
}

/// What a replayed turn came to, for a terminal.
fn replayed(result: &HarnessesReplayResult) -> Vec<String> {
    let mut lines = vec![format!(
        "Turn {} on {}: {} of {} effects answered from the tape",
        result.turn,
        clean(&result.harness.name),
        result.replayed,
        result.entries
    )];
    if result.redacted > 0 {
        lines.push(format!(
            "{} secret value(s) are on the tape by their digest only",
            result.redacted
        ));
    }
    for key in &result.diverged {
        lines.push(format!("Stopped at {}", clean(key)));
    }
    if let Some(error) = &result.error {
        lines.push(format!("Raised {}", clean(error)));
    }
    if let Some(reply) = &result.reply {
        let status = clean(result.status.as_deref().unwrap_or_default());
        lines.push(format!("Replied ({status}):"));
        lines.extend(reply.lines().map(clean));
    }
    lines
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_replayed_turn_is_told_without_control_characters() {
        let result = HarnessesReplayResult {
            harness: imperium_protocol::methods::HarnessInfo {
                name: "user:probe".into(),
                ..Default::default()
            },
            turn: 2,
            ok: true,
            reply: Some("one\u{1b}[31m\ntwo".into()),
            status: Some("done".into()),
            entries: 5,
            replayed: 5,
            ..HarnessesReplayResult::default()
        };
        assert_eq!(
            replayed(&result),
            [
                "Turn 2 on user:probe: 5 of 5 effects answered from the tape",
                "Replied (done):",
                "one[31m",
                "two",
            ]
        );
    }
}
