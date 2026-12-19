use super::*;

/// Whether `pack` can name a build (`windows-x64-cuda13`): lowercase letters, digits and inner
/// dashes, so nothing else is ever joined onto a path.
pub fn valid_pack(pack: &str) -> bool {
    !pack.is_empty()
        && pack.len() <= 64
        && !pack.starts_with('-')
        && !pack.ends_with('-')
        && pack
            .bytes()
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-')
}

/// Every file under `dir` with its SHA-256 and size, sorted by path. A link (or anything that is
/// neither a file nor a folder) is refused: a build is plain files.
pub fn tree_digests(dir: &Path) -> std::io::Result<Vec<(String, String, u64)>> {
    let mut files = Vec::new();
    let mut pending = vec![(dir.to_path_buf(), String::new())];
    while let Some((folder, prefix)) = pending.pop() {
        for entry in std::fs::read_dir(&folder)? {
            let entry = entry?;
            let name = entry.file_name().to_string_lossy().into_owned();
            let relative = format!("{prefix}{name}");
            let kind = entry.file_type()?;
            if kind.is_dir() {
                pending.push((entry.path(), format!("{relative}/")));
            } else if kind.is_file() {
                let (sha256, size) = digest(&mut std::fs::File::open(entry.path())?, None)?;
                files.push((relative, sha256, size));
            } else {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::InvalidData,
                    format!("{relative} is not a plain file"),
                ));
            }
        }
    }
    files.sort();
    Ok(files)
}

/// The SHA-256 and size of what `from` holds, also written to `to` when given.
pub(super) fn digest(
    from: &mut impl Read,
    mut to: Option<&mut std::fs::File>,
) -> std::io::Result<(String, u64)> {
    let mut hasher = Sha256::new();
    let mut buffer = vec![0u8; 1 << 16];
    let mut size = 0u64;
    loop {
        let read = from.read(&mut buffer)?;
        if read == 0 {
            break;
        }
        hasher.update(&buffer[..read]);
        if let Some(out) = to.as_deref_mut() {
            out.write_all(&buffer[..read])?;
        }
        size += read as u64;
    }
    Ok((hex(&hasher.finalize()), size))
}
