//! The builders of the share-alike packs (`wiktionary-en`, `mdn`) on tiny synthetic fixtures in
//! the real upstream formats.
//!
//! The lock file lists neither pack yet, so each test makes its own lock entry from a text and
//! pins the fixture it builds. The fixture text is written for these tests; it is not upstream
//! text.

use std::io::Write;

use imperium_lookup_packs::artifact::{self, Members};
use imperium_lookup_packs::lock::{Lock, PackEntry, Upstream};
use imperium_lookup_packs::{build, changes, mdn, probe, wiktionary};
use tempfile::TempDir;

const COMMIT: &str = "0123456789abcdef";

/// A lock entry for a fixture pack. `extra` is added to the pack's own keys.
fn entry_text(
    name: &str,
    kind: &str,
    upstream: &str,
    sha256: &str,
    size: u64,
    extra: &str,
) -> String {
    format!(
        r#"schema = 1

[[pack]]
name = "{name}"
version = "2026-01-01"
kind = "{kind}"
tier = "core"
licence = "CC-BY-SA-4.0"
licence_url = "https://creativecommons.org/licenses/by-sa/4.0/"
attribution = "Fixture contributors, CC BY-SA 4.0, https://creativecommons.org/licenses/by-sa/4.0/"
upstream_note = "synthetic fixture"
built_at = "2026-01-01T00:00:00Z"
{extra}

[[pack.upstream]]
name = "{upstream}"
url = "https://example.invalid/{upstream}"
sha256 = "{sha256}"
size = {size}

[pack.release]
state = "pending"
"#
    )
}

fn entry(name: &str, kind: &str, upstream: &str, sha256: &str, size: u64) -> PackEntry {
    let text = entry_text(
        name,
        kind,
        upstream,
        sha256,
        size,
        "share_alike = true\nlicence_cleared = true",
    );
    Lock::parse(&text).expect("the fixture entry is valid").pack[0].clone()
}

fn tar_gz(files: &[(String, Vec<u8>)]) -> Vec<u8> {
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

fn gzip(bytes: &[u8]) -> Vec<u8> {
    let mut encoder = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
    encoder.write_all(bytes).unwrap();
    encoder.finish().unwrap()
}

/// Writes `bytes` as `name` in a new folder and returns the folder and the file's pin.
fn stage(name: &str, bytes: &[u8]) -> (TempDir, String, u64) {
    let dir = TempDir::new().unwrap();
    let path = dir.path().join(name);
    std::fs::write(&path, bytes).unwrap();
    let (sha256, size) = artifact::pin(&path).unwrap();
    (dir, sha256, size)
}

/// The fixture licence text: it carries the marks the builders require of a share-alike licence.
const SHARE_ALIKE_LICENCE: &str =
    "Creative Commons Attribution-ShareAlike (fixture licence text)\n";

// ------------------------------------------------------------------------------- Wiktionary

fn wiktionary_lines() -> String {
    let lines = [
        r#"{"word":"ephemeral","lang_code":"en","lang":"English","pos":"adj","senses":[{"glosses":["Lasting for a very short time."],"examples":[{"text":"An ephemeral joy."}],"synonyms":[{"word":"fleeting"},{"word":"brief"}]},{"glosses":["Living for only a day."],"tags":["biology"]}],"forms":[{"form":"more ephemeral","tags":["comparative"]},{"form":"no-table-tags","tags":["table-tags"]}],"etymology_text":"From Ancient Greek ephemeros, lasting a day.","sounds":[{"ipa":"/i.fem.ral/"}],"translations":[{"word":"fugace","lang_code":"it"}]}"#,
        r#"{"word":"run","lang_code":"en","pos":"verb","senses":[{"glosses":["To move quickly on foot."]},{"glosses":["To operate.","To operate a machine."]}],"forms":[{"form":"ran","tags":["past"]},{"form":"running","tags":["participle"]},{"form":"runs"}]}"#,
        r#"{"word":"run","lang_code":"en","pos":"noun","senses":[{"glosses":["An act of running."]}]}"#,
        r#"{"word":"ephemeral","lang_code":"fr","lang":"French","pos":"adj","senses":[{"glosses":["ephemere (French section)"]}]}"#,
        r#"{"word":"nogloss","lang_code":"en","pos":"noun","senses":[{"tags":["no-gloss"]}]}"#,
        r#"{"word":"new york","lang_code":"en","pos":"name","senses":[{"glosses":["A city."]}]}"#,
        "",
    ];
    lines.join("\n")
}

#[test]
fn wiktionary_keeps_english_headwords_with_senses_forms_and_a_short_tail() {
    let entries =
        wiktionary::entries_from_reader(wiktionary_lines().as_bytes()).expect("the fixture reads");
    let heads: Vec<(&str, i64)> = entries
        .iter()
        .map(|e| (e.headword.as_str(), e.ordinal))
        .collect();
    // The French section, the gloss-less entry and the blank line are dropped; a repeated
    // headword gets the next ordinal.
    assert_eq!(
        heads,
        [("ephemeral", 0), ("run", 0), ("run", 1), ("new york", 0)]
    );
    let ephemeral = &entries[0];
    assert_eq!(ephemeral.kind, "word");
    assert_eq!(ephemeral.pos, "adjective");
    assert_eq!(ephemeral.aliases, ["more ephemeral"]);
    assert_eq!(
        ephemeral.url.as_deref(),
        Some("https://en.wiktionary.org/wiki/ephemeral")
    );
    assert!(
        ephemeral.body.contains("1. Lasting for a very short time."),
        "{}",
        ephemeral.body
    );
    assert!(ephemeral.body.contains("Example: \"An ephemeral joy.\""));
    assert!(
        ephemeral
            .body
            .contains("2. (biology) Living for only a day.")
    );
    assert!(ephemeral.body.contains("Synonyms: brief, fleeting."));
    assert!(ephemeral.body.contains("Etymology: From Ancient Greek"));
    assert!(ephemeral.body.contains("Pronunciation: /i.fem.ral/"));
    // Translations are dropped.
    assert!(!ephemeral.body.contains("fugace"));
    // A nested gloss keeps its most specific level; forms become aliases.
    assert!(entries[1].body.contains("2. To operate a machine."));
    assert_eq!(entries[1].aliases, ["ran", "running", "runs"]);
    assert_eq!(entries[3].pos, "proper noun");
    assert_eq!(
        entries[3].url.as_deref(),
        Some("https://en.wiktionary.org/wiki/new_york")
    );
}

#[test]
fn wiktionary_bounds_every_part_of_an_entry() {
    let long = "word ".repeat(2_000);
    let senses: Vec<String> = (0..20)
        .map(|i| {
            format!(r#"{{"glosses":["sense {i} {long}"],"examples":[{{"text":"example {i}"}}]}}"#)
        })
        .collect();
    let line = format!(
        r#"{{"word":"big","lang_code":"en","pos":"noun","senses":[{}],"etymology_text":"{long}"}}"#,
        senses.join(",")
    );
    let entries = wiktionary::entries_from_reader(line.as_bytes()).unwrap();
    let body = &entries[0].body;
    assert!(body.chars().count() <= 4_000);
    assert!(body.contains("8. sense 7"));
    assert!(!body.contains("9. sense 8"));
    assert_eq!(body.matches("Example:").count(), 3);
}

#[test]
fn wiktionary_input_that_is_not_json_lines_is_refused_with_its_line_number() {
    let text = format!("{}\nnot json\n", wiktionary_lines());
    let line = text.lines().position(|l| l == "not json").unwrap() + 1;
    let error = wiktionary::entries_from_reader(text.as_bytes()).unwrap_err();
    assert!(
        error.to_string().starts_with(&format!("line {line}:")),
        "{error}"
    );
    let error = wiktionary::entries_from_reader("[1, 2]".as_bytes()).unwrap_err();
    assert!(error.to_string().contains("not a JSON object"), "{error}");
    let error = wiktionary::entries_from_reader(&b"\xff\xfe\n"[..]).unwrap_err();
    assert!(error.to_string().contains("not UTF-8"), "{error}");
}

/// Writes the licence text next to the staged extraction and pins it as a second upstream.
fn add_wiktionary_licence(input: &TempDir, entry: &mut PackEntry, text: &str) {
    let name = "legalcode.txt";
    let path = input.path().join(name);
    std::fs::write(&path, text).unwrap();
    let (sha256, size) = artifact::pin(&path).unwrap();
    entry.upstream.push(Upstream {
        name: name.to_owned(),
        url: format!("https://example.invalid/{name}"),
        sha256,
        size,
    });
}

fn build_wiktionary(name: &str, bytes: &[u8]) -> (TempDir, TempDir, PackEntry) {
    let (input, sha256, size) = stage(name, bytes);
    let mut entry = entry("wiktionary-en", "dictionary", name, &sha256, size);
    add_wiktionary_licence(&input, &mut entry, SHARE_ALIKE_LICENCE);
    let out = TempDir::new().unwrap();
    (input, out, entry)
}

#[test]
fn the_wiktionary_pack_builds_twice_to_the_same_bytes_from_plain_or_gzip_input() {
    let text = wiktionary_lines();
    let mut hashes = Vec::new();
    for (name, bytes) in [
        ("extract.jsonl", text.clone().into_bytes()),
        ("extract.jsonl.gz", gzip(text.as_bytes())),
    ] {
        let (input, out_a, entry) = build_wiktionary(name, &bytes);
        let out_b = TempDir::new().unwrap();
        let a = build(&entry, input.path(), out_a.path(), COMMIT).unwrap();
        let b = build(&entry, input.path(), out_b.path(), COMMIT).unwrap();
        assert_eq!(a.sha256, b.sha256, "{name}");
        assert_eq!(a.rows, 4, "{name}");
        hashes.push(a.sha256);
    }
    // The same entries in either container give the same pack.
    assert_eq!(hashes[0], hashes[1]);
}

#[test]
fn the_wiktionary_pack_finds_a_word_by_headword_by_form_and_carries_its_licence() {
    let (input, out, entry) = build_wiktionary("extract.jsonl", wiktionary_lines().as_bytes());
    let built = build(&entry, input.path(), out.path(), COMMIT).unwrap();
    let result = probe(&built.path, "ephemeral").unwrap();
    assert!(
        result.passages[0]
            .id
            .starts_with("wiktionary-en:2026-01-01:ephemeral#0"),
        "{:?}",
        result.passages[0]
    );
    let text = &result.passages[0].text;
    assert!(text.contains("CC-BY-SA-4.0"), "{text}");
    assert!(text.contains("adapted"), "{text}");
    assert!(
        result.attribution[0].contains("Fixture contributors"),
        "{:?}",
        result.attribution
    );
    // An inflected form finds the headword, and a repeated headword has both entries.
    let ran = probe(&built.path, "ran").unwrap();
    assert_eq!(ran.passages[0].id, "wiktionary-en:2026-01-01:run#0");
    let run = probe(&built.path, "run").unwrap();
    assert!(run.passages.iter().any(|p| p.id.ends_with(":run#1")));
}

// ------------------------------------------------------------------------------------- MDN

fn page(front: &[(&str, &str)], body: &str) -> Vec<u8> {
    let mut text = String::from("---\n");
    for (key, value) in front {
        text.push_str(&format!("{key}: {value}\n"));
    }
    text.push_str("---\n\n");
    text.push_str(body);
    text.into_bytes()
}

const PUSH_BODY: &str = "{{JSRef}}\n\nThe **`push()`** method of {{jsxref(\"Array\")}} instances adds the given elements to the end of an array. See [the guide](/en-US/docs/Web/JavaScript/Guide) and {{domxref(\"Array.length\", \"its length\")}}.\n\n{{InteractiveExample(\"JavaScript Demo: Array.push()\")}}\n\n## Syntax\n\n```js\npush(element0)\n```\n\n### Parameters\n\n- `element0`\n  - The element to add.\n\n> [!NOTE]\n> This method changes the length.\n\n<!-- hidden note -->\n\n## Examples\n\nExample text that is dropped.\n\n## Specifications\n\n{{Specifications}}\n\n## Browser compatibility\n\n{{Compat}}\n\n## See also\n\n- {{jsxref(\"Array.prototype.pop()\")}}\n";

fn mdn_files() -> Vec<(String, Vec<u8>)> {
    let root = "content-0123abc/files/en-us/web";
    let push = page(
        &[
            ("title", "Array.prototype.push()"),
            ("slug", "Web/JavaScript/Reference/Global_Objects/Array/push"),
            ("page-type", "javascript-instance-method"),
        ],
        PUSH_BODY,
    );
    let div = page(
        &[
            ("title", "\"<div>: The Content Division element\""),
            ("slug", "Web/HTML/Reference/Elements/div"),
            ("page-type", "html-element"),
        ],
        "The **`<div>`** HTML element is the generic container for flow content. {{htmlelement(\"span\")}} is its inline kin.\n\n## Attributes\n\nThis element has no special attributes.\n",
    );
    let display = page(
        &[
            ("title", "display"),
            ("slug", "Web/CSS/display"),
            ("page-type", "css-property"),
        ],
        "The **`display`** CSS property sets whether an element is treated as a block or inline box.\n",
    );
    let landing = page(
        &[
            ("title", "JavaScript reference"),
            ("slug", "Web/JavaScript/Reference"),
            ("page-type", "landing-page"),
        ],
        "A list of pages.\n",
    );
    let guide = page(
        &[("title", "Guide"), ("slug", "Web/JavaScript/Guide")],
        "A guide.\n",
    );
    let french = page(&[("title", "Tableau"), ("slug", "fr/x")], "Texte.\n");
    vec![
        (
            format!("{root}/javascript/reference/global_objects/array/push/index.md"),
            push,
        ),
        (format!("{root}/html/reference/elements/div/index.md"), div),
        (format!("{root}/css/display/index.md"), display),
        (format!("{root}/javascript/reference/index.md"), landing),
        (format!("{root}/javascript/guide/index.md"), guide),
        (
            "content-0123abc/files/fr/web/javascript/tableau/index.md".to_owned(),
            french,
        ),
        (
            format!("{root}/learn/first/index.md"),
            page(&[("title", "Learn"), ("slug", "Web/Learn")], "x\n"),
        ),
        (format!("{root}/api/readme.txt"), b"not a page".to_vec()),
        (
            "content-0123abc/LICENSE.md".to_owned(),
            SHARE_ALIKE_LICENCE.as_bytes().to_vec(),
        ),
    ]
}

fn members_of(files: &[(String, Vec<u8>)]) -> Members {
    let wanted: Members = files
        .iter()
        .filter(|(path, _)| mdn::wants(path))
        .cloned()
        .collect();
    wanted
}

#[test]
fn mdn_reads_only_english_reference_pages_of_the_web_platform() {
    let files = mdn_files();
    let kept: Vec<&str> = files
        .iter()
        .map(|(p, _)| p.as_str())
        .filter(|p| mdn::wants(p) && !p.ends_with("/LICENSE.md"))
        .collect();
    assert_eq!(kept.len(), 4, "{kept:?}");
    // The repository's own licence file at the top of the archive is read too, for the notice.
    assert!(mdn::wants("content-0123abc/LICENSE.md"));
    assert!(!mdn::wants("content-0123abc/files/LICENSE.md"));
    assert!(kept.iter().all(|p| p.contains("/files/en-us/web/")));
    assert!(
        kept.iter()
            .all(|p| !p.contains("/guide/") && !p.contains("/learn/"))
    );
}

#[test]
fn mdn_pages_become_plain_text_entries_with_names_aliases_and_urls() {
    let entries = mdn::entries(&members_of(&mdn_files())).expect("the fixture reads");
    let heads: Vec<&str> = entries.iter().map(|e| e.headword.as_str()).collect();
    // Member path order; the landing page is dropped.
    assert_eq!(heads, ["display", "<div>", "Array.prototype.push"]);

    let push = &entries[2];
    assert_eq!(push.kind, "api");
    assert_eq!(push.pos, "javascript-instance-method");
    assert_eq!(push.aliases, ["Array.push", "Array.prototype.push()"]);
    assert_eq!(
        push.url.as_deref(),
        Some(
            "https://developer.mozilla.org/en-US/docs/Web/JavaScript/Reference/Global_Objects/Array/push"
        )
    );
    let body = &push.body;
    assert!(
        body.starts_with("The push() method of Array instances"),
        "{body}"
    );
    // Macros: naming macros become the name (the second argument wins); others vanish.
    assert!(body.contains("See the guide and its length."), "{body}");
    assert!(!body.contains("{{") && !body.contains("JSRef"), "{body}");
    assert!(body.contains("Syntax:") && body.contains("    push(element0)"));
    assert!(body.contains("Note:") && body.contains("This method changes the length."));
    assert!(!body.contains("hidden note") && !body.contains("**") && !body.contains('`'));
    // Example, specification, compatibility and see-also sections are dropped.
    for dropped in [
        "Examples",
        "Example text",
        "Specifications",
        "Browser compatibility",
        "See also",
    ] {
        assert!(!body.contains(dropped), "{dropped} in {body}");
    }

    let div = &entries[1];
    assert_eq!(div.aliases, ["div"]);
    assert!(div.body.contains("The <div> HTML element"), "{}", div.body);
    assert!(
        div.body.contains("<span> is its inline kin."),
        "{}",
        div.body
    );
}

#[test]
fn an_mdn_page_without_a_title_or_front_matter_stops_the_build() {
    let mut members = Members::new();
    members.insert(
        "x/files/en-us/web/css/a/index.md".to_owned(),
        page(&[("slug", "Web/CSS/a")], "text\n"),
    );
    let error = mdn::entries(&members).unwrap_err();
    assert!(error.to_string().contains("no title"), "{error}");
    members.insert(
        "x/files/en-us/web/css/a/index.md".to_owned(),
        b"plain text".to_vec(),
    );
    let error = mdn::entries(&members).unwrap_err();
    assert!(error.to_string().contains("no front matter"), "{error}");
}

fn build_mdn() -> (TempDir, TempDir, PackEntry) {
    let name = "mdn-content.tar.gz";
    let (input, sha256, size) = stage(name, &tar_gz(&mdn_files()));
    let entry = entry("mdn", "api", name, &sha256, size);
    (input, TempDir::new().unwrap(), entry)
}

#[test]
fn the_mdn_pack_builds_twice_to_the_same_bytes() {
    let (input, out_a, entry) = build_mdn();
    let out_b = TempDir::new().unwrap();
    let a = build(&entry, input.path(), out_a.path(), COMMIT).unwrap();
    let b = build(&entry, input.path(), out_b.path(), COMMIT).unwrap();
    assert_eq!(a.sha256, b.sha256);
    assert_eq!(a.rows, 3);
    assert_eq!(
        a.path,
        out_a.path().join("mdn").join("2026-01-01").join("pack.db")
    );
}

#[test]
fn the_mdn_pack_finds_a_method_by_path_by_short_name_and_by_element() {
    let (input, out, entry) = build_mdn();
    let built = build(&entry, input.path(), out.path(), COMMIT).unwrap();
    for query in ["Array.prototype.push", "Array.push", "push"] {
        let result = probe(&built.path, query).unwrap();
        assert_eq!(
            result.passages[0].id, "mdn:2026-01-01:Array.prototype.push#0",
            "{query}"
        );
    }
    let div = probe(&built.path, "div").unwrap();
    assert_eq!(div.passages[0].id, "mdn:2026-01-01:%3Cdiv%3E#0");
    let text = &div.passages[0].text;
    assert!(
        text.contains("CC-BY-SA-4.0") && text.contains("adapted"),
        "{text}"
    );
}

// ----------------------------------------------------------------------- shared refusals

#[test]
fn an_artifact_that_differs_from_its_pin_builds_nothing() {
    let (input, out, mut entry) = build_wiktionary("extract.jsonl", wiktionary_lines().as_bytes());
    entry.upstream[0].sha256 = "0".repeat(64);
    let error = build(&entry, input.path(), out.path(), COMMIT).unwrap_err();
    assert!(error.to_string().contains("refused"), "{error}");
    assert_eq!(std::fs::read_dir(out.path()).unwrap().count(), 0);

    let (input, out, mut entry) = build_mdn();
    entry.upstream[0].sha256 = String::new();
    let error = build(&entry, input.path(), out.path(), COMMIT).unwrap_err();
    assert!(error.to_string().contains("not pinned"), "{error}");
    assert_eq!(std::fs::read_dir(out.path()).unwrap().count(), 0);
}

#[test]
fn a_share_alike_pack_is_built_only_from_a_cleared_share_alike_entry() {
    let (input, out, entry) = build_mdn();
    let name = entry.upstream[0].name.clone();
    let sha256 = entry.upstream[0].sha256.clone();
    let size = entry.upstream[0].size;

    // Not cleared: the lock refuses the entry itself.
    let text = entry_text("mdn", "api", &name, &sha256, size, "share_alike = true");
    let error = Lock::parse(&text).unwrap_err();
    assert!(error.to_string().contains("licence_cleared"), "{error}");

    // Cleared but not marked share-alike: the builder refuses to publish CC BY-SA text as if it
    // were not.
    let text = entry_text("mdn", "api", &name, &sha256, size, "share_alike = false");
    let mut loose = Lock::parse(&text).unwrap().pack[0].clone();
    loose.licence_cleared = true;
    let error = build(&loose, input.path(), out.path(), COMMIT).unwrap_err();
    assert!(error.to_string().contains("share-alike"), "{error}");
    assert_eq!(std::fs::read_dir(out.path()).unwrap().count(), 0);
}

#[test]
fn a_wiktionary_upstream_that_is_not_json_lines_is_refused() {
    let (input, sha256, size) = stage("extract.tar.gz", &tar_gz(&[]));
    let entry = entry(
        "wiktionary-en",
        "dictionary",
        "extract.tar.gz",
        &sha256,
        size,
    );
    let out = TempDir::new().unwrap();
    let error = build(&entry, input.path(), out.path(), COMMIT).unwrap_err();
    assert!(error.to_string().contains(".jsonl"), "{error}");
}

#[test]
fn the_notice_statements_name_what_is_dropped_and_other_packs_have_none() {
    assert!(changes("wiktionary-en").unwrap().contains("translations"));
    assert!(changes("mdn").unwrap().contains("browser compatibility"));
    assert!(changes("wordnet").is_none());
}

#[test]
fn each_share_alike_pack_ships_its_licence_from_a_pinned_upstream() {
    let (input, out, entry) = build_wiktionary("extract.jsonl", wiktionary_lines().as_bytes());
    let built = build(&entry, input.path(), out.path(), COMMIT).unwrap();
    assert_eq!(
        std::fs::read_to_string(&built.licence_path).unwrap(),
        SHARE_ALIKE_LICENCE
    );

    let (input, out, entry) = build_mdn();
    let built = build(&entry, input.path(), out.path(), COMMIT).unwrap();
    assert_eq!(
        std::fs::read_to_string(&built.licence_path).unwrap(),
        SHARE_ALIKE_LICENCE
    );
}

#[test]
fn a_share_alike_pack_without_its_licence_builds_nothing() {
    // Wiktionary: no licence upstream at all.
    let text = wiktionary_lines();
    let (input, sha256, size) = stage("extract.jsonl", text.as_bytes());
    let mut bare = entry(
        "wiktionary-en",
        "dictionary",
        "extract.jsonl",
        &sha256,
        size,
    );
    let out = TempDir::new().unwrap();
    let error = build(&bare, input.path(), out.path(), COMMIT).unwrap_err();
    assert!(error.to_string().contains("licence"), "{error}");
    assert_eq!(std::fs::read_dir(out.path()).unwrap().count(), 0);

    // Wiktionary: a licence file that is not the share-alike licence.
    add_wiktionary_licence(&input, &mut bare, "Some other licence\n");
    let error = build(&bare, input.path(), out.path(), COMMIT).unwrap_err();
    assert!(
        error.to_string().contains("expected licence text"),
        "{error}"
    );
    assert_eq!(std::fs::read_dir(out.path()).unwrap().count(), 0);

    // MDN: an archive without LICENSE.md.
    let files: Vec<(String, Vec<u8>)> = mdn_files()
        .into_iter()
        .filter(|(path, _)| !path.ends_with("LICENSE.md"))
        .collect();
    let name = "mdn-content.tar.gz";
    let (input, sha256, size) = stage(name, &tar_gz(&files));
    let entry = entry("mdn", "api", name, &sha256, size);
    let out = TempDir::new().unwrap();
    let error = build(&entry, input.path(), out.path(), COMMIT).unwrap_err();
    assert!(error.to_string().contains("LICENSE.md"), "{error}");
    assert_eq!(std::fs::read_dir(out.path()).unwrap().count(), 0);
}
