//! A Ratio package compiled for a turn: loaded through a registry (the daemon's sources, or a
//! test's), checked, lowered and prepared, with the identity a run reports and pins (its
//! qualified name, version, IR hash and closure hash) and its `@turn` entry.

use std::collections::BTreeSet;
use std::sync::Arc;

use ::ratio::frame::FrameOrigin;
use ::ratio::interp::Entry;
use ::ratio::{Prepared, QualifiedName, Registry, StdRegistry};

/// Why a package could not be compiled: its diagnostics, as text.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{name}: {problems}")]
pub struct ProgramError {
    pub name: String,
    pub problems: String,
}

/// A package ready to run.
#[derive(Debug, Clone)]
pub struct Program {
    /// The qualified name (`user:consul`).
    pub name: String,
    /// The `version` of its `meta`, when it has one.
    pub version: Option<String>,
    /// The IR hash of the package, in hexadecimal.
    pub hash: String,
    /// The closure hash (the package with everything it imports), in hexadecimal.
    pub closure_hash: String,
    pub prepared: Arc<Prepared>,
    /// Every built-in that makes an effect, by name, over the whole program (imports included).
    pub effects: BTreeSet<String>,
    /// The IR's `prompts` lines (`prompts "<builtin>" <sha256>`): the built-in prompt texts the
    /// package uses, which its hash covers.
    pub prompts: Vec<String>,
    /// The package's fixed texts (`main.ratio::ROLE`, `main.ratio::greet.instruct[0]`) and
    /// their text, from the IR, for `--print-prompt --harness`.
    pub constants: Vec<(String, String)>,
    /// The `@turn` entry: its module path, its name and the origin its frame carries.
    turn: Option<(String, String)>,
    /// Why the package's `@turn` entry cannot run, when it has one that cannot: another package
    /// of the program has an item of the same module path and name, and Ratio finds an entry by
    /// those alone (`Prepared::find`), so the evaluation would start the other package's.
    pub turn_problem: Option<String>,
}

impl Program {
    /// The `@turn` entry, as the evaluation starts it, and the origin its frame carries.
    pub fn turn_entry(&self) -> Option<(Entry, FrameOrigin)> {
        let (path, name) = self.turn.as_ref()?;
        let entry = self.prepared.find(path, name)?;
        let key = format!("{path}::{name}");
        let origin = self
            .prepared
            .loaded()
            .harnesses
            .into_iter()
            .find_map(|h| match h {
                FrameOrigin::Harness {
                    package,
                    entry_hash,
                    key: k,
                } if *k == *key && *package == *self.name => Some(FrameOrigin::Entry {
                    package,
                    entry_hash,
                    key: k,
                }),
                _ => None,
            })?;
        Some((entry, origin))
    }
}

fn error(name: &str, problems: impl IntoIterator<Item = String>) -> ProgramError {
    let problems: Vec<String> = problems.into_iter().take(20).collect();
    ProgramError {
        name: name.to_owned(),
        problems: problems.join("; "),
    }
}

/// The names of the built-ins with effects in a lowered program: every effect node's built-in.
fn effects_of(program: &::ratio::ir::Program) -> BTreeSet<String> {
    // The IR's debug form names every effect node as `Effect { builtin: "<name>", .. }`; reading
    // it keeps this independent of the IR's expression forms, which change between releases.
    let text = format!("{program:?}");
    let marker = "Effect { builtin: \"";
    text.match_indices(marker)
        .filter_map(|(at, _)| {
            let rest = &text[at + marker.len()..];
            rest.find('"').map(|end| rest[..end].to_owned())
        })
        .collect()
}

/// Compiles package `name` (`user:consul`) from `registry`, with this release's built-in
/// packages (`std:`).
///
/// # Errors
///
/// When the package does not load, check, lower or prepare, with its diagnostics.
pub fn compile(registry: &dyn Registry, name: &str) -> Result<Program, ProgramError> {
    let qualified = QualifiedName::parse(name)
        .map_err(|e| error(name, [format!("not a package name: {e}")]))?;
    let builtin = StdRegistry::embedded();
    let loaded = ::ratio::Loader::new(registry, &builtin).load(&qualified);
    if !loaded.is_clean() {
        let mut problems: Vec<String> =
            loaded.diagnostics.iter().map(ToString::to_string).collect();
        for m in &loaded.modules {
            problems.extend(m.syntax.iter().map(|d| format!("{}: {d}", m.describe())));
        }
        if loaded.entry.is_none() {
            problems.push("the package was not found".to_owned());
        }
        return Err(error(name, problems));
    }
    let checked = ::ratio::check(&loaded);
    if !checked.is_clean() {
        return Err(error(
            name,
            checked
                .diagnostics
                .iter()
                .filter(|d| !d.code.is_warning())
                .map(ToString::to_string),
        ));
    }
    let program = ::ratio::lower(&loaded, &checked).map_err(|e| error(name, [e.to_string()]))?;
    let prepared = ::ratio::prepare(&program).map_err(|e| error(name, [e.to_string()]))?;
    let index = program.packages.iter().position(|p| p.name == name);
    let prompts = index
        .and_then(|i| ::ratio::ir::canon::canonical_text(&program, i))
        .map(|text| {
            text.lines()
                .filter(|line| line.starts_with("prompts "))
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default();
    let constants = index
        .map(|i| {
            ::ratio::constant_texts(&program, i)
                .into_iter()
                .map(|t| (t.name(), t.text))
                .collect()
        })
        .unwrap_or_default();
    let package = program
        .packages
        .iter()
        .find(|p| p.name == name)
        .ok_or_else(|| {
            error(
                name,
                ["the lowered program does not hold the package".to_owned()],
            )
        })?;
    let version = loaded
        .entry
        .and_then(|id| loaded.module(id))
        .and_then(|m| ::ratio::names::version_of(&m.ast))
        .map(|v| v.to_string());
    let turn = program.signatures.iter().find_map(|sig| {
        if sig.entry.as_deref() != Some("turn") {
            return None;
        }
        let module = program.modules.get(sig.item.module as usize)?;
        if module.package != name {
            return None;
        }
        let item = module.items.get(sig.item.item as usize)?.as_ref()?;
        Some((module.path.clone(), item.name.clone()))
    });
    // An entry another package's item shadows cannot be started by name: refuse it rather than
    // run the other package's code under this package's identity.
    let shadowed_by = turn.as_ref().and_then(|(path, item)| {
        program
            .modules
            .iter()
            .filter(|m| m.package != name && &m.path == path)
            .find(|m| m.items.iter().flatten().any(|i| &i.name == item))
            .map(|m| m.package.clone())
    });
    let turn_problem = shadowed_by.as_ref().zip(turn.as_ref()).map(|(other, (path, item))| {
        format!(
            "{name}'s `@turn` entry `{path}::{item}` cannot run: {other}, which it imports, has \
             an item of the same module path and name, and this Ratio release finds an entry by \
             those alone"
        )
    });
    let turn = if turn_problem.is_some() { None } else { turn };
    Ok(Program {
        name: name.to_owned(),
        version,
        hash: package.hash_hex(),
        closure_hash: package.closure_hash_hex(),
        effects: effects_of(&program),
        prompts,
        constants,
        prepared,
        turn,
        turn_problem,
    })
}

/// How the `@turn` entry sets the main conversation's system prompt: `system` (replace) or
/// `system_append` (append), with its rendered text, for `--print-prompt --harness`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MainSystemText {
    Replace(String),
    Append(String),
}

impl Program {
    /// The entry's main system prompt, found by opening the entry on Ratio's scripted host with
    /// no script: the entry's frame is opened (where the prompt is rendered) and the first
    /// effect after it fails, so no model is called and nothing outside the process is touched.
    /// `None` when the entry sets neither or the package has no `@turn` entry.
    pub fn main_system(&self) -> Option<MainSystemText> {
        use ::ratio::frame::{Context, MainSystem, Scope};
        let (entry, origin) = self.turn_entry()?;
        let mut scope = Scope::session();
        scope.context = Context::Main;
        let host = Arc::new(::ratio::ScriptedHost::new("turn", scope));
        host.load(&self.prepared);
        host.start_entry(origin);
        let session = host.session();
        let turn = ::ratio::Value::record(vec![
            ("message", ::ratio::Value::text("")),
            ("payloads", ::ratio::Value::list(Vec::new()).ok()?),
            ("attachments", ::ratio::Value::list(Vec::new()).ok()?),
            ("index", ::ratio::Value::int(0)),
            ("resumed", ::ratio::Value::bool(false)),
        ])
        .ok()?;
        let limits = ::ratio::Limits {
            steps: 200_000,
            ..::ratio::Limits::default()
        };
        let evaluation = ::ratio::evaluate_with(
            Arc::clone(&self.prepared),
            entry,
            vec![turn],
            limits,
            ::ratio::CancelToken::new(),
            &session,
            Arc::clone(&host) as Arc<dyn ::ratio::Host>,
        )
        .ok()?;
        let _ = ::ratio::block_on(evaluation);
        host.main_systems()
            .into_iter()
            .next()
            .map(|system| match system {
                MainSystem::Replace(text) => MainSystemText::Replace(text.to_string()),
                MainSystem::Append(text) => MainSystemText::Append(text.to_string()),
            })
    }
}
