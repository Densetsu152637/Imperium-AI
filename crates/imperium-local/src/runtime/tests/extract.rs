use super::*;

/// An archive holding `files` (name, contents), zipped or tarred by `name`'s extension.
pub(super) fn archive(name: &str, files: &[(&str, &[u8])]) -> Vec<u8> {
    if name.ends_with(".zip") {
        let mut zip = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
        for (path, contents) in files {
            zip.start_file(*path, zip::write::SimpleFileOptions::default())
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
            header.set_mode(0o755);
            header.set_cksum();
            builder.append_data(&mut header, path, *contents).unwrap();
        }
        builder.into_inner().unwrap().finish().unwrap()
    }
}

/// Writes `build`'s zip to a file under `root` and extracts it into `root/out`.
pub(super) fn extract_crafted(
    root: &Path,
    build: impl FnOnce(&mut zip::ZipWriter<std::io::Cursor<Vec<u8>>>),
) -> std::io::Result<()> {
    extract_crafted_with(root, LIMITS, build)
}

pub(super) fn extract_crafted_with(
    root: &Path,
    limits: Limits,
    build: impl FnOnce(&mut zip::ZipWriter<std::io::Cursor<Vec<u8>>>),
) -> std::io::Result<()> {
    let mut zip = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    build(&mut zip);
    extract_zip_bytes(root, zip.finish().unwrap().into_inner(), limits)
}

pub(super) fn extract_zip_bytes(
    root: &Path,
    bytes: Vec<u8>,
    limits: Limits,
) -> std::io::Result<()> {
    let path = root.join("crafted.zip");
    std::fs::write(&path, bytes).unwrap();
    extract_zip(
        std::fs::File::open(&path).unwrap(),
        &root.join("out"),
        limits,
    )
    .map(|_| ())
}

/// Small limits so the caps can be hit with a few bytes.
pub(super) const SMALL: Limits = Limits {
    bytes: 1_000,
    entries: 2,
    ratio_floor: 100,
    ratio: 4,
};

pub(super) fn add(zip: &mut zip::ZipWriter<std::io::Cursor<Vec<u8>>>, name: &str) {
    zip.start_file(name, zip::write::SimpleFileOptions::default())
        .unwrap();
    zip.write_all(b"payload").unwrap();
}

#[test]
pub(super) fn zip_extraction_unpacks_regular_entries() {
    let root = tempfile::tempdir().unwrap();
    extract_crafted(root.path(), |zip| {
        add(zip, "top/bin/llama-server");
        zip.add_directory("top/empty", zip::write::SimpleFileOptions::default())
            .unwrap();
    })
    .unwrap();
    let out = root.path().join("out");
    assert_eq!(
        std::fs::read(out.join("top/bin/llama-server")).unwrap(),
        b"payload"
    );
    assert!(out.join("top/empty").is_dir());
}

#[test]
pub(super) fn zip_extraction_refuses_parent_traversal() {
    let root = tempfile::tempdir().unwrap();
    let error = extract_crafted(root.path(), |zip| add(zip, "../escaped.txt")).unwrap_err();
    assert_eq!(error.kind(), std::io::ErrorKind::InvalidData);
    assert!(!root.path().join("escaped.txt").exists());
    let error = extract_crafted(root.path(), |zip| add(zip, "a/../../escaped.txt")).unwrap_err();
    assert_eq!(error.kind(), std::io::ErrorKind::InvalidData);
    assert!(!root.path().join("escaped.txt").exists());
}

#[test]
pub(super) fn zip_extraction_refuses_absolute_paths() {
    let root = tempfile::tempdir().unwrap();
    let outside = root.path().join("absolute.txt");
    let name = outside.to_string_lossy().replace('\\', "/");
    for entry in [name.as_str(), "/absolute.txt"] {
        let error = extract_crafted(root.path(), |zip| add(zip, entry)).unwrap_err();
        assert_eq!(error.kind(), std::io::ErrorKind::InvalidData, "{entry}");
    }
    assert!(!outside.exists());
}

#[test]
pub(super) fn zip_extraction_refuses_symlinks_pointing_outside() {
    let root = tempfile::tempdir().unwrap();
    let outside = root.path().join("outside");
    std::fs::create_dir(&outside).unwrap();
    let target = outside.to_string_lossy().into_owned();
    for link_target in ["../../outside", target.as_str()] {
        let error = extract_crafted(root.path(), |zip| {
            zip.add_symlink(
                "link",
                link_target,
                zip::write::SimpleFileOptions::default(),
            )
            .unwrap();
            add(zip, "link/escaped.txt");
        })
        .unwrap_err();
        assert_eq!(
            error.kind(),
            std::io::ErrorKind::InvalidData,
            "{link_target}"
        );
        assert!(!root.path().join("out/link").exists());
        assert!(!outside.join("escaped.txt").exists());
    }
}

#[test]
pub(super) fn zip_extraction_refuses_backslash_traversal() {
    let root = tempfile::tempdir().unwrap();
    for entry in ["..\\escaped.txt", "a\\..\\..\\escaped.txt"] {
        let error = extract_crafted(root.path(), |zip| add(zip, entry)).unwrap_err();
        assert_eq!(error.kind(), std::io::ErrorKind::InvalidData, "{entry}");
        assert!(!root.path().join("escaped.txt").exists());
    }
}

#[test]
pub(super) fn zip_extraction_refuses_drive_relative_names() {
    let root = tempfile::tempdir().unwrap();
    for entry in ["C:x", "C:\\x", "c:/x"] {
        let error = extract_crafted(root.path(), |zip| add(zip, entry)).unwrap_err();
        assert_eq!(error.kind(), std::io::ErrorKind::InvalidData, "{entry}");
    }
    assert!(!root.path().join("out/x").exists());
}

#[test]
pub(super) fn zip_extraction_refuses_nul_in_names() {
    let root = tempfile::tempdir().unwrap();
    let error = extract_crafted(root.path(), |zip| add(zip, "bin/llama\0-server")).unwrap_err();
    assert_eq!(error.kind(), std::io::ErrorKind::InvalidData);
    assert!(!root.path().join("out/bin").exists());
}

#[cfg(unix)]
#[test]
pub(super) fn zip_extraction_keeps_the_exec_bit_of_regular_files() {
    use std::os::unix::fs::PermissionsExt;
    let root = tempfile::tempdir().unwrap();
    extract_crafted(root.path(), |zip| {
        zip.start_file(
            "llama-server",
            zip::write::SimpleFileOptions::default().unix_permissions(0o755),
        )
        .unwrap();
        zip.write_all(b"payload").unwrap();
        zip.start_file(
            "plain.txt",
            zip::write::SimpleFileOptions::default().unix_permissions(0o644),
        )
        .unwrap();
        zip.write_all(b"payload").unwrap();
    })
    .unwrap();
    let mode = |name: &str| {
        std::fs::metadata(root.path().join("out").join(name))
            .unwrap()
            .permissions()
            .mode()
            & 0o777
    };
    assert_eq!(mode("llama-server"), 0o755);
    assert_eq!(mode("plain.txt"), 0o644);
}

/// Rewrites the unix file type of the only entry in `zip`'s bytes, as an archive made
/// elsewhere could carry it.
pub(super) fn with_file_type(mut zip: Vec<u8>, file_type: u32) -> Vec<u8> {
    let central = zip
        .windows(4)
        .rposition(|window| window == b"PK\x01\x02")
        .unwrap();
    zip[central + 5] = 3; // made by: unix
    let mode = (file_type | 0o644) << 16;
    zip[central + 38..central + 42].copy_from_slice(&mode.to_le_bytes());
    zip
}

#[test]
pub(super) fn zip_extraction_refuses_non_regular_unix_entries() {
    let build = || {
        let mut zip = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
        add(&mut zip, "pipe");
        zip.finish().unwrap().into_inner()
    };
    for (kind, file_type) in [
        ("fifo", 0o010_000),
        ("character device", 0o020_000),
        ("block device", 0o060_000),
        ("socket", 0o140_000),
        ("folder type on a file", 0o040_000),
    ] {
        let root = tempfile::tempdir().unwrap();
        let error =
            extract_zip_bytes(root.path(), with_file_type(build(), file_type), LIMITS).unwrap_err();
        assert_eq!(error.kind(), std::io::ErrorKind::InvalidData, "{kind}");
        assert!(!root.path().join("out/pipe").exists(), "{kind}");
    }
    let root = tempfile::tempdir().unwrap();
    extract_zip_bytes(root.path(), with_file_type(build(), 0o100_000), LIMITS).unwrap();
    assert!(root.path().join("out/pipe").is_file());
}

#[test]
pub(super) fn zip_extraction_caps_the_entry_count() {
    let root = tempfile::tempdir().unwrap();
    extract_crafted_with(root.path(), SMALL, |zip| {
        add(zip, "a");
        add(zip, "b");
    })
    .unwrap();
    let error = extract_crafted_with(root.path(), SMALL, |zip| {
        add(zip, "c");
        add(zip, "d");
        add(zip, "e");
    })
    .unwrap_err();
    assert_eq!(error.kind(), std::io::ErrorKind::InvalidData);
    assert!(!root.path().join("out/e").exists());
}

#[test]
pub(super) fn zip_extraction_caps_the_bytes_written() {
    let root = tempfile::tempdir().unwrap();
    let limits = Limits {
        bytes: 10,
        entries: 100,
        ..SMALL
    };
    // Two 7-byte entries pass one at a time but not together.
    extract_crafted_with(root.path(), limits, |zip| add(zip, "a")).unwrap();
    let error = extract_crafted_with(root.path(), limits, |zip| {
        add(zip, "b");
        add(zip, "c");
    })
    .unwrap_err();
    assert_eq!(error.kind(), std::io::ErrorKind::InvalidData);
    // The entry that crossed the line is cut off, not written in full.
    assert!(
        root.path()
            .join("out/c")
            .metadata()
            .map_or(true, |meta| meta.len() <= 4)
    );
}

#[test]
pub(super) fn zip_extraction_caps_the_expansion_ratio() {
    let deflated = zip::write::SimpleFileOptions::default()
        .compression_method(zip::CompressionMethod::Deflated);
    let limits = Limits {
        bytes: 1 << 20,
        entries: 10,
        ..SMALL
    };
    // 10 000 zeros deflate to a few bytes: far past 4:1 and over the 100-byte floor.
    let root = tempfile::tempdir().unwrap();
    let error = extract_crafted_with(root.path(), limits, |zip| {
        zip.start_file("zeros", deflated).unwrap();
        zip.write_all(&[0; 10_000]).unwrap();
    })
    .unwrap_err();
    assert_eq!(error.kind(), std::io::ErrorKind::InvalidData);
    // Under the floor the ratio does not matter.
    let root = tempfile::tempdir().unwrap();
    extract_crafted_with(root.path(), limits, |zip| {
        zip.start_file("zeros", deflated).unwrap();
        zip.write_all(&[0; 90]).unwrap();
    })
    .unwrap();
}

pub(super) fn untar(files: &[(&str, &[u8])], limits: Limits, root: &Path) -> std::io::Result<()> {
    let bytes = archive("crafted.tar.gz", files);
    std::fs::create_dir_all(root.join("out")).unwrap();
    extract_tar(
        flate2::read::GzDecoder::new(std::io::Cursor::new(bytes)),
        &root.join("out"),
        limits,
    )
    .map(|_| ())
}

#[test]
pub(super) fn tar_extraction_unpacks_regular_entries() {
    let root = tempfile::tempdir().unwrap();
    untar(&[("top/bin/llama-server", b"payload")], LIMITS, root.path()).unwrap();
    assert_eq!(
        std::fs::read(root.path().join("out/top/bin/llama-server")).unwrap(),
        b"payload"
    );
}

#[test]
pub(super) fn tar_extraction_caps_the_entry_count() {
    let root = tempfile::tempdir().unwrap();
    // Tar headers and padding alone are over 1 000 bytes per entry.
    let limits = Limits {
        bytes: 1 << 20,
        ..SMALL
    };
    untar(&[("a", b"x"), ("b", b"x")], limits, root.path()).unwrap();
    let error = untar(
        &[("c", b"x"), ("d", b"x"), ("e", b"x")],
        limits,
        root.path(),
    )
    .unwrap_err();
    assert_eq!(error.kind(), std::io::ErrorKind::InvalidData);
    assert!(!root.path().join("out/e").exists());
}

#[test]
pub(super) fn tar_extraction_caps_the_decompressed_bytes() {
    let root = tempfile::tempdir().unwrap();
    let limits = Limits {
        bytes: 4_000,
        entries: 100,
        ..SMALL
    };
    // 100 KB of zeros compress to almost nothing but unpack past the cap.
    let error = untar(&[("big", &[0; 100_000])], limits, root.path()).unwrap_err();
    assert_eq!(error.kind(), std::io::ErrorKind::InvalidData);
    assert!(
        root.path()
            .join("out/big")
            .metadata()
            .map_or(true, |meta| meta.len() < 100_000)
    );
}

/// A tar holding one header of `kind` named `name` (linking to `link`), with no data.
pub(super) fn tar_entry(kind: tar::EntryType, name: &str, link: &str) -> Vec<u8> {
    let mut header = tar::Header::new_gnu();
    header.set_entry_type(kind);
    header.set_path(name).unwrap();
    header.set_size(0);
    header.set_mode(0o644);
    // Written to the header directly, as `set_link_name` is not meant for hostile targets.
    header.as_old_mut().linkname[..link.len()].copy_from_slice(link.as_bytes());
    header.set_cksum();
    let mut builder = tar::Builder::new(Vec::new());
    builder.append(&header, std::io::empty()).unwrap();
    builder.into_inner().unwrap()
}

pub(super) fn untar_bytes(bytes: Vec<u8>, root: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(root.join("out")).unwrap();
    extract_tar(std::io::Cursor::new(bytes), &root.join("out"), LIMITS).map(|_| ())
}

#[test]
pub(super) fn tar_extraction_refuses_unsafe_entry_types() {
    use tar::EntryType;
    let cases = [
        ("fifo", EntryType::Fifo, "x", ""),
        ("character device", EntryType::Char, "x", ""),
        ("block device", EntryType::Block, "x", ""),
        (
            "symlink to outside",
            EntryType::Symlink,
            "link",
            "../../outside",
        ),
        (
            "symlink to absolute path",
            EntryType::Symlink,
            "link",
            "/etc",
        ),
        (
            "hard link outside",
            EntryType::Link,
            "hard",
            "../../etc/passwd",
        ),
        (
            "hard link to absolute path",
            EntryType::Link,
            "hard",
            "/etc/passwd",
        ),
    ];
    for (what, kind, name, link) in cases {
        let root = tempfile::tempdir().unwrap();
        let error = untar_bytes(tar_entry(kind, name, link), root.path()).unwrap_err();
        assert_eq!(error.kind(), std::io::ErrorKind::InvalidData, "{what}");
        assert!(
            std::fs::read_dir(root.path().join("out"))
                .unwrap()
                .next()
                .is_none(),
            "{what}"
        );
    }
}

/// A GNU tar header field holding `n` in octal.
pub(super) fn octal12(n: u64) -> [u8; 12] {
    let mut field = [0u8; 12];
    field.copy_from_slice(format!("{n:011o}\0").as_bytes());
    field
}

#[test]
pub(super) fn tar_extraction_refuses_well_formed_sparse_entries() {
    let mut header = tar::Header::new_gnu();
    header.set_entry_type(tar::EntryType::GNUSparse);
    header.set_path("sparse").unwrap();
    header.set_size(512);
    header.set_mode(0o644);
    let gnu = header.as_gnu_mut().unwrap();
    gnu.sparse[0].offset = octal12(1 << 20);
    gnu.sparse[0].numbytes = octal12(512);
    gnu.realsize = octal12((1 << 20) + 512);
    header.set_cksum();
    let mut builder = tar::Builder::new(Vec::new());
    builder.append(&header, &[7u8; 512][..]).unwrap();
    let root = tempfile::tempdir().unwrap();
    let error = untar_bytes(builder.into_inner().unwrap(), root.path()).unwrap_err();
    assert_eq!(error.kind(), std::io::ErrorKind::InvalidData);
    assert!(error.to_string().contains("sparse"), "{error}");
    assert!(
        std::fs::read_dir(root.path().join("out"))
            .unwrap()
            .next()
            .is_none()
    );
}

#[test]
pub(super) fn tar_extraction_accepts_a_pax_global_header() {
    let mut header = tar::Header::new_gnu();
    header.set_entry_type(tar::EntryType::XGlobalHeader);
    header.set_path("pax_global_header").unwrap();
    let record = b"15 comment=abc\n";
    header.set_size(record.len() as u64);
    header.set_mode(0o644);
    header.set_cksum();
    let mut builder = tar::Builder::new(Vec::new());
    builder.append(&header, &record[..]).unwrap();
    let mut file = tar::Header::new_gnu();
    file.set_size(7);
    file.set_mode(0o755);
    file.set_cksum();
    builder
        .append_data(&mut file, "top/llama-server", &b"payload"[..])
        .unwrap();
    let root = tempfile::tempdir().unwrap();
    untar_bytes(builder.into_inner().unwrap(), root.path()).unwrap();
    assert_eq!(
        std::fs::read(root.path().join("out/top/llama-server")).unwrap(),
        b"payload"
    );
    assert!(!root.path().join("out/pax_global_header").exists());
}

#[cfg(unix)]
#[test]
pub(super) fn tar_extraction_keeps_links_that_stay_inside() {
    use tar::EntryType;
    let root = tempfile::tempdir().unwrap();
    untar_bytes(
        tar_entry(EntryType::Symlink, "lib.so", "lib.so.1"),
        root.path(),
    )
    .unwrap();
    let link = root.path().join("out/lib.so");
    assert_eq!(std::fs::read_link(link).unwrap(), Path::new("lib.so.1"));
}

#[test]
pub(super) fn tar_extraction_skips_windows_device_and_stream_names() {
    let root = tempfile::tempdir().unwrap();
    let mut builder = tar::Builder::new(Vec::new());
    for (name, body) in [
        ("top/x.conf:socket", &b"odd"[..]),
        ("top/NUL", b"dev"),
        ("top/lpt9.log", b"dev"),
        ("top/dot.", b"dot"),
        ("top/normal.conf", b"fine"),
        ("top/lib.so.1", b"lib"),
    ] {
        let mut header = tar::Header::new_gnu();
        header.set_size(body.len() as u64);
        header.set_mode(0o644);
        header.set_cksum();
        builder.append_data(&mut header, name, body).unwrap();
    }
    let bytes = builder.into_inner().unwrap();
    let out = root.path().join("out");
    std::fs::create_dir_all(&out).unwrap();
    let skipped = extract_tar(std::io::Cursor::new(bytes), &out, LIMITS).unwrap();
    assert_eq!(skipped, 4);
    assert_eq!(std::fs::read(out.join("top/normal.conf")).unwrap(), b"fine");
    assert_eq!(std::fs::read(out.join("top/lib.so.1")).unwrap(), b"lib");
    let names: Vec<String> = std::fs::read_dir(out.join("top"))
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    assert_eq!(names.len(), 2, "{names:?}");
    assert!(!windows_unsafe_name("console.txt") && !windows_unsafe_name("com10"));
}

#[test]
pub(super) fn zip_extraction_skips_windows_device_and_stream_names_but_refuses_traversal() {
    let root = tempfile::tempdir().unwrap();
    let mut zip = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    for name in ["top/x.conf:socket", "top/CON.txt", "top/normal.conf"] {
        add(&mut zip, name);
    }
    let path = root.path().join("crafted.zip");
    std::fs::write(&path, zip.finish().unwrap().into_inner()).unwrap();
    let out = root.path().join("out");
    let skipped = extract_zip(std::fs::File::open(&path).unwrap(), &out, LIMITS).unwrap();
    assert_eq!(skipped, 2);
    let names: Vec<String> = std::fs::read_dir(out.join("top"))
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    assert_eq!(names, ["normal.conf"]);
    // An odd name does not excuse a traversal: it is still refused, not skipped.
    let error = extract_crafted(root.path(), |zip| add(zip, "../NUL:x")).unwrap_err();
    assert_eq!(error.kind(), std::io::ErrorKind::InvalidData);
}

#[test]
pub(super) fn tar_extraction_refuses_parent_traversal() {
    let root = tempfile::tempdir().unwrap();
    let mut builder = tar::Builder::new(Vec::new());
    let mut header = tar::Header::new_gnu();
    header.set_size(1);
    header.set_mode(0o644);
    // `append_data` rejects `..`, so the name goes into the header directly.
    header.as_old_mut().name[..13].copy_from_slice(b"../escaped.tx");
    header.set_cksum();
    builder.append(&header, &b"x"[..]).unwrap();
    let bytes = builder.into_inner().unwrap();
    std::fs::create_dir_all(root.path().join("out")).unwrap();
    let error = extract_tar(
        std::io::Cursor::new(bytes),
        &root.path().join("out"),
        LIMITS,
    )
    .unwrap_err();
    assert_eq!(error.kind(), std::io::ErrorKind::InvalidData);
    assert!(!root.path().join("escaped.tx").exists());
}
