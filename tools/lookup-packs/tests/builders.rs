//! The builders on tiny fixtures that follow the real upstream formats, and the lock file.
//!
//! Each pack is built from an archive made on the spot, through `build`, the same path a
//! release job takes: the archive is checked against its pin, read, turned into entries and
//! written as a pack, which is then opened and queried with the reader.

use std::io::Write;
use std::path::Path;

use imperium_lookup_packs::artifact::{self, Members};
use imperium_lookup_packs::lock::{Lock, PackEntry};
use imperium_lookup_packs::{build, probe, python_docs, rust_std, wordnet};
use serde_json::{Value, json};
use tempfile::TempDir;

const COMMIT: &str = "0123456789abcdef";

const LOCK: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../../packs/lookup.lock");

fn lock() -> Lock {
    Lock::load(Path::new(LOCK)).expect("the lock file is valid")
}

fn entry(pack: &str) -> PackEntry {
    lock().pack(pack).expect("the pack is in the lock").clone()
}

type Files = Vec<(String, Vec<u8>)>;

/// A `.zip` or `.tar.gz` (by `name`) holding `files`.
fn archive(name: &str, files: &[(String, Vec<u8>)]) -> Vec<u8> {
    if name.ends_with(".zip") {
        let mut zip = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
        for (path, contents) in files {
            zip.start_file(path.as_str(), zip::write::SimpleFileOptions::default())
                .unwrap();
            zip.write_all(contents).unwrap();
        }
        zip.finish().unwrap().into_inner()
    } else {
        let mut builder = tar::Builder::new(flate2::write::GzEncoder::new(
            Vec::new(),
            flate2::Compression::fast(),
        ));
        for (path, contents) in files {
            let mut header = tar::Header::new_gnu();
            header.set_size(contents.len() as u64);
            header.set_mode(0o644);
            header.set_cksum();
            builder
                .append_data(&mut header, path, contents.as_slice())
                .unwrap();
        }
        builder.into_inner().unwrap().finish().unwrap()
    }
}

fn text_files<P: AsRef<str>, T: AsRef<str>>(files: &[(P, T)]) -> Files {
    files
        .iter()
        .map(|(path, text)| (path.as_ref().to_owned(), text.as_ref().as_bytes().to_vec()))
        .collect()
}

// ---------------------------------------------------------------------------------- fixtures

fn wordnet_files() -> Files {
    let header = "  1 This software and database is being provided to you, the LICENSEE, by\n  2 Princeton University under the following license.\n  3 Permission to use, copy, modify and distribute this software and database.\n  4 WordNet 3.1 Copyright 2011 by Princeton University.  All rights reserved.\n  5 THIS SOFTWARE AND DATABASE IS PROVIDED \"AS IS\" AND PRINCETON UNIVERSITY MAKES NO\n  6 REPRESENTATIONS OR WARRANTIES.\n";
    let index_noun = format!(
        "{header}bank n 2 2 @ ~ 2 1 00000100 00000200  \ninstitution n 1 1 @ 1 0 00000400  \nslope n 1 1 @ 1 0 00000300  \n"
    );
    let data_noun = format!(
        "{header}\
00000100 17 n 01 bank 0 001 @ 00000300 n 0000 | sloping land (especially the slope beside a body of water); \"they pulled the canoe up on the bank\"; \"he sat on the bank of the river\"  \n\
00000200 21 n 03 depository_financial_institution 0 bank 0 banking_concern 0 001 @ 00000400 n 0000 | a financial institution that accepts deposits; \"he cashed a check at the bank\"  \n\
00000300 17 n 01 slope 0 000 | an elevated geological formation  \n\
00000400 14 n 01 institution 0 000 | an establishment  \n"
    );
    let index_verb = format!("{header}bank v 1 1 @ 1 0 00001000  \nrun v 1 1 @ 1 0 00001100  \n");
    let data_verb = format!(
        "{header}\
00001000 38 v 01 bank 0 000 01 + 02 00 | tip laterally; \"the pilot had to bank the aircraft\"  \n\
00001100 38 v 01 run 0 000 | move fast by using one's feet  \n"
    );
    let index_adj = format!("{header}big a 1 0 1 0 00002000  \nlarge a 1 0 1 0 00002000  \n");
    let data_adj =
        format!("{header}00002000 00 a 02 large 0 big(p) 0 000 | above average size  \n");
    let index_adv = format!("{header}quickly r 1 0 1 0 00003000  \n");
    let data_adv = format!("{header}00003000 02 r 01 quickly 0 000 | with speed  \n");
    let mut files = text_files(&[
        ("dict/noun.exc", "geese goose\n"),
        ("dict/verb.exc", "ran run\n"),
        ("dict/adj.exc", "bigger big\n"),
        ("dict/adv.exc", ""),
        ("dict/cousin.exc", ""),
    ]);
    for (name, text) in [
        ("index.noun", index_noun),
        ("data.noun", data_noun),
        ("index.verb", index_verb),
        ("data.verb", data_verb),
        ("index.adj", index_adj),
        ("data.adj", data_adj),
        ("index.adv", index_adv),
        ("data.adv", data_adv),
    ] {
        files.push((format!("dict/{name}"), text.into_bytes()));
    }
    files.push(("dict/dbfiles/noun.act".to_owned(), b"not read".to_vec()));
    files
}

fn stable() -> Value {
    json!({"feature": "rust1", "level": {"stable": {"since": "1.0.0"}}})
}

fn unstable() -> Value {
    json!({"feature": "nightly", "level": "unstable"})
}

fn item(name: &str, visibility: &str, docs: &str, stability: Value, inner: Value) -> Value {
    let docs = if docs.is_empty() {
        Value::Null
    } else {
        Value::String(docs.to_owned())
    };
    json!({
        "crate_id": 0,
        "name": name,
        "visibility": visibility,
        "docs": docs,
        "attrs": [],
        "deprecation": null,
        "stability": stability,
        "inner": inner,
    })
}

fn type_param(name: &str, bounds: Value) -> Value {
    json!({"name": name, "kind": {"type": {"bounds": bounds, "default": null, "is_synthetic": false}}})
}

fn function(inputs: Value, output: Value, generics: Value, is_const: bool) -> Value {
    json!({"function": {
        "sig": {"inputs": inputs, "output": output, "is_c_variadic": false},
        "generics": generics,
        "header": {"is_const": is_const, "is_unsafe": false, "is_async": false, "abi": "Rust"},
        "has_body": true,
    }})
}

fn no_generics() -> Value {
    json!({"params": [], "where_predicates": []})
}

fn self_ref(mutable: bool) -> Value {
    json!({"borrowed_ref": {"lifetime": null, "is_mutable": mutable, "type": {"generic": "Self"}}})
}

fn alloc_json() -> Value {
    let mut hidden = item(
        "secret",
        "public",
        "Hidden.",
        stable(),
        function(json!([]), Value::Null, no_generics(), false),
    );
    hidden["attrs"] = json!([{"other": "#[doc(hidden)]"}]);
    json!({
        "root": 0,
        "crate_version": "1.0.0",
        "includes_private": true,
        "format_version": 61,
        "paths": {
            "1": {"crate_id": 0, "path": ["alloc", "vec", "Vec"], "kind": "struct"},
            "2": {"crate_id": 0, "path": ["alloc", "vec"], "kind": "module"},
        },
        "index": {
            "1": item("Vec", "public", "A contiguous growable array type.\n\n# Examples\n\n```\nlet v = 1;\n```", stable(),
                json!({"struct": {
                    "kind": {"plain": {"fields": [], "has_stripped_fields": false}},
                    "generics": {"params": [type_param("T", json!([]))], "where_predicates": []},
                    "impls": [10, 20],
                }})),
            "2": item("vec", "public", "A contiguous growable array type.", stable(),
                json!({"module": {"is_crate": false, "items": [1], "is_stripped": false}})),
            "10": item("", "default", "", Value::Null, json!({"impl": {
                "is_unsafe": false,
                "generics": {"params": [type_param("T", json!([]))], "where_predicates": []},
                "provided_trait_methods": [],
                "trait": null,
                "for": {"resolved_path": {"path": "Vec", "id": 1, "args": {"angle_bracketed": {"args": [{"type": {"generic": "T"}}], "constraints": []}}}},
                "items": [11, 12, 13, 14],
                "is_negative": false,
                "is_synthetic": false,
                "blanket_impl": null,
            }})),
            "11": item("push", "public", "Appends an element to the back of a collection.\n\n# Panics\n\nPanics if the new capacity overflows.\n\n# Examples\n\n```\nlet mut v = vec![1];\nv.push(2);\n```", stable(),
                function(json!([["self", self_ref(true)], ["value", {"generic": "T"}]]), Value::Null, no_generics(), true)),
            "12": hidden,
            "13": item("nightly_only", "public", "Not stable.", unstable(),
                function(json!([["self", self_ref(false)]]), Value::Null, no_generics(), false)),
            "14": item("helper", "crate", "Private.", stable(),
                function(json!([["self", self_ref(false)]]), Value::Null, no_generics(), false)),
            "20": item("", "default", "", Value::Null, json!({"impl": {
                "is_unsafe": false,
                "generics": no_generics(),
                "provided_trait_methods": [],
                "trait": {"path": "Clone", "id": 99, "args": null},
                "for": {"resolved_path": {"path": "Vec", "id": 1, "args": null}},
                "items": [21],
                "is_negative": false,
                "is_synthetic": false,
                "blanket_impl": null,
            }})),
            "21": item("clone", "default", "Clones it.", Value::Null,
                function(json!([["self", self_ref(false)]]), json!({"resolved_path": {"path": "Vec", "id": 1, "args": null}}), no_generics(), false)),
        },
    })
}

fn core_json() -> Value {
    let pattern_bound = json!([{"trait_bound": {"trait": {"path": "Pattern", "id": 70, "args": null}, "generic_params": [], "modifier": "none"}}]);
    json!({
        "root": 0,
        "crate_version": "1.0.0",
        "includes_private": true,
        "format_version": 61,
        "paths": {
            "1": {"crate_id": 0, "path": ["core", "option", "Option"], "kind": "enum"},
            "4": {"crate_id": 0, "path": ["core", "mem", "swap"], "kind": "function"},
            "8": {"crate_id": 0, "path": ["core", "iter", "Iterator"], "kind": "trait"},
            "30": {"crate_id": 0, "path": ["core", "core_arch", "x86", "_mm_add"], "kind": "function"},
        },
        "index": {
            "1": item("Option", "public", "The `Option` type.", stable(), json!({"enum": {
                "generics": {"params": [type_param("T", json!([]))], "where_predicates": []},
                "has_stripped_variants": false,
                "variants": [2, 3],
                "impls": [],
            }})),
            "2": item("None", "default", "No value.", stable(), json!({"variant": {"kind": "plain", "discriminant": null}})),
            "3": item("Some", "default", "Some value of type `T`.", stable(), json!({"variant": {"kind": {"tuple": [40]}, "discriminant": null}})),
            "4": item("swap", "public", "Swaps the values at two mutable locations.", stable(),
                function(
                    json!([["x", {"borrowed_ref": {"lifetime": null, "is_mutable": true, "type": {"generic": "T"}}}],
                           ["y", {"borrowed_ref": {"lifetime": null, "is_mutable": true, "type": {"generic": "T"}}}]]),
                    Value::Null,
                    json!({"params": [type_param("T", json!([]))], "where_predicates": []}),
                    true)),
            "5": item("str", "public", "String slices.", stable(),
                json!({"primitive": {"name": "str", "impls": [6]}})),
            "6": item("", "default", "", Value::Null, json!({"impl": {
                "is_unsafe": false,
                "generics": no_generics(),
                "provided_trait_methods": [],
                "trait": null,
                "for": {"primitive": "str"},
                "items": [7],
                "is_negative": false,
                "is_synthetic": false,
                "blanket_impl": null,
            }})),
            "7": item("split", "public", "Divides one string slice into substrings.", stable(),
                function(
                    json!([["self", self_ref(false)], ["pat", {"generic": "P"}]]),
                    json!({"resolved_path": {"path": "Split", "id": 50, "args": {"angle_bracketed": {"args": [{"lifetime": "'_"}, {"type": {"generic": "P"}}], "constraints": []}}}}),
                    json!({"params": [type_param("P", pattern_bound)], "where_predicates": []}),
                    false)),
            "8": item("Iterator", "public", "A trait for dealing with iterators.", stable(), json!({"trait": {
                "is_auto": false, "is_unsafe": false, "is_dyn_compatible": true,
                "items": [9],
                "generics": no_generics(),
                "bounds": [],
                "implementations": [],
            }})),
            "9": item("next", "default", "Advances the iterator.", Value::Null,
                function(
                    json!([["self", self_ref(true)]]),
                    json!({"resolved_path": {"path": "Option", "id": 1, "args": {"angle_bracketed": {"args": [{"type": {"qualified_path": {"name": "Item", "args": null, "self_type": {"generic": "Self"}, "trait": {"path": "", "id": 8, "args": null}}}}], "constraints": []}}}}),
                    no_generics(),
                    false)),
            "30": item("_mm_add", "public", "Adds.", stable(),
                function(json!([]), Value::Null, no_generics(), false)),
        },
    })
}

fn std_json() -> Value {
    json!({
        "root": 0,
        "crate_version": "1.0.0",
        "includes_private": true,
        "format_version": 61,
        "paths": {"1": {"crate_id": 0, "path": ["std", "fs", "read_to_string"], "kind": "function"}},
        "index": {
            "1": item("read_to_string", "public", "Reads a file into a string.", stable(),
                function(
                    json!([["path", {"generic": "P"}]]),
                    json!({"resolved_path": {"path": "io::Result", "id": 5, "args": {"angle_bracketed": {"args": [{"type": {"resolved_path": {"path": "String", "id": 6, "args": null}}}], "constraints": []}}}}),
                    json!({"params": [type_param("P", json!([{"trait_bound": {"trait": {"path": "AsRef", "id": 7, "args": {"angle_bracketed": {"args": [{"type": {"resolved_path": {"path": "Path", "id": 8, "args": null}}}], "constraints": []}}}, "generic_params": [], "modifier": "none"}}]))], "where_predicates": []}),
                    false)),
        },
    })
}

const MIT: &str = "Permission is hereby granted, free of charge, to any person obtaining a copy\nof this software (fixture licence body).\n";

const APACHE: &str = "Apache License\nVersion 2.0, January 2004\n(fixture licence body)\n";

const PYTHON_COPYRIGHT: &str = "Copyright\n*********\n\nPython and this documentation is:\n\nCopyright \u{a9} 2001-2026 Python Software Foundation. All rights reserved.\n";

const PYTHON_LICENSE: &str = "History and License\n*******************\n\nPYTHON SOFTWARE FOUNDATION LICENSE VERSION 2\n\n(fixture licence body)\n";

fn rust_files_with(alloc: &Value, core: &Value, std: &Value) -> Files {
    let top = "rust-docs-json-nightly-x86_64-unknown-linux-gnu";
    let dir = "rust-docs-json-nightly-x86_64-unknown-linux-gnu/rust-docs-json-preview/share/doc/rust/json";
    vec![
        (format!("{dir}/alloc.json"), alloc.to_string().into_bytes()),
        (format!("{dir}/core.json"), core.to_string().into_bytes()),
        (format!("{dir}/std.json"), std.to_string().into_bytes()),
        (format!("{dir}/proc_macro.json"), b"{}".to_vec()),
        (format!("{top}/LICENSE-MIT"), MIT.as_bytes().to_vec()),
        (format!("{top}/LICENSE-APACHE"), APACHE.as_bytes().to_vec()),
        (
            format!("{top}/COPYRIGHT"),
            b"Third-party notices (fixture).\n".to_vec(),
        ),
    ]
}

fn rust_files() -> Files {
    rust_files_with(&alloc_json(), &core_json(), &std_json())
}

fn page(lines: &[&str]) -> String {
    let mut text = lines.join("\n");
    text.push('\n');
    text
}

fn python_files() -> Files {
    let root = "python-3.14.10-docs-text";
    let path_page = page(&[
        "\"os.path\" \u{2014} Common pathname manipulations",
        "*****************************************",
        "",
        "**Source code:** Lib/posixpath.py",
        "",
        "======================================================================",
        "",
        "This module implements some useful functions on pathnames. To read or",
        "write files see \"open()\".",
        "",
        "os.path.exists(path)",
        "",
        "   Return \"True\" if *path* refers to an existing path.",
        "",
        "os.path.join(path, /, *paths)",
        "",
        "   Join one or more path segments intelligently.  The return value is",
        "   the concatenation of *path* and all members of **paths*, with",
        "   exactly one directory separator following each non-empty part.",
        "",
        "   If a segment is an absolute path, then all previous segments are",
        "   ignored:",
        "",
        "      >>> os.path.join('/a', '/b')",
        "      '/b'",
    ]);
    let collections_page = page(&[
        "\"collections\" \u{2014} Container datatypes",
        "***********************************",
        "",
        "class collections.OrderedDict(**kwargs)",
        "class collections.OrderedDict(mapping, /, **kwargs)",
        "",
        "   Return an instance of a \"dict\" subclass that has methods",
        "   specialized for rearranging dictionary order.",
        "",
        "   popitem(last=True)",
        "",
        "      The \"popitem()\" method for ordered dictionaries returns and",
        "      removes a (key, value) pair.",
        "",
        "Note:",
        "",
        "  Prose that is not an entry.",
    ]);
    let stdtypes_page = page(&[
        "str.split(sep=None, maxsplit=-1)",
        "",
        "   Return a list of the words in the string, using *sep* as the",
        "   delimiter string.",
        "",
        "exception KeyError",
        "",
        "   Raised when a mapping key is not found.",
    ]);
    let functions_page = page(&[
        "len(object, /)",
        "",
        "   Return the length (the number of items) of an object.",
    ]);
    let contents = page(&["len(object, /)", "", "   Not a library page."]);
    text_files(&[
        (&format!("{root}/library/os.path.txt"), path_page.as_str()),
        (
            &format!("{root}/library/collections.txt"),
            collections_page.as_str(),
        ),
        (
            &format!("{root}/builtins/stdtypes.txt"),
            stdtypes_page.as_str(),
        ),
        (
            &format!("{root}/builtins/functions.txt"),
            functions_page.as_str(),
        ),
        (&format!("{root}/contents.txt"), contents.as_str()),
        (&format!("{root}/copyright.txt"), PYTHON_COPYRIGHT),
        (&format!("{root}/license.txt"), PYTHON_LICENSE),
    ])
}

/// A folder holding the fixture archive of `pack`, and the lock entry pinned to it.
fn staged(pack: &str) -> (TempDir, PackEntry) {
    let files = match pack {
        "wordnet" => wordnet_files(),
        "rust-std" => rust_files(),
        "python-docs" => python_files(),
        other => panic!("no fixture for {other}"),
    };
    staged_files(pack, &files)
}

/// Like [`staged`], from the given archive members.
fn staged_files(pack: &str, files: &[(String, Vec<u8>)]) -> (TempDir, PackEntry) {
    let dir = TempDir::new().unwrap();
    let mut entry = entry(pack);
    let name = entry.upstream[0].name.clone();
    let path = dir.path().join(&name);
    std::fs::write(&path, archive(&name, files)).unwrap();
    let (sha256, size) = artifact::pin(&path).unwrap();
    entry.upstream[0].sha256 = sha256;
    entry.upstream[0].size = size;
    (dir, entry)
}

fn build_fixture(pack: &str) -> (TempDir, TempDir, PackEntry, imperium_lookup_packs::Built) {
    let (input, entry) = staged(pack);
    let out = TempDir::new().unwrap();
    let built = build(&entry, input.path(), out.path(), COMMIT).expect("the fixture builds");
    (input, out, entry, built)
}

fn members(files: &[(String, Vec<u8>)]) -> Members {
    files.iter().cloned().collect()
}

fn find<'a>(
    entries: &'a [imperium_lookup::NewEntry],
    headword: &str,
) -> &'a imperium_lookup::NewEntry {
    entries
        .iter()
        .find(|e| e.headword == headword)
        .unwrap_or_else(|| panic!("no entry {headword}"))
}

// ------------------------------------------------------------------------------------- lock

#[test]
fn the_lock_file_is_valid_and_holds_only_permissive_packs() {
    let lock = lock();
    let names: Vec<&str> = lock.pack.iter().map(|p| p.name.as_str()).collect();
    assert_eq!(names, ["wordnet", "rust-std", "python-docs"]);
    for pack in &lock.pack {
        assert!(!pack.share_alike, "{} is share-alike", pack.name);
        assert!(!pack.licence.is_empty() && !pack.attribution.is_empty());
        assert!(!pack.upstream.is_empty());
        for upstream in &pack.upstream {
            assert_eq!(upstream.sha256.len(), 64, "{} is not pinned", upstream.name);
            assert!(upstream.size > 0);
            assert!(upstream.url.starts_with("https://"));
        }
        assert_eq!(pack.release.state, "pending");
    }
}

#[test]
fn a_malformed_lock_is_refused() {
    let text = std::fs::read_to_string(LOCK).unwrap().replace("\r\n", "\n");
    let broken = |from: &str, to: &str| {
        let changed = text.replacen(from, to, 1);
        assert_ne!(changed, text, "{from:?} is not in the lock file");
        Lock::parse(&changed)
    };
    assert!(Lock::parse(&text).is_ok());
    assert!(broken("share_alike = false", "share_alike = true").is_err());
    assert!(
        broken(
            "[pack.release]\nstate = \"pending\"",
            "[pack.release]\nstate = \"built\""
        )
        .is_err()
    );
    assert!(
        broken(
            "[pack.release]\nstate = \"pending\"",
            "[pack.release]\nstate = \"later\""
        )
        .is_err()
    );
    assert!(
        broken(
            "3f7d8be8ef6ecc7167d39b10d66954ec734280b5bdcd57f7d9eafe429d11c22a",
            "xyz"
        )
        .is_err()
    );
    assert!(
        broken(
            "https://wordnetcode.princeton.edu/",
            "http://wordnetcode.princeton.edu/"
        )
        .is_err()
    );
    assert!(broken("schema = 1", "schema = 2").is_err());
    assert!(broken("licence = \"MIT OR Apache-2.0\"", "licence = \"\"").is_err());
    assert!(broken("kind = \"dictionary\"", "kind = \"thesaurus\"").is_err());
    assert!(broken("2026-12-06T00:00:00Z", "yesterday").is_err());
}

#[test]
fn a_share_alike_pack_is_listed_only_when_cleared() {
    let text = std::fs::read_to_string(LOCK).unwrap().replace("\r\n", "\n");
    let changed = text.replacen("share_alike = false", "share_alike = true", 1);
    assert!(Lock::parse(&changed).is_err());
    let cleared = changed.replacen(
        "share_alike = true",
        "share_alike = true\nlicence_cleared = true",
        1,
    );
    assert!(Lock::parse(&cleared).is_ok());
}

// ---------------------------------------------------------------------------------- artifacts

#[test]
fn only_the_wanted_members_of_an_archive_are_read() {
    let dir = TempDir::new().unwrap();
    let files = wordnet_files();
    for name in ["x.tar.gz", "x.zip"] {
        let path = dir.path().join(name);
        std::fs::write(&path, archive(name, &files)).unwrap();
        let read = artifact::read_members(&path, &wordnet::wants).unwrap();
        assert!(read.contains_key("dict/data.noun"), "{name}");
        assert!(read.contains_key("dict/verb.exc"), "{name}");
        assert!(!read.keys().any(|k| k.contains("dbfiles")), "{name}");
        assert!(!read.contains_key("dict/cousin.exc"), "{name}");
    }
    let bad = dir.path().join("x.7z");
    std::fs::write(&bad, b"x").unwrap();
    assert!(artifact::read_members(&bad, &|_| true).is_err());
}

#[test]
fn an_artifact_that_differs_from_its_pin_is_refused_and_nothing_is_written() {
    for pack in ["wordnet", "rust-std", "python-docs"] {
        let (input, mut entry) = staged(pack);
        let out = TempDir::new().unwrap();

        // Another artifact under the pinned name.
        let name = entry.upstream[0].name.clone();
        let good = std::fs::read(input.path().join(&name)).unwrap();
        let mut tampered = good.clone();
        tampered.push(0);
        std::fs::write(input.path().join(&name), tampered).unwrap();
        let error = build(&entry, input.path(), out.path(), COMMIT).unwrap_err();
        assert!(error.to_string().contains("mismatch"), "{pack}: {error}");
        assert!(!out.path().join(pack).exists(), "{pack} wrote something");

        // No pin at all.
        std::fs::write(input.path().join(&name), good).unwrap();
        entry.upstream[0].sha256.clear();
        let error = build(&entry, input.path(), out.path(), COMMIT).unwrap_err();
        assert!(error.to_string().contains("not pinned"), "{pack}: {error}");

        // The artifact is not there.
        std::fs::remove_file(input.path().join(&name)).unwrap();
        entry.upstream[0].sha256 = "0".repeat(64);
        assert!(build(&entry, input.path(), out.path(), COMMIT).is_err());
        assert!(!out.path().join(pack).exists());
    }
}

#[test]
fn a_bad_builder_commit_is_refused() {
    let (input, entry) = staged("wordnet");
    let out = TempDir::new().unwrap();
    assert!(build(&entry, input.path(), out.path(), "HEAD").is_err());
}

#[test]
fn building_twice_gives_the_same_pack() {
    for pack in ["wordnet", "rust-std", "python-docs"] {
        let (input, entry) = staged(pack);
        let first = TempDir::new().unwrap();
        let second = TempDir::new().unwrap();
        let a = build(&entry, input.path(), first.path(), COMMIT).unwrap();
        let b = build(&entry, input.path(), second.path(), COMMIT).unwrap();
        assert_eq!(a.sha256, b.sha256, "{pack}");
        assert_eq!(a.bytes, b.bytes, "{pack}");
        assert_eq!(
            std::fs::read(
                first
                    .path()
                    .join(pack)
                    .join(&entry.version)
                    .join("manifest.json")
            )
            .unwrap(),
            std::fs::read(
                second
                    .path()
                    .join(pack)
                    .join(&entry.version)
                    .join("manifest.json")
            )
            .unwrap(),
        );
        // The pack lands where the daemon keeps packs: <name>/<version>/pack.db.
        assert_eq!(
            a.path,
            first.path().join(pack).join(&entry.version).join("pack.db")
        );
    }
}

#[test]
fn a_different_builder_commit_gives_a_different_manifest() {
    let (input, entry) = staged("python-docs");
    let first = TempDir::new().unwrap();
    let second = TempDir::new().unwrap();
    let a = build(&entry, input.path(), first.path(), COMMIT).unwrap();
    let b = build(&entry, input.path(), second.path(), "fedcba9876543210").unwrap();
    assert_ne!(a.sha256, b.sha256);
}

// ----------------------------------------------------------------------------------- WordNet

#[test]
fn wordnet_entries_carry_senses_synonyms_broader_terms_and_examples() {
    let entries = wordnet::entries(&members(&wordnet_files())).unwrap();
    let headwords: Vec<&str> = entries.iter().map(|e| e.headword.as_str()).collect();
    assert_eq!(
        headwords,
        [
            "bank",
            "bank",
            "big",
            "institution",
            "large",
            "quickly",
            "run",
            "slope"
        ]
    );

    let noun = &entries[0];
    assert_eq!((noun.pos.as_str(), noun.ordinal), ("noun", 0));
    let senses: Vec<&str> = noun.body.lines().collect();
    assert_eq!(senses.len(), 2);
    assert_eq!(
        senses[0],
        "1. sloping land (especially the slope beside a body of water). Type of: slope. \
         Examples: \"they pulled the canoe up on the bank\"; \"he sat on the bank of the river\"."
    );
    assert_eq!(
        senses[1],
        "2. a financial institution that accepts deposits. \
         Synonyms: depository financial institution, banking concern. Type of: institution. \
         Examples: \"he cashed a check at the bank\"."
    );
    assert!(noun.aliases.contains(&"banks".to_owned()));

    let verb = &entries[1];
    assert_eq!((verb.pos.as_str(), verb.ordinal), ("verb", 1));
    assert!(verb.body.starts_with("1. tip laterally."));
    assert!(verb.aliases.contains(&"banked".to_owned()));

    // Adjective markers are dropped from the synset's words.
    let big = find(&entries, "big");
    assert_eq!(big.body, "1. above average size. Synonyms: large.");
    assert!(big.aliases.contains(&"bigger".to_owned()));
    assert_eq!(
        find(&entries, "large").body,
        "1. above average size. Synonyms: big."
    );

    let run = find(&entries, "run");
    assert!(run.aliases.contains(&"ran".to_owned()));
    assert!(run.aliases.contains(&"runs".to_owned()));
    assert_eq!(run.url, None);
}

#[test]
fn wordnet_data_that_does_not_parse_is_refused() {
    let mut files = wordnet_files();
    for (name, bytes) in &mut files {
        if name.ends_with("data.noun") {
            bytes.extend_from_slice(b"00000500 17 n 01 broken\n");
        }
    }
    assert!(wordnet::entries(&members(&files)).is_err());

    let mut files = wordnet_files();
    files.retain(|(name, _)| !name.ends_with("noun.exc"));
    assert!(wordnet::entries(&members(&files)).is_err());

    // An index that names a synset the data file does not have.
    let mut files = wordnet_files();
    for (name, bytes) in &mut files {
        if name.ends_with("index.noun") {
            bytes.extend_from_slice(b"ghost n 1 0 1 0 09999999\n");
        }
    }
    assert!(wordnet::entries(&members(&files)).is_err());
}

#[test]
fn the_wordnet_pack_finds_the_senses_of_bank_and_irregular_forms() {
    let (_input, _out, entry, built) = build_fixture("wordnet");
    assert_eq!(built.rows, 8);

    let result = probe(&built.path, "bank").unwrap();
    let ids: Vec<&str> = result.passages.iter().map(|p| p.id.as_str()).collect();
    assert_eq!(ids, ["wordnet:3.1:bank#0", "wordnet:3.1:bank#1"]);
    assert!(
        result.passages[0]
            .text
            .starts_with("bank (noun): 1. sloping land")
    );
    assert!(
        result.passages[0]
            .text
            .contains("2. a financial institution that accepts deposits")
    );
    assert!(
        result.passages[1]
            .text
            .starts_with("bank (verb): 1. tip laterally.")
    );

    let result = probe(&built.path, "ran").unwrap();
    assert_eq!(result.passages[0].id, "wordnet:3.1:run#0");

    // Every result names its licence, its attribution and its licence URL.
    assert_eq!(result.attribution, std::slice::from_ref(&entry.attribution));
    assert!(
        result.passages[0]
            .text
            .ends_with(&format!(", {}, adapted/trimmed]", entry.licence_url)),
        "{}",
        result.passages[0].text
    );
    assert!(result.passages[0].source.contains(&entry.licence));
}

// ------------------------------------------------------------------------------------- Rust

#[test]
fn rust_entries_are_stable_public_api_with_signatures() {
    let entries = rust_std::entries(&members(&rust_files())).unwrap();
    let headwords: Vec<&str> = entries.iter().map(|e| e.headword.as_str()).collect();
    for expected in [
        "Vec::push",
        "str::split",
        "str",
        "std::vec::Vec",
        "std::vec",
        "std::mem::swap",
        "std::option::Option",
        "Option::Some",
        "Option::None",
        "std::iter::Iterator",
        "Iterator::next",
        "std::fs::read_to_string",
    ] {
        assert!(
            headwords.contains(&expected),
            "{expected} is missing: {headwords:?}"
        );
    }
    for unexpected in [
        "Vec::secret",
        "Vec::nightly_only",
        "Vec::helper",
        "Vec::clone",
    ] {
        assert!(!headwords.contains(&unexpected), "{unexpected} is listed");
    }
    assert!(
        !headwords
            .iter()
            .any(|h| h.contains("core_arch") || h.contains("_mm_add")),
        "{headwords:?}"
    );

    assert_eq!(
        find(&entries, "Vec::push").body,
        "pub const fn push(&mut self, value: T)\nAppends an element to the back of a collection."
    );
    assert_eq!(
        find(&entries, "str::split").body.lines().next().unwrap(),
        "pub fn split<P: Pattern>(&self, pat: P) -> Split<'_, P>"
    );
    assert_eq!(
        find(&entries, "std::mem::swap")
            .body
            .lines()
            .next()
            .unwrap(),
        "pub const fn swap<T>(x: &mut T, y: &mut T)"
    );
    assert_eq!(
        find(&entries, "Iterator::next")
            .body
            .lines()
            .next()
            .unwrap(),
        "fn next(&mut self) -> Option<Self::Item>"
    );
    assert_eq!(
        find(&entries, "std::fs::read_to_string")
            .body
            .lines()
            .next()
            .unwrap(),
        "pub fn read_to_string<P: AsRef<Path>>(path: P) -> io::Result<String>"
    );
    assert_eq!(
        find(&entries, "std::vec::Vec").body.lines().next().unwrap(),
        "struct Vec<T>"
    );

    // Items of `core` and `alloc` are listed under `std`, and their own path is an alias.
    assert!(
        find(&entries, "std::vec::Vec")
            .aliases
            .contains(&"alloc::vec::Vec".to_owned())
    );
    assert!(
        find(&entries, "std::mem::swap")
            .aliases
            .contains(&"core::mem::swap".to_owned())
    );
    assert!(
        find(&entries, "Vec::push")
            .aliases
            .contains(&"std::vec::Vec::push".to_owned())
    );
    assert_eq!(
        find(&entries, "Vec::push").url.as_deref(),
        Some("https://doc.rust-lang.org/std/vec/struct.Vec.html#method.push")
    );
}

#[test]
fn rust_json_of_another_format_or_without_a_crate_is_refused() {
    let mut core = core_json();
    core["format_version"] = json!(62);
    let files = rust_files_with(&alloc_json(), &core, &std_json());
    let error = rust_std::entries(&members(&files)).unwrap_err();
    assert!(error.to_string().contains("format 62"), "{error}");

    let mut files = rust_files();
    files.retain(|(name, _)| !name.ends_with("/std.json"));
    assert!(rust_std::entries(&members(&files)).is_err());

    let mut files = rust_files();
    files[0].1 = b"{not json".to_vec();
    assert!(rust_std::entries(&members(&files)).is_err());
}

#[test]
fn the_rust_pack_finds_vec_push_and_str_split() {
    let (_input, _out, entry, built) = build_fixture("rust-std");
    let version = &entry.version;

    let result = probe(&built.path, "Vec::push").unwrap();
    assert_eq!(
        result.passages[0].id,
        format!("rust-std:{version}:Vec%3A%3Apush#0")
    );
    assert!(
        result.passages[0]
            .text
            .contains("pub const fn push(&mut self, value: T)")
    );
    assert_eq!(
        result.passages[0].source,
        format!("rust-std (MIT OR Apache-2.0), version {version}")
    );

    // A bare method name and the full path find the same entry.
    for query in ["push", "std::vec::Vec::push"] {
        let result = probe(&built.path, query).unwrap();
        assert_eq!(
            result.passages[0].id,
            format!("rust-std:{version}:Vec%3A%3Apush#0"),
            "{query}"
        );
    }

    let result = probe(&built.path, "str::split").unwrap();
    assert_eq!(
        result.passages[0].id,
        format!("rust-std:{version}:str%3A%3Asplit#0")
    );
    assert!(
        result.passages[0]
            .text
            .contains("split<P: Pattern>(&self, pat: P)")
    );
    assert_eq!(result.attribution, std::slice::from_ref(&entry.attribution));
}

// ------------------------------------------------------------------------------------ Python

#[test]
fn python_entries_come_from_signatures_with_their_bodies() {
    let entries = python_docs::entries(&members(&python_files()), "3.14.10").unwrap();
    let headwords: Vec<&str> = entries.iter().map(|e| e.headword.as_str()).collect();
    assert_eq!(
        headwords,
        [
            "len",
            "str.split",
            "KeyError",
            "collections",
            "collections.OrderedDict",
            "collections.OrderedDict.popitem",
            "os.path",
            "os.path.exists",
            "os.path.join",
        ]
    );

    let module = find(&entries, "os.path");
    assert_eq!(module.pos, "module");
    assert!(
        module
            .body
            .starts_with("os.path: Common pathname manipulations\n")
    );
    assert!(
        module
            .body
            .contains("This module implements some useful functions on pathnames.")
    );
    assert!(!module.body.contains("Source code"));
    assert_eq!(
        module.url.as_deref(),
        Some("https://docs.python.org/3.14/library/os.path.html")
    );

    let join = find(&entries, "os.path.join");
    assert_eq!(join.pos, "function");
    assert_eq!(join.kind, "api");
    assert!(join.body.starts_with(
        "os.path.join(path, /, *paths)\nJoin one or more path segments intelligently."
    ));
    // Wrapped lines are joined; the code block keeps its lines.
    assert!(
        join.body
            .contains("exactly one directory separator following each non-empty part.")
    );
    assert!(
        join.body.contains(">>> os.path.join('/a', '/b')\n   '/b'"),
        "{}",
        join.body
    );
    assert_eq!(
        join.url.as_deref(),
        Some("https://docs.python.org/3.14/library/os.path.html#os.path.join")
    );

    // Overloads share one entry; a member of a class is qualified by it.
    let class = find(&entries, "collections.OrderedDict");
    assert_eq!(class.pos, "class");
    assert!(class.body.starts_with(
        "class collections.OrderedDict(**kwargs)\nclass collections.OrderedDict(mapping, /, **kwargs)\nReturn an instance"
    ));
    assert!(!class.body.contains("popitem"));
    let member = find(&entries, "collections.OrderedDict.popitem");
    assert_eq!(member.pos, "method");
    assert!(
        member
            .body
            .starts_with("popitem(last=True)\nThe \"popitem()\" method")
    );

    assert_eq!(find(&entries, "KeyError").pos, "exception");
    assert_eq!(
        find(&entries, "str.split").url.as_deref(),
        Some("https://docs.python.org/3.14/builtins/stdtypes.html#str.split")
    );
    // Prose, and pages outside library/ and builtins/, are not entries.
    assert!(!headwords.contains(&"Note"));
    assert_eq!(headwords.iter().filter(|h| **h == "len").count(), 1);
}

#[test]
fn repeated_python_headwords_get_ordinals() {
    let mut files = python_files();
    files.push((
        "python-3.14.10-docs-text/library/other.txt".to_owned(),
        b"len(x)\n\n   Another len.\n".to_vec(),
    ));
    let entries = python_docs::entries(&members(&files), "3.14.10").unwrap();
    let lens: Vec<i64> = entries
        .iter()
        .filter(|e| e.headword == "len")
        .map(|e| e.ordinal)
        .collect();
    assert_eq!(lens, [0, 1]);
    assert!(python_docs::entries(&members(&files), "three").is_err());
}

#[test]
fn the_python_pack_finds_os_path_join_and_str_split() {
    let (_input, _out, entry, built) = build_fixture("python-docs");
    let version = &entry.version;
    for (query, id) in [
        (
            "os.path.join",
            format!("python-docs:{version}:os.path.join#0"),
        ),
        ("str.split", format!("python-docs:{version}:str.split#0")),
        ("join", format!("python-docs:{version}:os.path.join#0")),
        (
            "popitem",
            format!("python-docs:{version}:collections.OrderedDict.popitem#0"),
        ),
    ] {
        let result = probe(&built.path, query).unwrap();
        assert_eq!(result.passages[0].id, id, "{query}");
        assert_eq!(result.attribution, std::slice::from_ref(&entry.attribution));
    }
    let result = probe(&built.path, "os.path.join").unwrap();
    assert!(
        result.passages[0]
            .text
            .starts_with("os.path.join (function): os.path.join(path, /, *paths)")
    );
}

// ------------------------------------------------------------------------------------ licence

/// What each fixture pack's licence file must hold, from its archive.
fn licence_expectations(pack: &str) -> &'static [&'static str] {
    match pack {
        "wordnet" => &[
            "WordNet 3.1 Copyright 2011 by Princeton University.  All rights reserved.",
            "\"AS IS\" AND PRINCETON UNIVERSITY",
        ],
        "python-docs" => &[
            "Copyright \u{a9} 2001-2026 Python Software Foundation. All rights reserved.",
            "PYTHON SOFTWARE FOUNDATION LICENSE VERSION 2",
            "fixture licence body",
        ],
        "rust-std" => &[
            "== LICENSE-APACHE ==",
            "Apache License\nVersion 2.0, January 2004",
            "== LICENSE-MIT ==",
            "Permission is hereby granted, free of charge",
            "== COPYRIGHT ==",
            "Third-party notices (fixture).",
        ],
        other => panic!("no expectation for {other}"),
    }
}

#[test]
fn every_pack_ships_the_licence_text_of_its_source_next_to_pack_db() {
    for pack in ["wordnet", "python-docs", "rust-std"] {
        let (_input, out, entry, built) = build_fixture(pack);
        let path = out.path().join(pack).join(&entry.version).join("LICENSE");
        assert_eq!(built.licence_path, path, "{pack}");
        let text = std::fs::read_to_string(&path).expect("the licence file exists");
        for wanted in licence_expectations(pack) {
            assert!(
                text.contains(wanted),
                "{pack}: {wanted:?} is not in\n{text}"
            );
        }
        assert_eq!(
            imperium_lookup::hash::sha256_file(&path).unwrap(),
            built.licence_sha256,
            "{pack}"
        );
        // Next to the pack, which is not touched by it.
        assert_eq!(built.path.parent(), path.parent(), "{pack}");
    }
}

#[test]
fn the_wordnet_licence_is_the_archives_header_without_its_line_numbers() {
    let (_input, _out, _entry, built) = build_fixture("wordnet");
    assert_eq!(
        std::fs::read_to_string(&built.licence_path).unwrap(),
        "This software and database is being provided to you, the LICENSEE, by\n\
         Princeton University under the following license.\n\
         Permission to use, copy, modify and distribute this software and database.\n\
         WordNet 3.1 Copyright 2011 by Princeton University.  All rights reserved.\n\
         THIS SOFTWARE AND DATABASE IS PROVIDED \"AS IS\" AND PRINCETON UNIVERSITY MAKES NO\n\
         REPRESENTATIONS OR WARRANTIES.\n"
    );
}

#[test]
fn a_licence_is_never_written_from_memory() {
    // The same fixture archives, each without the text its pack ships; the build stops with the
    // name of what is missing and writes nothing.
    let cases: [(&str, &str); 5] = [
        ("python-docs", "copyright.txt"),
        ("python-docs", "license.txt"),
        ("rust-std", "LICENSE-MIT"),
        ("rust-std", "LICENSE-APACHE"),
        ("wordnet", "data.noun"),
    ];
    for (pack, missing) in cases {
        let mut files = match pack {
            "wordnet" => wordnet_files(),
            "rust-std" => rust_files(),
            _ => python_files(),
        };
        if pack == "wordnet" {
            // The header is gone; the data is not.
            for (name, bytes) in &mut files {
                if name.ends_with(missing) {
                    let text = String::from_utf8(bytes.clone()).unwrap();
                    let data: Vec<&str> = text.lines().filter(|l| !l.starts_with(' ')).collect();
                    *bytes = format!("{}\n", data.join("\n")).into_bytes();
                }
            }
        } else {
            files.retain(|(name, _)| !name.ends_with(missing));
        }
        let (input, entry) = staged_files(pack, &files);
        let out = TempDir::new().unwrap();
        let error = build(&entry, input.path(), out.path(), COMMIT).unwrap_err();
        assert!(
            error.to_string().contains(missing) || error.to_string().contains("licence"),
            "{pack} without {missing}: {error}"
        );
        assert!(!out.path().join(pack).exists(), "{pack} wrote something");
    }
}

#[test]
fn a_wordnet_header_without_the_notice_is_refused() {
    let mut files = wordnet_files();
    for (name, bytes) in &mut files {
        if name.ends_with("data.noun") {
            let text = String::from_utf8(bytes.clone()).unwrap();
            *bytes = text.replace("Copyright", "Copy right").into_bytes();
        }
    }
    let error = wordnet::licence(&members(&files)).unwrap_err();
    assert!(error.to_string().contains("Copyright"), "{error}");
}

#[test]
fn the_licence_file_name_must_be_a_plain_file_name() {
    let text = std::fs::read_to_string(LOCK).unwrap().replace("\r\n", "\n");
    let with = |name: &str| {
        Lock::parse(&text.replacen(
            "licence_file = \"LICENSE\"",
            &format!("licence_file = \"{name}\""),
            1,
        ))
    };
    assert!(with("LICENSE").is_ok());
    assert!(with("LICENSE.txt").is_ok());
    for bad in ["../LICENSE", "a/LICENSE", "pack.db", "manifest.json", ""] {
        assert!(with(bad).is_err(), "{bad:?} was accepted");
    }
    // Left out, it is `LICENSE`.
    let without = text.replace("licence_file = \"LICENSE\"\n", "");
    let lock = Lock::parse(&without).unwrap();
    assert!(lock.pack.iter().all(|p| p.licence_file == "LICENSE"));
}

// ------------------------------------------------------------------- artifact caps and names

/// A `.tar.gz` of `(name, kind, bytes)` entries, with the names written as they are (a `..`
/// part is allowed, which the tar builder's own `append_data` refuses).
fn raw_tar(entries: &[(&str, tar::EntryType, &[u8])]) -> Vec<u8> {
    let mut builder = tar::Builder::new(flate2::write::GzEncoder::new(
        Vec::new(),
        flate2::Compression::fast(),
    ));
    for (name, kind, data) in entries {
        let mut header = tar::Header::new_gnu();
        header.set_entry_type(*kind);
        let regular = *kind == tar::EntryType::Regular;
        header.set_size(if regular { data.len() as u64 } else { 0 });
        header.set_mode(0o644);
        let old = header.as_old_mut();
        old.name[..name.len()].copy_from_slice(name.as_bytes());
        if !regular {
            header.set_link_name("/etc/passwd").unwrap();
        }
        header.set_cksum();
        let body: &[u8] = if regular { data } else { &[] };
        builder.append(&header, body).unwrap();
    }
    builder.into_inner().unwrap().finish().unwrap()
}

const GEESE: &[u8] = b"geese goose\n";
const ESCAPE: &[u8] = b"escape";
const NONE: &[u8] = b"";

fn write_zip(entries: &[(&str, Option<&[u8]>)]) -> Vec<u8> {
    let mut zip = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    for (name, data) in entries {
        match data {
            Some(data) => {
                zip.start_file(*name, zip::write::SimpleFileOptions::default())
                    .unwrap();
                zip.write_all(data).unwrap();
            }
            None => zip
                .add_symlink(
                    *name,
                    "/etc/passwd",
                    zip::write::SimpleFileOptions::default(),
                )
                .unwrap(),
        }
    }
    zip.finish().unwrap().into_inner()
}

#[test]
fn links_and_members_that_leave_the_archive_are_skipped() {
    use tar::EntryType::{Regular, Symlink};
    let dir = TempDir::new().unwrap();
    let tgz = dir.path().join("x.tar.gz");
    std::fs::write(
        &tgz,
        raw_tar(&[
            ("dict/noun.exc", Regular, GEESE),
            ("dict/verb.exc", Symlink, NONE),
            ("../dict/adj.exc", Regular, ESCAPE),
            ("dict/../adv.exc", Regular, ESCAPE),
            ("/abs/index.noun", Regular, ESCAPE),
        ]),
    )
    .unwrap();
    let zipped = dir.path().join("x.zip");
    std::fs::write(
        &zipped,
        write_zip(&[
            ("dict/noun.exc", Some(GEESE)),
            ("dict/verb.exc", None),
            ("../dict/adj.exc", Some(ESCAPE)),
            ("/abs/index.noun", Some(ESCAPE)),
        ]),
    )
    .unwrap();
    for path in [&tgz, &zipped] {
        let read = artifact::read_members(path, &wordnet::wants).unwrap();
        let names: Vec<&str> = read.keys().map(String::as_str).collect();
        assert_eq!(names, ["dict/noun.exc"], "{}", path.display());
    }
    // Nothing was extracted anywhere: the folder holds the two archives only.
    assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 2);
}

#[test]
fn a_member_over_the_cap_and_members_over_the_total_cap_are_refused() {
    let limits = artifact::Limits {
        member_bytes: 10,
        total_bytes: 15,
    };
    let dir = TempDir::new().unwrap();
    let read = |name: &str, files: &[(&str, &str)]| {
        let path = dir.path().join(name);
        std::fs::write(&path, archive(name, &text_files(files))).unwrap();
        artifact::read_members_with(&path, &wordnet::wants, limits)
    };
    for name in ["a.tar.gz", "b.zip"] {
        // At the cap is fine.
        let ok = read(name, &[("dict/noun.exc", "0123456789")]).unwrap();
        assert_eq!(ok.len(), 1, "{name}");
        // One byte over the member cap.
        let error = read(name, &[("dict/noun.exc", "0123456789a")]).unwrap_err();
        assert!(
            error.to_string().contains("larger than 10 bytes"),
            "{name}: {error}"
        );
        // Each member within its cap, together over the total.
        let error = read(
            name,
            &[("dict/noun.exc", "01234567"), ("dict/verb.exc", "01234567")],
        )
        .unwrap_err();
        assert!(
            error.to_string().contains("exceed 15 bytes"),
            "{name}: {error}"
        );
        // A member nobody wants does not count against either cap.
        let ok = read(
            name,
            &[
                ("dict/noun.exc", "01234567"),
                ("dict/cousin.exc", "0123456789abcdefghij"),
            ],
        )
        .unwrap();
        assert_eq!(ok.len(), 1, "{name}");
    }
}

#[test]
fn the_pinned_size_is_checked_before_the_hash() {
    let dir = TempDir::new().unwrap();
    let path = dir.path().join("a.bin");
    std::fs::write(&path, b"twelve bytes").unwrap();
    let (sha256, size) = artifact::pin(&path).unwrap();
    assert_eq!(size, 12);
    assert!(artifact::verify(&path, &sha256, 12, "a.bin").is_ok());
    // No size pinned: only the hash counts.
    assert!(artifact::verify(&path, &sha256, 0, "a.bin").is_ok());
    // The hash is right, the size is not: refused for its size.
    let error = artifact::verify(&path, &sha256, 11, "a.bin").unwrap_err();
    assert!(error.to_string().contains("size mismatch"), "{error}");
    // Neither is right: the size is what is reported.
    let error = artifact::verify(&path, &"0".repeat(64), 13, "a.bin").unwrap_err();
    assert!(error.to_string().contains("size mismatch"), "{error}");
}

#[test]
fn a_build_refuses_an_artifact_whose_size_differs_from_the_lock() {
    let (input, mut entry) = staged("wordnet");
    entry.upstream[0].size += 1;
    let out = TempDir::new().unwrap();
    let error = build(&entry, input.path(), out.path(), COMMIT).unwrap_err();
    assert!(error.to_string().contains("size mismatch"), "{error}");
    assert!(!out.path().join("wordnet").exists());
}

// ----------------------------------------------------------------------- unstable const fn

#[test]
fn a_const_fn_whose_const_stability_is_unstable_is_shown_without_const() {
    let mut alloc = alloc_json();
    alloc["index"]["11"]["const_stability"] =
        json!({"feature": "const_vec_push", "level": "unstable"});
    let files = rust_files_with(&alloc, &core_json(), &std_json());
    let entries = rust_std::entries(&members(&files)).unwrap();
    assert_eq!(
        find(&entries, "Vec::push").body,
        "pub fn push(&mut self, value: T)\nAppends an element to the back of a collection."
    );
    // A stable const-ness keeps the `const`.
    let mut alloc = alloc_json();
    alloc["index"]["11"]["const_stability"] =
        json!({"feature": "const_vec_push", "level": {"stable": {"since": "1.99.0"}}});
    let files = rust_files_with(&alloc, &core_json(), &std_json());
    let entries = rust_std::entries(&members(&files)).unwrap();
    assert!(
        find(&entries, "Vec::push")
            .body
            .starts_with("pub const fn push(")
    );
}

#[test]
fn wordnet_headers_that_disagree_are_refused_and_only_real_line_numbers_are_stripped() {
    let mut files = wordnet_files();
    for (name, bytes) in &mut files {
        if name.ends_with("index.adv") {
            let text = String::from_utf8(bytes.clone()).unwrap();
            *bytes = text
                .replace("REPRESENTATIONS", "REPRESENTATION")
                .into_bytes();
        }
    }
    let error = wordnet::licence(&members(&files)).unwrap_err();
    assert!(error.to_string().contains("differ"), "{error}");

    // Only the line number is stripped; a number-like word after it stays.
    let mut files = wordnet_files();
    for (_, bytes) in &mut files {
        let text = String::from_utf8(bytes.clone()).unwrap();
        *bytes = text
            .replace("  6 REPRESENTATIONS", "  6 1990s REPRESENTATIONS")
            .into_bytes();
    }
    let text = wordnet::licence(&members(&files)).unwrap();
    assert!(text.contains("1990s REPRESENTATIONS"), "{text}");
}
