//! `ph0-test-server <out-dir> [addr] [good-port] [impostor-port]`
//!
//! Writes `<out-dir>/server.json` (pin, ports) and `<out-dir>/server-cert.pem`, then serves until
//! killed. CI reads the pin from `server.json` and bakes it into the app build.

use std::path::PathBuf;

#[tokio::main]
async fn main() {
    let mut args = std::env::args().skip(1);
    let out = PathBuf::from(args.next().expect("usage: ph0-test-server <out-dir> [addr] [good] [impostor]"));
    let addr = args.next().unwrap_or_else(|| "127.0.0.1".into());
    let good: u16 = args.next().map_or(8443, |s| s.parse().expect("good port"));
    let impostor: u16 = args.next().map_or(8444, |s| s.parse().expect("impostor port"));

    let m = ph0_test_server::generate();
    let bound = ph0_test_server::bind(&addr, good, impostor)
        .await
        .expect("bind listeners");
    std::fs::create_dir_all(&out).expect("out dir");
    std::fs::write(out.join("server-cert.pem"), &m.cert_pem).expect("write cert");
    let info = serde_json::json!({
        "pin": m.pin,
        "addr": addr,
        "good_port": good,
        "impostor_port": impostor,
        "provider": ph0_core::PROVIDER_NAME,
    });
    std::fs::write(out.join("server.json"), info.to_string()).expect("write server.json");
    eprintln!("ph0-server: listening {addr}:{good} (good) {addr}:{impostor} (impostor) pin {}", m.pin);
    ph0_test_server::serve(&m, bound).await;
}
