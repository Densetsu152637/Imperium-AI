use super::*;

fn home() -> (tempfile::TempDir, Paths) {
    let home = tempfile::tempdir().unwrap();
    let paths = Paths::under(home.path());
    (home, paths)
}

fn entry(paths: &Paths, key: &str, env: &[(&str, &str)]) -> SettingState {
    let config = load(paths, None, owned(env)).unwrap();
    describe_key(&config, key).unwrap()
}

fn owned(env: &[(&str, &str)]) -> Vec<(String, String)> {
    env.iter()
        .map(|(name, value)| (name.to_string(), value.to_string()))
        .collect()
}

mod describe;
mod environment;
mod legacy_worktree;
mod migration;
mod set;
mod sync;
