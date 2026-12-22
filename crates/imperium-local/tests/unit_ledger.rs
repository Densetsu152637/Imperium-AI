//! A server started through a Linux cap unit is written down while it is still the unit's
//! launcher, and takes the server's name when the launcher `exec`s it. The next daemon's sweep
//! still has to end it. Its own `main` plays the launcher, as the daemon's `limit` does, and
//! waits before the `exec` so the record is made under the launcher's name.

#[cfg(target_os = "linux")]
fn main() {
    let mut args = std::env::args_os().skip(1);
    if args.next().is_some_and(|arg| arg == "limit") {
        std::thread::sleep(std::time::Duration::from_secs(1));
        std::process::exit(imperium_limits::launcher::run(args.collect()));
    }
    a_unit_server_recorded_before_its_exec_is_swept();
}

#[cfg(not(target_os = "linux"))]
fn main() {}

#[cfg(target_os = "linux")]
fn a_unit_server_recorded_before_its_exec_is_swept() {
    use std::time::{Duration, Instant};

    use imperium_limits::{Caps, Class, Config, Launcher, Limits, UnitSpec};
    use imperium_local::ledger::{self, Started};

    let data = tempfile::tempdir().expect("data dir");
    let limits = Limits::new(Config {
        launcher: Some(Launcher {
            program: std::env::current_exe().expect("test binary"),
            args: vec!["limit".into()],
        }),
        ..Config::default()
    })
    .expect("units");
    let spec = UnitSpec {
        class: Class::Model,
        caps: Caps::default(),
        session: None,
        label: "ledger".into(),
    };
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("runtime")
        .block_on(async {
            let mut command = limits.command(spec, "sleep").expect("command");
            command.arg("30");
            let mut unit = command.spawn().expect("spawn");
            let comm = format!("/proc/{}/comm", unit.id());
            let name = || std::fs::read_to_string(&comm).expect("comm");
            assert_ne!(name().trim_end(), "sleep", "recorded before the exec");
            ledger::record(data.path(), unit.id(), Started::InUnit);

            let deadline = Instant::now() + Duration::from_secs(20);
            while name().trim_end() != "sleep" {
                assert!(Instant::now() < deadline, "the launcher never exec'd");
                std::thread::sleep(Duration::from_millis(20));
            }
            assert_eq!(ledger::sweep(data.path()), 1);
            tokio::time::timeout(Duration::from_secs(10), unit.ended())
                .await
                .expect("the server was ended");
        });
    println!("a unit server recorded before its exec is swept: ok");
}
