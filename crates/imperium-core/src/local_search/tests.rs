use std::io::Write as _;
use std::net::{TcpListener, TcpStream};

use imperium_local::searxng_env::Serve;
use imperium_tools::CapClass;

mod manage;

use super::port::{lsof_listeners, tcp_listeners};
use super::processes::{start_mark, stat_start};
use super::*;

const TOKEN_HEADER: &str = "x-imperium-search-token";
/// What the stand-in server does ([`stand_in_server`]).
const MODE: &str = "IMPERIUM_FAKE_SEARCH";
/// A file it adds a line to at each start.
const STARTS: &str = "IMPERIUM_FAKE_SEARCH_STARTS";
const STAND_IN: &str = "local_search::tests::stand_in_server";

/// The search server of these tests: this test binary, started with this test's name and then
/// the launcher's own arguments, which the test harness reads as names of no test. It answers
/// as the launcher's gate does (`serve`, or `share` with the pinned servers' socket options), or
/// never listens (`silent`). In mode `walled` its engine google is paused. On the port of the mode
/// `silent on <port>` it never listens, and on that of `quit on <port>` it exits; on any other port
/// both serve.
#[test]
fn stand_in_server() {
    let Ok(mode) = std::env::var(MODE) else {
        return;
    };
    let args: Vec<String> = std::env::args().collect();
    let after = |option: &str| {
        args.iter()
            .position(|arg| arg == option)
            .and_then(|at| args.get(at + 1))
            .cloned()
            .unwrap_or_default()
    };
    let port = after("--port");
    if let Ok(path) = std::env::var(STARTS) {
        let mut file = std::fs::File::options()
            .create(true)
            .append(true)
            .open(path)
            .unwrap();
        writeln!(file, "{port}").unwrap();
    }
    println!("still loading the engines");
    // It never outlives a test run that went wrong by much.
    std::thread::spawn(|| {
        std::thread::sleep(Duration::from_secs(180));
        std::process::exit(9);
    });
    if mode == format!("quit on {port}") {
        println!("no reason given");
        std::process::exit(1);
    }
    if mode == "silent" || mode == format!("silent on {port}") {
        std::thread::sleep(Duration::from_secs(180));
        return;
    }
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_io()
        .build()
        .unwrap();
    let _entered = runtime.enter();
    let port = port.parse().unwrap();
    let bound = if mode == "share" {
        listen_beside_others(port)
    } else {
        TcpListener::bind(("127.0.0.1", port))
    };
    let listener = match bound {
        Ok(listener) => listener,
        Err(error) => {
            println!("could not listen: {error}");
            std::process::exit(1);
        }
    };
    let token = std::env::var("IMPERIUM_SEARCH_TOKEN").unwrap();
    loop {
        let (mut stream, _) = listener.accept().unwrap();
        let request = read_request(&mut stream);
        if request.starts_with("GET /healthz ") {
            answer(&mut stream, "200 OK", "OK");
        } else if !request.contains(&token) {
            answer(&mut stream, "401 Unauthorized", "unauthorized");
        } else if request.starts_with("GET /crash ") {
            println!("the engines are on fire");
            std::process::exit(3);
        } else if request.starts_with("GET /leave ") {
            // As when a server's worker dies: the process stays, and nobody listens.
            drop(listener);
            answer(&mut stream, "200 OK", "left");
            drop(stream);
            std::thread::sleep(Duration::from_secs(180));
            return;
        } else if mode == "walled" && request.starts_with("GET /imperium/suspensions ") {
            let google = r#"{"google": {"remaining_s": 86400, "reason": "CAPTCHA <b>"}}"#;
            answer(&mut stream, "200 OK", google);
        } else {
            answer(&mut stream, "200 OK", r#"{"results": []}"#);
        }
    }
}

/// A listener on `port` with the socket options of the pinned servers: another one with the same
/// options can listen on the port beside it. It needs a tokio runtime around it.
fn listen_beside_others(port: u16) -> std::io::Result<TcpListener> {
    let socket = tokio::net::TcpSocket::new_v4()?;
    socket.set_reuseaddr(true)?;
    #[cfg(unix)]
    socket.set_reuseport(true)?;
    socket.bind(([127, 0, 0, 1], port).into())?;
    let listener = socket.listen(16)?.into_std()?;
    listener.set_nonblocking(false)?;
    Ok(listener)
}

/// Answers every request to `listener` with `status`; the requests it got.
fn answer_all(listener: TcpListener, status: &'static str) -> Arc<Mutex<Vec<String>>> {
    let seen = Arc::new(Mutex::new(Vec::new()));
    let requests = Arc::clone(&seen);
    std::thread::spawn(move || {
        for mut stream in listener.incoming().flatten() {
            let request = read_request(&mut stream);
            requests.lock().unwrap().push(request);
            answer(&mut stream, status, "OK");
        }
    });
    seen
}

/// The head of a request.
fn read_request(stream: &mut TcpStream) -> String {
    let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
    let mut head = Vec::new();
    let mut byte = [0u8; 1];
    while !head.ends_with(b"\r\n\r\n") && stream.read(&mut byte).is_ok_and(|read| read == 1) {
        head.push(byte[0]);
    }
    String::from_utf8_lossy(&head).into_owned()
}

fn answer(stream: &mut TcpStream, status: &str, body: &str) {
    let _ = write!(
        stream,
        "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
}

/// A data folder with a SearXNG that looks installed.
struct Home {
    dir: tempfile::TempDir,
}

impl Home {
    fn new() -> Self {
        let home = Home {
            dir: tempfile::tempdir().unwrap(),
        };
        home.install(Serve::Granian);
        home
    }

    fn data(&self) -> &Path {
        self.dir.path()
    }

    fn install(&self, serve: Serve) -> Managed {
        let record = managed(serve);
        let folder = searxng_env::version_dir(self.data(), &record.commit);
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(
            searxng_env::launcher_path(self.data(), &record.commit),
            searxng_env::LAUNCHER,
        )
        .unwrap();
        std::fs::write(
            folder.join("managed.json"),
            serde_json::to_string(&record).unwrap(),
        )
        .unwrap();
        searxng_env::activate(self.data(), &record.commit).unwrap();
        record
    }

    /// The ports the stand-in was started on, in order.
    fn starts(&self) -> Vec<String> {
        std::fs::read_to_string(self.data().join("starts"))
            .unwrap_or_default()
            .lines()
            .map(str::to_owned)
            .collect()
    }

    /// The search server of this folder, with the stand-in in `mode`. The ports of `first`
    /// are chosen before free ones.
    fn search(&self, mode: &str, first: &[u16], timings: Timings) -> Arc<LocalSearch> {
        let first = Mutex::new(first.iter().copied().collect::<VecDeque<u16>>());
        let setup = Setup {
            timings,
            pick_port: Box::new(move || {
                let next = first.lock().unwrap().pop_front();
                next.map_or_else(free_port, Ok)
            }),
            stand_in: Some((
                std::env::current_exe().unwrap(),
                stand_in_args(),
                vec![
                    (MODE.into(), mode.into()),
                    (
                        STARTS.into(),
                        self.data().join("starts").to_string_lossy().into_owned(),
                    ),
                ],
            )),
            ..Setup::default()
        };
        Arc::new(LocalSearch::new(self.data().to_path_buf(), setup))
    }
}

fn managed(serve: Serve) -> Managed {
    Managed {
        mode: "native".into(),
        commit: searxng_env::pinned_commit().into(),
        python: searxng_env::pinned_python().into(),
        serve,
        archive_sha256: String::new(),
        launcher_sha256: String::new(),
        lock_sha256: String::new(),
        uv_version: String::new(),
        uv_source: "downloaded".into(),
    }
}

fn stand_in_args() -> Vec<OsString> {
    ["--exact", STAND_IN, "--nocapture", "--test-threads=1", "--"]
        .map(OsString::from)
        .to_vec()
}

/// Long enough for a busy machine, and never idle.
fn patient() -> Timings {
    Timings {
        first_start: Duration::from_secs(60),
        start: Duration::from_secs(60),
        idle: Duration::ZERO,
        window: Duration::from_secs(600),
    }
}

/// `GET path` with the token; the answer's body, empty when the server went away.
async fn get(endpoint: &LocalEndpoint, path: &str) -> String {
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    match client
        .get(format!("{}{path}", endpoint.base_url))
        .header(TOKEN_HEADER, &endpoint.token)
        .send()
        .await
    {
        Ok(answer) => answer.text().await.unwrap_or_default(),
        Err(_) => String::new(),
    }
}

/// Makes the running server crash and waits until the daemon has seen it.
async fn crash(search: &LocalSearch, endpoint: &LocalEndpoint) {
    get(endpoint, "/crash").await;
    let watch = {
        let state = search.state.lock().await;
        state.running.as_ref().expect("it ran").process.watch()
    };
    let ended = watch.ended_within(Duration::from_secs(30)).await;
    assert_eq!(ended, Some(Ended::Exited(Some(3))));
}

#[tokio::test(flavor = "multi_thread")]
async fn searches_at_the_same_time_start_the_server_once() {
    let home = Home::new();
    let search = home.search("serve", &[], patient());
    let handle = Arc::new(Handle(Arc::clone(&search)));
    let asked: Vec<_> = (0..8)
        .map(|_| {
            let handle = Arc::clone(&handle);
            tokio::spawn(async move { handle.endpoint().await })
        })
        .collect();
    let mut endpoints = Vec::new();
    for one in asked {
        endpoints.push(one.await.unwrap().unwrap());
    }
    assert_eq!(home.starts().len(), 1);
    assert!(endpoints.iter().all(|endpoint| *endpoint == endpoints[0]));
    assert_eq!(get(&endpoints[0], "/search").await, r#"{"results": []}"#);

    assert!(instance_path(home.data()).is_file(), "written down");
    search.shutdown().await;
    assert!(!instance_path(home.data()).exists(), "and forgotten");
    assert_eq!(get(&endpoints[0], "/search").await, "", "it was stopped");
    assert_eq!(search.endpoint().await.unwrap_err(), STOPPING);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_taken_port_is_tried_again_with_another() {
    let home = Home::new();
    // It listens and never answers.
    let taker = TcpListener::bind(("127.0.0.1", 0)).unwrap();
    let taken = taker.local_addr().unwrap().port();
    let search = home.search("serve", &[taken], patient());
    let endpoint = search.endpoint().await.unwrap();
    let starts = home.starts();
    assert_eq!(starts.len(), 2);
    assert_eq!(starts[0], taken.to_string());
    assert_eq!(endpoint.base_url, format!("http://127.0.0.1:{}", starts[1]));
    search.shutdown().await;
}

/// The server does not say that the port is taken: it bound the port beside the other program, or
/// it ended with other words. The system's table says it.
#[tokio::test(flavor = "multi_thread")]
async fn a_port_another_program_holds_is_left_whatever_the_server_says() {
    for (mode, answers) in [("silent", true), ("quit", false)] {
        let home = Home::new();
        let taker = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let taken = taker.local_addr().unwrap().port();
        // Kept, and never accepting, when it is not to answer.
        let _silent = if answers {
            answer_all(taker, "503 Service Unavailable");
            None
        } else {
            Some(taker)
        };
        let search = home.search(&format!("{mode} on {taken}"), &[taken], patient());
        let endpoint = search.endpoint().await.unwrap();
        let starts = home.starts();
        assert_eq!(starts.len(), 2, "{mode}");
        assert_eq!(starts[0], taken.to_string(), "{mode}");
        assert_eq!(endpoint.base_url, format!("http://127.0.0.1:{}", starts[1]));
        assert!(
            search.state.lock().await.failures.0.is_empty(),
            "a taken port is no failure of the server"
        );
        search.shutdown().await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_server_that_never_answers_is_stopped_and_its_log_shown() {
    let home = Home::new();
    let timings = Timings {
        first_start: Duration::from_secs(8),
        ..patient()
    };
    let search = home.search("silent", &[], timings);
    let error = search.endpoint().await.unwrap_err();
    assert!(error.contains("did not answer within 8 s"), "{error}");
    assert!(error.contains("still loading the engines"), "{error}");
    assert!(search.state.lock().await.running.is_none());
    assert!(!instance_path(home.data()).exists());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_crashed_server_starts_again_until_the_third_crash() {
    let home = Home::new();
    let search = home.search("serve", &[], patient());
    for start in 1..=MAX_FAILURES {
        let endpoint = search.endpoint().await.unwrap();
        assert_eq!(home.starts().len(), start);
        crash(&search, &endpoint).await;
    }
    for _ in 0..2 {
        let error = search.endpoint().await.unwrap_err();
        assert!(
            error.contains("failed 3 times within 10 minutes"),
            "{error}"
        );
        assert!(error.contains("the engines are on fire"), "{error}");
    }
    assert_eq!(home.starts().len(), MAX_FAILURES, "no further start");
}

#[test]
fn only_failures_close_together_count() {
    let window = Duration::from_secs(600);
    let begin = Instant::now();
    let at = |seconds| begin + Duration::from_secs(seconds);
    let mut spread = Failures::default();
    for minute in 0..10 {
        assert!(!spread.note(at(minute * 301), window), "{minute}");
    }
    let mut close = Failures::default();
    assert!(!close.note(at(0), window));
    assert!(!close.note(at(300), window));
    assert!(close.note(at(599), window));
}

/// `web_search` with the provider `local`, as the daemon builds it.
fn web_of(search: &Arc<LocalSearch>) -> imperium_web::Web {
    let instance: Arc<dyn LocalInstance> = Arc::new(Handle(Arc::clone(search)));
    let config = imperium_web::SearchConfig {
        local: Some(&instance),
        searxng_url: "",
        api_key: &|_: &str| None,
    };
    imperium_web::Web::new(imperium_web::SearchProviders::default().build("local", &config))
}

/// Another program took the port and answers everything with 200, `/healthz` included.
#[tokio::test(flavor = "multi_thread")]
async fn a_program_squatting_the_port_never_gets_the_token() {
    let home = Home::new();
    let squatter = TcpListener::bind(("127.0.0.1", 0)).unwrap();
    let port = squatter.local_addr().unwrap().port();
    let seen = answer_all(squatter, "200 OK");
    // The server never gets to listen, so the squatter is all there is on the port.
    let search = home.search("silent", &[port], patient());
    let error = web_of(&search)
        .search("rust", 5)
        .await
        .unwrap_err()
        .to_string();
    assert_eq!(error, SQUATTED);
    assert!(error.contains("another program is listening on the port local search chose"));

    let seen = seen.lock().unwrap().clone();
    assert!(!seen.is_empty(), "it was asked for its health");
    for request in &seen {
        assert!(request.starts_with("GET /healthz "), "{request}");
        assert!(
            !request.to_ascii_lowercase().contains(TOKEN_HEADER),
            "{request}"
        );
    }
    assert!(search.state.try_lock().unwrap().running.is_none());
    assert!(!instance_path(home.data()).exists(), "it was stopped");
}

/// Another program joins the port of a server that runs well: both listen, and the system hands
/// each of them a part of the connections.
#[tokio::test(flavor = "multi_thread")]
async fn a_program_that_joins_the_port_later_never_gets_the_token() {
    let home = Home::new();
    let search = home.search("share", &[], patient());
    let web = web_of(&search);
    assert!(web.search("rust", 5).await.unwrap().is_empty());
    let port = home.starts()[0].parse().unwrap();

    let seen = answer_all(listen_beside_others(port).unwrap(), "200 OK");
    let error = web.search("rust", 5).await.unwrap_err().to_string();
    assert_eq!(error, SQUATTED);
    assert!(
        search.state.lock().await.running.is_none(),
        "it was stopped"
    );

    // The next search goes to a server on another port.
    assert!(web.search("rust", 5).await.unwrap().is_empty());
    let starts = home.starts();
    assert_eq!(starts.len(), 2);
    assert_ne!(starts[0], starts[1]);
    assert!(
        seen.lock().unwrap().is_empty(),
        "it was sent nothing at all"
    );
    search.shutdown().await;
}

/// The server's process still runs, but nobody listens on its port, so any program could.
#[tokio::test(flavor = "multi_thread")]
async fn a_server_that_no_longer_listens_is_replaced_and_counts_as_failed() {
    let home = Home::new();
    let search = home.search("serve", &[], patient());
    let first = search.endpoint().await.unwrap();
    assert_eq!(get(&first, "/leave").await, "left");
    let second = search.endpoint().await.unwrap();
    assert_ne!(first.token, second.token);
    assert_eq!(home.starts().len(), 2);
    assert_eq!(search.state.lock().await.failures.0.len(), 1);
    search.shutdown().await;
}

#[test]
fn a_port_belongs_to_the_process_that_listens_on_it() {
    let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
    let port = listener.local_addr().unwrap().port();
    let own = Member::now(std::process::id()).unwrap();
    assert!(matches!(port_use(port, &own), PortUse::Own(members) if members[0] == own));
    let commit = searxng_env::pinned_commit();
    let other = Left::start(Vec::new(), commit);
    let root = Member::now(other.instance.pid).unwrap();
    assert_eq!(port_use(port, &root), PortUse::Foreign);
    let gone = Member {
        started: "1".into(),
        ..own.clone()
    };
    assert_eq!(port_use(port, &gone), PortUse::NotHeld);
    drop(listener);
    assert_eq!(port_use(port, &own), PortUse::NotHeld, "nobody listens");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_server_nobody_uses_stops_and_starts_again_when_needed() {
    let home = Home::new();
    let timings = Timings {
        idle: Duration::from_millis(500),
        ..patient()
    };
    let search = home.search("serve", &[], timings);
    search.endpoint().await.unwrap();
    let deadline = Instant::now() + Duration::from_secs(60);
    while search.state.lock().await.running.is_some() {
        assert!(Instant::now() < deadline, "it never stopped");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    search.endpoint().await.unwrap();
    assert_eq!(home.starts().len(), 2);
    search.shutdown().await;
}

#[tokio::test]
async fn without_an_install_it_says_so_and_starts_nothing() {
    let home = tempfile::tempdir().unwrap();
    let handle = Handle(LocalSearch::of(home.path()));
    let error = handle.endpoint().await.unwrap_err().to_string();
    assert_eq!(error, NOT_INSTALLED);
    assert!(error.contains("local search is not installed"));
    assert!(!searxng_env::run_dir(home.path()).exists());
}

// ---- the command --------------------------------------------------------------------------

#[test]
fn the_command_is_the_installs_python_isolated_and_the_launcher_by_its_absolute_path() {
    let home = tempfile::tempdir().unwrap();
    for (serve, name) in [(Serve::Granian, "granian"), (Serve::Waitress, "waitress")] {
        let (program, args) = command_line(home.path(), &managed(serve), 4711, "00ff");
        let install = home
            .path()
            .join("runtimes")
            .join("searxng")
            .join(&searxng_env::pinned_commit()[..12]);
        let python = if cfg!(windows) {
            install.join("venv").join("Scripts").join("python.exe")
        } else {
            install.join("venv").join("bin").join("python")
        };
        let launcher = install.join("imperium_searxng.py");
        assert!(launcher.is_absolute());
        assert_eq!(program, python);
        let expected: [OsString; 8] = [
            "-I".into(),
            launcher.into(),
            "--serve".into(),
            name.into(),
            "--port".into(),
            "4711".into(),
            "--imperium-launch".into(),
            "00ff".into(),
        ];
        assert_eq!(args, expected);
    }
}

#[test]
fn it_runs_as_a_unit_of_the_search_class() {
    let scope = CapScope::default();
    let spec = run_spec(&scope);
    assert_eq!(spec.class, CapClass::Search);
    assert_eq!(spec.class.as_str(), "search");
}

#[test]
fn the_server_gets_no_variable_it_does_not_need() {
    let vars = [
        "PATH",
        "HTTPS_PROXY",
        "PYTHONPATH",
        "GITHUB_TOKEN",
        "UV_INDEX",
    ]
    .map(|name| (name.to_owned(), "v".to_owned()));
    let names: Vec<String> = child_env(vars).into_iter().map(|(name, _)| name).collect();
    assert_eq!(names, ["PATH", "HTTPS_PROXY"]);
}

#[test]
fn a_taken_port_is_told_from_the_servers_last_words() {
    for log in [
        "OSError: [Errno 98] Address already in use",
        "Address already in use (os error 48)",
        "OSError: [WinError 10048] Nur eine Verwendung",
        "An attempt was made to access a socket (os error 10013)",
        "PermissionError: [WinError 10013] Zugriff verweigert",
    ] {
        assert!(says_address_in_use(log), "{log}");
    }
    assert!(!says_address_in_use("ImportError: no module named searx"));
}

// ---- what the system says -----------------------------------------------------------------

#[test]
fn a_process_start_is_read_past_any_name() {
    let rest = "S 1 2 3 4 5 6 7 8 9 10 11 12 13 14 15 16 17 18 4242 20";
    assert_eq!(stat_start(&format!("7 (a) b ( c) {rest}")), Some(4242));
    assert_eq!(
        stat_start(&format!("7 (x) {}", rest.replace('S', "Z"))),
        None
    );
}

#[test]
fn listeners_are_read_from_the_kernels_table() {
    let local = format!("{:08X}", u32::from_ne_bytes([127, 0, 0, 1]));
    let table = format!(
        "  sl  local_address rem_address   st tx_queue rx_queue tr tm->when retrnsmt   uid  timeout inode\n   \
         0: {local}:1F90 00000000:0000 0A 00000000:00000000 00:00000000 00000000  1000        0 555 1 0\n   \
         1: 00000000:1F90 00000000:0000 0A 00000000:00000000 00:00000000 00000000  1001        0 556 1 0\n   \
         2: {local}:1F90 {local}:A000 01 00000000:00000000 00:00000000 00000000  1000        0 557 1 0\n   \
         3: {local}:0050 00000000:0000 0A 00000000:00000000 00:00000000 00000000  0        0 558 1 0\n"
    );
    assert_eq!(
        tcp_listeners(&table, 8080),
        Some(vec![
            (std::net::Ipv4Addr::LOCALHOST, 555),
            (std::net::Ipv4Addr::UNSPECIFIED, 556),
        ])
    );
    assert_eq!(tcp_listeners("head\nnonsense\n", 8080), None);
}

#[test]
fn listeners_are_read_from_lsof() {
    assert_eq!(
        lsof_listeners("p12\nf5\nn127.0.0.1:80\nf6\nn*:80\np13\nf3\nn127.0.0.1:80\n"),
        [
            (Some(12), "127.0.0.1:80".to_owned()),
            (Some(12), "*:80".to_owned()),
            (Some(13), "127.0.0.1:80".to_owned()),
        ]
    );
    assert!(lsof_listeners("").is_empty());
}

// ---- the leftover sweep -------------------------------------------------------------------

/// A server a killed daemon left: a process that is not stopped with the test's daemon.
struct Left {
    child: std::process::Child,
    instance: Instance,
}

impl Left {
    /// The stand-in with `args` after its own, and the record of it as `serve`'s launch.
    fn start(args: Vec<OsString>, commit: &str) -> Self {
        let child = std::process::Command::new(std::env::current_exe().unwrap())
            .args(stand_in_args())
            .args(args)
            .env(MODE, "silent")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        // Give the process table a moment to show it.
        std::thread::sleep(Duration::from_millis(300));
        let instance = Instance {
            pid: child.id(),
            started: start_mark(child.id()).expect("it runs"),
            launch_id: "00ff".into(),
            commit: commit.into(),
            port: 4711,
        };
        Left { child, instance }
    }

    fn runs(&mut self) -> bool {
        self.child.try_wait().unwrap().is_none()
    }
}

impl Drop for Left {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// Writes `instance` down as the last daemon's launch and sweeps.
fn sweep_for(data_dir: &Path, instance: &Instance) -> bool {
    std::fs::create_dir_all(searxng_env::run_dir(data_dir)).unwrap();
    instance.write(data_dir);
    assert!(instance_path(data_dir).is_file());
    let swept = sweep(data_dir);
    assert!(!instance_path(data_dir).exists(), "the record is gone");
    swept
}

#[test]
fn the_sweep_stops_only_the_launch_that_matches_in_every_part() {
    let home = tempfile::tempdir().unwrap();
    for serve in [Serve::Granian, Serve::Waitress] {
        let record = managed(serve);
        let (_, args) = command_line(home.path(), &record, 4711, "00ff");
        let mut left = Left::start(args, &record.commit);
        let right = left.instance.clone();
        for (what, wrong) in [
            (
                "a reused id: another start time",
                Instance {
                    started: "1".into(),
                    ..right.clone()
                },
            ),
            (
                "another launch",
                Instance {
                    launch_id: "00fe".into(),
                    ..right.clone()
                },
            ),
            (
                "no launch id",
                Instance {
                    launch_id: String::new(),
                    ..right.clone()
                },
            ),
            (
                "the launcher of another install",
                Instance {
                    commit: "0123456789".repeat(4),
                    ..right.clone()
                },
            ),
            (
                "another process id",
                Instance {
                    pid: std::process::id(),
                    ..right.clone()
                },
            ),
        ] {
            assert!(!sweep_for(home.path(), &wrong), "{what}");
            assert!(left.runs(), "{what}");
        }
        let elsewhere = tempfile::tempdir().unwrap();
        assert!(
            !sweep_for(elsewhere.path(), &right),
            "the launcher of another data folder"
        );
        assert!(left.runs());

        assert!(sweep_for(home.path(), &right), "{}", serve.name());
        assert!(left.child.wait().is_ok_and(|status| !status.success()));
    }
}

#[test]
fn the_sweep_leaves_a_process_of_the_same_name_without_the_marker() {
    let home = tempfile::tempdir().unwrap();
    let record = managed(Serve::Granian);
    let (_, mut args) = command_line(home.path(), &record, 4711, "00ff");
    args.truncate(6);
    let mut other = Left::start(args, &record.commit);
    let instance = other.instance.clone();
    assert!(!sweep_for(home.path(), &instance));
    assert!(other.runs());
}

#[test]
fn a_record_that_cannot_be_read_stops_nothing() {
    let home = tempfile::tempdir().unwrap();
    assert!(!sweep(home.path()), "no record");
    std::fs::create_dir_all(searxng_env::run_dir(home.path())).unwrap();
    std::fs::write(instance_path(home.path()), "{").unwrap();
    assert!(!sweep(home.path()));
    assert!(!instance_path(home.path()).exists());
}
