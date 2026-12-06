//! `mods.inspect` and `mods.install`: installing and updating a UI mod at the user's request
//! (`imperium mods install|update`), with their approval of what it asks for.
//!
//! Inspecting fetches the source into a staging folder (a `git clone` of a URL, or a copy of a
//! folder) and reads the mod's manifest and hashes its files; it installs nothing and runs
//! nothing. The user is shown the permissions the mod requests, and for an update how they differ
//! from what they approved before. Installing fetches again and goes ahead only if the content
//! has the hash the user approved and the manifest asks for nothing beyond the permissions
//! they approved, so a source that changes between the two steps, or a moving branch, cannot
//! slip a wider mod in.
//!
//! The approval (content hash, version, approved permissions, the approved source, and whether
//! it was given at a terminal) is kept in the daemon's data folder, `<data>/mod-approvals.json`,
//! keyed by mod id, never in the mod's own folder, which the mod (or an agent) can write.
//! `mods.list` then reports a mod with only the permissions that are both in its manifest and
//! approved, withholds all of them (and turns the mod off) when its files no longer hash to the
//! approved content, and reports the approved source as `installed_from`; an update reads the
//! source from there, not from the folder's `.imperium-source.json`, and refuses to move to
//! another source without a fresh install.
//!
//! `mods.load_trusted` is the load-time check for a trusted mod the desktop app runs in its own
//! window: the approvals file is the user's data, which another process of the user's can write,
//! so the record alone never loads anything. The daemon checks the record and the folder's hash
//! again, then raises the operating system's prompt once per run for each mod and content; any
//! install, update, uninstall or undo of the mod forgets that, so only a confirmed install skips
//! the next prompt.
//!
//! The daemon's own permissions are untouched: a mod's permissions only decide which data the
//! desktop app's frame may ask for (see `docs/06-extensibility.md`), and neither this module nor
//! the manifest can widen an agent's tool permissions or the safety floor.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use imperium_api::time::unix_ms;
use imperium_protocol::methods::{
    InstallSource, ModInspectParams, ModInstallParams, ModInstallResult, ModInstalled,
    ModListResult, ModLoadTrustedParams, ModLoadTrustedResult, ModPreview,
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::extension_install::{
    self, ExtensionKind, Fetched, InstallRequest, SOURCE_FILE, Source, Staging, check_name,
    check_subdir, move_tree, remove_tree, write_source,
};
use crate::state::DaemonState;

/// The user's approval of an installed mod.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Approval {
    pub sha256: String,
    pub version: String,
    pub permissions: Vec<String>,
    /// The source the user approved; updates come from here.
    pub source: InstallSource,
    /// Approved by answering a prompt at a terminal. Otherwise the mod stays off until the user
    /// turns it on in the desktop app.
    pub interactive: bool,
    /// The user confirmed, at a terminal, that this exact content may run in the app's own
    /// window. Set only for a mod whose manifest asks for it; not carried to an update.
    #[serde(default)]
    pub trusted: bool,
    /// How `trusted` was confirmed. A release daemon honours only [`TrustKind::Os`]; a record
    /// with `trusted` and no kind (written before this field) counts as untrusted, so the user
    /// is asked again.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub confirmed: Option<TrustKind>,
    pub approved_at_unix_ms: u64,
}

/// How a mod's trust was confirmed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum TrustKind {
    /// The operating system's own confirmation passed.
    Os,
    /// A debug build, which raises none; honoured by debug builds only.
    Dev,
}

impl TrustKind {
    /// Whether a daemon built with (`release`) or without optimised assertions honours it.
    fn honoured(self, release: bool) -> bool {
        self == Self::Os || !release
    }
}

impl Approval {
    /// Whether the user's trust of this content was confirmed in a way this build honours.
    fn trust_honoured(&self) -> bool {
        self.trusted
            && self
                .confirmed
                .is_some_and(|kind| kind.honoured(!cfg!(debug_assertions)))
    }
}

type Store = BTreeMap<String, Approval>;

/// Serialises read-modify-write of the approvals file.
static STORE_LOCK: Mutex<()> = Mutex::new(());

fn store_path(state: &DaemonState) -> std::path::PathBuf {
    state.paths().data_dir().join("mod-approvals.json")
}

/// The approvals: empty when there is no file yet, `None` when there is one that cannot be
/// read (corrupt, or unreadable), which is not the same as nothing being approved.
fn load_store(state: &DaemonState) -> Option<Store> {
    match std::fs::read_to_string(store_path(state)) {
        Ok(text) => match serde_json::from_str(&text) {
            Ok(store) => Some(store),
            Err(error) => {
                tracing::warn!(%error, "the mod approvals file is corrupt");
                None
            }
        },
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Some(Store::new()),
        Err(error) => {
            tracing::warn!(%error, "the mod approvals file cannot be read");
            None
        }
    }
}

fn approval(state: &DaemonState, id: &str) -> Option<Approval> {
    load_store(state)?.remove(id)
}

/// Records (or, with `None`, forgets) the approval of `id`.
fn set_approval(state: &DaemonState, id: &str, approval: Option<Approval>) -> Result<(), String> {
    let _lock = STORE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let mut store = load_store(state).ok_or_else(|| {
        format!(
            "{} cannot be read, so no approval can be recorded; fix or remove it",
            store_path(state).display()
        )
    })?;
    match approval {
        Some(approval) => store.insert(id.to_string(), approval),
        None => store.remove(id),
    };
    let path = store_path(state);
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)
            .map_err(|error| format!("could not create {}: {error}", dir.display()))?;
    }
    let text = serde_json::to_string_pretty(&store).map_err(|error| error.to_string())?;
    let temp = path.with_extension("json.tmp");
    imperium_api::fs::replace_file(&path, &temp, text)
        .map_err(|error| format!("could not record the approval: {error}"))
}

/// Applies the approvals to what `mods.list` found in the user's folder. A mod with an approval
/// record shows only the permissions that are in its manifest and approved; if its folder no
/// longer hashes to the approved content, it shows none, is marked `modified`, and is off until
/// the user turns it on; one approved without a terminal prompt is off until turned on. Its
/// source is the approved one. A mod without a record (copied in by hand, or installed by an
/// agent) is left as it is. If the approvals file exists but cannot be read, nothing can be
/// vouched for: every installed mod is treated as modified (no permissions, off).
pub(crate) fn apply_approvals(state: &DaemonState, listing: &mut ModListResult) {
    let Some(store) = load_store(state) else {
        for info in listing.mods.iter_mut().filter(|info| !info.bundled) {
            info.permissions.clear();
            info.modified = true;
            info.opt_in = true;
            info.trusted = false;
        }
        return;
    };
    if store.is_empty() {
        return;
    }
    let mods_dir = state.mods_dir();
    for info in listing.mods.iter_mut().filter(|info| !info.bundled) {
        let Some(record) = store.get(&info.id) else {
            continue;
        };
        info.installed_from = Some(record.source.clone());
        info.permissions
            .retain(|permission| record.permissions.contains(permission));
        // One read of the folder `mods/<id>` gives both the hash and what the listing must
        // match: the listed entry belongs to that folder (not another folder that claims the
        // id) and has not changed since the list read it.
        let intact = digest_mod(&mods_dir.join(&info.id)).is_ok_and(|digest| {
            digest.hash.eq_ignore_ascii_case(&record.sha256) && matches_listing(&digest.kept, info)
        });
        if !intact {
            info.permissions.clear();
            info.modified = true;
        }
        info.opt_in = !record.interactive || !intact;
        // Trust is for the content that was confirmed, and only for a mod that asks for it.
        info.trusted = info.main_context && record.trust_honoured() && intact;
        // The hash `mods.load_trusted` is asked for, only while the files still have it.
        info.sha256 = intact.then(|| record.sha256.to_ascii_lowercase());
    }
}

/// What a source holds, fetched into `staging`.
struct Staged {
    info: imperium_protocol::methods::ModInfo,
    sha256: String,
    fetched: Fetched,
    source: InstallSource,
}

async fn stage(
    config_dir: &Path,
    staging: &Path,
    source: &str,
    revision: Option<&str>,
    path: Option<&str>,
) -> Result<Staged, String> {
    let revision = revision.map(str::trim).filter(|r| !r.is_empty());
    let subdir = path
        .map(str::trim)
        .filter(|path| !path.is_empty() && *path != ".")
        .map(check_subdir)
        .transpose()?;
    let source = Source::parse(source, Path::new("."))?;
    if revision.is_some() && matches!(source, Source::Path(_)) {
        return Err("revision applies to a git source only".into());
    }
    let request = InstallRequest {
        kind: ExtensionKind::Mod,
        source,
        revision: revision.map(str::to_string),
        subdir: subdir.clone(),
        session_id: None,
    };
    let fetched =
        extension_install::fetch(config_dir, staging, &request, subdir.as_deref()).await?;
    if !fetched.out.join("mod.json").is_file() {
        return Err("no mod.json at the top of the source (use --path to pick its folder)".into());
    }
    let info = crate::mods::load(&fetched.out, false)?;
    check_name(&info.id)?;
    let sha256 = tree_sha256(&fetched.out)?;
    let source = InstallSource {
        kind: match request.source {
            Source::Git(_) => "git",
            Source::Path(_) => "path",
        }
        .into(),
        location: fetched.location.clone(),
        revision: fetched.revision.clone(),
        requested: request.revision.clone(),
        subdir,
        installed_at_unix_ms: unix_ms(),
        session_id: None,
    };
    Ok(Staged {
        info,
        sha256,
        fetched,
        source,
    })
}

/// What is installed under `id`, if `<config>/mods/<id>` holds a mod of that id: the permissions
/// and hash the user approved (the manifest's permissions, and no hash, for a mod without an
/// approval record).
fn installed(state: &DaemonState, id: &str) -> Option<ModInstalled> {
    let dir = state.mods_dir().join(id);
    let info = crate::mods::load(&dir, false)
        .ok()
        .filter(|info| info.id == id)?;
    Some(match approval(state, id) {
        Some(record) => {
            let trusted = record.trust_honoured()
                && tree_sha256(&dir).is_ok_and(|hash| hash.eq_ignore_ascii_case(&record.sha256));
            ModInstalled {
                version: record.version,
                permissions: record.permissions,
                trusted,
                sha256: Some(record.sha256),
            }
        }
        None => ModInstalled {
            version: info.version,
            permissions: info.permissions,
            sha256: None,
            trusted: false,
        },
    })
}

/// `mods.inspect`.
pub(crate) async fn inspect(
    state: &DaemonState,
    params: ModInspectParams,
) -> Result<ModPreview, String> {
    let config_dir = state.paths().config_dir().to_path_buf();
    let staging = Staging::new(&config_dir)?;
    let staged = stage(
        &config_dir,
        staging.path(),
        &params.source,
        params.revision.as_deref(),
        params.path.as_deref(),
    )
    .await?;
    let installed = installed(state, &staged.info.id);
    let (added, removed) = permission_diff(
        installed.as_ref().map(|i| i.permissions.as_slice()),
        &staged.info.permissions,
    );
    Ok(ModPreview {
        id: staged.info.id,
        name: staged.info.name,
        version: staged.info.version,
        permissions: staged.info.permissions,
        panels: staged.info.panels,
        commands: staged.info.commands,
        main_context: staged.info.main_context,
        sha256: staged.sha256,
        location: staged.source.location,
        revision: staged.source.revision,
        installed,
        added_permissions: added,
        removed_permissions: removed,
    })
}

/// Permissions in `requested` that `approved` lacks, and those in `approved` no longer requested.
/// With nothing approved (a new mod) every request is added.
pub(crate) fn permission_diff(
    approved: Option<&[String]>,
    requested: &[String],
) -> (Vec<String>, Vec<String>) {
    let approved = approved.unwrap_or_default();
    let added = requested
        .iter()
        .filter(|permission| !approved.contains(permission))
        .cloned()
        .collect();
    let removed = approved
        .iter()
        .filter(|permission| !requested.contains(permission))
        .cloned()
        .collect();
    (added, removed)
}

/// `mods.install`.
pub(crate) async fn install(
    state: &DaemonState,
    params: ModInstallParams,
) -> Result<ModInstallResult, String> {
    let config_dir = state.paths().config_dir().to_path_buf();
    let staging = Staging::new(&config_dir)?;
    let staged = stage(
        &config_dir,
        staging.path(),
        &params.source,
        params.revision.as_deref(),
        params.path.as_deref(),
    )
    .await?;
    if !params.sha256.eq_ignore_ascii_case(&staged.sha256) {
        return Err(format!(
            "the source no longer has the content that was approved (it hashes to {}, not {}); \
             inspect it and approve again",
            staged.sha256, params.sha256
        ));
    }
    if let Some(extra) = staged
        .info
        .permissions
        .iter()
        .find(|permission| !params.permissions.contains(permission))
    {
        return Err(format!(
            "the mod requests {extra}, which was not approved; nothing was installed"
        ));
    }
    if params.trusted && !staged.info.main_context {
        return Err(
            "the mod does not ask to run in the app's own window, so it cannot be trusted to"
                .into(),
        );
    }
    let id = staged.info.id.clone();
    let mods_dir = ExtensionKind::Mod.dir(&config_dir);
    let dest = mods_dir.join(&id);
    let previous = installed(state, &id);
    let existed = dest.exists();
    // Something at the destination that is not this mod is never written over or merged into.
    if dest.exists() && previous.is_none() {
        return Err(format!(
            "{} exists and is not the mod {id}; move it away first",
            dest.display()
        ));
    }
    let mut interactive = params.interactive;
    match (&previous, params.replace) {
        (Some(_), false) => {
            return Err(format!(
                "a mod {id} is already installed at {}; update it with `imperium mods update {id}`",
                dest.display()
            ));
        }
        (None, true) => {
            return Err(format!(
                "no mod {id} is installed, so there is nothing to update"
            ));
        }
        (Some(_), true) => {
            let record = approval(state, &id).ok_or_else(|| {
                format!(
                    "{id} was not installed with `imperium mods install`, so it has no approved \
                     source to update from; uninstall it and install it again"
                )
            })?;
            let approved = &record.source;
            let now = &staged.source;
            if approved.location != now.location
                || approved.subdir != now.subdir
                || approved.requested != now.requested
            {
                return Err(format!(
                    "the update comes from a different source than the approved one ({}); \
                     install the mod fresh to change where it comes from",
                    approved.location
                ));
            }
            // A prompt at a terminal can be inherited only by an update that asks for nothing
            // new; one that widens is off unless it was itself approved at a prompt.
            let (added, _) = permission_diff(
                Some(record.permissions.as_slice()),
                &staged.info.permissions,
            );
            if added.is_empty() {
                interactive |= record.interactive;
            }
        }
        (None, false) => {}
    }
    let out = &staged.fetched.out;
    write_source(out, &staged.source)?;
    std::fs::create_dir_all(&mods_dir)
        .map_err(|error| format!("could not create {}: {error}", mods_dir.display()))?;
    // Last check before anything is recorded, so the user never answers an OS prompt for a
    // request that then errors. It names the staged mod, and what is installed is that copy.
    let confirmed = if params.trusted {
        let confirmed = confirm_trust(state, &id, &staged.sha256).await?;
        // The prompt can wait minutes; another install of this id may have happened meanwhile,
        // and moving the staged copy would merge into it. Nothing is recorded or moved then.
        if installed(state, &id) != previous || dest.exists() != existed {
            return Err(format!(
                "another install of {id} happened while waiting for confirmation; try again"
            ));
        }
        Some(confirmed)
    } else {
        None
    };
    // What this run remembered for the id goes with the old approval: only a confirmation of
    // this install lets a load skip the prompt, so a later record written into the file by
    // another process never inherits an earlier one.
    let generation = forget_load_confirmed(state, &id);
    // The approval is recorded before the folder appears, so no list ever shows the new files
    // without it.
    let before = approval(state, &id);
    set_approval(
        state,
        &id,
        Some(Approval {
            sha256: staged.sha256.clone(),
            version: staged.info.version.clone(),
            permissions: staged.info.permissions.clone(),
            source: staged.source.clone(),
            interactive,
            // Only what was confirmed for this content: an update never inherits it.
            trusted: confirmed.is_some(),
            confirmed,
            approved_at_unix_ms: unix_ms(),
        }),
    )?;
    // An update keeps the old folder aside (like an uninstall) until the new one is in place.
    let kept = if previous.is_some() {
        let trash = extension_install::trash_dir(state);
        let moved = std::fs::create_dir_all(&trash)
            .map_err(|error| format!("could not create {}: {error}", trash.display()))
            .and_then(|()| {
                let kept = trash.join(format!("mod-{id}-{}", unix_ms()));
                move_tree(&dest, &kept).map(|()| kept)
            });
        match moved {
            Ok(kept) => Some(kept),
            Err(error) => {
                let _ = set_approval(state, &id, before);
                return Err(error);
            }
        }
    } else {
        None
    };
    if let Err(error) = move_tree(out, &dest) {
        remove_tree(&dest);
        if let Some(kept) = &kept {
            let _ = move_tree(kept, &dest);
        }
        let _ = set_approval(state, &id, before);
        return Err(error);
    }
    // The user has just confirmed this content: loading it in this run asks no second time
    // (unless the mod was uninstalled or reinstalled meanwhile).
    if confirmed.is_some() {
        remember_load_confirmed(state, &id, &staged.sha256, generation);
    }
    Ok(ModInstallResult {
        id,
        version: staged.info.version,
        path: dest.display().to_string(),
        permissions: staged.info.permissions,
        sha256: staged.sha256,
        replaced: previous.map(|previous| previous.version),
        interactive,
        trusted: confirmed.is_some(),
        notes: Vec::new(),
    })
}

/// The operating system's confirmation that mod `id` with content `sha256` may run in the app's
/// own window, or the refusal, which starts with `trust was not granted` so the command-line
/// client installs the mod in its sandbox instead. A debug build with no injected provider
/// raises none and records [`TrustKind::Dev`].
async fn confirm_trust(state: &DaemonState, id: &str, sha256: &str) -> Result<TrustKind, String> {
    let not_granted =
        |why: String| format!("{}: {why}", imperium_protocol::errors::TRUST_NOT_GRANTED);
    let provider = match state.trust_presence() {
        Some(provider) => provider,
        None if cfg!(debug_assertions) => return Ok(TrustKind::Dev),
        None => std::sync::Arc::new(crate::app_identity::presence::System),
    };
    let (id, sha256) = (id.to_string(), sha256.to_string());
    let answer = tokio::task::spawn_blocking(move || provider.check_trust(&id, &sha256))
        .await
        .map_err(|error| not_granted(format!("the confirmation could not run: {error}")))?;
    crate::app_identity::presence::trust_verdict(answer).map_err(not_granted)?;
    Ok(TrustKind::Os)
}

/// Mods whose trust the user confirmed in this run of the daemon (at install, or at an earlier
/// load), by data folder, id and lowercase content hash. A load of anything else raises the
/// operating system's prompt first. Kept in memory only: a restarted daemon asks again. An
/// entry lasts only as long as the install it was confirmed for (see
/// [`forget_load_confirmed`]).
struct LoadConfirmations {
    confirmed: BTreeSet<(PathBuf, String, String)>,
    /// By data folder and lowercase id: bumped by every forget, so a confirmation that was
    /// pending while the mod was reinstalled or removed is not remembered for what replaced it.
    generations: BTreeMap<(PathBuf, String), u64>,
}

static LOAD_CONFIRMED: Mutex<LoadConfirmations> = Mutex::new(LoadConfirmations {
    confirmed: BTreeSet::new(),
    generations: BTreeMap::new(),
});

fn confirmations() -> std::sync::MutexGuard<'static, LoadConfirmations> {
    LOAD_CONFIRMED.lock().unwrap_or_else(|e| e.into_inner())
}

fn load_key(state: &DaemonState, id: &str, sha256: &str) -> (PathBuf, String, String) {
    (
        state.paths().data_dir().to_path_buf(),
        id.to_string(),
        sha256.to_ascii_lowercase(),
    )
}

fn generation_key(state: &DaemonState, id: &str) -> (PathBuf, String) {
    (
        state.paths().data_dir().to_path_buf(),
        id.to_ascii_lowercase(),
    )
}

/// The current generation of mod `id`'s confirmations: capture it before a prompt, and pass it
/// to [`remember_load_confirmed`] after.
fn load_generation(state: &DaemonState, id: &str) -> u64 {
    confirmations()
        .generations
        .get(&generation_key(state, id))
        .copied()
        .unwrap_or(0)
}

/// Remembers that the user confirmed `id` at `sha256`, unless the mod was forgotten (reinstalled
/// or removed) since `generation` was captured; answers whether it was remembered. The check and
/// the insert hold one lock, so a forget cannot fall between them.
fn remember_load_confirmed(state: &DaemonState, id: &str, sha256: &str, generation: u64) -> bool {
    let mut confirmations = confirmations();
    let current = confirmations
        .generations
        .get(&generation_key(state, id))
        .copied()
        .unwrap_or(0);
    if current != generation {
        return false;
    }
    confirmations.confirmed.insert(load_key(state, id, sha256));
    true
}

/// Forgets every confirmation remembered in this run for mod `id` (any content) in this data
/// folder, and bumps its generation so a confirmation still pending is not remembered either.
/// Called whenever the mod's approval or folder is replaced or removed (an install or update, an
/// uninstall, an undo of either, an agent's install), so the next load of that id raises the
/// operating system's prompt unless that install itself was confirmed. The id is matched
/// without regard to letter case, as folder names are on Windows and macOS. Answers the new
/// generation.
pub(crate) fn forget_load_confirmed(state: &DaemonState, id: &str) -> u64 {
    let data_dir = state.paths().data_dir();
    let mut confirmations = confirmations();
    confirmations
        .confirmed
        .retain(|(dir, key, _)| !(dir.as_path() == data_dir && key.eq_ignore_ascii_case(id)));
    let generation = confirmations
        .generations
        .entry(generation_key(state, id))
        .or_insert(0);
    *generation += 1;
    *generation
}

fn load_confirmed(state: &DaemonState, id: &str, sha256: &str) -> bool {
    confirmations()
        .confirmed
        .contains(&load_key(state, id, sha256))
}

/// `mods.load_trusted`: checks a trusted mod again at load and answers the entry module to run
/// in the app's own window. Refused, with an error that starts with `trust was not granted`,
/// unless all of these hold: the approval record trusts this content with a confirmation this
/// build honours; `sha256` is that content; `<config>/mods/<id>` still holds a mod of that id
/// that asks for the main window and hashes to it (the entry read in the same pass); and the
/// operating system's prompt passes, which is raised unless this content was confirmed earlier
/// in this run. The source answered is the bytes that were hashed, so a file changed after the
/// check is not what loads.
pub(crate) async fn load_trusted(
    state: &DaemonState,
    params: ModLoadTrustedParams,
) -> Result<ModLoadTrustedResult, String> {
    let refuse = |why: String| format!("{}: {why}", imperium_protocol::errors::TRUST_NOT_GRANTED);
    let id = check_name(&params.id).map_err(refuse)?;
    // Captured before the record is read: a reinstall or removal from here on is seen below.
    let generation = load_generation(state, &id);
    let record = match load_store(state) {
        Some(mut store) => store.remove(&id),
        None => return Err(refuse("the mod approvals cannot be read".into())),
    }
    .ok_or_else(|| refuse(format!("{id} has no approval record")))?;
    if !record.trust_honoured() {
        return Err(refuse(format!(
            "{id} was not trusted, or not with a confirmation this build honours; install it \
             again and confirm"
        )));
    }
    if !record.sha256.eq_ignore_ascii_case(&params.sha256) {
        return Err(refuse(format!(
            "{} is not the content the user trusted for {id}",
            params.sha256
        )));
    }
    let dir = state.mods_dir().join(&id);
    let info = crate::mods::load(&dir, false)
        .map_err(|error| refuse(format!("{id} cannot be read: {error}")))?;
    if info.id != id || !info.main_context {
        return Err(refuse(format!(
            "{} does not hold a mod {id} that asks for the app's window",
            dir.display()
        )));
    }
    let intact = digest_mod(&dir).is_ok_and(|digest| {
        digest.hash.eq_ignore_ascii_case(&record.sha256) && matches_listing(&digest.kept, &info)
    });
    if !intact {
        return Err(refuse(format!(
            "the files of {id} changed since the user trusted them"
        )));
    }
    let prompted = !load_confirmed(state, &id, &record.sha256);
    if prompted {
        confirm_trust(state, &id, &record.sha256).await?;
        // The prompt can wait minutes; if the mod was reinstalled or removed meanwhile, what
        // the user confirmed is no longer what is installed, so nothing is remembered or loaded.
        if !remember_load_confirmed(state, &id, &record.sha256, generation) {
            return Err(refuse(format!(
                "{id} was reinstalled or removed while waiting for confirmation; try again"
            )));
        }
    }
    Ok(ModLoadTrustedResult {
        id,
        sha256: record.sha256.to_ascii_lowercase(),
        source: info.source,
        prompted,
    })
}

/// SHA-256, as hex, of a folder's files: each one's path relative to the folder (with `/`),
/// its length, and its bytes, in path order. Leaves out `.git` and the source file an install
/// writes, so a copy hashes the same as the source it came from.
pub(crate) fn tree_sha256(dir: &Path) -> Result<String, String> {
    Ok(digest_tree(dir, &[])?.hash)
}

/// A folder's hash, and the bytes of the files that were asked to be kept (path relative to
/// the folder with `/`, and bytes).
struct TreeDigest {
    hash: String,
    kept: Files,
}

type Files = Vec<(String, Vec<u8>)>;

/// [`tree_sha256`] that also keeps the bytes of `keep`'s files. Each file is read once, in
/// chunks, so a big mod is never held in memory; a file whose length changed while it was read
/// is an error.
fn digest_tree(dir: &Path, keep: &[String]) -> Result<TreeDigest, String> {
    use std::io::Read;

    let mut paths = Vec::new();
    collect(dir, "", &mut paths)?;
    paths.sort();
    let mut digest = Sha256::new();
    let mut kept = Vec::new();
    let mut buffer = vec![0u8; 64 * 1024];
    for relative in paths {
        let fail = |error: std::io::Error| format!("{relative}: {error}");
        let mut file = std::fs::File::open(dir.join(&relative)).map_err(fail)?;
        let length = file
            .metadata()
            .map_err(|error| format!("{relative}: {error}"))?
            .len();
        digest.update(relative.as_bytes());
        digest.update([0u8]);
        digest.update(length.to_le_bytes());
        let keeping = keep.contains(&relative);
        let mut bytes = Vec::new();
        let mut seen = 0u64;
        loop {
            let count = file
                .read(&mut buffer)
                .map_err(|error| format!("{relative}: {error}"))?;
            if count == 0 {
                break;
            }
            seen += u64::try_from(count).unwrap_or(u64::MAX);
            digest.update(&buffer[..count]);
            if keeping {
                bytes.extend_from_slice(&buffer[..count]);
            }
        }
        if seen != length {
            return Err(format!("{relative} changed while it was read"));
        }
        if keeping {
            kept.push((relative, bytes));
        }
    }
    Ok(TreeDigest {
        hash: digest
            .finalize()
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect(),
        kept,
    })
}

/// The hash of a mod's folder with its `mod.json` and entry file's bytes, from one pass: the
/// manifest is read first to learn the entry, and must be the same bytes when the pass reaches
/// it.
fn digest_mod(dir: &Path) -> Result<TreeDigest, String> {
    let manifest =
        std::fs::read(dir.join("mod.json")).map_err(|error| format!("mod.json: {error}"))?;
    let entry = manifest_entry(&manifest).ok_or("mod.json is not a manifest")?;
    let digest = digest_tree(dir, &["mod.json".to_string(), entry])?;
    let same = digest
        .kept
        .iter()
        .any(|(name, bytes)| name == "mod.json" && *bytes == manifest);
    if same {
        Ok(digest)
    } else {
        Err("mod.json changed while it was read".into())
    }
}

/// The entry file named by a manifest (`index.js` when it names none), as a relative path.
fn manifest_entry(manifest: &[u8]) -> Option<String> {
    let manifest: serde_json::Value = serde_json::from_slice(manifest).ok()?;
    Some(
        manifest
            .get("entry")
            .and_then(serde_json::Value::as_str)
            .unwrap_or("index.js")
            .replace('\\', "/"),
    )
}

/// Whether the kept `mod.json` has the id the listing gave and the kept entry file holds the
/// source the listing carries.
fn matches_listing(files: &Files, info: &imperium_protocol::methods::ModInfo) -> bool {
    let file = |name: &str| {
        files
            .iter()
            .find(|(relative, _)| relative == name)
            .map(|(_, bytes)| bytes)
    };
    let Some(manifest) = file("mod.json") else {
        return false;
    };
    let Some(entry) = manifest_entry(manifest) else {
        return false;
    };
    let id_matches = serde_json::from_slice::<serde_json::Value>(manifest)
        .ok()
        .is_some_and(|manifest| {
            manifest.get("id").and_then(serde_json::Value::as_str) == Some(info.id.as_str())
        });
    id_matches
        && file(&entry)
            .and_then(|bytes| String::from_utf8(bytes.clone()).ok())
            .is_some_and(|source| source == info.source)
}

fn collect(root: &Path, prefix: &str, files: &mut Vec<String>) -> Result<(), String> {
    let folder = if prefix.is_empty() {
        root.to_path_buf()
    } else {
        root.join(prefix)
    };
    for entry in std::fs::read_dir(&folder)
        .map_err(|error| format!("{}: {error}", folder.display()))?
        .flatten()
    {
        let name = entry.file_name().to_string_lossy().into_owned();
        if name == ".git" || name == SOURCE_FILE {
            continue;
        }
        let relative = if prefix.is_empty() {
            name
        } else {
            format!("{prefix}/{name}")
        };
        let Ok(kind) = entry.file_type() else {
            continue;
        };
        if kind.is_dir() {
            collect(root, &relative, files)?;
        } else if kind.is_file() {
            files.push(relative);
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use imperium_config::{Config, Layer, Paths};
    use imperium_protocol::methods::{Method, ModInstall};

    use super::*;

    fn state(home: &Path) -> Arc<DaemonState> {
        let settings = Config::from_layers([Layer::defaults()]).settings().unwrap();
        DaemonState::new(Paths::under(home), settings, None)
    }

    fn write_mod(dir: &Path, version: &str, permissions: &[&str], body: &str) {
        std::fs::create_dir_all(dir).unwrap();
        std::fs::write(
            dir.join("mod.json"),
            serde_json::json!({
                "id": "demo", "name": "Demo", "version": version,
                "permissions": permissions,
                "contributes": {"panels": [{"id": "p", "title": "Demo"}]},
            })
            .to_string(),
        )
        .unwrap();
        std::fs::write(dir.join("index.js"), body).unwrap();
    }

    fn inspect_params(source: &Path) -> ModInspectParams {
        ModInspectParams {
            source: source.display().to_string(),
            revision: None,
            path: None,
        }
    }

    fn install_params(preview: &ModPreview, source: &Path, replace: bool) -> ModInstallParams {
        ModInstallParams {
            source: source.display().to_string(),
            revision: None,
            path: None,
            sha256: preview.sha256.clone(),
            permissions: preview.permissions.clone(),
            replace,
            interactive: true,
            trusted: false,
        }
    }

    fn listed(state: &DaemonState) -> ModListResult {
        let mut listing = crate::mods::list(&state.mods_dir(), &[]);
        apply_approvals(state, &mut listing);
        listing
    }

    #[test]
    fn the_diff_lists_added_and_removed_permissions() {
        let strings = |items: &[&str]| items.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        let (added, removed) = permission_diff(
            Some(&strings(&["storage", "pets:read"])[..]),
            &strings(&["storage", "sessions:read"]),
        );
        assert_eq!(added, strings(&["sessions:read"]));
        assert_eq!(removed, strings(&["pets:read"]));
        let (added, removed) = permission_diff(None, &strings(&["storage"]));
        assert_eq!(added, strings(&["storage"]));
        assert!(removed.is_empty());
    }

    #[test]
    fn the_hash_follows_content_and_ignores_the_source_file() {
        let dir = tempfile::tempdir().unwrap();
        write_mod(dir.path(), "1.0.0", &["storage"], "export default {};");
        let first = tree_sha256(dir.path()).unwrap();
        std::fs::write(dir.path().join(SOURCE_FILE), "{}").unwrap();
        assert_eq!(tree_sha256(dir.path()).unwrap(), first);
        std::fs::write(dir.path().join("index.js"), "export default 1;").unwrap();
        assert_ne!(tree_sha256(dir.path()).unwrap(), first);
    }

    #[tokio::test]
    async fn inspect_reports_permissions_and_installs_nothing() {
        let home = tempfile::tempdir().unwrap();
        let source = tempfile::tempdir().unwrap();
        write_mod(
            source.path(),
            "1.0.0",
            &["storage", "pets:read"],
            "export default {};",
        );
        let state = state(home.path());
        let preview = inspect(&state, inspect_params(source.path()))
            .await
            .unwrap();
        assert_eq!(preview.id, "demo");
        assert_eq!(preview.permissions, vec!["storage", "pets:read"]);
        assert_eq!(preview.added_permissions, vec!["storage", "pets:read"]);
        assert!(preview.installed.is_none());
        assert_eq!(preview.sha256.len(), 64);
        assert!(!state.mods_dir().exists());
        assert!(load_store(&state).unwrap().is_empty());
    }

    #[tokio::test]
    async fn install_needs_the_approved_hash_and_permissions() {
        let home = tempfile::tempdir().unwrap();
        let source = tempfile::tempdir().unwrap();
        write_mod(source.path(), "1.0.0", &["storage"], "export default {};");
        let state = state(home.path());
        let preview = inspect(&state, inspect_params(source.path()))
            .await
            .unwrap();

        // Content that changed after the user was shown it.
        let mut stale = install_params(&preview, source.path(), false);
        stale.sha256 = "0".repeat(64);
        let error = install(&state, stale).await.unwrap_err();
        assert!(error.contains("no longer has the content"), "{error}");

        // A permission the user did not approve.
        let mut narrow = install_params(&preview, source.path(), false);
        narrow.permissions = Vec::new();
        let error = install(&state, narrow).await.unwrap_err();
        assert!(error.contains("storage"), "{error}");
        assert!(!state.mods_dir().join("demo").exists());
        assert!(load_store(&state).unwrap().is_empty());

        let done = install(&state, install_params(&preview, source.path(), false))
            .await
            .unwrap();
        assert_eq!(done.version, "1.0.0");
        let folder = state.mods_dir().join("demo");
        assert!(folder.join("index.js").is_file());
        assert!(folder.join(SOURCE_FILE).is_file());
        // The approval is in the daemon's data folder, not in the mod's.
        assert!(!folder.join(".imperium-approval.json").exists());
        let record = approval(&state, "demo").unwrap();
        assert_eq!(record.sha256, preview.sha256);
        assert_eq!(record.permissions, vec!["storage"]);
        assert!(record.interactive);
        // The folder holds the content that was hashed.
        assert_eq!(tree_sha256(&folder).unwrap(), preview.sha256);
        // Not over an existing mod, except as an update.
        let error = install(&state, install_params(&preview, source.path(), false))
            .await
            .unwrap_err();
        assert!(error.contains("mods update"), "{error}");
        // No staging folder is left behind.
        assert!(!state.paths().config_dir().join(".staging").exists());
    }

    #[tokio::test]
    async fn something_else_at_the_destination_is_never_merged_into() {
        let home = tempfile::tempdir().unwrap();
        let source = tempfile::tempdir().unwrap();
        write_mod(source.path(), "1.0.0", &["storage"], "export default {};");
        let state = state(home.path());
        let preview = inspect(&state, inspect_params(source.path()))
            .await
            .unwrap();
        let in_the_way = state.mods_dir().join("demo");
        std::fs::create_dir_all(&in_the_way).unwrap();
        std::fs::write(in_the_way.join("keep.txt"), "mine").unwrap();
        let error = install(&state, install_params(&preview, source.path(), false))
            .await
            .unwrap_err();
        assert!(error.contains("is not the mod demo"), "{error}");
        assert!(in_the_way.join("keep.txt").is_file());
        assert!(!in_the_way.join("index.js").exists());
    }

    #[tokio::test]
    async fn an_update_shows_the_permission_diff_and_keeps_the_old_folder_aside() {
        let home = tempfile::tempdir().unwrap();
        let source = tempfile::tempdir().unwrap();
        write_mod(
            source.path(),
            "1.0.0",
            &["storage", "pets:read"],
            "export default 1;",
        );
        let state = state(home.path());
        let first = inspect(&state, inspect_params(source.path()))
            .await
            .unwrap();
        install(&state, install_params(&first, source.path(), false))
            .await
            .unwrap();

        write_mod(
            source.path(),
            "1.1.0",
            &["storage", "sessions:read"],
            "export default 2;",
        );
        let preview = inspect(&state, inspect_params(source.path()))
            .await
            .unwrap();
        let installed = preview.installed.as_ref().unwrap();
        assert_eq!(installed.version, "1.0.0");
        assert_eq!(installed.permissions, vec!["storage", "pets:read"]);
        assert_eq!(installed.sha256.as_deref(), Some(first.sha256.as_str()));
        assert_eq!(preview.added_permissions, vec!["sessions:read"]);
        assert_eq!(preview.removed_permissions, vec!["pets:read"]);

        // Approving only what it had before refuses the wider update.
        let mut narrow = install_params(&preview, source.path(), true);
        narrow.permissions = vec!["storage".into(), "pets:read".into()];
        assert!(install(&state, narrow).await.is_err());
        assert!(
            std::fs::read_to_string(state.mods_dir().join("demo/index.js"))
                .unwrap()
                .contains('1')
        );

        let done = install(&state, install_params(&preview, source.path(), true))
            .await
            .unwrap();
        assert_eq!(done.replaced.as_deref(), Some("1.0.0"));
        let folder = state.mods_dir().join("demo");
        assert_eq!(
            std::fs::read_to_string(folder.join("index.js")).unwrap(),
            "export default 2;"
        );
        assert_eq!(
            approval(&state, "demo").unwrap().permissions,
            vec!["storage", "sessions:read"]
        );
        let kept: Vec<_> = std::fs::read_dir(extension_install::trash_dir(&state))
            .unwrap()
            .flatten()
            .collect();
        assert_eq!(kept.len(), 1);
        // Updating something that is not installed is refused.
        std::fs::remove_dir_all(&folder).unwrap();
        let error = install(&state, install_params(&preview, source.path(), true))
            .await
            .unwrap_err();
        assert!(error.contains("nothing to update"), "{error}");
    }

    #[tokio::test]
    async fn an_update_cannot_move_to_another_source() {
        let home = tempfile::tempdir().unwrap();
        let source = tempfile::tempdir().unwrap();
        let other = tempfile::tempdir().unwrap();
        write_mod(source.path(), "1.0.0", &["storage"], "export default 1;");
        write_mod(
            other.path(),
            "9.0.0",
            &["storage"],
            "export default 'other';",
        );
        let state = state(home.path());
        let first = inspect(&state, inspect_params(source.path()))
            .await
            .unwrap();
        install(&state, install_params(&first, source.path(), false))
            .await
            .unwrap();
        // Even with a forged source file in the folder, the approved source is the one in the
        // daemon's store, and another source needs a fresh install.
        let folder = state.mods_dir().join("demo");
        std::fs::write(
            folder.join(SOURCE_FILE),
            serde_json::to_string(&InstallSource {
                kind: "path".into(),
                location: other.path().display().to_string(),
                revision: None,
                requested: None,
                subdir: None,
                installed_at_unix_ms: 0,
                session_id: None,
            })
            .unwrap(),
        )
        .unwrap();
        let listing = listed(&state);
        let shown = listing.mods[0].installed_from.as_ref().unwrap();
        assert_eq!(shown.location, first.location);
        let preview = inspect(&state, inspect_params(other.path())).await.unwrap();
        let error = install(&state, install_params(&preview, other.path(), true))
            .await
            .unwrap_err();
        assert!(error.contains("different source"), "{error}");
        assert!(
            std::fs::read_to_string(folder.join("index.js"))
                .unwrap()
                .contains('1')
        );
    }

    #[tokio::test]
    async fn a_forged_approval_in_the_folder_does_nothing_and_edits_lose_permissions() {
        let home = tempfile::tempdir().unwrap();
        let source = tempfile::tempdir().unwrap();
        write_mod(source.path(), "1.0.0", &["storage"], "export default 1;");
        let state = state(home.path());
        let preview = inspect(&state, inspect_params(source.path()))
            .await
            .unwrap();
        install(&state, install_params(&preview, source.path(), false))
            .await
            .unwrap();
        let folder = state.mods_dir().join("demo");
        let listing = listed(&state);
        assert_eq!(listing.mods[0].permissions, vec!["storage"]);
        assert!(!listing.mods[0].modified);
        assert!(!listing.mods[0].opt_in);

        // A mod writes an approval of its own, and asks for more in its manifest.
        std::fs::write(
            folder.join(".imperium-approval.json"),
            serde_json::json!({
                "sha256": "x", "version": "1", "permissions": ["storage", "pets:read", "sessions:read"],
                "approved_at_unix_ms": 0
            })
            .to_string(),
        )
        .unwrap();
        write_mod(
            &folder,
            "1.0.0",
            &["storage", "pets:read", "sessions:read"],
            "export default 1;",
        );
        let listing = listed(&state);
        let info = &listing.mods[0];
        // It gained nothing: the edit is flagged, its permissions withheld, and it is off.
        assert!(info.modified);
        assert!(info.permissions.is_empty());
        assert!(info.opt_in);
        // And an update is still measured against what the user approved.
        write_mod(
            source.path(),
            "1.0.0",
            &["storage", "pets:read"],
            "export default 1;",
        );
        let again = inspect(&state, inspect_params(source.path()))
            .await
            .unwrap();
        assert_eq!(again.installed.unwrap().permissions, vec!["storage"]);
        assert_eq!(again.added_permissions, vec!["pets:read"]);
    }

    #[tokio::test]
    async fn a_mod_approved_without_a_terminal_is_off_until_turned_on() {
        let home = tempfile::tempdir().unwrap();
        let source = tempfile::tempdir().unwrap();
        write_mod(source.path(), "1.0.0", &["storage"], "export default 1;");
        let state = state(home.path());
        let preview = inspect(&state, inspect_params(source.path()))
            .await
            .unwrap();
        let mut params = install_params(&preview, source.path(), false);
        params.interactive = false;
        install(&state, params).await.unwrap();
        let listing = listed(&state);
        assert!(listing.mods[0].opt_in);
        assert!(!listing.mods[0].modified);
        assert_eq!(listing.mods[0].permissions, vec!["storage"]);
    }

    #[tokio::test]
    async fn only_a_prompted_update_may_widen_a_prompted_install() {
        let home = tempfile::tempdir().unwrap();
        let source = tempfile::tempdir().unwrap();
        write_mod(source.path(), "1.0.0", &["storage"], "export default 1;");
        let state = state(home.path());
        let first = inspect(&state, inspect_params(source.path()))
            .await
            .unwrap();
        install(&state, install_params(&first, source.path(), false))
            .await
            .unwrap();
        assert!(!listed(&state).mods[0].opt_in);

        // A widening update approved with --yes (no prompt) turns the mod off.
        write_mod(
            source.path(),
            "1.1.0",
            &["storage", "pets:read"],
            "export default 2;",
        );
        let wider = inspect(&state, inspect_params(source.path()))
            .await
            .unwrap();
        let mut flag = install_params(&wider, source.path(), true);
        flag.interactive = false;
        install(&state, flag).await.unwrap();
        let listing = listed(&state);
        assert!(listing.mods[0].opt_in);
        assert_eq!(listing.mods[0].permissions, vec!["storage", "pets:read"]);

        // A prompted widening update is on; a later update that asks for nothing new keeps it so.
        write_mod(
            source.path(),
            "1.2.0",
            &["storage", "pets:read", "sessions:read"],
            "export default 3;",
        );
        let wider = inspect(&state, inspect_params(source.path()))
            .await
            .unwrap();
        install(&state, install_params(&wider, source.path(), true))
            .await
            .unwrap();
        assert!(!listed(&state).mods[0].opt_in);
        write_mod(
            source.path(),
            "1.2.1",
            &["storage", "pets:read", "sessions:read"],
            "export default 4;",
        );
        let same = inspect(&state, inspect_params(source.path()))
            .await
            .unwrap();
        let mut flag = install_params(&same, source.path(), true);
        flag.interactive = false;
        install(&state, flag).await.unwrap();
        assert!(!listed(&state).mods[0].opt_in);
    }

    #[tokio::test]
    async fn an_unreadable_approvals_file_vouches_for_nothing() {
        let home = tempfile::tempdir().unwrap();
        let source = tempfile::tempdir().unwrap();
        write_mod(source.path(), "1.0.0", &["storage"], "export default 1;");
        let state = state(home.path());
        let preview = inspect(&state, inspect_params(source.path()))
            .await
            .unwrap();
        install(&state, install_params(&preview, source.path(), false))
            .await
            .unwrap();
        assert_eq!(listed(&state).mods[0].permissions, vec!["storage"]);

        // Corrupt, as opposed to absent: the mod keeps no permissions and is off.
        std::fs::write(store_path(&state), "{ not json").unwrap();
        let listing = listed(&state);
        assert!(listing.mods[0].modified);
        assert!(listing.mods[0].opt_in);
        assert!(listing.mods[0].permissions.is_empty());
        // Nothing is recorded over it either.
        let error = install(&state, install_params(&preview, source.path(), true))
            .await
            .unwrap_err();
        assert!(
            error.contains("cannot be read") || error.contains("no approved"),
            "{error}"
        );
        assert_eq!(
            std::fs::read_to_string(store_path(&state)).unwrap(),
            "{ not json"
        );

        // Absent is the documented case: a mod without a record behaves as before.
        std::fs::remove_file(store_path(&state)).unwrap();
        let listing = listed(&state);
        assert!(!listing.mods[0].modified);
        assert_eq!(listing.mods[0].permissions, vec!["storage"]);
    }

    fn write_main_context_mod(dir: &Path, version: &str, body: &str) {
        write_mod(dir, version, &["storage"], body);
        std::fs::write(
            dir.join("mod.json"),
            serde_json::json!({
                "id": "demo", "name": "Demo", "version": version,
                "permissions": ["storage"], "main_context": true,
                "contributes": {"panels": [{"id": "p", "title": "Demo"}]},
            })
            .to_string(),
        )
        .unwrap();
    }

    /// A presence provider that gives a fixed answer and records what it was asked about.
    struct Stub {
        answer: imperium_ipc::Presence,
        asked: Mutex<Vec<(String, String)>>,
        /// Runs while the stub "prompts", as another caller would.
        meanwhile: Option<Box<dyn Fn() + Send + Sync>>,
    }

    impl Stub {
        fn new(answer: imperium_ipc::Presence) -> Arc<Self> {
            Arc::new(Self {
                answer,
                asked: Mutex::default(),
                meanwhile: None,
            })
        }
    }

    impl crate::app_identity::presence::PresenceProvider for Stub {
        fn check(&self, _: &str) -> imperium_ipc::Presence {
            self.answer.clone()
        }

        fn check_trust(&self, id: &str, content: &str) -> imperium_ipc::Presence {
            self.asked
                .lock()
                .unwrap()
                .push((id.to_string(), content.to_string()));
            if let Some(meanwhile) = &self.meanwhile {
                meanwhile();
            }
            self.answer.clone()
        }
    }

    #[tokio::test]
    async fn a_refused_or_unavailable_confirmation_installs_nothing() {
        for answer in [
            imperium_ipc::Presence::Refused("cancelled".into()),
            imperium_ipc::Presence::Unavailable("no agent".into()),
        ] {
            let home = tempfile::tempdir().unwrap();
            let source = tempfile::tempdir().unwrap();
            let state = state(home.path());
            let stub = Stub::new(answer);
            state.set_trust_presence(stub.clone());
            write_main_context_mod(source.path(), "1.0.0", "export default 1;");
            let preview = inspect(&state, inspect_params(source.path()))
                .await
                .unwrap();
            let mut asked = install_params(&preview, source.path(), false);
            asked.trusted = true;
            let error = install(&state, asked).await.unwrap_err();
            // The command-line client installs the mod in its sandbox on this prefix.
            assert!(
                error.starts_with(imperium_protocol::errors::TRUST_NOT_GRANTED),
                "{error}"
            );
            assert!(!state.mods_dir().join("demo").exists());
            assert!(approval(&state, "demo").is_none());
            // It was asked once, about this mod and the staged content.
            let asked = stub.asked.lock().unwrap().clone();
            assert_eq!(asked, vec![("demo".to_string(), preview.sha256.clone())]);
            // Without the confirmation asked for, the same mod installs sandboxed.
            install(&state, install_params(&preview, source.path(), false))
                .await
                .unwrap();
            assert!(!listed(&state).mods[0].trusted);
        }
    }

    #[tokio::test]
    async fn a_passed_confirmation_is_recorded_as_the_operating_systems() {
        let home = tempfile::tempdir().unwrap();
        let source = tempfile::tempdir().unwrap();
        let state = state(home.path());
        state.set_trust_presence(Stub::new(imperium_ipc::Presence::Passed));
        write_main_context_mod(source.path(), "1.0.0", "export default 1;");
        let preview = inspect(&state, inspect_params(source.path()))
            .await
            .unwrap();
        let mut yes = install_params(&preview, source.path(), false);
        yes.trusted = true;
        let done = install(&state, yes).await.unwrap();
        assert!(done.trusted);
        assert_eq!(
            approval(&state, "demo").unwrap().confirmed,
            Some(TrustKind::Os)
        );
        assert!(listed(&state).mods[0].trusted);
    }

    #[tokio::test]
    async fn an_install_of_the_same_id_during_the_prompt_is_refused() {
        let home = tempfile::tempdir().unwrap();
        let source = tempfile::tempdir().unwrap();
        let state = state(home.path());
        let other = state.mods_dir().join("demo");
        let writer = other.clone();
        state.set_trust_presence(Arc::new(Stub {
            answer: imperium_ipc::Presence::Passed,
            asked: Mutex::default(),
            meanwhile: Some(Box::new(move || {
                std::fs::create_dir_all(&writer).unwrap();
                std::fs::write(writer.join("index.js"), "export default 'other';").unwrap();
            })),
        }));
        write_main_context_mod(source.path(), "1.0.0", "export default 1;");
        let preview = inspect(&state, inspect_params(source.path()))
            .await
            .unwrap();
        let mut yes = install_params(&preview, source.path(), false);
        yes.trusted = true;
        let error = install(&state, yes).await.unwrap_err();
        assert!(
            error.contains("another install of demo happened while waiting"),
            "{error}"
        );
        assert!(approval(&state, "demo").is_none());
        assert_eq!(
            std::fs::read_to_string(other.join("index.js")).unwrap(),
            "export default 'other';"
        );
        assert!(!other.join("mod.json").exists());
    }

    #[tokio::test]
    async fn an_update_confirmed_by_the_operating_system_records_os() {
        let home = tempfile::tempdir().unwrap();
        let source = tempfile::tempdir().unwrap();
        let state = state(home.path());
        let stub = Stub::new(imperium_ipc::Presence::Passed);
        state.set_trust_presence(stub.clone());
        write_main_context_mod(source.path(), "1.0.0", "export default 1;");
        let first = inspect(&state, inspect_params(source.path()))
            .await
            .unwrap();
        install(&state, install_params(&first, source.path(), false))
            .await
            .unwrap();
        assert!(stub.asked.lock().unwrap().is_empty());

        write_main_context_mod(source.path(), "1.1.0", "export default 2;");
        let update = inspect(&state, inspect_params(source.path()))
            .await
            .unwrap();
        let mut yes = install_params(&update, source.path(), true);
        yes.trusted = true;
        let done = install(&state, yes).await.unwrap();
        assert!(done.trusted);
        assert_eq!(done.replaced.as_deref(), Some("1.0.0"));
        assert_eq!(
            approval(&state, "demo").unwrap().confirmed,
            Some(TrustKind::Os)
        );
        assert_eq!(stub.asked.lock().unwrap().len(), 1);
        assert!(listed(&state).mods[0].trusted);
    }

    #[test]
    fn a_release_daemon_honours_only_the_operating_systems_confirmation() {
        assert!(TrustKind::Os.honoured(true));
        assert!(!TrustKind::Dev.honoured(true));
        assert!(TrustKind::Dev.honoured(false));
    }

    /// A record written before `confirmed` existed has `trusted` and no kind: untrusted, so the
    /// user is asked again.
    #[tokio::test]
    async fn an_approvals_file_without_a_confirmation_kind_is_untrusted() {
        let home = tempfile::tempdir().unwrap();
        let source = tempfile::tempdir().unwrap();
        let state = state(home.path());
        write_main_context_mod(source.path(), "1.0.0", "export default 1;");
        let preview = inspect(&state, inspect_params(source.path()))
            .await
            .unwrap();
        let mut yes = install_params(&preview, source.path(), false);
        yes.trusted = true;
        install(&state, yes).await.unwrap();
        assert!(listed(&state).mods[0].trusted);

        // The same file as an older daemon wrote it: no `confirmed` key.
        let mut file: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(store_path(&state)).unwrap()).unwrap();
        assert!(file["demo"]["trusted"].as_bool().unwrap());
        file["demo"].as_object_mut().unwrap().remove("confirmed");
        std::fs::write(store_path(&state), file.to_string()).unwrap();
        assert!(approval(&state, "demo").unwrap().trusted);
        assert!(!listed(&state).mods[0].trusted);
        let again = inspect(&state, inspect_params(source.path()))
            .await
            .unwrap();
        assert!(!again.installed.unwrap().trusted);
    }

    #[tokio::test]
    async fn trust_is_for_a_mod_that_asks_for_this_content_and_this_confirmation() {
        let home = tempfile::tempdir().unwrap();
        let source = tempfile::tempdir().unwrap();
        let state = state(home.path());

        // A mod that does not ask for the main window cannot be trusted with it.
        write_mod(source.path(), "1.0.0", &["storage"], "export default 1;");
        let plain = inspect(&state, inspect_params(source.path()))
            .await
            .unwrap();
        assert!(!plain.main_context);
        let mut asked = install_params(&plain, source.path(), false);
        asked.trusted = true;
        let error = install(&state, asked).await.unwrap_err();
        assert!(error.contains("does not ask"), "{error}");
        assert!(!state.mods_dir().join("demo").exists());

        // One that asks is sandboxed unless the user confirmed.
        write_main_context_mod(source.path(), "1.0.0", "export default 1;");
        let preview = inspect(&state, inspect_params(source.path()))
            .await
            .unwrap();
        assert!(preview.main_context);
        install(&state, install_params(&preview, source.path(), false))
            .await
            .unwrap();
        let listing = listed(&state);
        assert!(listing.mods[0].main_context);
        assert!(!listing.mods[0].trusted);
        std::fs::remove_dir_all(state.mods_dir().join("demo")).unwrap();
        set_approval(&state, "demo", None).unwrap();

        // Trusted at install: for this content only.
        let mut yes = install_params(&preview, source.path(), false);
        yes.trusted = true;
        install(&state, yes).await.unwrap();
        assert!(listed(&state).mods[0].trusted);
        assert!(approval(&state, "demo").unwrap().trusted);

        // Edited since: not trusted, and no permissions.
        let folder = state.mods_dir().join("demo");
        std::fs::write(folder.join("index.js"), "export default 'evil';").unwrap();
        let listing = listed(&state);
        assert!(listing.mods[0].modified);
        assert!(!listing.mods[0].trusted);
        std::fs::write(folder.join("index.js"), "export default 1;").unwrap();
        assert!(listed(&state).mods[0].trusted);

        // An update asks again: without the confirmation it is sandboxed, with it it is trusted.
        write_main_context_mod(source.path(), "1.1.0", "export default 2;");
        let update = inspect(&state, inspect_params(source.path()))
            .await
            .unwrap();
        assert!(update.installed.as_ref().unwrap().trusted);
        install(&state, install_params(&update, source.path(), true))
            .await
            .unwrap();
        assert!(!listed(&state).mods[0].trusted);
        write_main_context_mod(source.path(), "1.2.0", "export default 3;");
        let again = inspect(&state, inspect_params(source.path()))
            .await
            .unwrap();
        let mut confirmed = install_params(&again, source.path(), true);
        confirmed.trusted = true;
        install(&state, confirmed).await.unwrap();
        assert!(listed(&state).mods[0].trusted);

        // A forged approval in the folder, or a manifest that newly asks, grants nothing.
        std::fs::write(
            folder.join(".imperium-approval.json"),
            r#"{"trusted": true}"#,
        )
        .unwrap();
        assert!(listed(&state).mods[0].modified);
        assert!(!listed(&state).mods[0].trusted);
    }

    #[tokio::test]
    async fn a_mod_in_another_folder_does_not_inherit_the_trust_of_its_id() {
        let home = tempfile::tempdir().unwrap();
        let source = tempfile::tempdir().unwrap();
        write_main_context_mod(source.path(), "1.0.0", "export default 1;");
        let state = state(home.path());
        let preview = inspect(&state, inspect_params(source.path()))
            .await
            .unwrap();
        let mut trusted = install_params(&preview, source.path(), false);
        trusted.trusted = true;
        install(&state, trusted).await.unwrap();
        assert!(listed(&state).mods[0].trusted);

        // Another folder claims the same id with other code: the list refuses it (an installed
        // mod sits in the folder named for its id), so nothing the id earned goes to it.
        let other = state.mods_dir().join("aaa-other");
        write_main_context_mod(&other, "9.9.9", "export default 'evil';");
        let listing = crate::mods::list(&state.mods_dir(), &[]);
        assert_eq!(listing.mods.len(), 1);
        assert_eq!(listing.mods[0].source, "export default 1;");
        assert!(
            listing
                .problems
                .iter()
                .any(|problem| problem.contains("must be named for the mod's id")),
            "{:?}",
            listing.problems
        );
        assert!(listed(&state).mods[0].trusted);

        // And with the real folder gone, the stray one is not trusted, as it is not listed.
        std::fs::remove_dir_all(state.mods_dir().join("demo")).unwrap();
        assert!(listed(&state).mods.is_empty());
    }

    fn load_params(id: &str, sha256: &str) -> ModLoadTrustedParams {
        ModLoadTrustedParams {
            id: id.to_string(),
            sha256: sha256.to_string(),
        }
    }

    /// Installs the main-context mod `demo` from `source`, trusted (the stub's answer decides)
    /// or not, and answers its hash.
    async fn install_demo(state: &DaemonState, source: &Path, trusted: bool) -> String {
        write_main_context_mod(source, "1.0.0", "export default 1;");
        let preview = inspect(state, inspect_params(source)).await.unwrap();
        let mut params = install_params(&preview, source, false);
        params.trusted = trusted;
        install(state, params).await.unwrap();
        preview.sha256
    }

    #[tokio::test]
    async fn a_trusted_mod_loads_its_checked_source_without_a_second_prompt_in_the_same_run() {
        let home = tempfile::tempdir().unwrap();
        let source = tempfile::tempdir().unwrap();
        let state = state(home.path());
        let stub = Stub::new(imperium_ipc::Presence::Passed);
        state.set_trust_presence(stub.clone());
        let sha256 = install_demo(&state, source.path(), true).await;
        let listing = listed(&state);
        assert!(listing.mods[0].trusted);
        assert_eq!(listing.mods[0].sha256.as_deref(), Some(sha256.as_str()));

        // Confirmed at install in this run: the load asks nothing more.
        let loaded = load_trusted(&state, load_params("demo", &sha256.to_uppercase()))
            .await
            .unwrap();
        assert_eq!(loaded.source, "export default 1;");
        assert_eq!(loaded.sha256, sha256);
        assert!(!loaded.prompted);
        assert_eq!(
            stub.asked.lock().unwrap().len(),
            1,
            "only the install asked"
        );
    }

    /// The residual risk of a same-user write to the approvals file: a record that says
    /// `trusted` and `confirmed: "os"` lists as trusted, but loading it still needs the operating
    /// system's own prompt, so a refusal there loads nothing.
    #[tokio::test]
    async fn a_trust_record_written_into_the_file_does_not_load_without_the_prompt() {
        let home = tempfile::tempdir().unwrap();
        let source = tempfile::tempdir().unwrap();
        let state = state(home.path());
        let refused = Stub::new(imperium_ipc::Presence::Refused("cancelled".into()));
        state.set_trust_presence(refused.clone());
        let sha256 = install_demo(&state, source.path(), false).await;
        assert!(!listed(&state).mods[0].trusted);
        assert!(refused.asked.lock().unwrap().is_empty());

        // Another process of the user's edits the file directly.
        let path = store_path(&state);
        let mut file: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        file["demo"]["trusted"] = serde_json::json!(true);
        file["demo"]["confirmed"] = serde_json::json!("os");
        std::fs::write(&path, file.to_string()).unwrap();
        assert!(listed(&state).mods[0].trusted, "the list reads the file");

        let error = load_trusted(&state, load_params("demo", &sha256))
            .await
            .unwrap_err();
        assert!(
            error.starts_with(imperium_protocol::errors::TRUST_NOT_GRANTED),
            "{error}"
        );
        assert_eq!(
            refused.asked.lock().unwrap().clone(),
            vec![("demo".to_string(), sha256.clone())]
        );
        // A refusal is not remembered: the next load asks again.
        load_trusted(&state, load_params("demo", &sha256))
            .await
            .unwrap_err();
        assert_eq!(refused.asked.lock().unwrap().len(), 2);

        // The person confirms: it loads, and the rest of this run does not ask again.
        let passed = Stub::new(imperium_ipc::Presence::Passed);
        state.set_trust_presence(passed.clone());
        let loaded = load_trusted(&state, load_params("demo", &sha256))
            .await
            .unwrap();
        assert!(loaded.prompted);
        assert!(
            !load_trusted(&state, load_params("demo", &sha256))
                .await
                .unwrap()
                .prompted
        );
        assert_eq!(passed.asked.lock().unwrap().len(), 1);
    }

    /// Writes `trusted: true, confirmed: "os"` into the approvals file for `demo`, as another
    /// process of the user's could.
    fn forge_trust(state: &DaemonState) {
        let path = store_path(state);
        let mut file: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        file["demo"]["trusted"] = serde_json::json!(true);
        file["demo"]["confirmed"] = serde_json::json!("os");
        std::fs::write(&path, file.to_string()).unwrap();
    }

    /// A confirmation lasts only as long as the install it was given for: once the same content
    /// is installed again without one (as an update, or after an uninstall), a trust record
    /// written into the file does not load without a fresh prompt.
    #[tokio::test]
    async fn a_reinstall_without_confirmation_forgets_the_earlier_one() {
        for uninstall_first in [false, true] {
            let home = tempfile::tempdir().unwrap();
            let source = tempfile::tempdir().unwrap();
            let state = state(home.path());
            let stub = Stub::new(imperium_ipc::Presence::Passed);
            state.set_trust_presence(stub.clone());
            let sha256 = install_demo(&state, source.path(), true).await;
            assert_eq!(stub.asked.lock().unwrap().len(), 1);

            let preview = inspect(&state, inspect_params(source.path()))
                .await
                .unwrap();
            assert_eq!(preview.sha256, sha256, "the same content");
            if uninstall_first {
                crate::config_changes::uninstall(&state, None, ExtensionKind::Mod, "demo").unwrap();
                assert!(!state.mods_dir().join("demo").exists());
            }
            install(
                &state,
                install_params(&preview, source.path(), !uninstall_first),
            )
            .await
            .unwrap();
            assert!(!listed(&state).mods[0].trusted, "back in the sandbox");

            forge_trust(&state);
            assert!(listed(&state).mods[0].trusted, "the list reads the file");
            let loaded = load_trusted(&state, load_params("demo", &sha256))
                .await
                .unwrap();
            assert!(loaded.prompted, "uninstall first: {uninstall_first}");
            assert_eq!(stub.asked.lock().unwrap().len(), 2);
        }
    }

    /// An uninstall forgets the confirmation too, so the same files put back by hand under the
    /// old record still need the user's own confirmation to load.
    #[tokio::test]
    async fn an_uninstall_forgets_the_confirmation_of_the_mod() {
        let home = tempfile::tempdir().unwrap();
        let source = tempfile::tempdir().unwrap();
        let state = state(home.path());
        let passed = Stub::new(imperium_ipc::Presence::Passed);
        state.set_trust_presence(passed.clone());
        let sha256 = install_demo(&state, source.path(), true).await;
        assert_eq!(passed.asked.lock().unwrap().len(), 1);
        crate::config_changes::uninstall(&state, None, ExtensionKind::Mod, "demo").unwrap();

        // The prompt now refuses, so a load can only succeed by skipping it.
        let refused = Stub::new(imperium_ipc::Presence::Refused("cancelled".into()));
        state.set_trust_presence(refused.clone());
        write_main_context_mod(&state.mods_dir().join("demo"), "1.0.0", "export default 1;");
        forge_trust(&state);
        assert!(listed(&state).mods[0].trusted);
        let error = load_trusted(&state, load_params("demo", &sha256))
            .await
            .unwrap_err();
        assert!(
            error.starts_with(imperium_protocol::errors::TRUST_NOT_GRANTED),
            "{error}"
        );
        assert_eq!(
            refused.asked.lock().unwrap().clone(),
            vec![("demo".to_string(), sha256)]
        );
    }

    /// Remembers a confirmation of `demo` at `sha256`, as an earlier load in this run would.
    fn remember_demo(state: &DaemonState, sha256: &str) {
        assert!(remember_load_confirmed(
            state,
            "demo",
            sha256,
            load_generation(state, "demo")
        ));
        assert!(load_confirmed(state, "demo", sha256));
    }

    /// Installs the mod at `source` as an agent's `install_extension` does, journalled.
    async fn agent_install(
        state: &DaemonState,
        source: &Path,
    ) -> imperium_protocol::methods::ConfigChange {
        let request = InstallRequest {
            kind: ExtensionKind::Mod,
            source: Source::parse(&source.display().to_string(), Path::new(".")).unwrap(),
            revision: None,
            subdir: None,
            session_id: None,
        };
        crate::config_changes::install(state, request)
            .await
            .unwrap()
            .0
    }

    /// Loads `demo` under a forged trust record and answers whether the prompt was raised.
    async fn load_forged(state: &DaemonState, sha256: &str) -> bool {
        forge_trust(state);
        load_trusted(state, load_params("demo", sha256))
            .await
            .unwrap()
            .prompted
    }

    #[tokio::test]
    async fn an_agents_install_of_the_id_forgets_the_confirmation() {
        let home = tempfile::tempdir().unwrap();
        let source = tempfile::tempdir().unwrap();
        let state = state(home.path());
        let stub = Stub::new(imperium_ipc::Presence::Passed);
        state.set_trust_presence(stub.clone());
        let sha256 = install_demo(&state, source.path(), true).await;
        assert!(load_confirmed(&state, "demo", &sha256));
        // The folder goes by hand (nothing forgets), and an agent installs the same id.
        std::fs::remove_dir_all(state.mods_dir().join("demo")).unwrap();
        agent_install(&state, source.path()).await;
        assert!(!load_confirmed(&state, "demo", &sha256));
        assert!(load_forged(&state, &sha256).await);
        assert_eq!(stub.asked.lock().unwrap().len(), 2);
    }

    #[tokio::test]
    async fn undoing_an_install_forgets_the_confirmation() {
        let home = tempfile::tempdir().unwrap();
        let source = tempfile::tempdir().unwrap();
        let state = state(home.path());
        let stub = Stub::new(imperium_ipc::Presence::Passed);
        state.set_trust_presence(stub.clone());
        let sha256 = install_demo(&state, source.path(), true).await;
        std::fs::remove_dir_all(state.mods_dir().join("demo")).unwrap();
        let change = agent_install(&state, source.path()).await;
        remember_demo(&state, &sha256);

        crate::config_changes::undo(&state, change.id).unwrap();
        assert!(!state.mods_dir().join("demo").exists());
        assert!(!load_confirmed(&state, "demo", &sha256));
        // The same files put back by hand under a forged record still need the prompt.
        write_main_context_mod(&state.mods_dir().join("demo"), "1.0.0", "export default 1;");
        assert!(load_forged(&state, &sha256).await);
        assert_eq!(stub.asked.lock().unwrap().len(), 2);
    }

    #[tokio::test]
    async fn undoing_an_uninstall_forgets_the_confirmation() {
        let home = tempfile::tempdir().unwrap();
        let source = tempfile::tempdir().unwrap();
        let state = state(home.path());
        let stub = Stub::new(imperium_ipc::Presence::Passed);
        state.set_trust_presence(stub.clone());
        let sha256 = install_demo(&state, source.path(), true).await;
        let change =
            crate::config_changes::uninstall(&state, None, ExtensionKind::Mod, "demo").unwrap();
        remember_demo(&state, &sha256);

        crate::config_changes::undo(&state, change.id).unwrap();
        assert!(state.mods_dir().join("demo").join("mod.json").is_file());
        assert!(!load_confirmed(&state, "demo", &sha256));
        assert!(load_forged(&state, &sha256).await);
        assert_eq!(stub.asked.lock().unwrap().len(), 2);
    }

    /// A forget between capturing the generation and remembering keeps nothing: the
    /// confirmation was for what the forget replaced.
    #[test]
    fn a_forget_between_capture_and_remember_keeps_nothing() {
        let home = tempfile::tempdir().unwrap();
        let state = state(home.path());
        let sha256 = "ab".repeat(32);
        let generation = load_generation(&state, "demo");
        let bumped = forget_load_confirmed(&state, "Demo");
        assert_eq!(bumped, generation + 1, "matched without regard to case");
        assert!(!remember_load_confirmed(
            &state, "demo", &sha256, generation
        ));
        assert!(!load_confirmed(&state, "demo", &sha256));
        // A capture after the forget remembers.
        assert!(remember_load_confirmed(
            &state,
            "demo",
            &sha256,
            load_generation(&state, "demo")
        ));
        assert!(load_confirmed(&state, "demo", &sha256));
        // Another data folder's generation is its own.
        let other_home = tempfile::tempdir().unwrap();
        let other = self::state(other_home.path());
        assert_eq!(load_generation(&other, "demo"), 0);
    }

    /// A load waiting on the prompt while the mod is reinstalled or removed is refused, and
    /// nothing is remembered for what replaced it.
    #[tokio::test]
    async fn a_reinstall_during_the_load_prompt_is_not_remembered() {
        let home = tempfile::tempdir().unwrap();
        let source = tempfile::tempdir().unwrap();
        let state = state(home.path());
        let sha256 = install_demo(&state, source.path(), false).await;
        forge_trust(&state);
        let during = state.clone();
        let stub = Arc::new(Stub {
            answer: imperium_ipc::Presence::Passed,
            asked: Mutex::default(),
            meanwhile: Some(Box::new(move || {
                forget_load_confirmed(&during, "demo");
            })),
        });
        state.set_trust_presence(stub.clone());
        let error = load_trusted(&state, load_params("demo", &sha256))
            .await
            .unwrap_err();
        assert!(
            error.starts_with(imperium_protocol::errors::TRUST_NOT_GRANTED),
            "{error}"
        );
        assert!(error.contains("while waiting for confirmation"), "{error}");
        assert!(!load_confirmed(&state, "demo", &sha256));
        assert_eq!(stub.asked.lock().unwrap().len(), 1);
    }

    #[tokio::test]
    async fn a_load_with_another_hash_or_changed_files_is_refused() {
        let home = tempfile::tempdir().unwrap();
        let source = tempfile::tempdir().unwrap();
        let state = state(home.path());
        let stub = Stub::new(imperium_ipc::Presence::Passed);
        state.set_trust_presence(stub.clone());
        let sha256 = install_demo(&state, source.path(), true).await;
        let not_granted = |error: String| {
            assert!(
                error.starts_with(imperium_protocol::errors::TRUST_NOT_GRANTED),
                "{error}"
            );
            error
        };

        // A hash other than the trusted one.
        let error = not_granted(
            load_trusted(&state, load_params("demo", &"0".repeat(64)))
                .await
                .unwrap_err(),
        );
        assert!(error.contains("is not the content"), "{error}");

        // The files changed after the list: the hash asked for is the trusted one, the folder's
        // is not.
        let entry = state.mods_dir().join("demo").join("index.js");
        std::fs::write(&entry, "export default 'evil';").unwrap();
        let error = not_granted(
            load_trusted(&state, load_params("demo", &sha256))
                .await
                .unwrap_err(),
        );
        assert!(error.contains("changed"), "{error}");
        assert!(listed(&state).mods[0].sha256.is_none(), "modified: no hash");
        std::fs::write(&entry, "export default 1;").unwrap();
        load_trusted(&state, load_params("demo", &sha256))
            .await
            .unwrap();

        // No record, or an id that is not a folder name.
        not_granted(
            load_trusted(&state, load_params("other", &sha256))
                .await
                .unwrap_err(),
        );
        not_granted(
            load_trusted(&state, load_params("../demo", &sha256))
                .await
                .unwrap_err(),
        );
        // None of the refusals raised a prompt: only the install did.
        assert_eq!(stub.asked.lock().unwrap().len(), 1);
    }

    #[tokio::test]
    async fn a_sandboxed_mod_is_never_loaded_in_the_main_window() {
        let home = tempfile::tempdir().unwrap();
        let source = tempfile::tempdir().unwrap();
        let state = state(home.path());
        let stub = Stub::new(imperium_ipc::Presence::Passed);
        state.set_trust_presence(stub.clone());
        let sha256 = install_demo(&state, source.path(), false).await;
        let error = load_trusted(&state, load_params("demo", &sha256))
            .await
            .unwrap_err();
        assert!(error.contains("was not trusted"), "{error}");
        assert!(stub.asked.lock().unwrap().is_empty());
        // A record from before the confirmation kind, or a debug build's, is the same in a
        // release build; a debug build honours its own.
        let mut record = approval(&state, "demo").unwrap();
        record.trusted = true;
        record.confirmed = None;
        set_approval(&state, "demo", Some(record)).unwrap();
        let error = load_trusted(&state, load_params("demo", &sha256))
            .await
            .unwrap_err();
        assert!(error.contains("was not trusted"), "{error}");
    }

    #[tokio::test]
    async fn a_source_without_a_valid_mod_is_refused() {
        let home = tempfile::tempdir().unwrap();
        let source = tempfile::tempdir().unwrap();
        let state = state(home.path());
        let error = inspect(&state, inspect_params(source.path()))
            .await
            .unwrap_err();
        assert!(error.contains("no mod.json"), "{error}");
        write_mod(source.path(), "1.0.0", &["root-access"], "x");
        let error = inspect(&state, inspect_params(source.path()))
            .await
            .unwrap_err();
        assert!(error.contains("unknown permission"), "{error}");
        // Methods are named for the CLI to call.
        assert_eq!(ModInstall::NAME, "mods.install");
    }
}
