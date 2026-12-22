//! What the Hub's card tags say of each repository models were downloaded from. A file does not
//! carry its repository's tags, so a model only its tags mark as one without refusals would lose
//! the mark on download. The daemon reads the tags itself and records the reading before the
//! first byte arrives, so no file is ever there without it: not after a cancelled download, nor
//! one the daemon stopped in. Every scan of the model folders puts the readings back on the
//! models ([`mark`]).

use std::collections::BTreeMap;
use std::path::Path;

use imperium_local::scan::LocalModel;
use serde::{Deserialize, Serialize};

/// The record, in the data folder.
const RECORD: &str = "hub-card-tags.json";

/// What a repository's card tags said when a model was downloaded from it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum CardTags {
    /// Read, and nothing in them says the refusals were removed.
    Clear,
    /// Why the repository reads as a model whose refusals were removed.
    RefusalsRemoved(String),
    /// They could not be read, and why.
    Unread(String),
}

impl CardTags {
    /// Why a model from the repository is taken for one whose refusals were removed. Tags that
    /// were not read count too: the model may be marked, and nobody could tell.
    fn reason(&self) -> Option<String> {
        match self {
            CardTags::Clear => None,
            CardTags::RefusalsRemoved(why) => Some(why.clone()),
            CardTags::Unread(_) => Some(
                "its card tags could not be read when it was downloaded, so it is treated as one \
                 until it is downloaded again and they can be"
                    .into(),
            ),
        }
    }
}

/// The readings by repository, in lower case.
type Record = BTreeMap<String, CardTags>;

/// The record; empty when nothing was recorded yet.
fn load(data_dir: &Path) -> Result<Record, String> {
    let path = data_dir.join(RECORD);
    let unreadable = |error: String| format!("{} cannot be read: {error}", path.display());
    match std::fs::read(&path) {
        Ok(bytes) => serde_json::from_slice(&bytes).map_err(|error| unreadable(error.to_string())),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(Record::new()),
        Err(error) => Err(unreadable(error.to_string())),
    }
}

/// Records what the card tags of `repo` say. A mark stays once made, whatever a later reading
/// says: files downloaded while it stood may still be there. The caller serialises calls.
pub(crate) fn remember(data_dir: &Path, repo: &str, reading: CardTags) -> Result<(), String> {
    let mut all = load(data_dir)?;
    let key = repo.to_ascii_lowercase();
    if matches!(all.get(&key), Some(CardTags::RefusalsRemoved(_))) {
        return Ok(());
    }
    all.insert(key, reading);
    let path = data_dir.join(RECORD);
    let write = || {
        std::fs::create_dir_all(data_dir)?;
        let text = serde_json::to_vec_pretty(&all).map_err(std::io::Error::other)?;
        let staged = path.with_extension("json.tmp");
        std::fs::write(&staged, text)?;
        std::fs::rename(&staged, &path)
    };
    write().map_err(|error| format!("{} cannot be written: {error}", path.display()))
}

/// Puts what the record says of each scanned model's repository on the model. While the record
/// cannot be read, every model in `download_dir` is taken for a marked one.
pub(crate) fn mark(data_dir: &Path, download_dir: &Path, models: &mut [LocalModel]) {
    let recorded = load(data_dir);
    if let Err(error) = &recorded {
        tracing::warn!(%error, "the card tags of downloaded models are unknown");
    }
    for model in models {
        model.info.about.hub_mark = match &recorded {
            Ok(all) => repositories(model)
                .iter()
                .find_map(|repo| all.get(repo)?.reason()),
            Err(error) => model
                .path
                .starts_with(download_dir)
                .then(|| format!("the record of its card tags is lost: {error}")),
        };
    }
}

/// The repositories `model` may come from, in lower case: the one the scan read, and every two
/// folders in a row on its path. A download always lies under `<owner>/<name>`, but the scan
/// names other folders when the file is in a folder of the repository, or when a model folder
/// starts below the owner's.
fn repositories(model: &LocalModel) -> Vec<String> {
    let parts: Vec<String> = model
        .path
        .components()
        .map(|part| part.as_os_str().to_string_lossy().to_ascii_lowercase())
        .collect();
    model
        .repo
        .iter()
        .map(|repo| repo.to_ascii_lowercase())
        .chain(parts.windows(2).map(|pair| pair.join("/")))
        .collect()
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;
    use std::sync::Arc;
    use std::time::Duration;

    use axum::Router;
    use axum::extract::Path as UrlPath;
    use axum::http::StatusCode;
    use axum::response::IntoResponse;
    use axum::routing::get;
    use imperium_api::LocalModels;
    use imperium_local::gguf::GgufInfo;
    use imperium_local::scan::Format;
    use serde_json::json;

    use super::*;
    use crate::DaemonState;

    const TAGGED: &str = "a card tag says \"uncensored\"";

    fn model(path: PathBuf, repo: Option<&str>) -> LocalModel {
        LocalModel {
            id: "base-9b".into(),
            path,
            parts: 1,
            size_bytes: 1,
            info: GgufInfo::default(),
            mmproj: None,
            format: Format::Gguf,
            repo: repo.map(str::to_string),
        }
    }

    /// Why the model at `path` is marked, with `data` as the data folder.
    fn marked(data: &Path, path: PathBuf, repo: Option<&str>) -> Option<String> {
        let mut models = [model(path, repo)];
        mark(data, &data.join("models"), &mut models);
        models[0].refusals_removed()
    }

    #[test]
    fn a_reading_finds_the_model_wherever_the_scan_starts() {
        let data = tempfile::tempdir().unwrap();
        let data = data.path();
        remember(
            data,
            "Acme/Base-9B-GGUF",
            CardTags::RefusalsRemoved(TAGGED.into()),
        )
        .unwrap();
        let folder = data.join("models").join("acme").join("Base-9B-GGUF");
        for (path, repo) in [
            (folder.join("base-9b.gguf"), Some("acme/Base-9B-GGUF")),
            // In a folder of the repository, the scan names the wrong two folders.
            (
                folder.join("Q4").join("base-9b.gguf"),
                Some("Base-9B-GGUF/Q4"),
            ),
            // A model folder that is the repository's own names none.
            (folder.join("base-9b.gguf"), None),
            // The Hugging Face cache.
            (data.join("base-9b.gguf"), Some("acme/base-9b-gguf")),
        ] {
            assert_eq!(
                marked(data, path.clone(), repo).as_deref(),
                Some(TAGGED),
                "{path:?}"
            );
        }
        let other = data.join("models").join("acme").join("Other-GGUF");
        assert_eq!(
            marked(data, other.join("base-9b.gguf"), Some("acme/Other-GGUF")),
            None
        );
    }

    #[test]
    fn a_mark_stays_and_other_readings_give_way_to_the_next() {
        let data = tempfile::tempdir().unwrap();
        let data = data.path();
        let read = |reading: CardTags| {
            remember(data, "acme/m", reading).unwrap();
            marked(data, data.join("m.gguf"), Some("acme/m"))
        };
        assert_eq!(read(CardTags::Clear), None);
        let unread = read(CardTags::Unread("HTTP 500".into())).unwrap();
        assert!(
            unread.starts_with("its card tags could not be read"),
            "{unread}"
        );
        assert_eq!(read(CardTags::Clear), None);
        let mark = CardTags::RefusalsRemoved(TAGGED.into());
        assert_eq!(read(mark).as_deref(), Some(TAGGED));
        assert_eq!(read(CardTags::Clear).as_deref(), Some(TAGGED));
        let unread = CardTags::Unread("HTTP 500".into());
        assert_eq!(read(unread).as_deref(), Some(TAGGED));
    }

    #[test]
    fn an_unreadable_record_marks_what_was_downloaded_and_is_not_replaced() {
        let data = tempfile::tempdir().unwrap();
        let data = data.path();
        std::fs::write(data.join(RECORD), "{").unwrap();
        let downloaded = data
            .join("models")
            .join("acme")
            .join("m")
            .join("base-9b.gguf");
        let why = marked(data, downloaded, Some("acme/m")).unwrap();
        assert!(
            why.starts_with("the record of its card tags is lost"),
            "{why}"
        );
        assert_eq!(marked(data, data.join("own").join("m.gguf"), None), None);
        assert!(remember(data, "acme/m", CardTags::Clear).is_err());
        assert_eq!(std::fs::read(data.join(RECORD)).unwrap(), b"{");
    }

    /// A Hub where each repository `acme/<name>-GGUF` holds `<name>-Q4_K_M.gguf`, an empty
    /// header. `Marked` has the card tag "uncensored", and the tags of `Untold` cannot be read.
    async fn fake_hub() -> String {
        let header = || {
            let mut bytes = b"GGUF".to_vec();
            bytes.extend(3u32.to_le_bytes());
            bytes.extend([0; 16]);
            bytes
        };
        let info = |UrlPath((_, name)): UrlPath<(String, String)>| async move {
            match name.as_str() {
                "Marked-GGUF" => {
                    axum::Json(json!({"tags": ["gguf", "uncensored"]})).into_response()
                }
                "Untold-GGUF" => StatusCode::INTERNAL_SERVER_ERROR.into_response(),
                _ => axum::Json(json!({"tags": ["gguf"]})).into_response(),
            }
        };
        let tree = move |UrlPath((_, name, _)): UrlPath<(String, String, String)>| async move {
            let file = format!("{}-Q4_K_M.gguf", name.trim_end_matches("-GGUF"));
            axum::Json(json!([{"type": "file", "path": file, "size": header().len()}]))
        };
        let app: Router = Router::new()
            .route("/api/models/{owner}/{name}", get(info))
            .route("/api/models/{owner}/{name}/tree/{revision}", get(tree))
            .route(
                "/{owner}/{name}/resolve/{revision}/{*path}",
                get(move || async move { header() }),
            );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        tokio::spawn(async move { axum::serve(listener, app).await });
        url
    }

    fn daemon(home: &Path, hub: &str) -> Arc<DaemonState> {
        let mut settings =
            imperium_config::Config::from_layers([imperium_config::Layer::defaults()])
                .settings()
                .unwrap();
        settings.models.local.enabled = true;
        let state = DaemonState::new(imperium_config::Paths::under(home), settings, None);
        state.use_hub(imperium_local::hf::Hub::new(hub, None));
        state
    }

    /// Downloads the one model of `repo` and returns how its job ended.
    async fn download(state: &Arc<DaemonState>, repo: &str) -> (String, Option<String>) {
        let params = serde_json::from_value(json!({"repo": repo})).unwrap();
        let job = crate::downloads::start(Arc::clone(state), params)
            .await
            .unwrap();
        tokio::time::timeout(Duration::from_secs(20), async {
            loop {
                let jobs = state.downloads().list();
                let now = jobs.iter().find(|now| now.job_id == job.job_id).unwrap();
                if now.state != "running" {
                    return (now.state.clone(), now.message.clone());
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("the download ends")
    }

    /// Why the model `id` is marked: in the listing, and as a session's auto mode asks before it
    /// lets a model classify (the supervisor is what a session is given), which must agree.
    fn flag(state: &DaemonState, id: &str) -> Option<String> {
        let listing = state.local_models();
        let row = listing.models.iter().find(|row| row.id == id).unwrap();
        let supervisor = state.local_supervisor().unwrap();
        let asked = LocalModels::refusals_removed(&*supervisor, id);
        assert_eq!(row.refusals_removed, asked, "{id}");
        asked
    }

    #[tokio::test]
    async fn a_model_only_its_card_tags_mark_stays_marked_once_downloaded() {
        let home = tempfile::tempdir().unwrap();
        let hub = fake_hub().await;
        let state = daemon(home.path(), &hub);
        // The first download starts the local runtime; the others scan again.
        for name in ["Marked", "Untold", "Clean"] {
            let (ended, message) = download(&state, &format!("acme/{name}-GGUF")).await;
            assert_eq!(ended, "done", "{name}: {message:?}");
        }
        let check = |state: &DaemonState| {
            assert_eq!(flag(state, "Marked-Q4_K_M").as_deref(), Some(TAGGED));
            let untold = flag(state, "Untold-Q4_K_M").unwrap();
            assert!(
                untold.starts_with("its card tags could not be read"),
                "{untold}"
            );
            assert_eq!(flag(state, "Clean-Q4_K_M"), None);
        };
        check(&state);
        // A daemon started later reads the record.
        let restarted = daemon(home.path(), &hub);
        restarted.rescan_local_models();
        check(&restarted);
    }

    #[tokio::test]
    async fn nothing_is_downloaded_when_the_reading_cannot_be_recorded() {
        let home = tempfile::tempdir().unwrap();
        let state = daemon(home.path(), &fake_hub().await);
        std::fs::create_dir_all(state.data_dir()).unwrap();
        std::fs::write(state.data_dir().join(RECORD), "{").unwrap();
        let (ended, message) = download(&state, "acme/Marked-GGUF").await;
        assert_eq!(ended, "failed");
        assert!(message.unwrap().contains(RECORD));
        let folder = crate::downloads::destination(&state, "acme/Marked-GGUF");
        assert!(!folder.join("Marked-Q4_K_M.gguf").exists());
    }
}
