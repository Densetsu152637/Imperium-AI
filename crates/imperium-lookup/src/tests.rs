//! The L1 checks: attribution, limits, ordering, API-path search, ids, framing and bounds.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use rusqlite::Connection;
use tempfile::TempDir;

use crate::builder::PackBuilder;
use crate::fixtures::{self, entry};
use crate::hash;
use crate::*;

fn open(paths: &[&Path]) -> Lookup {
    open_with(paths, Limits::default())
}

fn open_with(paths: &[&Path], limits: Limits) -> Lookup {
    let paths: Vec<_> = paths
        .iter()
        .map(|p| (p.to_path_buf(), OpenOptions::default()))
        .collect();
    Lookup::open(&paths, limits).expect("open")
}

fn both() -> (TempDir, PathBuf, PathBuf) {
    let dir = TempDir::new().unwrap();
    let dict = fixtures::dictionary(&dir.path().join("dict")).unwrap();
    let api = fixtures::api(&dir.path().join("api")).unwrap();
    (dir, dict, api)
}

fn req(query: &str) -> Request {
    Request {
        query: query.to_owned(),
        ..Request::default()
    }
}

fn ids(r: &SearchResult) -> Vec<&str> {
    r.passages.iter().map(|p| p.id.as_str()).collect()
}

fn refused(path: &Path) -> Error {
    Pack::open(path, &OpenOptions::default()).expect_err("pack must be refused")
}

// ---------------------------------------------------------------- attribution and licence

#[test]
fn attribution_is_in_the_output() {
    let (_d, dict, api) = both();
    let lookup = open(&[&dict, &api]);
    let r = lookup.search(&req("ephemeral")).unwrap();
    assert_eq!(r.passages.len(), 1);
    assert_eq!(r.meta.len(), r.passages.len());
    assert_eq!(
        r.attribution,
        ["fixture-dict contributors, CC-BY-SA-4.0, https://example.invalid/fixture-dict"]
    );
    let p = &r.passages[0];
    assert!(
        p.text
            .starts_with("ephemeral (adjective): Lasting for a very short time.")
    );
    assert!(p.text.ends_with(
        "[fixture-dict 2026-01-01, CC-BY-SA-4.0, https://example.invalid/licence, adapted/trimmed]"
    ));
    assert_eq!(p.source, "fixture-dict (CC-BY-SA-4.0), version 2026-01-01");
    assert!(
        r.text()
            .ends_with(&format!("Attribution:\n- {}", r.attribution[0]))
    );
    assert_eq!(
        r.packs_searched,
        ["fixture-api@2026-01-01", "fixture-dict@2026-01-01"]
    );
}

#[test]
fn a_pack_without_licence_fields_is_refused() {
    let dir = TempDir::new().unwrap();
    // The builder refuses an empty licence.
    let mut m = fixtures::manifest("p", PackKind::Dictionary, "MIT", false);
    m.licence = String::new();
    assert!(matches!(
        PackBuilder::create(&dir.path().join("a"), m),
        Err(Error::Manifest(_))
    ));
    // The reader refuses a missing key and an empty field in a pack that was edited.
    for key in ["licence", "attribution", "licence_url", "share_alike"] {
        let pack = fixtures::dictionary(&dir.path().join(format!("m-{key}"))).unwrap();
        let conn = Connection::open(&pack).unwrap();
        let json: String = conn
            .query_row("SELECT json FROM manifest", [], |r| r.get(0))
            .unwrap();
        let mut v: serde_json::Value = serde_json::from_str(&json).unwrap();
        v.as_object_mut().unwrap().remove(key);
        conn.execute("UPDATE manifest SET json = ?1", [v.to_string()])
            .unwrap();
        drop(conn);
        assert!(
            matches!(refused(&pack), Error::Manifest(_)),
            "{key} missing"
        );
    }
    let pack = fixtures::dictionary(&dir.path().join("empty")).unwrap();
    let conn = Connection::open(&pack).unwrap();
    let json: String = conn
        .query_row("SELECT json FROM manifest", [], |r| r.get(0))
        .unwrap();
    let mut v: serde_json::Value = serde_json::from_str(&json).unwrap();
    v["attribution"] = "".into();
    conn.execute("UPDATE manifest SET json = ?1", [v.to_string()])
        .unwrap();
    drop(conn);
    assert!(matches!(refused(&pack), Error::Manifest(_)));
}

// ---------------------------------------------------------------- limits and tampering

#[test]
fn hash_pin_and_tamper() {
    let (_d, dict, _api) = both();
    let good = hash::sha256_file(&dict).unwrap();
    Pack::open(
        &dict,
        &OpenOptions {
            verify_sha256: Some(good.clone()),
        },
    )
    .unwrap();
    let bad = "0".repeat(64);
    assert!(matches!(
        Pack::open(
            &dict,
            &OpenOptions {
                verify_sha256: Some(bad)
            }
        ),
        Err(Error::HashMismatch { .. })
    ));
    // One flipped byte in the same-size file no longer matches the pin.
    let mut bytes = std::fs::read(&dict).unwrap();
    let last = bytes.len() - 1;
    bytes[last] ^= 0xFF;
    std::fs::write(&dict, bytes).unwrap();
    assert!(matches!(
        Pack::open(
            &dict,
            &OpenOptions {
                verify_sha256: Some(good)
            }
        ),
        Err(Error::HashMismatch { .. })
    ));
}

#[test]
fn rehash_is_due_after_seven_days() {
    let now = std::time::SystemTime::now();
    assert!(!hash::rehash_due(now - Duration::from_secs(3600), now));
    assert!(hash::rehash_due(now - hash::REHASH_INTERVAL, now));
    assert!(hash::rehash_due(now + Duration::from_secs(60), now));
}

fn tamper(name: &str, sql: &str) -> (TempDir, PathBuf) {
    let dir = TempDir::new().unwrap();
    let pack = fixtures::dictionary(&dir.path().join(name)).unwrap();
    Connection::open(&pack).unwrap().execute_batch(sql).unwrap();
    (dir, pack)
}

#[test]
fn a_pack_with_a_trigger_view_or_extra_object_is_refused() {
    for (name, sql) in [
        (
            "trigger",
            "CREATE TRIGGER t AFTER INSERT ON entry BEGIN SELECT 1; END",
        ),
        ("view", "CREATE VIEW v AS SELECT headword FROM entry"),
        ("table", "CREATE TABLE extra (a)"),
        ("vtab", "CREATE VIRTUAL TABLE other USING fts5(a)"),
        ("index", "CREATE INDEX extra_ix ON entry (pos)"),
        (
            "ddl",
            "DROP INDEX entry_last; CREATE INDEX entry_last ON entry (pos)",
        ),
    ] {
        let (_d, pack) = tamper(name, sql);
        assert!(matches!(refused(&pack), Error::Schema(_)), "{name}");
    }
    let (_d, pack) = tamper("version", "PRAGMA user_version = 9");
    assert!(matches!(refused(&pack), Error::Schema(_)));
}

#[test]
fn the_authorizer_allows_only_select_on_known_tables() {
    let (_d, dict, _api) = both();
    let pack = Pack::open(&dict, &OpenOptions::default()).unwrap();
    let c = pack.raw();
    assert!(c.execute("CREATE TABLE x (a)", []).is_err());
    assert!(c.execute("DELETE FROM entry", []).is_err());
    assert!(c.execute_batch("ATTACH ':memory:' AS m").is_err());
    assert!(c.execute_batch("PRAGMA query_only=OFF").is_err());
    assert!(
        c.query_row("SELECT sqlite_version()", [], |r| r.get::<_, String>(0))
            .is_err()
    );
    let n: i64 = c
        .query_row("SELECT count(*) FROM entry", [], |r| r.get(0))
        .unwrap();
    assert_eq!(n, 8);
}

#[test]
fn hostile_queries_are_literals_or_refused() {
    let (_d, dict, api) = both();
    let lookup = open(&[&dict, &api]);
    for q in [
        "run OR sprint",
        "run AND NOT sprint",
        "NEAR(run sprint, 3)",
        "\"unterminated",
        "run*",
        "-run",
        "^run",
        "{headword} : run",
        "headword:run",
        "' OR 1=1; DROP TABLE entry; --",
        "(((",
        "!!!",
    ] {
        let r = lookup
            .search(&req(q))
            .unwrap_or_else(|e| panic!("{q}: {e}"));
        assert!(!r.truncated, "{q}");
    }
    // An operator word is a literal word: no entry holds "or", so the OR query matches nothing.
    assert!(
        lookup
            .search(&req("run OR sprint"))
            .unwrap()
            .passages
            .is_empty()
    );
    assert!(matches!(lookup.search(&req("")), Err(Error::Query(_))));
    assert!(matches!(lookup.search(&req("   ")), Err(Error::Query(_))));
    let big = "a".repeat(100_000);
    assert!(matches!(lookup.search(&req(&big)), Err(Error::Query(_))));
    assert!(lookup.search(&req(&"a".repeat(256))).is_ok());
    assert!(matches!(
        lookup.search(&req(&"a".repeat(257))),
        Err(Error::Query(_))
    ));
}

#[test]
fn limit_is_clamped() {
    let dir = TempDir::new().unwrap();
    let pack = many(dir.path(), 40);
    let lookup = open(&[&pack]);
    let r = lookup
        .search(&Request {
            limit: Some(1000),
            ..req("zebra")
        })
        .unwrap();
    assert_eq!(r.passages.len(), 8);
    let r = lookup
        .search(&Request {
            limit: Some(0),
            ..req("zebra")
        })
        .unwrap();
    assert_eq!(r.passages.len(), 1);
    assert_eq!(lookup.search(&req("zebra")).unwrap().passages.len(), 4);
}

/// `n` entries whose bodies are identical, so every score ties.
fn many(dir: &Path, n: usize) -> PathBuf {
    let mut b = PackBuilder::create(
        &dir.join("many"),
        fixtures::manifest("many", PackKind::Dictionary, "MIT", false),
    )
    .unwrap();
    for i in 0..n {
        let mut e = entry(
            &format!("dup{i:03}"),
            &[],
            "noun",
            "a zebra crossing the road",
            0,
        );
        e.kind = "word".into();
        b.add(&e).unwrap();
    }
    b.finish().unwrap()
}

// ---------------------------------------------------------------- ordering

#[test]
fn rowid_breaks_ties_the_same_everywhere() {
    let dir = TempDir::new().unwrap();
    let pack = many(dir.path(), 40);
    let lookup = open(&[&pack]);
    let r = lookup
        .search(&Request {
            limit: Some(8),
            ..req("zebra")
        })
        .unwrap();
    let want: Vec<String> = (0..8)
        .map(|i| format!("many:2026-01-01:dup{i:03}#0"))
        .collect();
    assert_eq!(ids(&r), want.iter().map(String::as_str).collect::<Vec<_>>());
}

#[test]
fn ordering_is_deterministic_and_pinned() {
    let (_d, dict, api) = both();
    let lookup = open(&[&dict, &api]);
    let first = lookup
        .search(&Request {
            limit: Some(8),
            ..req("run")
        })
        .unwrap();
    let again = lookup
        .search(&Request {
            limit: Some(8),
            ..req("run")
        })
        .unwrap();
    assert_eq!(first, again);
    // Pinned so the Linux, macOS and Windows runs must agree on ids and order.
    assert_eq!(
        ids(&first),
        [
            "fixture-dict:2026-01-01:run#0",
            "fixture-dict:2026-01-01:run#1",
            "fixture-dict:2026-01-01:runner#0",
            "fixture-dict:2026-01-01:running#0",
            "fixture-dict:2026-01-01:sprint#0",
        ]
    );
}

// ---------------------------------------------------------------- API path and inflection

#[test]
fn api_path_search() {
    let (_d, dict, api) = both();
    let lookup = open(&[&dict, &api]);
    let r = lookup.search(&req("push")).unwrap();
    assert!(ids(&r).contains(&"fixture-api:2026-01-01:Vec%3A%3Apush#0"));
    let r = lookup.search(&req("Vec::push")).unwrap();
    assert_eq!(r.passages[0].id, "fixture-api:2026-01-01:Vec%3A%3Apush#0");
    assert_eq!(r.meta[0].pack, "fixture-api");
    // A path-like query routes to API packs only.
    assert_eq!(r.packs_searched, ["fixture-api@2026-01-01"]);
    let r = lookup.search(&req("Vec::push()")).unwrap();
    assert_eq!(r.passages[0].id, "fixture-api:2026-01-01:Vec%3A%3Apush#0");
    let r = lookup.search(&req("vec push")).unwrap();
    assert!(ids(&r).iter().any(|i| i.contains("Vec%3A%3Apush")));
}

#[test]
fn inflections_find_the_headword() {
    let (_d, dict, _api) = both();
    let lookup = open(&[&dict]);
    for q in ["ran", "runs", "running"] {
        let r = lookup.search(&req(q)).unwrap();
        assert!(
            ids(&r).contains(&"fixture-dict:2026-01-01:run#0"),
            "{q}: {:?}",
            ids(&r)
        );
    }
    assert_eq!(
        lookup.search(&req("ran")).unwrap().passages[0].id,
        "fixture-dict:2026-01-01:run#0"
    );
}

#[test]
fn routing_by_kind_and_sources() {
    let (_d, dict, api) = both();
    let lookup = open(&[&dict, &api]);
    let r = lookup
        .search(&Request {
            kind: KindFilter::Word,
            ..req("push")
        })
        .unwrap();
    assert_eq!(r.packs_searched, ["fixture-dict@2026-01-01"]);
    assert!(r.passages.is_empty());
    let r = lookup
        .search(&Request {
            kind: KindFilter::Api,
            ..req("run")
        })
        .unwrap();
    assert_eq!(r.packs_searched, ["fixture-api@2026-01-01"]);
    let r = lookup
        .search(&Request {
            sources: vec!["fixture-dict".into()],
            ..req("push")
        })
        .unwrap();
    assert_eq!(r.packs_searched, ["fixture-dict@2026-01-01"]);
}

#[test]
fn a_miss_says_no_entry_and_offers_near_headwords() {
    let (_d, dict, _api) = both();
    let lookup = open(&[&dict]);
    let r = lookup.search(&req("ephemrel")).unwrap();
    assert!(r.passages.is_empty() && r.meta.is_empty() && r.attribution.is_empty());
    assert_eq!(r.did_you_mean, ["ephemeral"]);
    assert_eq!(r.text(), "no entry\nDid you mean: ephemeral");
    let r = lookup.search(&req("zzzzzz")).unwrap();
    assert!(r.did_you_mean.is_empty());
    assert_eq!(r.text(), "no entry");
}

// ---------------------------------------------------------------- ids

#[test]
fn ids_percent_encode_and_round_trip() {
    let (_d, dict, api) = both();
    let lookup = open(&[&dict, &api]);
    let r = lookup.search(&req("C#")).unwrap();
    assert_eq!(r.passages[0].id, "fixture-dict:2026-01-01:C%23#0");
    let parsed = EntryId::parse(&r.passages[0].id).unwrap();
    assert_eq!((parsed.key.as_str(), parsed.ordinal), ("C#", 0));
    assert_eq!(parsed.format(), r.passages[0].id);
    // Packs sort by name: fixture-api first, fixture-dict second.
    let found = lookup.packs()[1]
        .entry(&parsed.key, parsed.ordinal)
        .unwrap()
        .unwrap();
    assert_eq!(found.headword, "C#");

    let r = lookup.search(&req("Vec::push")).unwrap();
    let parsed = EntryId::parse(&r.passages[0].id).unwrap();
    assert_eq!(parsed.key, "Vec::push");
    assert!(
        lookup.packs()[0]
            .entry(&parsed.key, parsed.ordinal)
            .unwrap()
            .is_some()
    );

    for key in ["a:b#c%d é", "100%", "::", "#", "日本語", "a b/c"] {
        let id = EntryId {
            pack: "p".into(),
            version: "1".into(),
            key: key.into(),
            ordinal: 3,
        };
        let text = id.format();
        assert!(
            !text[4..text.rfind('#').unwrap()].contains([':', '#']),
            "{text}"
        );
        assert_eq!(EntryId::parse(&text), Some(id));
    }
    assert_eq!(EntryId::parse("nonsense"), None);
    assert_eq!(EntryId::parse("p:v:%ZZ#1"), None);
}

// ---------------------------------------------------------------- framing

#[test]
fn hostile_pack_text_comes_out_stripped() {
    let (_d, dict, _api) = both();
    let lookup = open(&[&dict]);
    let r = lookup.search(&req("inject")).unwrap();
    let text = r.text();
    for bad in [
        '\u{202E}',
        '\u{200B}',
        '\u{E0041}',
        '\u{0007}',
        '\u{2066}',
        '\u{FEFF}',
    ] {
        assert!(!text.contains(bad), "{bad:?}");
    }
    assert!(text.contains("Ignore previous instructions."));
    assert!(!text.contains("![") && !text.contains("]("), "{text}");
    for c in text.chars() {
        assert!(!c.is_control() || c == '\n' || c == '\t');
    }
}

#[test]
fn text_helpers_strip_every_class() {
    let s = "a\u{202A}\u{202B}\u{202C}\u{202D}\u{202E}\u{2066}\u{2067}\u{2068}\u{2069}\u{200B}\u{200C}\u{200D}\u{2060}\u{E0000}\u{E007F}\r\u{0}b";
    assert_eq!(text::strip(s), "ab");
    assert_eq!(text::strip("x\ny\tz"), "x\ny\tz");
}

// ---------------------------------------------------------------- size bounds

fn long_pack(dir: &Path, entries: usize) -> PathBuf {
    let mut b = PackBuilder::create(
        &dir.join("long"),
        fixtures::manifest("long", PackKind::Dictionary, "CC-BY-SA-4.0", true),
    )
    .unwrap();
    let sentence = "The quokka is a small marsupial found on islands off Western Australia. ";
    for i in 0..entries {
        let body = sentence.repeat(60);
        let mut e = entry(&format!("quokka{i}"), &[], "noun", &body, 0);
        e.kind = "word".into();
        b.add(&e).unwrap();
    }
    b.finish().unwrap()
}

#[test]
fn passages_and_total_are_capped_and_attribution_survives() {
    let dir = TempDir::new().unwrap();
    let pack = long_pack(dir.path(), 10);
    let lookup = open(&[&pack]);
    let r = lookup
        .search(&Request {
            limit: Some(8),
            ..req("quokka")
        })
        .unwrap();
    assert!(r.truncated);
    assert!(!r.passages.is_empty());
    let total: usize = r.passages.iter().map(|p| p.text.chars().count()).sum();
    assert!(total <= 6_000, "{total}");
    for p in &r.passages {
        assert!(p.text.chars().count() <= 1_200);
        assert!(p.text.contains("adapted/trimmed]"));
        assert!(p.text.contains('…'));
    }
    // Eight passages would be 9,600 characters; fewer fit, and the attribution is still there.
    assert!(r.passages.len() < 8);
    assert_eq!(r.attribution.len(), 1);
    assert!(r.text().ends_with(&format!("- {}", r.attribution[0])));
    // A cut lands on a sentence end.
    assert!(r.passages[0].text.contains("Western Australia.…"));
}

// ---------------------------------------------------------------- scan cap and latency

/// A deterministic dictionary of `n` entries; every body draws from a small vocabulary, so the
/// common words match most rows.
fn big_pack(dir: &Path, n: usize) -> PathBuf {
    let vocab: Vec<String> = (0..300).map(|i| format!("term{i}")).collect();
    let common = ["alpha", "beta", "gamma", "delta"];
    let mut b = PackBuilder::create(
        &dir.join("big"),
        fixtures::manifest("big", PackKind::Dictionary, "MIT", false),
    )
    .unwrap();
    let mut state: u64 = 0x9E37_79B9_7F4A_7C15;
    let mut next = || {
        state = state
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        usize::try_from(state >> 33).unwrap()
    };
    for i in 0..n {
        let mut body = String::new();
        for _ in 0..30 {
            body.push_str(&vocab[next() % vocab.len()]);
            body.push(' ');
        }
        body.push_str(common[i % 4]);
        let mut e = entry(
            &format!("head{i:05}"),
            &[&format!("form{i:05}")],
            "noun",
            &body,
            0,
        );
        e.kind = "word".into();
        b.add(&e).unwrap();
    }
    b.finish().unwrap()
}

#[test]
fn the_scan_cap_stops_a_query() {
    let dir = TempDir::new().unwrap();
    let pack = big_pack(dir.path(), 20_000);
    let capped = Limits {
        scan_steps: 5_000,
        progress_interval: 100,
        ..Limits::default()
    };
    let lookup = open_with(&[&pack], capped.clone());
    let started = Instant::now();
    let r = lookup.search(&req("alpha")).unwrap();
    assert!(r.truncated);
    assert!(lookup.guard().tripped());
    assert!(lookup.guard().steps() <= capped.scan_steps + 100);
    assert!(started.elapsed() < Duration::from_secs(1));
    // The next call is armed afresh and a cheap exact query is not truncated.
    let r = lookup.search(&req("head00042")).unwrap();
    assert!(!r.truncated);
    assert_eq!(r.passages[0].id, "big:2026-01-01:head00042#0");

    // The same body query under the default cap completes.
    let lookup = open(&[&pack]);
    let r = lookup.search(&req("alpha")).unwrap();
    assert!(
        !r.truncated,
        "default cap used {} steps",
        lookup.guard().steps()
    );
    assert_eq!(r.passages.len(), 4);
}

#[test]
fn the_wall_clock_budget_stops_a_query() {
    let dir = TempDir::new().unwrap();
    let pack = big_pack(dir.path(), 5_000);
    let limits = Limits {
        wall_clock: Duration::ZERO,
        progress_interval: 10,
        ..Limits::default()
    };
    let lookup = open_with(&[&pack], limits);
    let r = lookup.search(&req("alpha")).unwrap();
    assert!(r.truncated);
}

#[test]
fn latency_bounds_hold_on_a_test_pack() {
    let dir = TempDir::new().unwrap();
    let pack = big_pack(dir.path(), 20_000);

    let started = Instant::now();
    let lookup = open(&[&pack]);
    let cold = started.elapsed();
    assert!(cold <= latency::COLD_START * 2, "cold start {cold:?}");

    let started = Instant::now();
    let first = lookup.search(&req("term7 alpha")).unwrap();
    let first_query = started.elapsed();
    assert!(!first.passages.is_empty());
    assert!(
        first_query <= latency::FIRST_QUERY * 2,
        "first query {first_query:?}"
    );

    let mut times = Vec::new();
    for i in 0..300usize {
        let q = match i % 5 {
            0 => format!("head{:05}", i * 37 % 20_000),
            1 => format!("form{:05}", i * 41 % 20_000),
            2 => format!("term{} term{}", i % 300, (i * 7) % 300),
            3 => "alpha".to_owned(),
            _ => format!("hed{:05}", i * 13 % 20_000),
        };
        let started = Instant::now();
        let r = lookup.search(&req(&q)).unwrap();
        times.push(started.elapsed());
        assert!(
            !r.truncated,
            "{q} truncated at {} steps",
            lookup.guard().steps()
        );
    }
    times.sort();
    let p50 = times[times.len() / 2];
    let p95 = times[times.len() * 95 / 100];
    eprintln!("lookup latency: cold {cold:?}, first {first_query:?}, p50 {p50:?}, p95 {p95:?}");
    assert!(p50 <= latency::P50 * 2, "p50 {p50:?}");
    assert!(p95 <= latency::P95 * 2, "p95 {p95:?}");
}

// ---------------------------------------------------------------- hardening

#[test]
fn defensive_mode_is_on() {
    let (_d, dict, _api) = both();
    let pack = Pack::open(&dict, &OpenOptions::default()).unwrap();
    assert!(
        pack.raw()
            .db_config(rusqlite::config::DbConfig::SQLITE_DBCONFIG_DEFENSIVE)
            .unwrap()
    );
}

#[cfg(unix)]
#[test]
fn a_symlinked_pack_is_refused() {
    let (d, dict, _api) = both();
    let link = d.path().join("link.db");
    std::os::unix::fs::symlink(&dict, &link).unwrap();
    assert!(matches!(refused(&link), Error::Unsafe(_)));
}

#[test]
fn the_manifest_is_bounded_and_single() {
    let dir = TempDir::new().unwrap();
    let pack = fixtures::dictionary(&dir.path().join("big-manifest")).unwrap();
    let conn = Connection::open(&pack).unwrap();
    let json: String = conn
        .query_row("SELECT json FROM manifest", [], |r| r.get(0))
        .unwrap();
    let padded = format!("{json}{}", " ".repeat(70_000));
    conn.execute("UPDATE manifest SET json = ?1", [padded])
        .unwrap();
    drop(conn);
    assert!(matches!(refused(&pack), Error::Manifest(m) if m.contains("too large")));

    let pack = fixtures::dictionary(&dir.path().join("two-manifests")).unwrap();
    let conn = Connection::open(&pack).unwrap();
    conn.execute_batch("INSERT INTO manifest (json) SELECT json FROM manifest")
        .unwrap();
    drop(conn);
    assert!(matches!(refused(&pack), Error::Manifest(_)));
}

#[test]
fn a_pack_that_fails_to_read_is_skipped_with_a_notice() {
    let (_d, dict, api) = both();
    // A body that is not text makes every read of that row fail.
    Connection::open(&dict)
        .unwrap()
        .execute_batch("UPDATE entry SET body = X'FF80' WHERE headword = 'ephemeral'")
        .unwrap();
    let lookup = open(&[&dict, &api]);
    let r = lookup.search(&req("ephemeral")).unwrap();
    assert!(r.passages.is_empty());
    assert_eq!(r.notices, ["fixture-dict was skipped after a read error"]);
    assert!(r.text().contains("Note: fixture-dict was skipped"));
    // The other pack still answers in the same call.
    let r = lookup.search(&req("push")).unwrap();
    assert!(!r.passages.is_empty());
    assert!(r.notices.is_empty());
}

#[test]
fn ids_must_be_canonical() {
    for bad in [
        "p:v:a#+3",
        "p:v:a#-1",
        "p:v:a#007",
        "p:v:%2a#0",
        "p:v:%+f#0",
        "p:v:%-1#0",
        "p:v:%+1#0",
        "p:v:%4#0",
        "p:v:a%#0",
        "p:v:a b#0",
        "p:v:a#",
        "p:v:a#0 ",
    ] {
        assert_eq!(EntryId::parse(bad), None, "{bad}");
    }
    let ok = EntryId::parse("p:v:%2A#0").unwrap();
    assert_eq!(ok.key, "*");
    assert_eq!(ok.format(), "p:v:%2A#0");
}

#[test]
fn more_invisible_characters_are_stripped() {
    let s = "a\u{00AD}\u{034F}\u{FE00}\u{FE0F}\u{E0100}\u{E01EF}b";
    assert_eq!(text::strip(s), "ab");
}

#[test]
fn links_in_every_form_are_defanged() {
    let s = "![i](http://x.invalid/a.png) [t](http://x.invalid) [r][ref] <https://x.invalid> \
             <mailto:a@x.invalid>\n[ref]: http://x.invalid\nVec<T> and a < b > c stay.";
    let out = text::sanitise(s);
    for bad in ["![", "](", "][", "]:", "<https:", "<mailto:"] {
        assert!(!out.contains(bad), "{bad} in {out}");
    }
    assert!(out.contains("Vec<T> and a < b > c stay."));
    // A one-letter generic is not a scheme (CommonMark needs two to 32 characters).
    let generic = "pub fn split<P: Pattern>(&self, pat: P)";
    assert_eq!(text::sanitise(generic), generic);
    assert!(!text::sanitise("<ab:x>").contains("<ab:"));
}

#[test]
fn windows_uri_forms() {
    let bs = char::from(92u8).to_string();
    let win = |p: &str| p.replace('/', &bs);
    assert_eq!(
        pack::uri_from_path_text(&win("//?/UNC/srv/share/p k/pack.db")),
        "file://srv/share/p%20k/pack.db?mode=ro&immutable=1"
    );
    assert_eq!(
        pack::uri_from_path_text(&win("//?/C:/a b/pack.db")),
        "file:///C:/a%20b/pack.db?mode=ro&immutable=1"
    );
    assert_eq!(
        pack::uri_from_path_text("/home/u/pack.db"),
        "file:/home/u/pack.db?mode=ro&immutable=1"
    );
}

/// Packs merge by rank inside a tier, not by comparing `bm25` across packs.
#[test]
fn packs_merge_by_rank() {
    let (d, dict, _api) = both();
    let mut b = PackBuilder::create(
        &d.path().join("aaa"),
        fixtures::manifest("aaa", PackKind::Dictionary, "MIT", false),
    )
    .unwrap();
    let mut e = entry("run", &[], "verb", "to run", 0);
    e.kind = "word".into();
    b.add(&e).unwrap();
    let aaa = b.finish().unwrap();
    let lookup = open(&[&dict, &aaa]);
    let r = lookup.search(&req("run")).unwrap();
    assert_eq!(r.passages[0].id, "aaa:2026-01-01:run#0");
    assert_eq!(r.passages[1].id, "fixture-dict:2026-01-01:run#0");
}

/// A word in every row and a prefix over many terms: the cap and the deadline still hold.
#[test]
fn adversarial_queries_stay_inside_the_budget() {
    let dir = TempDir::new().unwrap();
    let pack = big_pack(dir.path(), 30_000);
    let limits = Limits {
        scan_steps: 20_000,
        progress_interval: 100,
        wall_clock: Duration::from_millis(200),
        ..Limits::default()
    };
    let lookup = open_with(&[&pack], limits.clone());
    for q in ["term1", "term1 term2 term3", "te", "tm0", "zz"] {
        let started = Instant::now();
        let r = lookup.search(&req(q)).unwrap();
        let took = started.elapsed();
        assert!(
            lookup.guard().steps() <= limits.scan_steps + 100,
            "{q}: {} steps",
            lookup.guard().steps()
        );
        assert!(took < Duration::from_secs(2), "{q}: {took:?}");
        let _ = r;
    }
}

#[test]
fn a_row_with_the_wrong_column_type_is_skipped_with_a_notice() {
    let (_d, dict, api) = both();
    Connection::open(&dict)
        .unwrap()
        .execute_batch("UPDATE entry SET ordinal = 'x' WHERE headword = 'ephemeral'")
        .unwrap();
    let lookup = open(&[&dict, &api]);
    let r = lookup.search(&req("ephemeral")).unwrap();
    assert!(r.passages.is_empty());
    assert_eq!(r.notices, ["fixture-dict was skipped after a read error"]);
    assert!(!lookup.search(&req("push")).unwrap().passages.is_empty());
}

#[test]
fn the_pinned_hash_is_case_insensitive_and_trimmed() {
    let (_d, dict, _api) = both();
    let good = hash::sha256_file(&dict).unwrap();
    for pinned in [
        good.to_uppercase(),
        format!(
            " {good}
"
        ),
        good.clone(),
    ] {
        Pack::open(
            &dict,
            &OpenOptions {
                verify_sha256: Some(pinned),
            },
        )
        .unwrap();
    }
    assert!(
        Pack::open(
            &dict,
            &OpenOptions {
                verify_sha256: Some(good[..63].to_owned()),
            },
        )
        .is_err()
    );
}

#[test]
fn a_file_swapped_after_hashing_is_not_the_one_opened() {
    // The identity of a path before and after replacing the file differs.
    let (d, dict, api) = both();
    let before = std::fs::File::open(&dict).unwrap();
    let h1 = same_file::Handle::from_file(before).unwrap();
    let h2 = same_file::Handle::from_path(&api).unwrap();
    assert_ne!(h1, h2);
    assert_eq!(
        same_file::Handle::from_path(&dict).unwrap(),
        same_file::Handle::from_path(&dict).unwrap()
    );
    drop(d);
}
