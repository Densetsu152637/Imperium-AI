# Pattern guide: Rust file system

Role: shared. Lane: core. Load when: designing, implementing or reviewing the structure of non-trivial code.

Load under the [coding standards loading rule](../SKILL.md#apply-these-rules) when Rust code walks directories, resolves paths, creates temporary files, or replaces or deletes files. Existing project conventions win. Pair with [function and class structure](structure.md) and the [Rust language guide](../languages/rust.md).

## Identity over spelling

- Decide whether two paths name the same file by file identity, not by comparing strings. Two spellings can reach one file through links, case, Unicode normalization, or short names.
- On Unix, identity is the device and inode pair. On Windows, it is the volume serial number and file index, read from an open handle. A crate such as `same-file` wraps both.
- Compare canonical paths only as a hint. Canonicalization resolves links, but it may return verbose or prefixed forms on Windows, so compare canonical forms only after normalizing both sides the same way.
- Case rules depend on the filesystem, not the operating system. Use a case-exact comparison on case-sensitive filesystems. Fold case only where the filesystem is known to be case-insensitive.
- Fail closed. If the filesystem's case behavior or the identity of a path cannot be determined, refuse the operation or report an error. Never assume that a path is safe.

## Links and junctions

- Read metadata without following links when the code must know what a path is. Use `symlink_metadata` (lstat) for that, not `metadata`.
- Treat symbolic links, Windows junctions, and other reparse points as links. Check each component of a path that the code did not create itself.
- Do not follow a link out of the root that a traversal or delete is meant to stay inside. Decide what to do with the link before touching its target.
- A deletion removes the link itself, never the target behind it.

## Open, then verify

- Do not check a path and then open it by name. Another process can swap the path between the two steps. This is a time-of-check to time-of-use race.
- Open the file first. Then read the metadata or identity from the open handle and compare it with what the code expects.
- Reject the open if the handle is not a regular file, or if its identity differs from the expected one.
- Keep the handle for the whole operation. Use it for reads and writes, not the path again.

## Temporary files and atomic replace

- Create the temporary file in the same directory as the target. A rename works atomically only within one filesystem.
- Create it with exclusive mode, so that it cannot reuse an existing file or link. Give it an unpredictable name.
- Write all data, then flush the file to disk before the rename. Report any error from the flush.
- On Unix, rename over the target, then flush the parent directory so the rename survives a crash.
- On Windows, the replace call is atomic in the common case but not in every case. Report failure and leave the original file in place rather than retrying blindly.
- Remove the temporary file on every error path. Keep the target untouched until the rename succeeds.

## Tests

- Test links, junctions, and case rules on each platform that the code supports. Skip a check only with a stated reason.
- Build the oracle for file identity from the platform's own metadata calls, not from the code under test.
