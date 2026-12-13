//! `files.*`: the file pane's read-only view of a session's folders.
//!
//! Every path is a `{root, path}` pair: `root` is an index from `files.roots` and `path` is
//! relative to it. The methods are refused to a paired phone
//! (`-32005`). Nor are they answered to a process an agent ran (it carries the spawn mark), to a
//! plain token holder on loopback TCP or to anyone under `sshd`: only the user's own process on the
//! local socket, the desktop app among them (on a server, as for `session.run_tool`, every token
//! holder). They never apply the agents' deny rules, which say what agents may touch; the
//! viewer is the user's.

use super::*;

/// `files.roots`: the folders the file pane may show for a session.
#[derive(Debug)]
pub struct FilesRoots;

impl Method for FilesRoots {
    const NAME: &'static str = "files.roots";
    type Params = FilesRootsParams;
    type Result = FilesRootsResult;
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct FilesRootsParams {
    pub session_id: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct FilesRootsResult {
    /// The session's folders (its worktrees when it works in them) then its scratch folder.
    pub roots: Vec<FileRoot>,
}

/// What a root is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export)]
pub enum FileRootKind {
    /// One of the session's folders.
    Folder,
    /// A git worktree the session works in.
    Worktree,
    /// The session's own scratch folder.
    Scratch,
}

/// One folder of a session, as the file pane shows it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct FileRoot {
    /// The number the other `files.*` methods take as `root`.
    pub index: u32,
    /// A short name for the folder.
    pub label: String,
    /// The folder as people write it, for display and copying only.
    pub path: String,
    pub kind: FileRootKind,
}

/// `files.list`: the entries of a folder inside one of the session's roots, folders first,
/// then by name. Links are listed as links and not followed.
#[derive(Debug)]
pub struct FilesList;

impl Method for FilesList {
    const NAME: &'static str = "files.list";
    type Params = FilesListParams;
    type Result = FilesListResult;
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct FilesListParams {
    pub session_id: String,
    /// An index from `files.roots`.
    pub root: u32,
    /// A folder relative to the root, with `/` between folders; the root itself when absent
    /// or empty. The same spelling rules as `files.read`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub path: Option<String>,
    /// List the entries the folder's `.gitignore` files hide (and `.git`), marked `ignored`;
    /// hidden by default.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    #[ts(as = "Option<bool>", optional)]
    pub show_ignored: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct FilesListResult {
    /// At most 2,000 entries.
    pub entries: Vec<FileEntry>,
    /// The folder had more entries than were listed.
    pub truncated: bool,
}

/// What a folder entry is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export)]
pub enum FileEntryKind {
    File,
    Folder,
    /// A symbolic link or junction, not followed.
    Link,
    /// A pipe, socket, device or anything else.
    Other,
}

/// One entry of a folder.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct FileEntry {
    pub name: String,
    pub kind: FileEntryKind,
    /// Bytes, for a file.
    #[ts(type = "number")]
    pub size: u64,
    /// When it was last changed, in Unix milliseconds (0 when unknown).
    #[ts(type = "number")]
    pub modified_ms: u64,
    /// A `.gitignore` file hides it (only listed when `show_ignored` is set).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    #[ts(as = "Option<bool>", optional)]
    pub ignored: bool,
    /// A link whose target is outside the root (or cannot be resolved inside it). The target is
    /// never listed or read.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    #[ts(as = "Option<bool>", optional)]
    pub link_outside: bool,
}

/// `files.locate`: maps an absolute path, or one relative to the session's working folder, to
/// the `{root, path}` pair the other `files.*` methods take. Links are resolved first, so a path
/// that leads outside the session's roots (another session's worktree included) is refused with
/// the reason. The path need not exist.
#[derive(Debug)]
pub struct FilesLocate;

impl Method for FilesLocate {
    const NAME: &'static str = "files.locate";
    type Params = FilesLocateParams;
    type Result = FilesLocateResult;
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct FilesLocateParams {
    pub session_id: String,
    /// Absolute, or relative to the session's working folder (its first folder).
    pub path: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct FilesLocateResult {
    /// An index from `files.roots`.
    pub root: u32,
    /// Relative to the root, with `/` between folders; empty for the root itself.
    pub path: String,
}

/// `files.read`: a file inside one of the session's roots, as text, an image or a note that it
/// is binary.
#[derive(Debug)]
pub struct FilesRead;

impl Method for FilesRead {
    const NAME: &'static str = "files.read";
    type Params = FilesReadParams;
    type Result = FileContent;
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct FilesReadParams {
    pub session_id: String,
    /// An index from `files.roots`.
    pub root: u32,
    /// Relative to the root, with `/` between folders: no `..`, no drive, no stream name.
    pub path: String,
    /// Where in the file a text read starts, in bytes (the first byte at or after it that
    /// starts a character); the start by default.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional, type = "number")]
    pub offset: Option<u64>,
    /// At most this many bytes of text (1 MiB, and by default 1 MiB).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional, type = "number")]
    pub length: Option<u64>,
}

/// What kind of content a file holds, by what is in it and not by its name.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export)]
pub enum FileKind {
    Text,
    Binary,
    Image,
}

/// One read of a file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct FileContent {
    pub kind: FileKind,
    /// The file's size in bytes.
    #[ts(type = "number")]
    pub size: u64,
    /// When it was last changed, in Unix milliseconds.
    #[ts(type = "number")]
    pub modified_ms: u64,
    /// Changes when the file does (its size, modification time and the start of its content):
    /// a client compares it between reads of the same file.
    pub etag: String,
    /// The text's encoding (`utf-8`, `utf-16le`, `utf-16be`) when `kind` is `text`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub encoding: Option<String>,
    /// The text read, from `offset` (a byte offset into the file, at a character boundary).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub text: Option<String>,
    #[ts(type = "number")]
    pub offset: u64,
    /// Where the next read starts; absent when the file ends here.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional, type = "number")]
    pub next_offset: Option<u64>,
    /// Something the viewer should say: invalid bytes shown as U+FFFD, a binary file's reason,
    /// an image too large to show.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub note: Option<String>,
    /// The picture, when `kind` is `image`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub image: Option<FileImage>,
}

/// An image file's bytes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct FileImage {
    /// `image/png`, `image/jpeg`, `image/gif`, `image/webp`, `image/bmp` or `image/x-icon`.
    pub mime: String,
    /// The file, base64.
    pub data: String,
}
