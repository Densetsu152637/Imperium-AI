//! The one walk copy and extraction share: folders are opened one handle at a time, entries are
//! looked at without following links, and a regular file is opened (and checked on the handle)
//! only when the visitor asks for it.

use std::{ffi::OsStr, fs::File, io};

use crate::{
    OpenHook, SandboxError,
    fsx::{Dir, FileInfo, Kind},
};

/// A folder that nests deeper than this is not walked further.
const MAX_DEPTH: usize = 256;

/// A regular file the walk found, not yet opened.
pub(crate) struct FileSlot<'a> {
    dir: &'a Dir,
    name: &'a OsStr,
    rel: &'a str,
    hook: &'a Option<OpenHook>,
    /// The size the walk saw, before the open.
    pub(crate) size: u64,
}

impl FileSlot<'_> {
    /// Opens the file without following a link and checks the handle.
    pub(crate) fn open(&self) -> io::Result<(File, FileInfo)> {
        if let Some(hook) = self.hook {
            hook(self.rel);
        }
        self.dir.open_file(self.name)
    }
}

/// What the walk found; every method has the path relative to the walked folder, with `/`.
pub(crate) trait Visitor {
    /// A folder; returns whether to walk into it.
    fn dir(&mut self, rel: &str) -> Result<bool, SandboxError>;
    fn file(&mut self, rel: &str, slot: &FileSlot<'_>) -> Result<(), SandboxError>;
    /// A link (on Windows, any reparse point); `target` is what it names, when readable.
    fn link(&mut self, rel: &str, target: Option<String>) -> Result<(), SandboxError>;
    /// A FIFO, socket or device, or a name that is not UTF-8.
    fn special(&mut self, rel: &str, what: &'static str) -> Result<(), SandboxError>;
    /// An entry that changed or vanished between the walk and the open.
    fn unreadable(&mut self, rel: &str, error: &io::Error) -> Result<(), SandboxError>;
}

pub(crate) fn walk(
    root: &Dir,
    hook: &Option<OpenHook>,
    visitor: &mut dyn Visitor,
) -> Result<(), SandboxError> {
    walk_dir(root, "", 0, hook, visitor)
}

fn walk_dir(
    dir: &Dir,
    prefix: &str,
    depth: usize,
    hook: &Option<OpenHook>,
    visitor: &mut dyn Visitor,
) -> Result<(), SandboxError> {
    if depth > MAX_DEPTH {
        return visitor.special(prefix, "too_deep");
    }
    let names = match dir.list() {
        Ok(names) => names,
        Err(error) => return visitor.unreadable(prefix, &error),
    };
    for name in names {
        let Some(text) = name.to_str() else {
            let lossy = format!("{prefix}{}", name.to_string_lossy());
            visitor.special(&lossy, "non_utf8_name")?;
            continue;
        };
        let rel = if prefix.is_empty() {
            text.to_owned()
        } else {
            format!("{prefix}/{text}")
        };
        let (kind, size) = match dir.kind(&name) {
            Ok(found) => found,
            Err(error) => {
                visitor.unreadable(&rel, &error)?;
                continue;
            }
        };
        match kind {
            Kind::Dir => {
                if !visitor.dir(&rel)? {
                    continue;
                }
                match dir.open_dir(&name) {
                    Ok(child) => walk_dir(&child, &rel, depth + 1, hook, visitor)?,
                    Err(error) => visitor.unreadable(&rel, &error)?,
                }
            }
            Kind::File => {
                let slot = FileSlot {
                    dir,
                    name: &name,
                    rel: &rel,
                    hook,
                    size,
                };
                visitor.file(&rel, &slot)?;
            }
            Kind::Link => {
                let target = dir
                    .read_link(&name)
                    .ok()
                    .map(|target| target.to_string_lossy().into_owned());
                visitor.link(&rel, target)?;
            }
            Kind::Special(what) => visitor.special(&rel, what)?,
        }
    }
    Ok(())
}
