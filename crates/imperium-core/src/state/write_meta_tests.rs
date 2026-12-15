use super::write_meta;

#[test]
fn a_reader_never_sees_a_record_half_written() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("s.meta.json");
    let body = |n: usize| serde_json::json!({"title": "x".repeat(n), "n": n}).to_string();
    write_meta(&path, &body(10)).unwrap();
    let stop = std::sync::atomic::AtomicBool::new(false);
    std::thread::scope(|scope| {
        let reader = scope.spawn(|| {
            let mut reads = 0_u32;
            while !stop.load(std::sync::atomic::Ordering::Relaxed) {
                // Windows may refuse a read for a moment while the record is replaced.
                let text = match std::fs::read_to_string(&path) {
                    Ok(text) => text,
                    Err(error) if error.kind() == std::io::ErrorKind::PermissionDenied => {
                        continue;
                    }
                    Err(error) => panic!("read failed: {error}"),
                };
                serde_json::from_str::<serde_json::Value>(&text)
                    .unwrap_or_else(|error| panic!("torn record ({error}): {text:?}"));
                reads += 1;
            }
            reads
        });
        for round in 0..300 {
            write_meta(&path, &body(if round % 2 == 0 { 200_000 } else { 10 })).unwrap();
        }
        stop.store(true, std::sync::atomic::Ordering::Relaxed);
        assert!(reader.join().unwrap() > 0);
    });
    let left: Vec<_> = std::fs::read_dir(dir.path()).unwrap().collect();
    assert_eq!(left.len(), 1, "no staged file is left behind");
}

#[test]
fn stale_staged_files_are_swept_and_fresh_ones_kept() {
    let dir = tempfile::tempdir().unwrap();
    let stale = dir.path().join("a.meta.json.1-1.tmp");
    let fresh = dir.path().join("b.meta.json.1-2.tmp");
    let record = dir.path().join("c.meta.json");
    let other = dir.path().join("d.tmp");
    for file in [&stale, &fresh, &record, &other] {
        std::fs::write(file, b"x").unwrap();
    }
    let old = std::time::SystemTime::now()
        - super::meta::STALE_META_TEMP
        - std::time::Duration::from_secs(5);
    std::fs::File::options()
        .write(true)
        .open(&stale)
        .unwrap()
        .set_modified(old)
        .unwrap();
    super::sweep_stale_meta_temps(dir.path());
    assert!(!stale.exists());
    assert!(fresh.exists(), "an in-flight write is left alone");
    assert!(record.exists() && other.exists());
}
