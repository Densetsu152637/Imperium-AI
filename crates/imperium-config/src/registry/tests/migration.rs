use super::*;

fn user_text(paths: &Paths) -> String {
    std::fs::read_to_string(paths.user_config_file()).unwrap_or_default()
}

fn switch(paths: &Paths) -> bool {
    load(paths, None, [])
        .unwrap()
        .settings()
        .unwrap()
        .models
        .local
        .enabled
}

#[test]
fn the_migration_writes_the_switch_once_on_for_an_existing_setup_and_off_for_a_new_one() {
    // An existing user with a model folder: on, written once.
    let (_home, paths) = home();
    std::fs::create_dir_all(paths.config_dir()).unwrap();
    std::fs::write(
        paths.user_config_file(),
        "[models]\nfolders = ['/models']\n",
    )
    .unwrap();
    assert_eq!(migrate_local_switch(&paths, []).unwrap(), Some(true));
    let written = user_text(&paths);
    assert!(written.contains("enabled = true"), "{written}");
    assert!(written.contains("migrated = true"), "{written}");
    assert_eq!(migrate_local_switch(&paths, []).unwrap(), None, "runs once");
    assert_eq!(user_text(&paths), written, "the second run changes nothing");
    assert!(switch(&paths));

    // A new user: off, written, and nothing turns it on afterwards.
    let (_home, paths) = home();
    assert_eq!(migrate_local_switch(&paths, []).unwrap(), Some(false));
    assert!(user_text(&paths).contains("enabled = false"));
    assert!(!switch(&paths));
    // After the migration, nothing is inferred: a model folder or download folder added
    // later leaves the switch off, and so does removing the switch.
    set_user_setting(
        &paths,
        "models.folders",
        &serde_json::json!(["/models"]),
        [],
    )
    .unwrap();
    assert!(!switch(&paths), "a folder does not turn local models on");
    set_user_setting(&paths, "models.local.enabled", &serde_json::json!(true), []).unwrap();
    assert!(switch(&paths));
    set_user_setting(&paths, "models.local.enabled", &serde_json::Value::Null, []).unwrap();
    assert!(!switch(&paths), "unset means off once migrated");
    let state = entry(&paths, "models.local.enabled", &[]);
    assert_eq!(state.value, serde_json::Value::Bool(false));
    assert_eq!(migrate_local_switch(&paths, []).unwrap(), None);

    // An explicit value is kept; only the marker is recorded.
    let (_home, paths) = home();
    std::fs::create_dir_all(paths.config_dir()).unwrap();
    std::fs::write(
        paths.user_config_file(),
        "[models]\nfolders = ['/models']\n[models.local]\nenabled = false\n",
    )
    .unwrap();
    assert_eq!(migrate_local_switch(&paths, []).unwrap(), None);
    assert!(!switch(&paths));
    assert!(user_text(&paths).contains("migrated = true"));
}

#[test]
fn a_download_folder_with_models_counts_as_an_existing_setup() {
    let (_home, paths) = home();
    let models = paths.data_dir().join("models").join("owner").join("repo");
    std::fs::create_dir_all(&models).unwrap();
    assert_eq!(migrate_local_switch(&paths, []).unwrap(), Some(true));
    assert!(switch(&paths));
    // An empty one does not.
    let (_home, paths) = home();
    std::fs::create_dir_all(paths.data_dir().join("models")).unwrap();
    assert_eq!(migrate_local_switch(&paths, []).unwrap(), Some(false));
}
