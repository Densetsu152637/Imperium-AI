//! What a run says about its Ratio harnesses beside their names (RatioHost stage 5): the
//! `ratio.*` loop flags, `ratio.trust` where nobody can be asked, and the harness the run chose
//! for its subagents.

use std::collections::BTreeMap;
use std::path::Path;

use imperium_config::{RatioLimits, RatioTrust};
use imperium_engine::ratio::Program;
use imperium_protocol::methods::EvalTrustSite;

use crate::harnesses::{Resolved, Sources, TrustSites, trust_sites};

/// The limits an evaluation applies now (`docs/10-configuration.md`, `ratio.limits`).
const LIMITS: [&str; 3] = ["steps", "heap_mb", "call_depth"];

/// The run's `ratio.*` loop flags.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct RatioFlags {
    limits: BTreeMap<String, u64>,
    trust: Option<RatioTrust>,
}

impl RatioFlags {
    pub(crate) fn is_empty(&self) -> bool {
        *self == RatioFlags::default()
    }

    /// Reads `ratio.<name>=<value>`.
    pub(crate) fn set(&mut self, name: &str, value: &str) -> Result<(), String> {
        let bad = |what: &str| format!("flag ratio.{name}={value}: expected {what}");
        if name == "trust" {
            let trust = RatioTrust::parse(value).ok_or_else(|| bad("allow, ask or deny"))?;
            self.trust = Some(trust);
            return Ok(());
        }
        if !LIMITS.contains(&name) {
            return Err(format!(
                "unknown flag \"ratio.{name}\"; the Ratio flags are ratio.trust, ratio.{}",
                LIMITS.join(", ratio.")
            ));
        }
        let limit = value
            .parse::<u64>()
            .ok()
            .filter(|limit| *limit > 0)
            .ok_or_else(|| bad("a whole number above 0"))?;
        self.limits.insert(name.to_owned(), limit);
        Ok(())
    }

    /// `limits` with the run's lower ones.
    ///
    /// # Errors
    ///
    /// A flag above the limit the configuration sets: a run only lowers them.
    pub(crate) fn lowered(&self, limits: &RatioLimits) -> Result<RatioLimits, String> {
        let mut lowered = limits.clone();
        for (key, limit) in lowered.entries_mut() {
            let Some(asked) = self.limits.get(key) else {
                continue;
            };
            if *asked > *limit {
                return Err(format!(
                    "--flag ratio.{key}={asked} was refused: a run can only lower a limit, and \
                     `ratio.limits` sets {key} = {limit}"
                ));
            }
            *limit = *asked;
        }
        Ok(lowered)
    }

    /// `ratio.trust` for a package of `source`, given what the configuration sets (`set`): a run
    /// makes it stricter for any package, and turns `ask` into `allow` for the user's own.
    ///
    /// # Errors
    ///
    /// A flag that would loosen it any further.
    fn trust(&self, set: RatioTrust, source: &str) -> Result<RatioTrust, String> {
        let Some(asked) = self.trust else {
            return Ok(set);
        };
        let users_own = source == "user" || reviewed(source);
        if asked >= set || (set == RatioTrust::Ask && users_own) {
            return Ok(asked);
        }
        Err(format!(
            "--flag ratio.trust={} was refused: `ratio.trust` is \"{}\", which a run relaxes only \
             from \"ask\" and only for a package of your own (this one's source is {source})",
            asked.as_str(),
            set.as_str()
        ))
    }
}

/// Whether packages of `source` come with Imperium, reviewed with it: Ratio's built-in ones and
/// the ones this build ships. `ratio.trust = "ask"` asks nothing about them.
fn reviewed(source: &str) -> bool {
    matches!(source, "std" | "user (shipped)")
}

/// `ratio.trust` in a run, where nobody can approve a package's trust sites.
#[derive(Debug, Clone)]
pub(crate) struct RunTrust {
    pub flags: RatioFlags,
    /// `ratio.trust` as the configuration sets it for the run's folder.
    pub set: RatioTrust,
}

impl RunTrust {
    /// Whether the run may use `resolved`, and the trust sites it reaches.
    ///
    /// # Errors
    ///
    /// Why it may not, or why its trust sites cannot be listed.
    pub(crate) fn check(
        &self,
        resolved: &Resolved,
        config_dir: &Path,
        sources: &Sources,
    ) -> Result<Vec<EvalTrustSite>, String> {
        let trust = self.flags.trust(self.set, &resolved.source)?;
        let found = trust_sites(resolved, config_dir, sources)?;
        permitted(&resolved.program.name, &resolved.source, trust, &found)?;
        Ok(found.sites)
    }
}

/// The most trust sites a refusal names.
const LISTED_SITES: usize = 5;

/// Whether `ratio.trust` lets an unattended run use the package `name` of `source`.
fn permitted(
    name: &str,
    source: &str,
    trust: RatioTrust,
    found: &TrustSites,
) -> Result<(), String> {
    if found.complete && found.sites.is_empty() {
        return Ok(());
    }
    let what = if found.complete {
        let listed: Vec<String> = found
            .sites
            .iter()
            .take(LISTED_SITES)
            .map(|site| {
                let EvalTrustSite {
                    package,
                    file,
                    line,
                    kind,
                    ..
                } = site;
                format!("{kind} in {package} {file}:{line}")
            })
            .collect();
        format!(
            "has {} trust site(s) ({})",
            found.sites.len(),
            listed.join(", ")
        )
    } else {
        "loads packages whose trust sites cannot all be listed".to_owned()
    };
    match trust {
        RatioTrust::Allow => Ok(()),
        RatioTrust::Ask if reviewed(source) => Ok(()),
        RatioTrust::Ask => Err(format!(
            "{name} {what}, `ratio.trust` is \"ask\" and nobody can be asked in a run: read \
             them, then give --flag ratio.trust=allow (for a package of \
             your own) or set `ratio.trust` in your config.toml"
        )),
        RatioTrust::Deny => Err(format!("{name} {what}, and `ratio.trust` is \"deny\"")),
    }
}

/// The harness a run chose for its subagents.
#[derive(Debug, Clone)]
pub(crate) struct RunSubagents {
    /// `None`: the native loop.
    pub harness: Option<Box<RunHarness>>,
    /// It replaces what a call or an agent file names, too.
    pub force: bool,
}

/// A resolved package and its settings, ready to start any number of subagents.
#[derive(Debug, Clone)]
pub(crate) struct RunHarness {
    pub program: Program,
    pub source: String,
    pub settings: BTreeMap<String, BTreeMap<String, String>>,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn flags(pairs: &[(&str, &str)]) -> RatioFlags {
        let mut flags = RatioFlags::default();
        for (name, value) in pairs {
            flags.set(name, value).unwrap();
        }
        flags
    }

    #[test]
    fn a_limit_flag_lowers_a_limit_and_never_raises_one() {
        let set = RatioLimits::default();
        let lowered = flags(&[("steps", "1000"), ("call_depth", "512")])
            .lowered(&set)
            .unwrap();
        assert_eq!((lowered.steps, lowered.call_depth), (1000, 512));
        assert_eq!(lowered.heap_mb, set.heap_mb, "a limit no flag names stays");
        for (name, value) in [
            ("steps", "5000001"),
            ("heap_mb", "65"),
            ("call_depth", "513"),
        ] {
            let error = flags(&[(name, value)]).lowered(&set).unwrap_err();
            assert!(error.contains("can only lower a limit"), "{error}");
        }
    }

    #[test]
    fn a_flag_that_is_no_limit_in_use_or_no_number_is_refused() {
        let mut flags = RatioFlags::default();
        assert!(
            flags
                .set("width", "4")
                .unwrap_err()
                .contains("unknown flag")
        );
        assert!(flags.set("steps", "0").is_err());
        assert!(flags.set("steps", "-1").is_err());
        assert!(flags.set("trust", "yes").is_err());
        assert!(flags.is_empty());
    }

    #[test]
    fn a_run_tightens_trust_anywhere_and_relaxes_it_only_for_the_users_own() {
        use RatioTrust::{Allow, Ask, Deny};
        let allow = flags(&[("trust", "allow")]);
        assert_eq!(allow.trust(Ask, "user"), Ok(Allow));
        assert!(allow.trust(Ask, "project").is_err());
        assert!(allow.trust(Ask, "plugin").is_err());
        assert!(allow.trust(Deny, "user").is_err(), "deny is not relaxed");
        assert!(flags(&[("trust", "ask")]).trust(Deny, "user").is_err());
        assert_eq!(
            flags(&[("trust", "deny")]).trust(Allow, "project"),
            Ok(Deny)
        );
        assert_eq!(flags(&[]).trust(Ask, "project"), Ok(Ask));
    }

    #[test]
    fn trust_sites_nobody_approved_refuse_a_run() {
        use RatioTrust::{Allow, Ask, Deny};
        let site = EvalTrustSite {
            package: "user:mine".into(),
            file: "main.ratio".into(),
            line: 3,
            kind: "trust".into(),
            reason: None,
        };
        let with = |sites: Vec<EvalTrustSite>, complete| TrustSites { sites, complete };
        let one = with(vec![site], true);
        assert!(permitted("user:mine", "user", Ask, &one).is_err());
        assert!(permitted("user:mine", "user", Allow, &one).is_ok());
        assert!(permitted("user:consul", "user (shipped)", Ask, &one).is_ok());
        assert!(permitted("user:consul", "user (shipped)", Deny, &one).is_err());
        assert!(permitted("user:mine", "user", Deny, &with(Vec::new(), true)).is_ok());
        // A load that cannot be followed may hide a site.
        assert!(permitted("user:mine", "user", Ask, &with(Vec::new(), false)).is_err());
    }
}
