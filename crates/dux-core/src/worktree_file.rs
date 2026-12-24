//! Safe working-copy read/write for client-supplied paths, used by the web
//! editor: reads may open `.git/` paths read-only, writes refuse them and any
//! outside-resolving symlink, and containment is the only gate.

use std::path::{Path, PathBuf};

use anyhow::Context as _;
use serde::Serialize;

use crate::git::resolve_worktree_path;

/// Why a client-supplied path inside a worktree was refused before touching disk.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WorktreePathError {
    /// The path is empty, absolute, or walks out with `.` or `..`.
    Invalid {
        /// The path the request sent.
        path: String,
    },
    /// The path, or a symlink along it, leaves the worktree.
    EscapesWorktree {
        /// The path the request sent.
        path: String,
    },
    /// The path reaches into a `.git` directory.
    GitDirectory {
        /// The path the request sent.
        path: String,
    },
    /// The path names the worktree root itself, which cannot be removed.
    WorktreeRoot,
}

impl WorktreePathError {
    /// The path the request sent, when the error names one.
    pub fn path(&self) -> Option<&str> {
        match self {
            Self::Invalid { path }
            | Self::EscapesWorktree { path }
            | Self::GitDirectory { path } => Some(path),
            Self::WorktreeRoot => None,
        }
    }
}

impl std::fmt::Display for WorktreePathError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Invalid { path } => write!(f, "invalid worktree path: {path}"),
            Self::EscapesWorktree { path } => write!(f, "path escapes worktree: {path}"),
            Self::GitDirectory { path } => {
                write!(f, "refusing to access the git directory: {path}")
            }
            Self::WorktreeRoot => f.write_str("refusing to delete the worktree root"),
        }
    }
}

impl std::error::Error for WorktreePathError {}

/// A create or move refused because something already exists at the target path.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EntryExists {
    /// The relative path that already exists.
    pub path: String,
}

impl std::fmt::Display for EntryExists {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "entry already exists: {}", self.path)
    }
}

impl std::error::Error for EntryExists {}

/// A create or move refused because the target's parent directory does not exist.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParentMissing {
    /// The relative path whose parent directory is missing.
    pub path: String,
}

impl std::fmt::Display for ParentMissing {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "parent directory is missing: {}", self.path)
    }
}

impl std::error::Error for ParentMissing {}

/// A read refused because the file exceeds the editor's byte cap.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ReadTooLarge {
    /// The file's size on disk, in bytes.
    pub size: u64,
    /// The maximum allowed size, in bytes.
    pub limit: u64,
}

impl std::fmt::Display for ReadTooLarge {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "file too large to edit: {} bytes (limit {})",
            self.size, self.limit
        )
    }
}

impl std::error::Error for ReadTooLarge {}

/// Why an editor file read, diff, or save refused an entry whose path resolved cleanly.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WorktreeFileRefused {
    /// The path is a symbolic link, which this operation does not follow.
    Symlink {
        /// The path refused.
        path: String,
    },
    /// The entry is a directory, FIFO, socket, or device rather than a regular file.
    NotRegularFile {
        /// The path refused.
        path: String,
        /// Plain description of the entry kind (e.g. "a directory").
        what: &'static str,
    },
    /// An unencoded save over bytes on disk that are not valid UTF-8.
    NotUtf8OnDisk,
    /// A save's stated read encoding does not decode the bytes on disk.
    NotValidInReadEncoding {
        /// The encoding the save claimed it was read in.
        encoding: &'static encoding_rs::Encoding,
    },
}

impl std::fmt::Display for WorktreeFileRefused {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Symlink { path } => write!(f, "refusing to access through a symlink: {path}"),
            Self::NotRegularFile { path, what } => write!(
                f,
                "not a regular file: {path} is {what}, which the editor never reads or writes; \
                 nothing was read or written"
            ),
            Self::NotUtf8OnDisk => f.write_str(
                "refusing to save: the file on disk is not UTF-8 text, so the editor never \
                 showed its contents and saving would replace them; nothing was written",
            ),
            Self::NotValidInReadEncoding { encoding } => write!(
                f,
                "refusing to save: the file on disk is not valid {}, the encoding this save says \
                 it was read in, so it was not shown as it is; nothing was written. Reopen it and \
                 try again",
                encoding.name()
            ),
        }
    }
}

impl std::error::Error for WorktreeFileRefused {}

fn file_type_label(kind: std::fs::FileType) -> &'static str {
    use std::os::unix::fs::FileTypeExt;
    if kind.is_fifo() {
        "a named pipe (FIFO)"
    } else if kind.is_socket() {
        "a socket"
    } else if kind.is_char_device() || kind.is_block_device() {
        "a device"
    } else if kind.is_dir() {
        "a directory"
    } else {
        "a special file"
    }
}

fn check_parent_contained(worktree: &Path, parent: &Path, rel_path: &str) -> anyhow::Result<()> {
    let real_worktree = std::fs::canonicalize(worktree)
        .with_context(|| format!("cannot canonicalize worktree for {rel_path}"))?;
    if let Ok(parent_rel) = parent.strip_prefix(worktree)
        && !parent_rel.as_os_str().is_empty()
        && let Some(parent_rel_str) = parent_rel.to_str()
    {
        match crate::git::walk_worktree_path(&real_worktree, parent_rel_str) {
            crate::git::WalkOutcome::EscapesWorktree => {
                return Err(anyhow::Error::new(WorktreePathError::EscapesWorktree {
                    path: rel_path.to_string(),
                }));
            }
            crate::git::WalkOutcome::GitDirectory => {
                return Err(anyhow::Error::new(WorktreePathError::GitDirectory {
                    path: rel_path.to_string(),
                }));
            }
            crate::git::WalkOutcome::StaysInside => {}
        }
    }
    let real_parent = match std::fs::canonicalize(parent) {
        Ok(p) => p,
        Err(e) => {
            if e.kind() == std::io::ErrorKind::NotFound {
                return Err(anyhow::Error::new(ParentMissing {
                    path: rel_path.to_string(),
                }));
            }
            return Err(e).with_context(|| format!("cannot inspect parent of {rel_path}"));
        }
    };
    if !real_parent.starts_with(&real_worktree) {
        return Err(anyhow::Error::new(WorktreePathError::EscapesWorktree {
            path: rel_path.to_string(),
        }));
    }
    if real_parent
        .strip_prefix(&real_worktree)
        .is_ok_and(crate::git::has_git_component)
    {
        return Err(anyhow::Error::new(WorktreePathError::GitDirectory {
            path: rel_path.to_string(),
        }));
    }
    Ok(())
}

/// Largest working copy the editor will load: beyond this Monaco bogs down and
/// the file would be buffered whole into memory and a JSON response.
pub const MAX_EDITABLE_BYTES: u64 = 5 * 1024 * 1024;

/// Largest file the editor will write: twice the read cap, measured on the bytes
/// that would land on disk after encoding, never on the text sent.
pub const MAX_SAVED_BYTES: u64 = 2 * MAX_EDITABLE_BYTES;

/// A save refused because the file it would write is past [`MAX_SAVED_BYTES`].
/// Nothing is written.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SaveTooLarge {
    /// The size the file would have been, in bytes.
    pub size: u64,
}

impl std::fmt::Display for SaveTooLarge {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "This file is too large for the editor to save: it would be {} bytes on disk, \
             over the {} MB limit. Nothing was written. Edit it outside dux instead.",
            self.size,
            MAX_SAVED_BYTES / (1024 * 1024)
        )
    }
}

impl std::error::Error for SaveTooLarge {}

/// A file of a worktree as the web editor opens it: its text, how it is encoded and the stamp a
/// save must match.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[expect(
    clippy::struct_excessive_bools,
    reason = "independent facts about a file sent to the web editor as JSON booleans"
)]
pub struct WorktreeFile {
    /// The path, relative to the worktree.
    pub path: String,
    /// True when the working copy is binary (see [`crate::text_encoding::decode`]);
    /// `content` is then empty and the editor refuses to open it.
    pub binary: bool,
    /// The decoded text; empty for a binary file.
    pub content: String,
    /// The WHATWG name of the encoding `content` was decoded from, which a save
    /// sends back so the file is written in it again. `None` for binary.
    pub encoding: Option<String>,
    /// The file began with a byte-order mark, which `content` does not hold and
    /// a save has to write back.
    pub bom: bool,
    /// The encoding is the fallback for bytes that are not UTF-8 (windows-1252),
    /// not something the file said about itself; the editor tells the person so.
    pub encoding_fallback: bool,
    /// Why the text cannot be saved in `encoding` without changing bytes nobody
    /// edited; the file is then `read_only`, and another encoding is the way out.
    pub unwritable: Option<&'static str>,
    /// The line endings are mixed or include a lone CR. The editor holds one
    /// style per file, so a save writes every break as `eol`.
    pub mixed_line_endings: bool,
    /// The line ending style the editor holds and a save writes, `LF` or
    /// `CRLF`. `None` for binary.
    pub eol: Option<&'static str>,
    /// The file was read in an encoding the person chose, other than UTF-8 or
    /// UTF-16, yet its bytes are valid UTF-8 with non-ASCII: likely rewritten since.
    pub looks_like_utf8: bool,
    /// Read-only for where the file is (an outside or symlinked path, a `.git`
    /// path), which no encoding changes; `unwritable` only rules out this encoding.
    pub path_read_only: bool,
    /// True when the file was opened read-only: an outside-resolving symlink or a
    /// `.git/` path, or text its encoding cannot write back unchanged.
    #[serde(default)]
    pub read_only: bool,
    /// The mtime of the bytes in `content`, from an `fstat` of the descriptor they
    /// were read from, taken before the read so a stale buffer never looks fresh.
    pub modified: Option<String>,
    /// The size of the bytes read, from the same `fstat`. Half of the freshness
    /// token; see [`FileStamp`] for why mtime alone will not do.
    pub size: Option<u64>,
}

/// What "the file I opened" means on the wire: an mtime plus a size, compared
/// exactly, so a write inside one mtime tick is still caught.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, serde::Deserialize)]
pub struct FileStamp {
    /// The modification time from the shared formatter, or `None` when the filesystem reports none.
    pub modified: Option<String>,
    /// The size in bytes.
    pub size: u64,
}

impl FileStamp {
    /// True when `self` still describes `other`, i.e. nothing observable about
    /// the file has moved.
    pub fn matches(&self, other: &FileStamp) -> bool {
        self.size == other.size && self.modified == other.modified
    }
}

/// A save refused because the file is not what the client last read: a dedicated
/// type so the HTTP layer can answer 409 and carry the current stamp back.
#[derive(Debug)]
pub struct WriteConflict {
    /// The file's stamp as it is NOW, or `None` when it is gone.
    pub current: Option<FileStamp>,
    /// True when the file was deleted underneath the editor: the answer is
    /// close-or-keep, not reload, and a guarded save must never resurrect it.
    pub deleted: bool,
}

impl std::fmt::Display for WriteConflict {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if self.deleted {
            write!(
                f,
                "the file was deleted on disk after you opened it; nothing was written"
            )
        } else {
            write!(
                f,
                "the file changed on disk after you opened it; nothing was written"
            )
        }
    }
}

impl std::error::Error for WriteConflict {}

/// The ONE mtime formatter: chrono prints a variable number of fractional digits,
/// so two `to_rfc3339()` call sites could render one instant as two strings.
pub(crate) fn format_mtime(t: std::time::SystemTime) -> String {
    chrono::DateTime::<chrono::Utc>::from(t).to_rfc3339()
}

/// The freshness stamp of an already-stat'd entry.
pub(crate) fn stamp_from_meta(meta: &std::fs::Metadata) -> FileStamp {
    FileStamp {
        modified: meta.modified().ok().map(format_mtime),
        size: meta.len(),
    }
}

/// Resolve `worktree/rel_path` for READ-ONLY access, allowing `.git/*` paths.
/// `is_git_dir` marks the file read-only; `is_outside` also reads the resolved target.
///
/// # Errors
///
/// Fails when the path is malformed, traverses out of the worktree, or cannot be
/// resolved.
pub fn resolve_worktree_path_for_read(
    worktree: &Path,
    rel_path: &str,
) -> anyhow::Result<(PathBuf, bool, bool)> {
    use std::path::Component;
    let rp = Path::new(rel_path);
    if rp.as_os_str().is_empty()
        || rp.is_absolute()
        || rp.components().any(|c| {
            matches!(
                c,
                Component::ParentDir | Component::Prefix(_) | Component::RootDir
            )
        })
    {
        return Err(anyhow::Error::new(WorktreePathError::Invalid {
            path: rel_path.to_string(),
        }));
    }
    let joined = worktree.join(rel_path);

    // Check the literal `.git` component first: a not-yet-existing leaf resolves to
    // its parent, so the canonical check would miss `.git/new-file`.
    let is_git_literal = crate::git::has_git_component(rp);

    // Canonicalize the full path to catch intermediate-directory symlinks; on error,
    // walk components so escapes through loops or unreadable folders stay flagged.
    let real_worktree = std::fs::canonicalize(worktree).context("cannot canonicalize worktree")?;
    let walked = crate::git::walk_worktree_path(&real_worktree, rel_path);
    match std::fs::canonicalize(&joined) {
        Ok(real) => {
            let is_outside = !real.starts_with(&real_worktree)
                || walked == crate::git::WalkOutcome::EscapesWorktree;
            let is_git_canonical = real
                .strip_prefix(&real_worktree)
                .is_ok_and(crate::git::has_git_component)
                || walked == crate::git::WalkOutcome::GitDirectory;
            Ok((joined, is_git_literal || is_git_canonical, is_outside))
        }
        Err(e) => match walked {
            crate::git::WalkOutcome::EscapesWorktree => {
                Err(anyhow::Error::new(WorktreePathError::EscapesWorktree {
                    path: rel_path.to_string(),
                }))
            }
            crate::git::WalkOutcome::GitDirectory if e.kind() == std::io::ErrorKind::NotFound => {
                Ok((joined, true, false))
            }
            crate::git::WalkOutcome::StaysInside if e.kind() == std::io::ErrorKind::NotFound => {
                Ok((joined, is_git_literal, false))
            }
            crate::git::WalkOutcome::GitDirectory | crate::git::WalkOutcome::StaysInside => {
                Err(e).with_context(|| format!("cannot resolve path {rel_path}"))
            }
        },
    }
}

/// Read bytes from `abs_path` with `O_NOFOLLOW | O_RDONLY`, refusing a symlink leaf
/// so a swap between the caller's stat and the read fails instead of following.
///
/// # Errors
///
/// Fails when the path is a symlink, is not a regular file, or cannot be read.
pub fn read_nofollow(abs_path: &Path) -> anyhow::Result<Vec<u8>> {
    read_nofollow_stat(abs_path).map(|(bytes, _)| bytes)
}

/// Open `abs_path` with `flags | O_NOFOLLOW`, non-blocking, and refuse anything
/// but a regular file before restoring blocking I/O; `on_open_error` words a failure.
pub(crate) fn open_regular_nofollow(
    abs_path: &Path,
    flags: rustix::fs::OFlags,
    mode: rustix::fs::Mode,
    on_open_error: impl FnOnce(rustix::io::Errno) -> anyhow::Error,
) -> anyhow::Result<std::fs::File> {
    use rustix::fs::{OFlags, fcntl_getfl, fcntl_setfl, open as rustix_open};

    let fd = rustix_open(abs_path, flags | OFlags::NOFOLLOW | OFlags::NONBLOCK, mode)
        .map_err(on_open_error)?;
    let f = std::fs::File::from(fd);
    let kind = f.metadata()?.file_type();
    if !kind.is_file() {
        return Err(anyhow::Error::new(WorktreeFileRefused::NotRegularFile {
            path: abs_path.display().to_string(),
            what: file_type_label(kind),
        }));
    }
    let now = fcntl_getfl(&f).map_err(std::io::Error::from)?;
    fcntl_setfl(&f, now - OFlags::NONBLOCK).map_err(std::io::Error::from)?;
    Ok(f)
}

/// Open `abs_path` for reading as [`read_nofollow`] does, for a caller that reads
/// it a part at a time.
///
/// # Errors
///
/// Fails when the path is a symlink, is not a regular file, or cannot be opened.
pub fn open_nofollow(abs_path: &Path) -> anyhow::Result<std::fs::File> {
    use rustix::fs::{Mode, OFlags};

    open_regular_nofollow(abs_path, OFlags::RDONLY, Mode::empty(), |e| {
        if e == rustix::io::Errno::LOOP {
            anyhow::Error::new(WorktreeFileRefused::Symlink {
                path: abs_path.display().to_string(),
            })
        } else {
            anyhow::Error::new(std::io::Error::from(e))
                .context(format!("open {}", abs_path.display()))
        }
    })
}

/// [`read_nofollow`] plus the `fstat` of the descriptor the bytes came from,
/// taken before the read so a mid-read write only makes a fresh buffer look stale.
pub(crate) fn read_nofollow_stat(abs_path: &Path) -> anyhow::Result<(Vec<u8>, std::fs::Metadata)> {
    use std::io::Read;

    let mut f = open_nofollow(abs_path)?;
    let meta = f.metadata()?;
    let mut bytes = Vec::new();
    f.read_to_end(&mut bytes)?;
    Ok((bytes, meta))
}

/// Read a worktree file's working copy as text; any symlink leaf or `.git/` path
/// is `read_only`, and binary content comes back empty with `binary` set.
///
/// # Errors
///
/// Fails as [`read_file_as`] does.
pub fn read_file(worktree: &Path, rel_path: &str) -> anyhow::Result<WorktreeFile> {
    read_file_as(worktree, rel_path, None)
}

/// [`read_file`] in exactly the `requested` encoding when one is given, refusing
/// bytes that are not valid in it rather than showing replacement characters.
///
/// # Errors
///
/// Fails when the path does not resolve inside the worktree, is a dangling symlink, is not a
/// regular file, is too large, cannot be read, or does not decode in `requested`.
pub fn read_file_as(
    worktree: &Path,
    rel_path: &str,
    requested: Option<&'static encoding_rs::Encoding>,
) -> anyhow::Result<WorktreeFile> {
    // The read-permissive resolver: `is_outside` covers any escaping symlink, so an
    // intermediate directory symlink is caught here before the leaf check.
    let (path, is_git_dir, is_outside) = resolve_worktree_path_for_read(worktree, rel_path)?;

    // No-follow stat: the entry kind, whether it is a symlink, and the size; for
    // symlinks the target is resolved separately for containment.
    let meta = std::fs::symlink_metadata(&path)?;

    let (bytes, read_meta, read_only) = if meta.file_type().is_symlink() || is_outside {
        // A symlink leaf, or an intermediate component escaping the worktree: read
        // the canonical target, which is outside, and mark the file read-only.
        let target = std::fs::canonicalize(&path)?; // follows all symlinks

        // Stat the TARGET for the size check.
        let target_meta = std::fs::metadata(&target)?;
        if target_meta.len() > MAX_EDITABLE_BYTES {
            return Err(anyhow::Error::new(ReadTooLarge {
                size: target_meta.len(),
                limit: MAX_EDITABLE_BYTES,
            }));
        }

        // Open the resolved target with O_NOFOLLOW: if it became a symlink in the
        // race since canonicalize, the open fails safely.
        let (bytes, read_meta) = read_nofollow_stat(&target)?;

        // Read-only when the leaf is any symlink (writes refuse them all), the real
        // path is outside, or the path is inside `.git/`.
        (
            bytes,
            read_meta,
            meta.file_type().is_symlink() || is_outside || is_git_dir,
        )
    } else {
        if meta.len() > MAX_EDITABLE_BYTES {
            return Err(anyhow::Error::new(ReadTooLarge {
                size: meta.len(),
                limit: MAX_EDITABLE_BYTES,
            }));
        }
        // A regular entry inside the worktree: O_NOFOLLOW makes a swap to a symlink
        // between the stat and the open fail safely.
        let (bytes, read_meta) = read_nofollow_stat(&path)?;
        (bytes, read_meta, is_git_dir)
    };

    // The stamp of the bytes just read, from the fstat of the descriptor they
    // came from. This is the token a later save sends back.
    let stamp = stamp_from_meta(&read_meta);
    // Binary content goes out as binary, never an empty editable buffer whose valid
    // stamp would let a save replace the file; unwritable text goes out read-only.
    let decoded = crate::text_encoding::decode(&bytes, requested).map_err(anyhow::Error::new)?;
    let looks_like_utf8 = requested.is_some_and(|e| {
        e != encoding_rs::UTF_8 && e != encoding_rs::UTF_16LE && e != encoding_rs::UTF_16BE
    }) && crate::text_encoding::looks_like_utf8(&bytes);
    let text = match decoded {
        crate::text_encoding::Decoded::Text(t) => Some(t),
        crate::text_encoding::Decoded::Binary => None,
    };
    let endings = text
        .as_ref()
        .map(|t| crate::text_encoding::line_endings(&t.text));
    let unwritable = text
        .as_ref()
        .and_then(|t| t.unwritable)
        .map(super::text_encoding::Unwritable::as_str);
    Ok(WorktreeFile {
        path: rel_path.to_string(),
        binary: text.is_none(),
        encoding: text.as_ref().map(|t| t.encoding.name().to_string()),
        bom: text.as_ref().is_some_and(|t| t.bom),
        encoding_fallback: text.as_ref().is_some_and(|t| t.fallback),
        unwritable,
        mixed_line_endings: endings.is_some_and(|e| e.mixed),
        eol: endings.map(|e| e.saves_as.label()),
        looks_like_utf8,
        content: text.map_or_default(|t| t.text),
        // A text the encoding cannot write back unchanged is shown, never
        // saved in it: the same read-only the editor gives a symlink.
        read_only: read_only || unwritable.is_some(),
        path_read_only: read_only,
        modified: stamp.modified,
        size: Some(stamp.size),
    })
}

/// Write `content` to `abs_path` with `O_WRONLY | O_CREAT | O_NOFOLLOW`,
/// truncating only once the descriptor is known to be a regular file.
///
/// The permission bits match `std::fs::write` (0o666, masked by the umask) and
/// apply only when the file is created.
///
/// # Errors
///
/// Fails when the path is a symlink or cannot be opened or written.
pub fn write_nofollow(abs_path: &Path, content: &str) -> anyhow::Result<()> {
    write_nofollow_stamped(abs_path, content).map(|_| ())
}

/// [`write_nofollow`] plus the stamp of the file it just wrote, from `fstat` on
/// the same descriptor, so the client can re-baseline its own save.
///
/// # Errors
///
/// Fails as [`write_nofollow`] does, or when the written file cannot be stat'ed.
pub fn write_nofollow_stamped(abs_path: &Path, content: &str) -> anyhow::Result<FileStamp> {
    write_nofollow_bytes_stamped(abs_path, content.as_bytes())
}

/// [`write_nofollow_stamped`] for text already encoded into bytes.
fn write_nofollow_bytes_stamped(abs_path: &Path, content: &[u8]) -> anyhow::Result<FileStamp> {
    use rustix::fs::{Mode, OFlags};
    use std::io::Write;

    // No O_TRUNC in the open: truncation waits until the descriptor is known
    // to be a regular file.
    let mut f = open_regular_nofollow(
        abs_path,
        OFlags::WRONLY | OFlags::CREATE,
        Mode::from_raw_mode(0o666),
        |e| open_for_writing_error(e, abs_path),
    )?;
    f.set_len(0)?;
    f.write_all(content)?;
    Ok(stamp_from_meta(&f.metadata()?))
}

/// Shared phrasing for a failed write-side open, so the guarded and unguarded
/// paths cannot drift on the one message a user actually sees.
fn open_for_writing_error(e: rustix::io::Errno, abs_path: &Path) -> anyhow::Error {
    if e == rustix::io::Errno::LOOP {
        anyhow::Error::new(WorktreeFileRefused::Symlink {
            path: abs_path.display().to_string(),
        })
    } else {
        anyhow::Error::new(std::io::Error::from(e))
            .context(format!("open {} for writing", abs_path.display()))
    }
}

/// Write `content` over an existing file only if it still matches `expected`,
/// all through one descriptor; a missing file is a conflict, not a create.
fn write_checked_existing(
    abs_path: &Path,
    content: &[u8],
    expected: &FileStamp,
    encoding: Option<SaveEncoding>,
) -> anyhow::Result<FileStamp> {
    use rustix::fs::{Mode, OFlags};
    use std::io::{Read, Seek, Write};

    // Read-write rather than write-only: the bytes about to be replaced are
    // checked through this same descriptor below.
    let mut f = open_regular_nofollow(abs_path, OFlags::RDWR, Mode::empty(), |e| {
        if e == rustix::io::Errno::NOENT {
            anyhow::Error::new(WriteConflict {
                current: None,
                deleted: true,
            })
        } else {
            open_for_writing_error(e, abs_path)
        }
    })?;
    let current = stamp_from_meta(&f.metadata()?);
    if !expected.matches(&current) {
        return Err(anyhow::Error::new(WriteConflict {
            current: Some(current),
            deleted: false,
        }));
    }
    // A stamp proves the client holds this version, not that it ever saw the content:
    // refuse an unencoded save over non-UTF-8 bytes, and judge a stated encoding's round trip.
    if current.size <= MAX_EDITABLE_BYTES {
        let mut existing = Vec::new();
        (&f).take(MAX_EDITABLE_BYTES).read_to_end(&mut existing)?;
        match encoding {
            None if std::str::from_utf8(&existing).is_err() => {
                return Err(anyhow::Error::new(WorktreeFileRefused::NotUtf8OnDisk));
            }
            Some(save) => {
                // In the encoding the file was read in, the same bytes must come back
                // unchanged; another encoding is a whole-file conversion, judged by its read.
                let (judge_in, conversion) = match save.read_as {
                    Some((read, read_bom)) => (read, (read, read_bom) != (save.encoding, save.bom)),
                    // An older client says nothing about its read: judged in
                    // the target encoding, the conservative way.
                    None => (save.encoding, false),
                };
                // A stated read encoding must decode the bytes on disk, or the text was
                // not read from these bytes in it; an older client states none.
                if (conversion || save.read_as.is_some())
                    && crate::text_encoding::decode(&existing, Some(judge_in)).is_err()
                {
                    return Err(anyhow::Error::new(
                        WorktreeFileRefused::NotValidInReadEncoding { encoding: judge_in },
                    ));
                }
                if conversion {
                    // The old bytes read honestly and are replaced whole.
                } else if let Some(reason) =
                    crate::text_encoding::would_rewrite_untouched(&existing, judge_in)
                {
                    return Err(anyhow::Error::new(
                        crate::text_encoding::WouldRewriteUntouched {
                            encoding: judge_in,
                            reason,
                        },
                    ));
                }
            }
            None => {}
        }
        f.rewind()?;
    }
    // Truncate through the same descriptor: the check above is worth something only
    // if nothing between it and the write can point at a different file.
    f.set_len(0)?;
    f.write_all(content)?;
    Ok(stamp_from_meta(&f.metadata()?))
}

/// Write text to a worktree file, creating it if it does not exist, and refuse
/// to write through a symlink or to a directory, fifo or device.
///
/// # Errors
///
/// Fails as [`write_file_encoded`] does with no encoding and no stamp.
pub fn write_file(worktree: &Path, rel_path: &str, content: &str) -> anyhow::Result<FileStamp> {
    write_file_checked(worktree, rel_path, content, None)
}

/// [`write_file`] with an optional freshness guard: a stamp refuses the write
/// unless the file still matches it, and the fresh stamp is returned either way.
pub(crate) fn write_file_checked(
    worktree: &Path,
    rel_path: &str,
    content: &str,
    expected: Option<&FileStamp>,
) -> anyhow::Result<FileStamp> {
    write_file_encoded(worktree, rel_path, content, None, expected)
}

/// The encoding a save writes its text in, and whether the bytes start with a
/// byte-order mark: the pair a read handed out, or a conversion the person chose.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SaveEncoding {
    /// The encoding.
    pub encoding: &'static encoding_rs::Encoding,
    /// Whether the bytes start with a byte-order mark.
    pub bom: bool,
    /// The encoding (and mark) the client read the file in, which tells an ordinary
    /// save from a conversion; `None` from an older client, held to the conservative check.
    pub read_as: Option<(&'static encoding_rs::Encoding, bool)>,
}

/// Mark a refused leading U+FEFF as the file's own when the bytes on disk start
/// with it in the stated read encoding, so the refusal names the right remedy.
fn leading_mark_from_file(
    err: anyhow::Error,
    worktree: &Path,
    rel_path: &str,
    save: SaveEncoding,
) -> anyhow::Error {
    use rustix::fs::{Mode, OFlags};
    use std::io::Read;

    let Some(refused) = err.downcast_ref::<crate::text_encoding::LeadingMarkInText>() else {
        return err;
    };
    let Some((read, _)) = save.read_as else {
        return err;
    };
    let Ok(path) = resolve_worktree_path(worktree, rel_path) else {
        return err;
    };
    let Ok(f) = open_regular_nofollow(&path, OFlags::RDONLY, Mode::empty(), |e| {
        anyhow::anyhow!("open {}: {e}", path.display())
    }) else {
        return err;
    };
    let mut existing = Vec::new();
    if f.take(MAX_EDITABLE_BYTES)
        .read_to_end(&mut existing)
        .is_err()
    {
        return err;
    }
    let from_file = matches!(
        crate::text_encoding::decode(&existing, Some(read)),
        Ok(crate::text_encoding::Decoded::Text(t)) if t.text.starts_with('\u{feff}')
    );
    if !from_file {
        return err;
    }
    anyhow::Error::new(crate::text_encoding::LeadingMarkInText {
        encoding: refused.encoding,
        from_file: true,
    })
}

/// [`write_file_checked`] with the text written in `encoding` rather than as its
/// own UTF-8, encoding it before the file is opened.
///
/// # Errors
///
/// Fails when the text cannot be encoded, would be too large, the path is a symlink, not a regular
/// file or inside the git directory, the file changed since `expected`, or the write fails.
pub fn write_file_encoded(
    worktree: &Path,
    rel_path: &str,
    content: &str,
    encoding: Option<SaveEncoding>,
    expected: Option<&FileStamp>,
) -> anyhow::Result<FileStamp> {
    let bytes: std::borrow::Cow<'_, [u8]> = match encoding {
        Some(save) => crate::text_encoding::encode(
            content,
            save.encoding,
            if save.bom {
                crate::text_encoding::ByteOrderMark::Written
            } else {
                crate::text_encoding::ByteOrderMark::Omitted
            },
        )
        .map_err(|e| leading_mark_from_file(e, worktree, rel_path, save))?
        .into(),
        None => content.as_bytes().into(),
    };
    if crate::numeric::usize_to_u64(bytes.len()) > MAX_SAVED_BYTES {
        return Err(anyhow::Error::new(SaveTooLarge {
            size: crate::numeric::usize_to_u64(bytes.len()),
        }));
    }
    let path = resolve_worktree_path(worktree, rel_path)?;
    // No-follow stat tells existing-file kind apart from "does not exist".
    match std::fs::symlink_metadata(&path) {
        Ok(meta) if meta.file_type().is_symlink() => {
            return Err(anyhow::Error::new(WorktreeFileRefused::Symlink {
                path: rel_path.to_string(),
            }));
        }
        Ok(meta) if meta.is_file() => {
            // Overwrite an existing regular file.
        }
        Ok(meta) => {
            return Err(anyhow::Error::new(WorktreeFileRefused::NotRegularFile {
                path: rel_path.to_string(),
                what: file_type_label(meta.file_type()),
            }));
        }
        // With a token this is not a create: the file it read is gone, and
        // `write_checked_existing` opens without O_CREAT to report the deleted conflict.
        Err(e) if e.kind() == std::io::ErrorKind::NotFound && expected.is_some() => {}
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            // Creating: the parent must exist and resolve inside the worktree, with no
            // implicit `mkdir -p` and no symlinked or escaping parent.
            let parent = path.parent().unwrap_or(worktree);
            check_parent_contained(worktree, parent, rel_path)?;
        }
        Err(e) => {
            return Err(e).with_context(|| format!("cannot inspect {rel_path}"));
        }
    }
    match expected {
        Some(stamp) => write_checked_existing(&path, &bytes, stamp, encoding)
            .map_err(|e| with_writing_context(e, rel_path)),
        None => write_nofollow_bytes_stamped(&path, &bytes)
            .map_err(|e| with_writing_context(e, rel_path)),
    }
}

fn with_writing_context(e: anyhow::Error, rel_path: &str) -> anyhow::Error {
    if e.downcast_ref::<WriteConflict>().is_some()
        || e.downcast_ref::<WorktreeFileRefused>().is_some()
        || e.downcast_ref::<crate::text_encoding::WouldRewriteUntouched>()
            .is_some()
    {
        return e;
    }
    let msg = format!("{e} (writing {rel_path})");
    e.context(msg)
}

/// Create a new EMPTY file at `rel_path`, refusing to overwrite an existing entry
/// and requiring the parent to exist inside the worktree.
///
/// `File::create_new` makes the create itself TOCTOU-safe: a file created in the
/// race window fails instead of being overwritten.
///
/// # Errors
///
/// Fails when the path is invalid, already exists, has no parent inside the worktree, is inside the
/// git directory, or cannot be created.
pub fn create_file(worktree: &Path, rel_path: &str) -> anyhow::Result<()> {
    let path = resolve_worktree_path(worktree, rel_path)?;
    match path.symlink_metadata() {
        Ok(_) => {
            return Err(anyhow::Error::new(EntryExists {
                path: rel_path.to_string(),
            }));
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(e).with_context(|| format!("cannot inspect {rel_path}")),
    }
    let parent = path.parent().unwrap_or(worktree);
    check_parent_contained(worktree, parent, rel_path)?;
    std::fs::File::create_new(&path).map_err(|e| {
        if e.kind() == std::io::ErrorKind::AlreadyExists {
            anyhow::Error::new(EntryExists {
                path: rel_path.to_string(),
            })
        } else {
            anyhow::Error::new(e).context(format!("cannot create file {rel_path}"))
        }
    })?;
    Ok(())
}

/// Create a new directory at `rel_path`, creating missing intermediate components,
/// and refuse to overwrite an existing entry or create outside the worktree.
///
/// # Errors
///
/// Fails when the path is invalid, already exists, escapes the worktree, is inside the git
/// directory, or cannot be created.
pub fn create_dir(worktree: &Path, rel_path: &str) -> anyhow::Result<()> {
    let path = resolve_worktree_path(worktree, rel_path)?;
    match path.symlink_metadata() {
        Ok(_) => {
            return Err(anyhow::Error::new(EntryExists {
                path: rel_path.to_string(),
            }));
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(e).with_context(|| format!("cannot inspect {rel_path}")),
    }
    // The target does not exist, so containment was not checked for it: walk up to
    // the nearest existing ancestor, since intermediates may be created as symlinks.
    let mut ancestor = path.as_path();
    loop {
        match ancestor.parent() {
            Some(parent) if !parent.as_os_str().is_empty() => {
                if parent.exists() {
                    ancestor = parent;
                    break;
                }
                ancestor = parent;
            }
            _ => {
                ancestor = worktree;
                break;
            }
        }
    }
    check_parent_contained(worktree, ancestor, rel_path)?;
    create_dir_from_root(worktree, rel_path)
}

/// Create `rel_path`'s missing components relative to a handle on the root, which
/// `create_dir_all` would recreate if a worktree was removed mid-request.
fn create_dir_from_root(worktree: &Path, rel_path: &str) -> anyhow::Result<()> {
    use rustix::fs::{Mode, OFlags};
    let mut fd = rustix::fs::open(
        worktree,
        OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC,
        Mode::empty(),
    )
    .map_err(|e| {
        anyhow::Error::new(std::io::Error::from(e)).context(format!(
            "cannot create directory {rel_path}: the folder it belongs in is gone"
        ))
    })?;
    #[cfg(test)]
    tests::run_before_create_hook();
    let components: Vec<_> = Path::new(rel_path).components().collect();
    for (index, component) in components.iter().enumerate() {
        let name = component.as_os_str();
        let last = index + 1 == components.len();
        // `mkdirat` applies the umask, as `create_dir_all` did.
        match rustix::fs::mkdirat(&fd, name, Mode::from_bits_truncate(0o777)) {
            Ok(()) => {}
            Err(rustix::io::Errno::EXIST) if !last => {}
            Err(rustix::io::Errno::EXIST) => {
                return Err(anyhow::Error::new(EntryExists {
                    path: rel_path.to_string(),
                }));
            }
            Err(e) => {
                return Err(anyhow::Error::new(std::io::Error::from(e))
                    .context(format!("cannot create directory {rel_path}")));
            }
        }
        if !last {
            // `O_NOFOLLOW` so a component swapped for a link after the
            // containment check fails the create instead of being descended.
            match rustix::fs::openat(
                &fd,
                name,
                OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC | OFlags::NOFOLLOW,
                Mode::empty(),
            ) {
                Ok(opened) => fd = opened,
                // `O_DIRECTORY | O_NOFOLLOW` reports ENOTDIR for a link on Linux,
                // ELOOP on macOS and EMLINK on some BSDs: the same refusal,
                // which the second attempt resolves past.
                Err(
                    rustix::io::Errno::NOTDIR | rustix::io::Errno::LOOP | rustix::io::Errno::MLINK,
                ) => {
                    let prefix: PathBuf = components[..=index].iter().collect();
                    fd = open_linked_dir(&fd, name, &worktree.join(&prefix), worktree, rel_path)?;
                }
                Err(e) => {
                    return Err(anyhow::Error::new(std::io::Error::from(e))
                        .context(format!("cannot create directory {rel_path}")));
                }
            }
        }
    }
    Ok(())
}

/// Open `name` inside `dir` as a directory when `O_NOFOLLOW` refused it as a link:
/// the link is descended only when `resolved_as` resolves inside `worktree`, and the
/// handle is checked to be the directory that resolution names, so a link swapped in
/// between cannot move the create outside.
fn open_linked_dir(
    dir: &rustix::fd::OwnedFd,
    name: &std::ffi::OsStr,
    resolved_as: &Path,
    worktree: &Path,
    rel_path: &str,
) -> anyhow::Result<rustix::fd::OwnedFd> {
    use rustix::fs::{Mode, OFlags};
    let cannot = |e: rustix::io::Errno| {
        anyhow::Error::new(std::io::Error::from(e))
            .context(format!("cannot create directory {rel_path}"))
    };
    let real_worktree = std::fs::canonicalize(worktree)
        .with_context(|| format!("cannot canonicalize worktree for {rel_path}"))?;
    let real = std::fs::canonicalize(resolved_as).map_err(|e| {
        anyhow::Error::new(e).context(format!("cannot create directory {rel_path}"))
    })?;
    let real_rel = real.strip_prefix(&real_worktree).ok();
    match real_rel {
        Some(inside) if !crate::git::has_git_component(inside) => {}
        Some(_) => {
            return Err(anyhow::Error::new(WorktreePathError::GitDirectory {
                path: rel_path.to_string(),
            }));
        }
        None => {
            return Err(anyhow::Error::new(WorktreePathError::EscapesWorktree {
                path: rel_path.to_string(),
            }));
        }
    }
    let fd = rustix::fs::openat(
        dir,
        name,
        OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC,
        Mode::empty(),
    )
    .map_err(cannot)?;
    let pinned = rustix::fs::fstat(&fd).map_err(cannot)?;
    let named = rustix::fs::stat(&real).map_err(cannot)?;
    if pinned.st_dev != named.st_dev || pinned.st_ino != named.st_ino {
        return Err(anyhow::Error::new(WorktreePathError::EscapesWorktree {
            path: rel_path.to_string(),
        }));
    }
    Ok(fd)
}

/// Identifies which end of [`rename_entry`] a failure belongs to while keeping the
/// underlying error on the `source` chain.
#[derive(Debug)]
pub struct RenamePathError {
    /// True when the failure was on the destination path (`to`), false for the source (`from`).
    pub is_destination: bool,
    source: anyhow::Error,
}

impl std::fmt::Display for RenamePathError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        std::fmt::Display::fmt(&self.source, f)
    }
}

impl std::error::Error for RenamePathError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        Some(self.source.as_ref())
    }
}

fn on_destination(err: anyhow::Error) -> anyhow::Error {
    anyhow::Error::new(RenamePathError {
        is_destination: true,
        source: err,
    })
}

/// Rename or move `from_rel` to `to_rel`, refusing a missing source and an existing
/// destination; the source is resolved without following it, the destination through it.
///
/// The move needs a clearance for both ends, asked right before anything moves.
///
/// # Errors
///
/// Fails when either path is invalid or outside the worktree, the source is missing, the
/// destination is in the git directory or already exists, the clearance is refused, or the rename
/// fails.
pub fn rename_entry<'c>(
    worktree: &Path,
    from_rel: &str,
    to_rel: &str,
    clear: impl FnOnce() -> Result<crate::destructive::Cleared<'c>, crate::destructive::Refused>,
) -> anyhow::Result<()> {
    let src = entry_literal_path(worktree, from_rel)?;
    let dst = resolve_worktree_path(worktree, to_rel).map_err(on_destination)?;
    let _src_meta = stat_entry_checking_parent(worktree, &src, from_rel)?;
    let dst_parent = dst.parent().unwrap_or(worktree);
    check_parent_contained(worktree, dst_parent, to_rel).map_err(on_destination)?;
    // A link too: moving one leaves its target where it is, but an agent's
    // folder or a project's repository can be the link itself.
    let cleared = clear().map_err(anyhow::Error::new)?;
    cleared.require(&src)?;
    cleared.require(&dst)?;
    rename_no_replace(&src, &dst).map_err(|e| match e {
        RenameNoReplaceError::DestinationExists => {
            on_destination(anyhow::Error::new(EntryExists {
                path: to_rel.to_string(),
            }))
        }
        RenameNoReplaceError::Failed(err) => {
            let is_dest_name = matches!(
                err.kind(),
                std::io::ErrorKind::InvalidInput | std::io::ErrorKind::InvalidFilename
            );
            let wrapped =
                anyhow::Error::new(err).context(format!("cannot rename {from_rel} to {to_rel}"));
            if is_dest_name {
                on_destination(wrapped)
            } else {
                wrapped
            }
        }
    })
}

/// Why [`rename_no_replace`] did not rename; the occupied-destination case has its
/// own variant because the caller phrases it as a refusal, not an I/O failure.
#[derive(Debug)]
enum RenameNoReplaceError {
    DestinationExists,
    Failed(std::io::Error),
}

/// Which of the two code paths in [`rename_no_replace_reporting`] answered, made
/// observable because the result alone cannot distinguish them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RenameMechanism {
    /// `renameat_with(RenameFlags::NOREPLACE)` answered, by renaming or by
    /// refusing. Both supported platforms take this path.
    NoReplaceSyscall,
    /// The flag is unimplemented here, so the older stat-then-rename pair ran.
    StatThenRename,
}

/// Rename `src` onto `dst`, refusing an occupied destination in one syscall; the
/// stat-then-rename fallback runs only where the kernel flag is unimplemented.
fn rename_no_replace(src: &Path, dst: &Path) -> Result<(), RenameNoReplaceError> {
    rename_no_replace_reporting(src, dst).1
}

/// [`rename_no_replace`] plus the branch it took. The wrapper above is what
/// production calls, and it discards the mechanism; only the tests read it.
fn rename_no_replace_reporting(
    src: &Path,
    dst: &Path,
) -> (RenameMechanism, Result<(), RenameNoReplaceError>) {
    use rustix::fs::{CWD, RenameFlags, renameat_with};
    use rustix::io::Errno;

    match renameat_with(CWD, src, CWD, dst, RenameFlags::NOREPLACE) {
        Ok(()) => (RenameMechanism::NoReplaceSyscall, Ok(())),
        Err(err) if err == Errno::EXIST || err == Errno::NOTEMPTY => (
            RenameMechanism::NoReplaceSyscall,
            Err(RenameNoReplaceError::DestinationExists),
        ),
        Err(err)
            if err == Errno::NOSYS
                || err == Errno::INVAL
                || err == Errno::NOTSUP
                || err == Errno::OPNOTSUPP =>
        {
            if dst.symlink_metadata().is_ok() {
                return (
                    RenameMechanism::StatThenRename,
                    Err(RenameNoReplaceError::DestinationExists),
                );
            }
            (
                RenameMechanism::StatThenRename,
                std::fs::rename(src, dst).map_err(RenameNoReplaceError::Failed),
            )
        }
        Err(err) => (
            RenameMechanism::NoReplaceSyscall,
            Err(RenameNoReplaceError::Failed(err.into())),
        ),
    }
}

/// Join `rel_path` onto the worktree for an operation on the directory ENTRY,
/// applying the literal guards and deliberately not following the leaf.
fn entry_literal_path(worktree: &Path, rel_path: &str) -> anyhow::Result<PathBuf> {
    use std::path::Component;
    let rp = Path::new(rel_path);
    if rp.as_os_str().is_empty()
        || rp.is_absolute()
        || rp.components().any(|c| {
            matches!(
                c,
                Component::ParentDir | Component::Prefix(_) | Component::RootDir
            )
        })
        // `Path::components()` drops a non-leading `.`, so check the raw string: a
        // trailing `.` resolves `symlink_metadata` and `parent()` through the symlink.
        || rel_path.split('/').any(|seg| seg == ".")
    {
        return Err(anyhow::Error::new(WorktreePathError::Invalid {
            path: rel_path.to_string(),
        }));
    }
    if crate::git::has_git_component(rp) {
        return Err(anyhow::Error::new(WorktreePathError::GitDirectory {
            path: rel_path.to_string(),
        }));
    }
    Ok(worktree.join(rel_path))
}

/// Containment for an entry from [`entry_literal_path`], checked on the parent so an
/// intermediate symlink that escapes the worktree is caught.
fn check_entry_parent_contained(
    worktree: &Path,
    path: &Path,
    rel_path: &str,
) -> anyhow::Result<()> {
    let parent = path.parent().unwrap_or(worktree);
    check_parent_contained(worktree, parent, rel_path)
}

/// No-follow stat of an entry after ensuring its parent stays inside the worktree, so
/// an unreadable or looping escaping parent reports escape rather than a disk error.
fn stat_entry_checking_parent(
    worktree: &Path,
    path: &Path,
    rel_path: &str,
) -> anyhow::Result<std::fs::Metadata> {
    match path.symlink_metadata() {
        Ok(meta) => {
            check_entry_parent_contained(worktree, path, rel_path)?;
            Ok(meta)
        }
        Err(e) => {
            check_entry_parent_contained(worktree, path, rel_path).map_err(|parent_err| {
                if e.kind() == std::io::ErrorKind::NotFound
                    && parent_err.downcast_ref::<ParentMissing>().is_some()
                {
                    anyhow::Error::new(EntryMissing(rel_path.to_string()))
                } else {
                    parent_err
                }
            })?;
            Err(if e.kind() == std::io::ErrorKind::NotFound {
                anyhow::Error::new(EntryMissing(rel_path.to_string()))
            } else {
                anyhow::Error::new(e).context(format!("cannot inspect {rel_path}"))
            })
        }
    }
}

/// Delete `rel_path`: a file or symlink with `remove_file` (the link, never its
/// target), a directory recursively; the worktree root itself is refused.
///
/// It deliberately does not follow the leaf, since deleting a symlink removes the
/// entry and an escaping target is a legitimate delete target.
///
/// # Errors
///
/// Fails when the path is invalid, missing, outside the worktree or the worktree root itself, the
/// clearance is refused, or the removal fails.
pub fn delete_entry<'c>(
    worktree: &Path,
    rel_path: &str,
    clear: impl FnOnce() -> Result<crate::destructive::Cleared<'c>, crate::destructive::Refused>,
) -> anyhow::Result<()> {
    let path = entry_literal_path(worktree, rel_path)?;
    // No-follow stat on the literal path: existence and kind of the entry
    // ITSELF, never its symlink target.
    let meta = stat_entry_checking_parent(worktree, &path, rel_path)?;
    let canon_worktree = worktree
        .canonicalize()
        .context("cannot canonicalize worktree")?;
    // A link is judged at its own path, since removing it leaves its target
    // where it is, so a link resolving to the root is still just a link.
    if !meta.file_type().is_symlink()
        && path
            .canonicalize()
            .is_ok_and(|canon_path| canon_path == canon_worktree)
    {
        return Err(anyhow::Error::new(WorktreePathError::WorktreeRoot));
    }
    // A link too: deleting one leaves its target where it is, but an agent's
    // folder or a project's repository can be the link itself.
    clear().map_err(anyhow::Error::new)?.require(&path)?;
    if meta.file_type().is_symlink() || meta.is_file() {
        std::fs::remove_file(&path).with_context(|| format!("cannot delete {rel_path}"))?;
    } else {
        std::fs::remove_dir_all(&path).with_context(|| format!("cannot delete {rel_path}"))?;
    }
    Ok(())
}

/// What kind of thing the info panel is describing. A no-follow stat decides
/// this, so a symlink is a `Symlink` and never silently the file it points at.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum EntryKind {
    /// A regular file.
    File,
    /// A directory.
    Dir,
    /// A symbolic link, never the thing it points at.
    Symlink,
    /// A fifo, socket, or device node. Rare inside a worktree, but real, and
    /// calling one a file would be wrong.
    Other,
}

/// What git has to say about the entry: one variant per honest answer, since
/// collapsing any two into `null` would make the panel lie.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum GitStatusView {
    /// There is no repository here at all.
    NotARepository,
    /// The path belongs to a DIFFERENT repository than this worktree: a nested
    /// clone or a submodule. This worktree's git has nothing to say about it.
    OtherRepository,
    /// Git tracks files, not directories.
    NotApplicable,
    /// Matched by an ignore rule, so it is untracked ON PURPOSE and appears in
    /// no status listing.
    Ignored,
    /// Tracked, with nothing pending.
    Clean,
    /// Tracked, with changes pending.
    Changed {
        /// The staged change's status letter, when there is one.
        staged: Option<String>,
        /// The unstaged change's status letter, when there is one.
        unstaged: Option<String>,
    },
}

/// The read-only facts the web editor's file-info panel shows. Everything here
/// comes from one no-follow stat plus one git status lookup.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct WorktreeEntryInfo {
    /// Echoed back exactly as the caller wrote it, never re-encoded or
    /// normalized, so a non-Latin name survives the round trip.
    pub path: String,
    /// What kind of entry it is.
    pub kind: EntryKind,
    /// `None` for a directory: the on-disk size of a directory entry is an
    /// implementation detail of the filesystem, not something a user wants.
    pub size: Option<u64>,
    /// RFC 3339, UTC. `None` when the filesystem does not report an mtime.
    pub modified: Option<String>,
    /// The permission bits in octal, without a leading zero (`"644"`).
    pub mode: String,
    /// The same bits as `ls -l` prints them (`"rw-r--r--"`).
    pub permissions: String,
    /// The symlink's target as stored on disk (not resolved), for a symlink.
    pub(crate) symlink_target: Option<String>,
    /// The TARGET's mtime and size, present only when this entry is a symlink
    /// whose target could be stat'd; the editor's freshness check compares these.
    pub(crate) target_modified: Option<String>,
    pub(crate) target_size: Option<u64>,
    /// What git says about it.
    pub git: GitStatusView,
}

/// Render permission bits the way `ls -l` does, with setuid/setgid/sticky folded
/// onto the matching execute position.
pub(crate) fn symbolic_permissions(mode: u32) -> String {
    let mut out = String::with_capacity(9);
    let triplet = |shift: u32, special: bool, special_lower: char, special_upper: char| {
        let bits = (mode >> shift) & 0o7;
        let exec = bits & 0o1 != 0;
        let last = match (special, exec) {
            (true, true) => special_lower,
            (true, false) => special_upper,
            (false, true) => 'x',
            (false, false) => '-',
        };
        [
            if bits & 0o4 != 0 { 'r' } else { '-' },
            if bits & 0o2 != 0 { 'w' } else { '-' },
            last,
        ]
    };
    out.extend(triplet(6, mode & 0o4000 != 0, 's', 'S'));
    out.extend(triplet(3, mode & 0o2000 != 0, 's', 'S'));
    out.extend(triplet(0, mode & 0o1000 != 0, 't', 'T'));
    out
}

/// Returned by [`entry_info`] when the path resolved cleanly but nothing is there,
/// so the HTTP layer can answer 404 rather than 400 for a refused path.
#[derive(Debug)]
pub struct EntryMissing(pub String);

impl std::fmt::Display for EntryMissing {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "no such entry in the worktree: {}", self.0)
    }
}

impl std::error::Error for EntryMissing {}

/// Describe one worktree entry for the editor's read-only info panel.
///
/// A symlink is described by its own path, never followed; one that escapes the
/// tree is refused because the target path alone would be a disclosure.
///
/// # Errors
///
/// Fails when the path does not resolve inside the worktree, cannot be stat'ed, or git cannot say
/// its status.
pub fn entry_info(worktree: &Path, rel_path: &str) -> anyhow::Result<WorktreeEntryInfo> {
    use std::os::unix::fs::PermissionsExt;

    let path = resolve_worktree_path(worktree, rel_path)?;
    let meta = std::fs::symlink_metadata(&path).map_err(|e| {
        if e.kind() == std::io::ErrorKind::NotFound {
            anyhow::Error::new(EntryMissing(rel_path.to_string()))
        } else {
            anyhow::Error::new(e).context(format!("cannot stat {rel_path}"))
        }
    })?;
    let ft = meta.file_type();
    let kind = if ft.is_symlink() {
        EntryKind::Symlink
    } else if ft.is_dir() {
        EntryKind::Dir
    } else if ft.is_file() {
        EntryKind::File
    } else {
        EntryKind::Other
    };
    let size = match kind {
        EntryKind::Dir => None,
        _ => Some(meta.len()),
    };
    // The shared formatter: the editor compares this string against the read route's,
    // and two `to_rfc3339()` call sites could disagree on the same instant.
    let modified = meta.modified().ok().map(format_mtime);
    let bits = meta.permissions().mode() & 0o7777;
    let symlink_target = if ft.is_symlink() {
        std::fs::read_link(&path)
            .ok()
            .map(|t| t.to_string_lossy().into_owned())
    } else {
        None
    };
    // The following stat, for a symlink only and only for the freshness fields: a
    // dangling or unreadable target leaves them absent, not an error.
    let (target_modified, target_size) = if ft.is_symlink() {
        match std::fs::metadata(&path) {
            Ok(target) => (target.modified().ok().map(format_mtime), Some(target.len())),
            Err(_) => (None, None),
        }
    } else {
        (None, None)
    };
    // Git tracks files, not directories, so asking about a directory would
    // report on its children instead of on the thing the panel is describing.
    let git = if kind == EntryKind::Dir {
        GitStatusView::NotApplicable
    } else {
        entry_git_status(worktree, rel_path, &path)?
    };
    Ok(WorktreeEntryInfo {
        path: rel_path.to_string(),
        kind,
        size,
        modified,
        mode: format!("{bits:o}"),
        permissions: symbolic_permissions(bits),
        symlink_target,
        target_modified,
        target_size,
        git,
    })
}

/// What git says about one non-directory entry: its owning repository first, then
/// `git status`, then the ignore probe, since status lists an ignored path nowhere.
fn entry_git_status(
    worktree: &Path,
    rel_path: &str,
    abs_path: &Path,
) -> anyhow::Result<GitStatusView> {
    let dir = abs_path.parent().unwrap_or(worktree);
    let Some(owner) = crate::git::repository_root(dir)? else {
        return Ok(GitStatusView::NotARepository);
    };
    let same_repository = match (owner.canonicalize(), worktree.canonicalize()) {
        (Ok(a), Ok(b)) => a == b,
        _ => owner == worktree,
    };
    if !same_repository {
        return Ok(GitStatusView::OtherRepository);
    }
    match crate::git::file_status(worktree, rel_path)? {
        None => Ok(GitStatusView::NotARepository),
        Some(codes) if codes.staged.is_none() && codes.unstaged.is_none() => {
            if crate::git::path_is_ignored(worktree, rel_path)? {
                Ok(GitStatusView::Ignored)
            } else {
                Ok(GitStatusView::Clean)
            }
        }
        Some(codes) => Ok(GitStatusView::Changed {
            staged: codes.staged,
            unstaged: codes.unstaged,
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The operations under test, cleared for any path: these tests are about
    /// what the operations themselves decide.
    fn rename_entry(worktree: &Path, from_rel: &str, to_rel: &str) -> anyhow::Result<()> {
        super::rename_entry(worktree, from_rel, to_rel, || {
            Ok(crate::destructive::Cleared::any_for_tests())
        })
    }

    fn delete_entry(worktree: &Path, rel_path: &str) -> anyhow::Result<()> {
        super::delete_entry(worktree, rel_path, || {
            Ok(crate::destructive::Cleared::any_for_tests())
        })
    }

    fn worktree() -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("hello.txt"), "hi\nthere\n").unwrap();
        dir
    }

    #[test]
    fn reads_existing_text_file() {
        let dir = worktree();
        let f = read_file(dir.path(), "hello.txt").unwrap();
        assert!(!f.binary);
        assert_eq!(f.content, "hi\nthere\n");
        assert_eq!(f.path, "hello.txt");
        assert!(!f.read_only, "normal file must not be read_only");
    }

    /// A Latin-1 `café` has no NUL and no magic number, so a sniff of the
    /// first bytes calls it text; it is not UTF-8, so serving it as text would
    /// mean serving an EMPTY buffer that a save then writes over the original.
    #[test]
    fn a_non_utf8_file_opens_as_windows_1252_and_says_it_was_a_fallback() {
        let dir = worktree();
        let latin1 = b"caf\xe9 au lait\n";
        std::fs::write(dir.path().join("latin1.txt"), latin1).unwrap();
        let f = read_file(dir.path(), "latin1.txt").unwrap();
        assert!(!f.binary);
        assert_eq!(
            f.content, "caf\u{e9} au lait\n",
            "never an empty buffer a save would write over the real bytes"
        );
        assert_eq!(f.encoding.as_deref(), Some("windows-1252"));
        assert!(f.encoding_fallback);
        assert!(!f.bom);
        assert_eq!(f.size, Some(crate::numeric::usize_to_u64(latin1.len())));
    }

    #[test]
    fn a_utf8_file_reports_its_encoding_and_no_fallback() {
        let dir = worktree();
        let f = read_file(dir.path(), "hello.txt").unwrap();
        assert_eq!(f.encoding.as_deref(), Some("UTF-8"));
        assert!(!f.encoding_fallback && !f.bom);
    }

    #[test]
    fn a_utf16_file_with_a_mark_opens_despite_its_zero_bytes() {
        let dir = worktree();
        std::fs::write(
            dir.path().join("wide.txt"),
            [0xFF, 0xFE, b'h', 0, b'i', 0, b'\r', 0, b'\n', 0],
        )
        .unwrap();
        let f = read_file(dir.path(), "wide.txt").unwrap();
        assert!(!f.binary);
        assert_eq!(f.content, "hi\r\n");
        assert_eq!(f.encoding.as_deref(), Some("UTF-16LE"));
        assert!(f.bom && !f.encoding_fallback);
    }

    /// A file whose bytes this encoding cannot write back unchanged is text,
    /// shown read-only with the reason, never binary.
    #[test]
    fn a_file_the_encoding_cannot_write_back_opens_read_only_with_the_reason() {
        let dir = worktree();
        std::fs::write(dir.path().join("nec.txt"), [b'a', 0x87, 0x90, b'\n']).unwrap();
        let f = read_file_as(dir.path(), "nec.txt", Some(encoding_rs::SHIFT_JIS)).unwrap();
        assert!(!f.binary);
        assert!(f.read_only);
        assert_eq!(f.unwritable, Some("round_trip"));
        assert_eq!(f.content, "a\u{2252}\n");

        std::fs::write(dir.path().join("two.txt"), b"\xEF\xBB\xBF\xEF\xBB\xBFx").unwrap();
        let f = read_file(dir.path(), "two.txt").unwrap();
        assert!(f.read_only);
        assert_eq!(f.unwritable, Some("doubled_mark"));

        let f = read_file(dir.path(), "hello.txt").unwrap();
        assert!(!f.read_only);
        assert_eq!(f.unwritable, None);
    }

    #[test]
    fn mixed_line_endings_are_reported_with_what_a_save_writes() {
        let dir = worktree();
        std::fs::write(dir.path().join("mixed.txt"), "a\r\nb\r\nc\n").unwrap();
        let f = read_file(dir.path(), "mixed.txt").unwrap();
        assert!(f.mixed_line_endings);
        assert_eq!(f.eol, Some("CRLF"));
        std::fs::write(dir.path().join("mac.txt"), b"a\rb\r").unwrap();
        let f = read_file(dir.path(), "mac.txt").unwrap();
        assert!(f.mixed_line_endings);
        let f = read_file(dir.path(), "hello.txt").unwrap();
        assert!(!f.mixed_line_endings);
        assert_eq!(f.eol, Some("LF"));
    }

    /// A file the person reopened in a code page, since rewritten as UTF-8, is
    /// flagged rather than silently read as mojibake in the old choice.
    #[test]
    fn utf8_read_in_a_chosen_code_page_says_it_looks_like_utf8() {
        let dir = worktree();
        std::fs::write(dir.path().join("u.txt"), "caf\u{e9}\n").unwrap();
        let f = read_file_as(dir.path(), "u.txt", Some(encoding_rs::WINDOWS_1252)).unwrap();
        assert!(f.looks_like_utf8);
        assert!(
            !read_file_as(dir.path(), "u.txt", Some(encoding_rs::UTF_8))
                .unwrap()
                .looks_like_utf8
        );
        assert!(!read_file(dir.path(), "u.txt").unwrap().looks_like_utf8);
        let f = read_file_as(dir.path(), "hello.txt", Some(encoding_rs::WINDOWS_1252)).unwrap();
        assert!(
            !f.looks_like_utf8,
            "plain ASCII reads the same in every one"
        );
    }

    #[test]
    fn a_binary_file_reports_no_encoding() {
        let dir = worktree();
        std::fs::write(dir.path().join("blob.bin"), [0u8, 1, 2, 3]).unwrap();
        let f = read_file(dir.path(), "blob.bin").unwrap();
        assert!(f.binary);
        assert_eq!(f.encoding, None);
    }

    #[test]
    fn a_requested_encoding_reads_exactly_that_or_is_refused() {
        let dir = worktree();
        let sjis = [0x93, 0xfa, 0x96, 0x7b, 0x8c, 0xea];
        std::fs::write(dir.path().join("jp.txt"), sjis).unwrap();
        let f = read_file_as(dir.path(), "jp.txt", Some(encoding_rs::SHIFT_JIS)).unwrap();
        assert_eq!(f.content, "\u{65e5}\u{672c}\u{8a9e}");
        assert_eq!(f.encoding.as_deref(), Some("Shift_JIS"));
        assert!(!f.encoding_fallback);

        let err = read_file_as(dir.path(), "jp.txt", Some(encoding_rs::UTF_8)).unwrap_err();
        assert!(
            err.downcast_ref::<crate::text_encoding::DecodeRefused>()
                .is_some(),
            "{err}"
        );
    }

    #[test]
    fn missing_file_is_error() {
        let dir = worktree();
        assert!(read_file(dir.path(), "nope.txt").is_err());
    }

    #[test]
    fn binary_file_is_flagged_not_returned_as_text() {
        let dir = worktree();
        std::fs::write(dir.path().join("blob.bin"), [0u8, 159, 146, 150]).unwrap();
        let f = read_file(dir.path(), "blob.bin").unwrap();
        assert!(f.binary);
        assert_eq!(f.content, "");
    }

    #[test]
    fn utf8_with_nul_is_binary() {
        let dir = worktree();
        std::fs::write(dir.path().join("nul.txt"), b"valid\0utf8").unwrap();
        assert!(read_file(dir.path(), "nul.txt").unwrap().binary);
    }

    #[test]
    fn oversized_file_is_refused() {
        let dir = worktree();
        let big = vec![b'a'; crate::numeric::u64_to_usize(MAX_EDITABLE_BYTES + 1)];
        std::fs::write(dir.path().join("big.txt"), &big).unwrap();
        let err = read_file(dir.path(), "big.txt").unwrap_err().to_string();
        assert!(err.contains("too large"), "unexpected error: {err}");
    }

    #[test]
    fn write_overwrites_existing_file() {
        let dir = worktree();
        write_file(dir.path(), "hello.txt", "new body\n").unwrap();
        assert_eq!(
            std::fs::read_to_string(dir.path().join("hello.txt")).unwrap(),
            "new body\n"
        );
    }

    #[test]
    fn write_creates_a_new_file_at_the_worktree_root() {
        let dir = worktree();
        write_file(dir.path(), "brand-new.txt", "hello\n").unwrap();
        assert_eq!(
            std::fs::read_to_string(dir.path().join("brand-new.txt")).unwrap(),
            "hello\n"
        );
    }

    #[test]
    fn write_creates_a_new_file_in_an_existing_subdir() {
        let dir = worktree();
        std::fs::create_dir(dir.path().join("src")).unwrap();
        write_file(dir.path(), "src/new.rs", "fn main() {}\n").unwrap();
        assert_eq!(
            std::fs::read_to_string(dir.path().join("src/new.rs")).unwrap(),
            "fn main() {}\n"
        );
    }

    #[test]
    fn write_refuses_to_create_in_a_missing_directory() {
        let dir = worktree();
        // No implicit mkdir -p: the parent must already exist.
        assert!(write_file(dir.path(), "nope/new.txt", "x").is_err());
        assert!(!dir.path().join("nope").exists());
    }

    #[test]
    fn write_refuses_to_create_through_a_symlinked_parent_that_escapes() {
        let dir = worktree();
        let outside = tempfile::tempdir().unwrap();
        // A dir symlink inside the worktree pointing outside it.
        std::os::unix::fs::symlink(outside.path(), dir.path().join("escape")).unwrap();
        // Creating "escape/evil.txt" would land at <outside>/evil.txt.
        assert!(write_file(dir.path(), "escape/evil.txt", "pwned").is_err());
        assert!(!outside.path().join("evil.txt").exists());
    }

    #[test]
    fn write_refuses_a_directory_path() {
        let dir = worktree();
        std::fs::create_dir(dir.path().join("sub")).unwrap();
        assert!(write_file(dir.path(), "sub", "x").is_err());
    }

    #[test]
    fn path_traversal_is_rejected_on_read_and_write() {
        let dir = worktree();
        assert!(read_file(dir.path(), "../secret").is_err());
        assert!(write_file(dir.path(), "../secret", "x").is_err());
        assert!(read_file(dir.path(), "/etc/passwd").is_err());
    }

    // --- Symlink tests (updated for new read-permissive behavior) ---

    #[test]
    fn read_file_follows_symlink_inside_worktree_as_read_only() {
        let dir = worktree();
        // A symlink INSIDE the worktree pointing to another file inside it.
        // Even in-tree symlinks are read_only because write_file refuses ALL
        // symlinks: the Save button must be disabled rather than lie to the user.
        std::os::unix::fs::symlink(dir.path().join("hello.txt"), dir.path().join("link.txt"))
            .unwrap();
        let f = read_file(dir.path(), "link.txt").unwrap();
        assert_eq!(f.content, "hi\nthere\n");
        assert!(f.read_only, "any symlink leaf must be read_only");
    }

    #[test]
    fn read_file_follows_symlink_outside_worktree_as_read_only() {
        let dir = worktree();
        let outside = tempfile::tempdir().unwrap();
        std::fs::write(outside.path().join("external.txt"), "external content\n").unwrap();
        std::os::unix::fs::symlink(
            outside.path().join("external.txt"),
            dir.path().join("link.txt"),
        )
        .unwrap();
        let f = read_file(dir.path(), "link.txt").unwrap();
        assert_eq!(f.content, "external content\n");
        assert!(f.read_only, "out-of-tree symlink must be read_only");
    }

    #[test]
    fn read_file_can_open_git_config_as_read_only() {
        let dir = worktree();
        std::fs::create_dir(dir.path().join(".git")).unwrap();
        std::fs::write(
            dir.path().join(".git/config"),
            "[core]\n\trepositoryformatversion = 0\n",
        )
        .unwrap();
        let f = read_file(dir.path(), ".git/config").unwrap();
        assert!(
            f.content.contains("repositoryformatversion"),
            "content: {}",
            f.content
        );
        assert!(f.read_only, ".git/config must be read_only");
    }

    #[test]
    fn read_file_can_open_git_head_as_read_only() {
        let dir = worktree();
        std::fs::create_dir(dir.path().join(".git")).unwrap();
        std::fs::write(dir.path().join(".git/HEAD"), "ref: refs/heads/main\n").unwrap();
        let f = read_file(dir.path(), ".git/HEAD").unwrap();
        assert!(
            f.content.contains("refs/heads/main"),
            "content: {}",
            f.content
        );
        assert!(f.read_only, ".git/HEAD must be read_only");
    }

    #[test]
    fn read_file_git_objects_is_not_readable_via_read_file() {
        // .git/objects is excluded from the listing but the read endpoint
        // could still be called directly. It is binary content; the binary flag
        // catches it (or size-cap for pack files). This test verifies the path
        // IS reachable (so the guard is on `read_only`, not an error) but the content
        // is marked binary since loose objects are compressed binary.
        let dir = worktree();
        std::fs::create_dir_all(dir.path().join(".git/objects/ab")).unwrap();
        // Simulate a loose object file with binary content.
        std::fs::write(
            dir.path().join(".git/objects/ab/cdef"),
            [0x78_u8, 0x9c, 0x00],
        )
        .unwrap();
        let f = read_file(dir.path(), ".git/objects/ab/cdef").unwrap();
        assert!(f.read_only, ".git path must be read_only");
        assert!(f.binary, "compressed git object must be detected as binary");
    }

    #[test]
    fn write_file_still_refuses_git_path_even_after_read_loosening() {
        let dir = worktree();
        std::fs::create_dir(dir.path().join(".git")).unwrap();
        std::fs::write(dir.path().join(".git/config"), "[core]\n").unwrap();
        // The write path keeps both .git guards.
        assert!(write_file(dir.path(), ".git/config", "corrupted").is_err());
        assert_eq!(
            std::fs::read_to_string(dir.path().join(".git/config")).unwrap(),
            "[core]\n"
        );
    }

    #[test]
    fn write_file_still_refuses_out_of_tree_symlink() {
        let dir = worktree();
        let outside = tempfile::tempdir().unwrap();
        std::fs::write(outside.path().join("secret.txt"), "top secret\n").unwrap();
        std::os::unix::fs::symlink(
            outside.path().join("secret.txt"),
            dir.path().join("link.txt"),
        )
        .unwrap();
        // read is now permissive but write must still be refused.
        assert!(write_file(dir.path(), "link.txt", "pwned").is_err());
        assert_eq!(
            std::fs::read_to_string(outside.path().join("secret.txt")).unwrap(),
            "top secret\n"
        );
    }

    /// The stat in `write_file` cannot be trusted by the time the write runs:
    /// a symlink swapped in behind it would be followed by an ordinary
    /// truncating write, clobbering whatever it points at. The writer itself
    /// must refuse, so this drives it directly with the state the race would
    /// leave behind, with no stat in front of it.
    #[test]
    fn write_nofollow_refuses_a_symlink_and_leaves_its_target_untouched() {
        let dir = worktree();
        let outside = tempfile::tempdir().unwrap();
        let secret = outside.path().join("secret.txt");
        std::fs::write(&secret, "top secret\n").unwrap();
        let target = dir.path().join("hello.txt");
        std::fs::remove_file(&target).unwrap();
        std::os::unix::fs::symlink(&secret, &target).unwrap();

        let err = write_nofollow(&target, "pwned").unwrap_err().to_string();
        assert!(
            err.contains("symlink"),
            "error should name the symlink: {err}"
        );
        assert_eq!(std::fs::read_to_string(&secret).unwrap(), "top secret\n");
    }

    #[test]
    fn write_nofollow_writes_and_truncates_a_regular_file() {
        let dir = worktree();
        let target = dir.path().join("hello.txt");
        write_nofollow(&target, "short\n").unwrap();
        assert_eq!(std::fs::read_to_string(&target).unwrap(), "short\n");
    }

    #[test]
    fn write_nofollow_creates_a_missing_file() {
        let dir = worktree();
        let target = dir.path().join("brand-new.txt");
        write_nofollow(&target, "hello\n").unwrap();
        assert_eq!(std::fs::read_to_string(&target).unwrap(), "hello\n");
    }

    /// An outside-resolving symlink is readable (`read_only: true`). The write
    /// path remains strict.
    #[test]
    fn symlink_escaping_worktree_is_returned_read_only() {
        let dir = worktree();
        let outside = tempfile::tempdir().unwrap();
        std::fs::write(outside.path().join("secret.txt"), "top secret\n").unwrap();
        std::os::unix::fs::symlink(
            outside.path().join("secret.txt"),
            dir.path().join("link.txt"),
        )
        .unwrap();
        // Read is now permissive: returns content but read_only = true.
        let f = read_file(dir.path(), "link.txt").unwrap();
        assert_eq!(f.content, "top secret\n");
        assert!(f.read_only, "out-of-tree symlink must be read_only");
        // Write is still refused: outside file untouched.
        assert!(write_file(dir.path(), "link.txt", "x").is_err());
        assert_eq!(
            std::fs::read_to_string(outside.path().join("secret.txt")).unwrap(),
            "top secret\n"
        );
    }

    /// Dangling symlinks (target does not exist) cannot be canonicalized, so
    /// `read_file` returns an error.
    #[test]
    fn dangling_symlink_is_error_because_target_is_missing() {
        let dir = worktree();
        let outside = tempfile::tempdir().unwrap();
        let target = outside.path().join("not-yet.txt");
        std::os::unix::fs::symlink(&target, dir.path().join("dangling.txt")).unwrap();
        assert!(!target.exists());
        // Dangling symlink: canonicalize fails → read_file returns Err.
        assert!(read_file(dir.path(), "dangling.txt").is_err());
        // Write is refused by the existing symlink guard.
        assert!(write_file(dir.path(), "dangling.txt", "pwned").is_err());
        assert!(!target.exists());
    }

    /// Reads of `.git/` paths are allowed but return `read_only: true`. Writes
    /// are refused.
    #[test]
    fn git_directory_write_is_refused_read_is_allowed() {
        let dir = worktree();
        std::fs::create_dir(dir.path().join(".git")).unwrap();
        std::fs::write(dir.path().join(".git/config"), "[core]\n").unwrap();
        // Read is now allowed but read_only.
        let f = read_file(dir.path(), ".git/config").unwrap();
        assert!(f.read_only);
        assert!(f.content.contains("[core]"));
        // Write is still refused.
        assert!(write_file(dir.path(), ".git/config", "x").is_err());
        assert_eq!(
            std::fs::read_to_string(dir.path().join(".git/config")).unwrap(),
            "[core]\n"
        );
    }

    #[test]
    fn nested_git_directory_is_refused() {
        // A NESTED repo's .git (vendored dep / submodule) must be unreachable:
        // a hook written here would run as code on the next git op in that repo.
        let dir = worktree();
        std::fs::create_dir_all(dir.path().join("vendor/repo/.git/hooks")).unwrap();
        std::fs::write(dir.path().join("vendor/repo/.git/config"), "[core]\n").unwrap();
        // Read is allowed but must be read_only.
        let f = read_file(dir.path(), "vendor/repo/.git/config").unwrap();
        assert!(f.read_only, "nested .git path must be read_only");
        // Write is still refused.
        assert!(
            write_file(
                dir.path(),
                "vendor/repo/.git/hooks/pre-commit",
                "#!/bin/sh\necho pwned",
            )
            .is_err()
        );
        assert!(
            !dir.path()
                .join("vendor/repo/.git/hooks/pre-commit")
                .exists()
        );
    }

    /// Reads through a symlink into `.git/` are allowed but `read_only: true`.
    /// Writes are refused.
    #[test]
    fn symlink_into_git_directory_is_read_only_write_still_refused() {
        // A symlinked dir resolving into .git sidesteps the literal name check;
        // the canonical realpath check must still flag it read_only on reads and
        // refuse all writes.
        let dir = worktree();
        std::fs::create_dir_all(dir.path().join(".git/hooks")).unwrap();
        std::fs::write(dir.path().join(".git/config"), "[core]\nsecret=1\n").unwrap();
        std::os::unix::fs::symlink(dir.path().join(".git"), dir.path().join("gitlink")).unwrap();

        // Read is now allowed but must be read_only because the canonical target
        // is inside .git/.
        let f = read_file(dir.path(), "gitlink/config").unwrap();
        assert!(f.read_only, "symlink-into-.git must be read_only");
        assert!(f.content.contains("secret=1"), "content must be readable");

        // Write is still refused.
        assert!(write_file(dir.path(), "gitlink/hooks/post-checkout", "#!/bin/sh").is_err());
        assert!(!dir.path().join(".git/hooks/post-checkout").exists());
    }

    /// Containment is checked on the intermediate-symlink path, not only the
    /// LEAF component.
    ///
    /// An intermediate directory symlink (e.g. `evil/ -> /tmp/…`) leaves the
    /// leaf `secret.txt` a plain file, so a leaf-only check would return
    /// `read_only: false` and serve an out-of-tree file as if it were an
    /// editable in-tree file. `resolve_worktree_path_for_read` canonicalizes the
    /// FULL joined path and checks containment against the canonical worktree,
    /// so any path that resolves outside the worktree via ANY symlink
    /// (intermediate or leaf) is returned with `read_only: true`.
    #[test]
    fn intermediate_dir_symlink_escaping_worktree_is_read_only() {
        let worktree_dir = worktree();
        // A separate directory OUTSIDE the worktree that we want to prevent access to.
        let outside_dir = tempfile::tempdir().unwrap();
        std::fs::write(outside_dir.path().join("secret.txt"), "classified\n").unwrap();

        // Create a directory symlink INSIDE the worktree that points OUTSIDE it.
        // `evil` is not itself a file: it is an intermediate directory component.
        std::os::unix::fs::symlink(outside_dir.path(), worktree_dir.path().join("evil")).unwrap();

        // rel_path = "evil/secret.txt"
        //   - The leaf "secret.txt" is a plain file (not a symlink).
        //   - The intermediate "evil/" is a symlink pointing outside the worktree.
        //   - symlink_metadata on the leaf alone says "regular file", so only the
        //     full canonical path, which resolves outside the worktree, gives
        //     read_only: true.
        let f = read_file(worktree_dir.path(), "evil/secret.txt").unwrap();
        assert_eq!(
            f.content, "classified\n",
            "content should still be readable"
        );
        assert!(
            f.read_only,
            "intermediate-dir symlink escaping the worktree must force read_only: true"
        );

        // Write must remain refused.
        assert!(
            write_file(worktree_dir.path(), "evil/secret.txt", "pwned").is_err(),
            "write through an escaping intermediate symlink must be refused"
        );
        assert_eq!(
            std::fs::read_to_string(outside_dir.path().join("secret.txt")).unwrap(),
            "classified\n",
            "outside file must be untouched"
        );
    }

    // --- create_file ---

    #[test]
    fn create_file_at_root() {
        let dir = worktree();
        create_file(dir.path(), "new.txt").unwrap();
        assert_eq!(
            std::fs::read_to_string(dir.path().join("new.txt")).unwrap(),
            ""
        );
    }

    #[test]
    fn create_file_in_existing_subdir() {
        let dir = worktree();
        std::fs::create_dir(dir.path().join("src")).unwrap();
        create_file(dir.path(), "src/new.rs").unwrap();
        assert!(dir.path().join("src/new.rs").exists());
    }

    #[test]
    fn create_file_refuses_overwrite_existing_file() {
        let dir = worktree();
        assert!(create_file(dir.path(), "hello.txt").is_err());
        assert_eq!(
            std::fs::read_to_string(dir.path().join("hello.txt")).unwrap(),
            "hi\nthere\n",
            "existing file must be untouched"
        );
    }

    #[test]
    fn create_file_refuses_overwrite_dir() {
        let dir = worktree();
        std::fs::create_dir(dir.path().join("sub")).unwrap();
        assert!(create_file(dir.path(), "sub").is_err());
        assert!(dir.path().join("sub").is_dir());
    }

    #[test]
    fn create_file_refuses_git_path() {
        let dir = worktree();
        assert!(create_file(dir.path(), ".git/evil").is_err());
    }

    #[test]
    fn create_file_refuses_traversal() {
        let dir = worktree();
        assert!(create_file(dir.path(), "../evil.txt").is_err());
    }

    #[test]
    fn create_file_refuses_missing_parent() {
        let dir = worktree();
        assert!(create_file(dir.path(), "nope/new.txt").is_err());
        assert!(!dir.path().join("nope").exists());
    }

    #[test]
    fn create_file_refuses_escaping_symlink_parent() {
        let dir = worktree();
        let outside = tempfile::tempdir().unwrap();
        std::os::unix::fs::symlink(outside.path(), dir.path().join("escape")).unwrap();
        assert!(create_file(dir.path(), "escape/evil.txt").is_err());
        assert!(!outside.path().join("evil.txt").exists());
    }

    // --- create_dir ---

    #[test]
    fn create_dir_single() {
        let dir = worktree();
        create_dir(dir.path(), "newdir").unwrap();
        assert!(dir.path().join("newdir").is_dir());
    }

    #[test]
    fn create_dir_nested_creates_intermediates() {
        let dir = worktree();
        create_dir(dir.path(), "a/b/c").unwrap();
        assert!(dir.path().join("a/b/c").is_dir());
    }

    /// A link that stays inside the worktree is descended, as `create_file`
    /// descends one; only a link out of it is refused.
    #[test]
    fn create_dir_through_a_link_that_stays_inside() {
        let dir = worktree();
        std::fs::create_dir(dir.path().join("real")).unwrap();
        std::os::unix::fs::symlink("real", dir.path().join("link")).unwrap();
        create_dir(dir.path(), "link/inner/deeper").unwrap();
        assert!(dir.path().join("real/inner/deeper").is_dir());
    }

    #[test]
    fn create_dir_refuses_existing() {
        let dir = worktree();
        std::fs::create_dir(dir.path().join("sub")).unwrap();
        assert!(create_dir(dir.path(), "sub").is_err());
    }

    #[test]
    fn create_dir_refuses_git_path() {
        let dir = worktree();
        assert!(create_dir(dir.path(), ".git/evil").is_err());
    }

    #[test]
    fn create_dir_refuses_traversal() {
        let dir = worktree();
        assert!(create_dir(dir.path(), "../evil").is_err());
    }

    #[test]
    fn create_dir_refuses_escaping_ancestor() {
        let dir = worktree();
        let outside = tempfile::tempdir().unwrap();
        std::os::unix::fs::symlink(outside.path(), dir.path().join("escape")).unwrap();
        assert!(create_dir(dir.path(), "escape/nested/dir").is_err());
        assert!(!outside.path().join("nested").exists());
    }

    /// A parent swapped for an escaping link between the containment check and
    /// the creation is refused, never followed out of the worktree.
    #[test]
    fn create_dir_refuses_an_ancestor_swapped_for_an_escaping_link() {
        let dir = worktree();
        std::fs::create_dir(dir.path().join("sub")).unwrap();
        let outside = tempfile::tempdir().unwrap();
        let root = dir.path().to_path_buf();
        let escaping = outside.path().to_path_buf();
        let hooked = root.clone();
        BEFORE_CREATE.with(|slot| {
            *slot.borrow_mut() = Some(Box::new(move || {
                std::fs::remove_dir(hooked.join("sub")).unwrap();
                std::os::unix::fs::symlink(&escaping, hooked.join("sub")).unwrap();
            }));
        });
        assert!(create_dir(&root, "sub/inner").is_err());
        assert!(
            !outside.path().join("inner").exists(),
            "nothing may be created outside the worktree"
        );
    }

    thread_local! {
        static BEFORE_CREATE: std::cell::RefCell<Option<Box<dyn FnOnce()>>> =
            const { std::cell::RefCell::new(None) };
    }

    /// Runs, once, the hook a test armed for the moment between `create_dir`'s
    /// checks and its creation: the window a worktree removal can land in.
    pub(super) fn run_before_create_hook() {
        if let Some(hook) = BEFORE_CREATE.with(|slot| slot.borrow_mut().take()) {
            hook();
        }
    }

    /// The root passed every check and was then removed (the agent's worktree
    /// went while the request was in flight). Creating `a/b` must fail rather
    /// than bring the removed worktree back as an empty directory.
    #[test]
    fn create_dir_never_recreates_a_root_removed_after_its_checks() {
        let parent = tempfile::tempdir().unwrap();
        let root = parent.path().join("wt");
        std::fs::create_dir(&root).unwrap();
        let doomed = root.clone();
        BEFORE_CREATE.with(|slot| {
            *slot.borrow_mut() = Some(Box::new(move || std::fs::remove_dir_all(&doomed).unwrap()));
        });
        assert!(create_dir(&root, "a/b").is_err());
        assert!(!root.exists(), "the removed worktree must stay removed");
    }

    // --- rename_entry ---

    #[test]
    fn rename_file_happy() {
        let dir = worktree();
        rename_entry(dir.path(), "hello.txt", "renamed.txt").unwrap();
        assert!(!dir.path().join("hello.txt").exists());
        assert_eq!(
            std::fs::read_to_string(dir.path().join("renamed.txt")).unwrap(),
            "hi\nthere\n"
        );
    }

    #[test]
    fn rename_dir_with_contents_happy() {
        let dir = worktree();
        std::fs::create_dir(dir.path().join("sub")).unwrap();
        std::fs::write(dir.path().join("sub/inner.txt"), "inner\n").unwrap();
        rename_entry(dir.path(), "sub", "moved").unwrap();
        assert!(!dir.path().join("sub").exists());
        assert_eq!(
            std::fs::read_to_string(dir.path().join("moved/inner.txt")).unwrap(),
            "inner\n"
        );
    }

    #[test]
    fn rename_refuses_missing_source() {
        let dir = worktree();
        assert!(rename_entry(dir.path(), "nope.txt", "dst.txt").is_err());
    }

    #[test]
    fn rename_refuses_existing_destination() {
        let dir = worktree();
        std::fs::write(dir.path().join("dst.txt"), "already here\n").unwrap();
        assert!(rename_entry(dir.path(), "hello.txt", "dst.txt").is_err());
        assert_eq!(
            std::fs::read_to_string(dir.path().join("dst.txt")).unwrap(),
            "already here\n"
        );
    }

    #[test]
    fn rename_refuses_git_source() {
        let dir = worktree();
        std::fs::create_dir(dir.path().join(".git")).unwrap();
        std::fs::write(dir.path().join(".git/config"), "[core]\n").unwrap();
        assert!(rename_entry(dir.path(), ".git/config", "leaked.txt").is_err());
    }

    #[test]
    fn rename_refuses_git_destination() {
        let dir = worktree();
        std::fs::create_dir(dir.path().join(".git")).unwrap();
        assert!(rename_entry(dir.path(), "hello.txt", ".git/evil").is_err());
    }

    #[test]
    fn rename_refuses_traversal_either_side() {
        let dir = worktree();
        assert!(rename_entry(dir.path(), "../evil.txt", "dst.txt").is_err());
        assert!(rename_entry(dir.path(), "hello.txt", "../evil.txt").is_err());
    }

    #[test]
    fn rename_refuses_escaping_dest_parent() {
        let dir = worktree();
        let outside = tempfile::tempdir().unwrap();
        std::os::unix::fs::symlink(outside.path(), dir.path().join("escape")).unwrap();
        assert!(rename_entry(dir.path(), "hello.txt", "escape/evil.txt").is_err());
        assert!(!outside.path().join("evil.txt").exists());
    }

    // --- delete_entry ---

    #[test]
    fn delete_file_happy() {
        let dir = worktree();
        delete_entry(dir.path(), "hello.txt").unwrap();
        assert!(!dir.path().join("hello.txt").exists());
    }

    #[test]
    fn delete_empty_dir_happy() {
        let dir = worktree();
        std::fs::create_dir(dir.path().join("empty")).unwrap();
        delete_entry(dir.path(), "empty").unwrap();
        assert!(!dir.path().join("empty").exists());
    }

    #[test]
    fn delete_dir_recursive_happy() {
        let dir = worktree();
        std::fs::create_dir_all(dir.path().join("sub/nested")).unwrap();
        std::fs::write(dir.path().join("sub/nested/f.txt"), "x\n").unwrap();
        delete_entry(dir.path(), "sub").unwrap();
        assert!(!dir.path().join("sub").exists());
    }

    #[test]
    fn delete_symlink_removes_link_not_target() {
        let dir = worktree();
        let outside = tempfile::tempdir().unwrap();
        std::fs::write(outside.path().join("target.txt"), "keep me\n").unwrap();
        std::os::unix::fs::symlink(
            outside.path().join("target.txt"),
            dir.path().join("link.txt"),
        )
        .unwrap();
        delete_entry(dir.path(), "link.txt").unwrap();
        assert!(!dir.path().join("link.txt").exists());
        assert_eq!(
            std::fs::read_to_string(outside.path().join("target.txt")).unwrap(),
            "keep me\n",
            "symlink target must survive deleting the link"
        );
    }

    /// A link to the worktree root is still only a link: deleting it removes the
    /// entry and never the root, as with any other link.
    #[test]
    fn delete_symlink_to_the_worktree_root_removes_only_the_link() {
        let dir = worktree();
        std::os::unix::fs::symlink(".", dir.path().join("self")).unwrap();
        delete_entry(dir.path(), "self").unwrap();
        assert!(!dir.path().join("self").exists());
        assert!(dir.path().exists(), "the worktree root must survive");
    }

    #[test]
    fn delete_refuses_worktree_root_dot() {
        let dir = worktree();
        assert!(delete_entry(dir.path(), ".").is_err());
        assert!(dir.path().exists());
    }

    #[test]
    fn delete_refuses_worktree_root_empty() {
        let dir = worktree();
        assert!(delete_entry(dir.path(), "").is_err());
        assert!(dir.path().exists());
    }

    /// Pins the trailing-dot hole: `delete_entry(worktree, "<symlink>/.")`
    /// where the symlink points OUTSIDE the worktree must NOT recursively delete
    /// the target directory's contents.
    ///
    /// Root cause: a trailing `.` component makes `symlink_metadata` dereference
    /// the preceding symlink (POSIX resolves `.` against the directory, so the
    /// stat reports `is_dir = true`, `is_symlink = false`), and it also makes
    /// `Path::parent()` on the joined path strip the symlink component, so the
    /// parent-containment check runs against the always-safe worktree root
    /// instead of the symlink's escaping target. `delete_entry` then took the
    /// `remove_dir_all` branch on what it believed was an in-tree directory, but
    /// was actually the external target reached through the symlink.
    #[test]
    fn delete_refuses_curdir_component() {
        let dir = worktree();
        let outside = tempfile::tempdir().unwrap();
        std::fs::write(outside.path().join("keep-me.txt"), "do not delete\n").unwrap();
        std::os::unix::fs::symlink(outside.path(), dir.path().join("sub")).unwrap();

        assert!(
            delete_entry(dir.path(), "sub/.").is_err(),
            "a trailing `.` component after a symlink must be rejected, not resolved"
        );
        assert!(
            outside.path().join("keep-me.txt").exists(),
            "the external target's contents must survive"
        );
        assert!(
            outside.path().exists(),
            "the external target directory itself must survive"
        );
    }

    #[test]
    fn delete_refuses_git_path() {
        let dir = worktree();
        std::fs::create_dir(dir.path().join(".git")).unwrap();
        std::fs::write(dir.path().join(".git/config"), "[core]\n").unwrap();
        assert!(delete_entry(dir.path(), ".git/config").is_err());
        assert!(dir.path().join(".git/config").exists());
    }

    #[test]
    fn delete_refuses_traversal() {
        let dir = worktree();
        assert!(delete_entry(dir.path(), "../evil").is_err());
    }

    #[test]
    fn delete_escaping_symlink_removes_only_link() {
        let dir = worktree();
        let outside = tempfile::tempdir().unwrap();
        std::fs::write(outside.path().join("secret.txt"), "top secret\n").unwrap();
        std::os::unix::fs::symlink(
            outside.path().join("secret.txt"),
            dir.path().join("escape-link"),
        )
        .unwrap();
        delete_entry(dir.path(), "escape-link").unwrap();
        assert!(!dir.path().join("escape-link").exists());
        assert!(
            outside.path().join("secret.txt").exists(),
            "the outside target must survive"
        );
    }

    /// The read-only entry-info panel: one no-follow stat plus a git status
    /// lookup, behind the same containment boundary as every other editor
    /// operation.
    mod entry_info_tests {
        use super::*;
        use std::os::unix::fs::PermissionsExt;

        #[test]
        fn symbolic_permissions_renders_the_usual_triplets() {
            assert_eq!(symbolic_permissions(0o644), "rw-r--r--");
            assert_eq!(symbolic_permissions(0o755), "rwxr-xr-x");
            assert_eq!(symbolic_permissions(0o000), "---------");
            assert_eq!(symbolic_permissions(0o777), "rwxrwxrwx");
        }

        /// setuid/setgid/sticky replace the matching execute bit, upper-case
        /// when that execute bit is NOT also set. This is what `ls -l` prints,
        /// and getting it wrong makes a setuid binary look ordinary.
        #[test]
        fn symbolic_permissions_folds_in_setuid_setgid_and_sticky() {
            assert_eq!(symbolic_permissions(0o4755), "rwsr-xr-x");
            assert_eq!(symbolic_permissions(0o4644), "rwSr--r--");
            assert_eq!(symbolic_permissions(0o2755), "rwxr-sr-x");
            assert_eq!(symbolic_permissions(0o2745), "rwxr-Sr-x");
            assert_eq!(symbolic_permissions(0o1777), "rwxrwxrwt");
            assert_eq!(symbolic_permissions(0o1666), "rw-rw-rwT");
        }

        #[test]
        fn reports_size_mode_and_kind_for_a_plain_file() {
            let dir = worktree();
            std::fs::set_permissions(
                dir.path().join("hello.txt"),
                std::fs::Permissions::from_mode(0o640),
            )
            .unwrap();
            let info = entry_info(dir.path(), "hello.txt").unwrap();
            assert_eq!(info.path, "hello.txt");
            assert_eq!(info.kind, EntryKind::File);
            assert_eq!(info.size, Some(9));
            assert_eq!(info.mode, "640");
            assert_eq!(info.permissions, "rw-r-----");
            assert!(info.modified.is_some(), "a real file has an mtime");
            assert_eq!(info.symlink_target, None);
        }

        /// A name that is not ASCII must come back byte-for-byte: the info
        /// panel echoes the path the caller asked about and never re-encodes,
        /// transliterates or normalizes it.
        #[test]
        fn a_non_latin_name_survives_unchanged() {
            let dir = worktree();
            let name = "документы/日本語 файл.txt";
            std::fs::create_dir(dir.path().join("документы")).unwrap();
            std::fs::write(dir.path().join(name), "содержимое\n").unwrap();
            let info = entry_info(dir.path(), name).unwrap();
            assert_eq!(info.path, name);
            assert_eq!(info.kind, EntryKind::File);
        }

        /// A directory has no meaningful byte size and git tracks files, not
        /// directories, so both are reported as inapplicable rather than as a
        /// number and a state that would both be lies.
        #[test]
        fn a_directory_reports_no_size_and_no_git_state() {
            let dir = worktree();
            std::fs::create_dir(dir.path().join("sub")).unwrap();
            let info = entry_info(dir.path(), "sub").unwrap();
            assert_eq!(info.kind, EntryKind::Dir);
            assert_eq!(info.size, None);
            assert_eq!(info.git, GitStatusView::NotApplicable);
        }

        /// The stat is NO-FOLLOW: a symlink is reported as a symlink with its
        /// own target, never silently as the file it points at.
        #[test]
        fn a_symlink_is_reported_as_a_symlink_not_its_target() {
            let dir = worktree();
            std::os::unix::fs::symlink("hello.txt", dir.path().join("link.txt")).unwrap();
            let info = entry_info(dir.path(), "link.txt").unwrap();
            assert_eq!(info.kind, EntryKind::Symlink);
            assert_eq!(info.symlink_target.as_deref(), Some("hello.txt"));
        }

        #[test]
        fn refuses_traversal_and_the_git_directory() {
            let dir = worktree();
            assert!(entry_info(dir.path(), "../evil").is_err());
            assert!(entry_info(dir.path(), ".git/config").is_err());
        }

        /// A symlink whose target escapes the worktree is refused outright,
        /// exactly as the write path refuses it: reporting a size and mode for
        /// a host file outside the tree would leak what is there.
        #[test]
        fn refuses_a_symlink_that_escapes_the_worktree() {
            let dir = worktree();
            let outside = tempfile::tempdir().unwrap();
            std::fs::write(outside.path().join("secret.txt"), "top secret\n").unwrap();
            std::os::unix::fs::symlink(
                outside.path().join("secret.txt"),
                dir.path().join("escape-link"),
            )
            .unwrap();
            assert!(entry_info(dir.path(), "escape-link").is_err());
        }

        #[test]
        fn a_missing_entry_is_an_error() {
            let dir = worktree();
            assert!(entry_info(dir.path(), "nope.txt").is_err());
        }

        /// Outside a repository there is nothing for git to say, and the panel
        /// must say THAT rather than pretending the file is clean.
        #[test]
        fn outside_a_repository_the_git_state_says_so() {
            let dir = worktree();
            let info = entry_info(dir.path(), "hello.txt").unwrap();
            assert_eq!(info.git, GitStatusView::NotARepository);
        }

        /// A DANGLING symlink escaping the worktree must be refused exactly as
        /// a live one is. `exists()` follows the link, so a link whose target
        /// was removed skipped every containment check and the panel answered
        /// 200 with `symlink_target: "/root/.ssh/id_ed25519"` printed in full.
        #[test]
        fn refuses_a_dangling_symlink_that_escapes_the_worktree() {
            let dir = worktree();
            std::os::unix::fs::symlink("/root/.ssh/id_ed25519", dir.path().join("stolen")).unwrap();
            let err = entry_info(dir.path(), "stolen").unwrap_err();
            assert!(
                err.to_string().contains("escapes worktree"),
                "unexpected error: {err}"
            );
        }

        /// A dangling link that stays inside the worktree is ordinary and is
        /// still described.
        #[test]
        fn describes_a_dangling_symlink_that_stays_inside_the_worktree() {
            let dir = worktree();
            std::os::unix::fs::symlink("not-yet.txt", dir.path().join("pending")).unwrap();
            let info = entry_info(dir.path(), "pending").unwrap();
            assert_eq!(info.kind, EntryKind::Symlink);
            assert_eq!(info.symlink_target.as_deref(), Some("not-yet.txt"));
        }

        /// A repository with one committed file, for the git-state cases.
        fn repo_worktree() -> tempfile::TempDir {
            let dir = tempfile::tempdir().unwrap();
            let run = |args: &[&str], cwd: &Path| {
                let out = crate::git::test_support::git_command()
                    .args(args)
                    .current_dir(cwd)
                    .output()
                    .unwrap();
                assert!(
                    out.status.success(),
                    "git {:?} failed: {}",
                    args,
                    String::from_utf8_lossy(&out.stderr)
                );
            };
            run(&["init", "-b", "main"], dir.path());
            run(&["config", "user.name", "test"], dir.path());
            run(&["config", "user.email", "t@t"], dir.path());
            std::fs::write(dir.path().join("tracked.txt"), "one\n").unwrap();
            run(&["add", "tracked.txt"], dir.path());
            run(&["commit", "-m", "init"], dir.path());
            dir
        }

        #[test]
        fn a_clean_tracked_file_reports_clean() {
            let dir = repo_worktree();
            let info = entry_info(dir.path(), "tracked.txt").unwrap();
            assert_eq!(info.git, GitStatusView::Clean);
        }

        /// An IGNORED file is listed by no `git status`, so it must not report as
        /// tracked and unmodified. The editor's tree is a plain filesystem browser
        /// with no ignore filter, so `node_modules` is one right-click away from
        /// that answer.
        #[test]
        fn an_ignored_file_is_reported_as_ignored_not_unmodified() {
            let dir = repo_worktree();
            std::fs::write(dir.path().join(".gitignore"), "node_modules/\n").unwrap();
            std::fs::create_dir(dir.path().join("node_modules")).unwrap();
            std::fs::write(dir.path().join("node_modules/a.js"), "x\n").unwrap();
            let info = entry_info(dir.path(), "node_modules/a.js").unwrap();
            assert_eq!(info.git, GitStatusView::Ignored);
        }

        /// A file inside a NESTED repository is invisible to the outer one's
        /// status for the same reason, and answering "unmodified" about a
        /// vendored subrepo is the same lie.
        #[test]
        fn a_file_in_a_nested_repository_says_it_belongs_to_another_one() {
            let dir = repo_worktree();
            let nested = dir.path().join("vendor");
            std::fs::create_dir(&nested).unwrap();
            let out = crate::git::test_support::git_command()
                .args(["init", "-b", "main"])
                .current_dir(&nested)
                .output()
                .unwrap();
            assert!(out.status.success());
            std::fs::write(nested.join("inner.txt"), "x\n").unwrap();
            let info = entry_info(dir.path(), "vendor/inner.txt").unwrap();
            assert_eq!(info.git, GitStatusView::OtherRepository);
        }

        /// A tracked file that a rule would otherwise ignore is NOT ignored,
        /// so the ignore probe must not override a real status answer either.
        #[test]
        fn a_modified_tracked_file_keeps_its_status_codes() {
            let dir = repo_worktree();
            std::fs::write(dir.path().join(".gitignore"), "tracked.txt\n").unwrap();
            std::fs::write(dir.path().join("tracked.txt"), "two\n").unwrap();
            let info = entry_info(dir.path(), "tracked.txt").unwrap();
            assert_eq!(
                info.git,
                GitStatusView::Changed {
                    staged: None,
                    unstaged: Some("M".to_string()),
                }
            );
        }
    }

    /// The rename/move primitive: the occupied-destination refusal, and the
    /// symlink source that delete already allows.
    mod rename_entry_tests {
        use super::*;

        /// An occupied destination is refused and nothing is lost: `rename(2)`
        /// on its own silently overwrites. This calls the primitive directly,
        /// so no caller-side stat can be what produced the refusal. It does
        /// NOT establish that the KERNEL refused rather than a stat inside the
        /// primitive; that is what
        /// `a_refused_rename_goes_through_the_no_replace_syscall` is for.
        #[test]
        fn the_rename_primitive_itself_refuses_an_occupied_destination() {
            let dir = tempfile::tempdir().unwrap();
            let src = dir.path().join("a.txt");
            let dst = dir.path().join("b.txt");
            std::fs::write(&src, "source\n").unwrap();
            std::fs::write(&dst, "do not lose me\n").unwrap();
            let err = rename_no_replace(&src, &dst).unwrap_err();
            assert!(
                matches!(err, RenameNoReplaceError::DestinationExists),
                "unexpected error: {err:?}"
            );
            assert_eq!(
                std::fs::read_to_string(&dst).unwrap(),
                "do not lose me\n",
                "not a single byte of the destination may change"
            );
            assert!(src.exists(), "a refused rename leaves the source alone");
        }

        /// A directory onto an EMPTY directory is the other shape `rename(2)`
        /// overwrites silently.
        #[test]
        fn the_rename_primitive_refuses_a_directory_onto_an_empty_directory() {
            let dir = tempfile::tempdir().unwrap();
            let src = dir.path().join("from");
            let dst = dir.path().join("onto");
            std::fs::create_dir(&src).unwrap();
            std::fs::write(src.join("inside.txt"), "x\n").unwrap();
            std::fs::create_dir(&dst).unwrap();
            let err = rename_no_replace(&src, &dst).unwrap_err();
            assert!(
                matches!(err, RenameNoReplaceError::DestinationExists),
                "unexpected error: {err:?}"
            );
            assert!(src.join("inside.txt").exists());
        }

        #[test]
        fn the_rename_primitive_moves_an_entry_when_the_destination_is_free() {
            let dir = tempfile::tempdir().unwrap();
            let src = dir.path().join("a.txt");
            let dst = dir.path().join("sub/b.txt");
            std::fs::create_dir(dir.path().join("sub")).unwrap();
            std::fs::write(&src, "moved\n").unwrap();
            rename_no_replace(&src, &dst).unwrap();
            assert!(!src.exists());
            assert_eq!(std::fs::read_to_string(&dst).unwrap(), "moved\n");
        }

        /// Both assertions below exist because the RESULT of a no-replace
        /// rename is not evidence of how it was reached: a stat followed by
        /// `std::fs::rename` returns `DestinationExists` for exactly the inputs
        /// a test can set up, so every other rename test would stay green. So
        /// these assert the BRANCH instead. Both supported targets implement the
        /// flag (Linux `RENAME_NOREPLACE`, macOS `renameatx_np`/`RENAME_EXCL`),
        /// so the fallback must not run here: it is the shape the TOCTOU window
        /// comes back in.
        #[test]
        fn a_successful_rename_goes_through_the_no_replace_syscall() {
            let dir = tempfile::tempdir().unwrap();
            let src = dir.path().join("a.txt");
            let dst = dir.path().join("b.txt");
            std::fs::write(&src, "moved\n").unwrap();
            let (mechanism, result) = rename_no_replace_reporting(&src, &dst);
            result.unwrap();
            assert_eq!(
                mechanism,
                RenameMechanism::NoReplaceSyscall,
                "the rename must be the kernel's, not a stat followed by rename(2)"
            );
        }

        #[test]
        fn a_refused_rename_goes_through_the_no_replace_syscall() {
            let dir = tempfile::tempdir().unwrap();
            let src = dir.path().join("a.txt");
            let dst = dir.path().join("b.txt");
            std::fs::write(&src, "source\n").unwrap();
            std::fs::write(&dst, "do not lose me\n").unwrap();
            let (mechanism, result) = rename_no_replace_reporting(&src, &dst);
            assert!(
                matches!(result, Err(RenameNoReplaceError::DestinationExists)),
                "unexpected result: {result:?}"
            );
            assert_eq!(
                mechanism,
                RenameMechanism::NoReplaceSyscall,
                "the refusal must be the kernel's, not a stat in front of rename(2)"
            );
        }

        /// A symlink whose target escapes the worktree can be DELETED, so it
        /// can be moved too: both act on the directory entry and neither
        /// touches the target. Refusing it named a file the user never
        /// touched.
        #[test]
        fn moving_a_symlink_whose_target_escapes_the_worktree_moves_the_link() {
            let dir = worktree();
            let outside = tempfile::tempdir().unwrap();
            let secret = outside.path().join("secret.txt");
            std::fs::write(&secret, "top secret\n").unwrap();
            std::fs::create_dir(dir.path().join("sub")).unwrap();
            std::os::unix::fs::symlink(&secret, dir.path().join("escape-link")).unwrap();

            rename_entry(dir.path(), "escape-link", "sub/escape-link").unwrap();

            let moved = dir.path().join("sub/escape-link");
            assert!(
                moved.symlink_metadata().unwrap().file_type().is_symlink(),
                "the LINK moves, as itself"
            );
            assert_eq!(std::fs::read_link(&moved).unwrap(), secret);
            assert!(
                dir.path().join("escape-link").symlink_metadata().is_err(),
                "the old entry is gone"
            );
            assert_eq!(
                std::fs::read_to_string(&secret).unwrap(),
                "top secret\n",
                "the target outside the worktree is untouched"
            );
        }

        /// The source's PARENT is still contained: a source reached THROUGH an
        /// escaping symlinked directory is a different thing entirely and
        /// stays refused.
        #[test]
        fn a_source_reached_through_an_escaping_directory_symlink_is_refused() {
            let dir = worktree();
            let outside = tempfile::tempdir().unwrap();
            std::fs::write(outside.path().join("prize.txt"), "outside\n").unwrap();
            std::os::unix::fs::symlink(outside.path(), dir.path().join("escape")).unwrap();
            assert!(rename_entry(dir.path(), "escape/prize.txt", "prize.txt").is_err());
            assert!(!dir.path().join("prize.txt").exists());
        }

        #[test]
        fn a_rename_source_in_the_git_directory_is_still_refused() {
            let dir = worktree();
            std::fs::create_dir(dir.path().join(".git")).unwrap();
            std::fs::write(dir.path().join(".git/config"), "x\n").unwrap();
            assert!(rename_entry(dir.path(), ".git/config", "config").is_err());
            assert!(!dir.path().join("config").exists());
        }
    }

    /// The freshness stamp and the guarded save.
    ///
    /// The bug these exist for: the editor's save was unconditional
    /// last-writer-wins, so a buffer opened before an agent edited the file
    /// silently destroyed that edit. The guard is opt-in by the PRESENCE of an
    /// expected stamp, so every other writer keeps today's behavior exactly.
    mod freshness {
        use super::*;

        /// Force `path`'s mtime to `to`, so a test can construct the one case
        /// an mtime-only token cannot see: two different contents sharing a
        /// timestamp. Real filesystems produce this on their own whenever two
        /// writes land inside one clock tick; doing it deliberately is the
        /// deterministic stand-in (a load-driven attempt to race the clock
        /// would prove nothing when it passed).
        fn set_mtime(path: &Path, to: std::time::SystemTime) {
            use rustix::fs::{AtFlags, CWD, Timestamps, utimensat};
            let dur = to.duration_since(std::time::UNIX_EPOCH).unwrap();
            let ts = rustix::fs::Timespec {
                tv_sec: i64::try_from(dur.as_secs()).expect("a test time fits in i64"),
                tv_nsec: dur.subsec_nanos().into(),
            };
            utimensat(
                CWD,
                path,
                &Timestamps {
                    last_access: ts,
                    last_modification: ts,
                },
                AtFlags::SYMLINK_NOFOLLOW,
            )
            .unwrap();
        }

        #[test]
        fn read_reports_the_stamp_of_what_it_read() {
            let dir = worktree();
            let f = read_file(dir.path(), "hello.txt").unwrap();
            assert_eq!(
                f.size,
                Some(crate::numeric::usize_to_u64("hi\nthere\n".len()))
            );
            let modified = f.modified.expect("a real filesystem reports an mtime");
            let on_disk = std::fs::metadata(dir.path().join("hello.txt")).unwrap();
            assert_eq!(modified, format_mtime(on_disk.modified().unwrap()));
        }

        /// One formatter, or the token silently never matches. chrono prints a
        /// variable number of fractional digits, so two independently written
        /// `to_rfc3339()` call sites can disagree on the SAME instant.
        #[test]
        fn read_info_and_write_all_speak_the_same_mtime_string() {
            let dir = worktree();
            let read = read_file(dir.path(), "hello.txt").unwrap();
            let info = entry_info(dir.path(), "hello.txt").unwrap();
            assert_eq!(read.modified, info.modified);
            let after = write_file_checked(dir.path(), "hello.txt", "new\n", None).unwrap();
            let info_after = entry_info(dir.path(), "hello.txt").unwrap();
            assert_eq!(after.modified, info_after.modified);
        }

        #[test]
        fn a_write_with_a_matching_stamp_succeeds_and_returns_the_fresh_one() {
            let dir = worktree();
            let before = read_file(dir.path(), "hello.txt").unwrap();
            let expected = FileStamp {
                modified: before.modified.clone(),
                size: before.size.unwrap(),
            };
            let fresh = write_file_checked(dir.path(), "hello.txt", "rewritten\n", Some(&expected))
                .unwrap();
            assert_eq!(
                std::fs::read_to_string(dir.path().join("hello.txt")).unwrap(),
                "rewritten\n"
            );
            assert_eq!(
                fresh.size,
                crate::numeric::usize_to_u64("rewritten\n".len())
            );
            // The returned stamp is the one the client must re-baseline on, so
            // an immediate second save with it must be accepted.
            write_file_checked(dir.path(), "hello.txt", "again\n", Some(&fresh)).unwrap();
        }

        #[test]
        fn a_stale_stamp_is_refused_and_the_file_is_untouched() {
            let dir = worktree();
            let before = read_file(dir.path(), "hello.txt").unwrap();
            let expected = FileStamp {
                modified: before.modified.clone(),
                size: before.size.unwrap(),
            };
            // The agent edits the file underneath the open editor.
            std::fs::write(dir.path().join("hello.txt"), "the agent's work\n").unwrap();

            let err = write_file_checked(dir.path(), "hello.txt", "clobber\n", Some(&expected))
                .unwrap_err();
            let conflict = err
                .downcast_ref::<WriteConflict>()
                .expect("a stale stamp must surface as a WriteConflict, not a generic error");
            assert!(!conflict.deleted);
            let current = conflict.current.as_ref().unwrap();
            assert_eq!(
                current.size,
                crate::numeric::usize_to_u64("the agent's work\n".len())
            );
            assert_eq!(
                std::fs::read_to_string(dir.path().join("hello.txt")).unwrap(),
                "the agent's work\n",
                "a refused save must not truncate or write a single byte"
            );
        }

        /// The save route accepts bodies past the read cap, so the editor can
        /// grow a file beyond it. The stamp it got back proves it wrote those
        /// bytes, so the next save in the same tab must go through.
        #[test]
        fn a_file_the_editor_grew_past_the_read_cap_can_be_saved_again() {
            let dir = worktree();
            let read = read_file(dir.path(), "hello.txt").unwrap();
            let expected = FileStamp {
                modified: read.modified.clone(),
                size: read.size.unwrap(),
            };
            let big = "a".repeat(crate::numeric::u64_to_usize(MAX_EDITABLE_BYTES) + 1);
            let grown = write_file_checked(dir.path(), "hello.txt", &big, Some(&expected)).unwrap();
            assert!(grown.size > MAX_EDITABLE_BYTES);
            write_file_checked(dir.path(), "hello.txt", "smaller again\n", Some(&grown)).unwrap();
            assert_eq!(
                std::fs::read_to_string(dir.path().join("hello.txt")).unwrap(),
                "smaller again\n"
            );
        }

        /// A NUL is valid UTF-8. A file holding one reads as binary, but if the
        /// editor itself wrote it, the stamp it got back must still save.
        #[test]
        fn content_the_editor_wrote_with_a_nul_can_be_saved_again() {
            let dir = worktree();
            let read = read_file(dir.path(), "hello.txt").unwrap();
            let expected = FileStamp {
                modified: read.modified.clone(),
                size: read.size.unwrap(),
            };
            let with_nul =
                write_file_checked(dir.path(), "hello.txt", "a\0b\n", Some(&expected)).unwrap();
            write_file_checked(dir.path(), "hello.txt", "clean\n", Some(&with_nul)).unwrap();
            assert_eq!(
                std::fs::read_to_string(dir.path().join("hello.txt")).unwrap(),
                "clean\n"
            );
        }

        fn stamp_of(read: &WorktreeFile) -> FileStamp {
            FileStamp {
                modified: read.modified.clone(),
                size: read.size.unwrap(),
            }
        }

        fn save_as(encoding: &'static encoding_rs::Encoding) -> SaveEncoding {
            SaveEncoding {
                encoding,
                bom: false,
                read_as: None,
            }
        }

        fn save_with_bom(encoding: &'static encoding_rs::Encoding) -> SaveEncoding {
            SaveEncoding {
                bom: true,
                ..save_as(encoding)
            }
        }

        fn save_read_as(
            encoding: &'static encoding_rs::Encoding,
            read: &'static encoding_rs::Encoding,
        ) -> SaveEncoding {
            SaveEncoding {
                encoding,
                bom: false,
                read_as: Some((read, false)),
            }
        }

        /// A conversion is judged by the encoding the file was READ in: UTF-8
        /// `あ燐` has an exact `Shift_JIS` form, though its UTF-8 bytes, misread
        /// as `Shift_JIS`, hold the `87 90` that does not round-trip.
        #[test]
        fn a_conversion_is_judged_by_the_encoding_the_file_was_read_in() {
            let dir = worktree();
            std::fs::write(dir.path().join("j.txt"), "\u{3042}\u{71d0}").unwrap();
            let read = read_file(dir.path(), "j.txt").unwrap();
            write_file_encoded(
                dir.path(),
                "j.txt",
                &read.content,
                Some(save_read_as(encoding_rs::SHIFT_JIS, encoding_rs::UTF_8)),
                Some(&stamp_of(&read)),
            )
            .unwrap();
            let written = std::fs::read(dir.path().join("j.txt")).unwrap();
            let (back, _, _) = encoding_rs::SHIFT_JIS.decode(&written);
            assert_eq!(back, "\u{3042}\u{71d0}");
        }

        #[test]
        fn a_save_in_the_encoding_it_was_read_in_is_still_held_to_writing_back() {
            let dir = worktree();
            std::fs::write(dir.path().join("nec.txt"), [0x87, 0x90]).unwrap();
            let read = read_file_as(dir.path(), "nec.txt", Some(encoding_rs::SHIFT_JIS)).unwrap();
            assert!(
                write_file_encoded(
                    dir.path(),
                    "nec.txt",
                    &read.content,
                    Some(save_read_as(encoding_rs::SHIFT_JIS, encoding_rs::SHIFT_JIS)),
                    Some(&stamp_of(&read)),
                )
                .is_err()
            );
            assert_eq!(
                std::fs::read(dir.path().join("nec.txt")).unwrap(),
                [0x87, 0x90]
            );
        }

        /// An ordinary save (the same encoding read and written) over bytes
        /// that are not valid in that encoding was never shown those bytes:
        /// refused, nothing written.
        #[test]
        fn an_ordinary_save_over_bytes_its_read_encoding_cannot_decode_is_refused() {
            let dir = worktree();
            std::fs::write(dir.path().join("l.txt"), b"caf\xe9").unwrap();
            let read = read_file(dir.path(), "l.txt").unwrap();
            let err = write_file_encoded(
                dir.path(),
                "l.txt",
                "x",
                Some(save_read_as(encoding_rs::UTF_8, encoding_rs::UTF_8)),
                Some(&stamp_of(&read)),
            )
            .unwrap_err();
            assert!(err.to_string().contains("nothing was written"), "{err}");
            assert_eq!(std::fs::read(dir.path().join("l.txt")).unwrap(), b"caf\xe9");
        }

        /// A read encoding the bytes on disk are not valid in is not what the
        /// file was read in; the save is refused.
        #[test]
        fn a_read_encoding_the_bytes_do_not_decode_in_is_refused() {
            let dir = worktree();
            std::fs::write(dir.path().join("l.txt"), b"caf\xe9").unwrap();
            let read = read_file(dir.path(), "l.txt").unwrap();
            let err = write_file_encoded(
                dir.path(),
                "l.txt",
                "x",
                Some(save_read_as(encoding_rs::WINDOWS_1252, encoding_rs::UTF_8)),
                Some(&stamp_of(&read)),
            )
            .unwrap_err();
            assert!(err.to_string().contains("nothing was written"), "{err}");
            assert_eq!(std::fs::read(dir.path().join("l.txt")).unwrap(), b"caf\xe9");
        }

        /// A GB18030 file whose text starts with U+FEFF opens read-only, so
        /// there is no character the person could delete: a refused
        /// conversion of it says the file itself starts with one and points
        /// outside dux, never "delete that character". A U+FEFF the person
        /// typed into a file that has none is still told to delete it.
        #[test]
        fn a_refused_conversion_says_whether_the_mark_character_came_from_the_file() {
            let dir = worktree();
            let on_disk = [0x84, 0x31, 0x95, 0x33, b'x'];
            std::fs::write(dir.path().join("gb.txt"), on_disk).unwrap();
            let read = read_file_as(dir.path(), "gb.txt", Some(encoding_rs::GB18030)).unwrap();
            assert_eq!(read.content, "\u{feff}x");
            for (encoding, bom) in [
                (encoding_rs::UTF_8, false),
                (encoding_rs::UTF_8, true),
                (encoding_rs::UTF_16LE, true),
            ] {
                let err = write_file_encoded(
                    dir.path(),
                    "gb.txt",
                    &read.content,
                    Some(SaveEncoding {
                        encoding,
                        bom,
                        read_as: Some((encoding_rs::GB18030, false)),
                    }),
                    Some(&stamp_of(&read)),
                )
                .unwrap_err();
                let refused = err
                    .downcast_ref::<crate::text_encoding::LeadingMarkInText>()
                    .expect("typed refusal");
                assert!(refused.from_file, "{encoding:?}");
                let message = err.to_string();
                assert!(!message.contains("Delete that character"), "{message}");
                assert!(message.contains("edit it outside dux"), "{message}");
                assert!(message.contains("nothing was written"), "{message}");
            }
            assert_eq!(std::fs::read(dir.path().join("gb.txt")).unwrap(), on_disk);

            std::fs::write(dir.path().join("m.txt"), "m\n").unwrap();
            let read = read_file(dir.path(), "m.txt").unwrap();
            let err = write_file_encoded(
                dir.path(),
                "m.txt",
                "\u{feff}m\n",
                Some(save_read_as(encoding_rs::UTF_8, encoding_rs::UTF_8)),
                Some(&stamp_of(&read)),
            )
            .unwrap_err();
            let refused = err
                .downcast_ref::<crate::text_encoding::LeadingMarkInText>()
                .expect("typed refusal");
            assert!(!refused.from_file);
            assert!(err.to_string().contains("Delete that character"), "{err}");
        }

        /// A path the editor opens can be swapped for a FIFO (or another special
        /// file) at any moment, and opening a FIFO with no writer blocks until
        /// one appears: forever, holding the file's operation in the browser.
        /// Every editor-facing open refuses anything but a regular file
        /// without waiting for it.
        #[test]
        fn a_fifo_is_refused_at_once_by_every_editor_read_and_write() {
            let dir = worktree();
            std::fs::write(dir.path().join("p.txt"), "x\n").unwrap();
            let read = read_file(dir.path(), "p.txt").unwrap();
            std::fs::remove_file(dir.path().join("p.txt")).unwrap();
            // mkfifo(1) rather than rustix's mknodat, which macOS lacks.
            let made = std::process::Command::new("mkfifo")
                .arg(dir.path().join("p.txt"))
                .status()
                .unwrap();
            assert!(made.success(), "mkfifo failed");
            let root = dir.path().to_path_buf();
            let stamp = stamp_of(&read);
            let (tx, rx) = std::sync::mpsc::channel();
            std::thread::spawn(move || {
                let read = read_file(&root, "p.txt")
                    .map(|_| ())
                    .map_err(|e| format!("{e:#}"));
                let as_gb = read_file_as(&root, "p.txt", Some(encoding_rs::GB18030))
                    .map(|_| ())
                    .map_err(|e| format!("{e:#}"));
                let diff = crate::diff::file_diff_contents(&root, "p.txt")
                    .map(|_| ())
                    .map_err(|e| format!("{e:#}"));
                let save = write_file_encoded(
                    &root,
                    "p.txt",
                    "\u{feff}y",
                    Some(save_read_as(encoding_rs::UTF_8, encoding_rs::GB18030)),
                    Some(&stamp),
                )
                .map(|_| ())
                .map_err(|e| format!("{e:#}"));
                let raw = read_nofollow(&root.join("p.txt"))
                    .map(|_| ())
                    .map_err(|e| format!("{e:#}"));
                tx.send((read, as_gb, diff, save, raw)).unwrap();
            });
            let (read, as_gb, diff, save, raw) = rx
                .recv_timeout(std::time::Duration::from_secs(10))
                .expect("an editor open blocked on a FIFO");
            for (what, result) in [
                ("read", read),
                ("read as", as_gb),
                ("diff", diff),
                ("raw", raw),
            ] {
                let err = result.expect_err(what);
                assert!(err.contains("not a regular file"), "{what}: {err}");
            }
            // The save is refused too (by its encoding, then its kind); it
            // only has to come back.
            assert!(save.is_err());
        }

        /// The editor's whole loop for a windows-1252 file: read, change one
        /// character, save in the encoding the read reported. Every other byte
        /// comes back exactly as it was, CRLF included.
        #[test]
        fn a_windows_1252_file_saves_back_in_windows_1252_byte_for_byte() {
            let dir = worktree();
            let latin1 = b"caf\xe9\r\nna\xefve \x80\r\n";
            std::fs::write(dir.path().join("latin1.txt"), latin1).unwrap();
            let read = read_file(dir.path(), "latin1.txt").unwrap();
            let edited = read.content.replace("caf\u{e9}", "th\u{e9}");
            let encoding =
                crate::text_encoding::encoding_for_label(read.encoding.as_deref().unwrap())
                    .unwrap();
            write_file_encoded(
                dir.path(),
                "latin1.txt",
                &edited,
                Some(SaveEncoding {
                    bom: read.bom,
                    ..save_as(encoding)
                }),
                Some(&stamp_of(&read)),
            )
            .unwrap();
            assert_eq!(
                std::fs::read(dir.path().join("latin1.txt")).unwrap(),
                b"th\xe9\r\nna\xefve \x80\r\n"
            );
        }

        #[test]
        fn a_utf16_file_saves_back_with_its_mark() {
            let dir = worktree();
            let wide = [0xFE, 0xFF, 0, b'a', 0, b'\n'];
            std::fs::write(dir.path().join("wide.txt"), wide).unwrap();
            let read = read_file(dir.path(), "wide.txt").unwrap();
            write_file_encoded(
                dir.path(),
                "wide.txt",
                "ab\n",
                Some(SaveEncoding {
                    bom: read.bom,
                    ..save_as(encoding_rs::UTF_16BE)
                }),
                Some(&stamp_of(&read)),
            )
            .unwrap();
            assert_eq!(
                std::fs::read(dir.path().join("wide.txt")).unwrap(),
                [0xFE, 0xFF, 0, b'a', 0, b'b', 0, b'\n']
            );
        }

        /// Converting is a save with a different encoding stated, and it is
        /// allowed over bytes that are not UTF-8 because the client says it
        /// read them as something.
        #[test]
        fn a_windows_1252_file_can_be_converted_to_utf8_on_purpose() {
            let dir = worktree();
            std::fs::write(dir.path().join("latin1.txt"), b"caf\xe9\n").unwrap();
            let read = read_file(dir.path(), "latin1.txt").unwrap();
            write_file_encoded(
                dir.path(),
                "latin1.txt",
                &read.content,
                Some(save_as(encoding_rs::UTF_8)),
                Some(&stamp_of(&read)),
            )
            .unwrap();
            assert_eq!(
                std::fs::read_to_string(dir.path().join("latin1.txt")).unwrap(),
                "caf\u{e9}\n"
            );
        }

        /// The read says unwritable; the server must not take the client's word
        /// for it. A guarded save in `Shift_JIS` over `87 90 0A` would write
        /// `81 E0 0A`, so it is refused and the bytes survive.
        #[test]
        fn a_save_in_an_encoding_that_cannot_write_the_file_back_is_refused() {
            let dir = worktree();
            let nec = [0x87, 0x90, b'\n'];
            std::fs::write(dir.path().join("nec.txt"), nec).unwrap();
            let read = read_file_as(dir.path(), "nec.txt", Some(encoding_rs::SHIFT_JIS)).unwrap();
            assert_eq!(read.unwritable, Some("round_trip"));
            let err = write_file_encoded(
                dir.path(),
                "nec.txt",
                &read.content,
                Some(save_as(encoding_rs::SHIFT_JIS)),
                Some(&stamp_of(&read)),
            )
            .unwrap_err();
            assert!(err.to_string().contains("nothing was written"), "{err}");
            assert_eq!(std::fs::read(dir.path().join("nec.txt")).unwrap(), nec);

            // Converting it is still allowed: its bytes are not UTF-8, so a
            // UTF-8 save is a conversion, not a rewrite in place.
            write_file_encoded(
                dir.path(),
                "nec.txt",
                &read.content,
                Some(save_as(encoding_rs::UTF_8)),
                Some(&stamp_of(&read)),
            )
            .unwrap();
            assert_eq!(
                std::fs::read_to_string(dir.path().join("nec.txt")).unwrap(),
                "\u{2252}\n"
            );
        }

        #[test]
        fn a_save_over_a_doubled_mark_in_its_own_encoding_is_refused() {
            let dir = worktree();
            let two = b"\xEF\xBB\xBF\xEF\xBB\xBFx";
            std::fs::write(dir.path().join("two.txt"), two).unwrap();
            let read = read_file(dir.path(), "two.txt").unwrap();
            assert!(
                write_file_encoded(
                    dir.path(),
                    "two.txt",
                    "x",
                    Some(save_with_bom(encoding_rs::UTF_8)),
                    Some(&stamp_of(&read)),
                )
                .is_err()
            );
            assert_eq!(std::fs::read(dir.path().join("two.txt")).unwrap(), two);
        }

        /// Every ordinary save, and a conversion to windows-1252 (which reads
        /// and writes back every byte), goes through.
        #[test]
        fn the_save_limit_is_on_the_bytes_written_not_the_text_sent() {
            let dir = worktree();
            // 4 MiB of € in windows-1252 is 4 MiB on disk, though its text is
            // 12 MiB of UTF-8: it saves.
            let euros = "\u{20ac}".repeat(4 * 1024 * 1024);
            write_file_encoded(
                dir.path(),
                "euro.txt",
                &euros,
                Some(save_as(encoding_rs::WINDOWS_1252)),
                None,
            )
            .unwrap();
            assert_eq!(
                std::fs::metadata(dir.path().join("euro.txt"))
                    .unwrap()
                    .len(),
                4 * 1024 * 1024
            );
            // Past the limit on disk it is refused, typed, and writes nothing.
            let over = "a".repeat(crate::numeric::u64_to_usize(MAX_SAVED_BYTES) + 1);
            let err = write_file_encoded(
                dir.path(),
                "big.txt",
                &over,
                Some(save_as(encoding_rs::UTF_8)),
                None,
            )
            .unwrap_err();
            assert!(err.downcast_ref::<SaveTooLarge>().is_some(), "{err}");
            assert!(!dir.path().join("big.txt").exists());
        }

        #[test]
        fn ordinary_saves_and_conversions_are_not_mistaken_for_rewrites() {
            let dir = worktree();
            std::fs::write(dir.path().join("l.txt"), b"caf\xe9\n").unwrap();
            let read = read_file(dir.path(), "l.txt").unwrap();
            let stamp = write_file_encoded(
                dir.path(),
                "l.txt",
                "caf\u{e9}!\n",
                Some(save_as(encoding_rs::WINDOWS_1252)),
                Some(&stamp_of(&read)),
            )
            .unwrap();
            write_file_encoded(
                dir.path(),
                "l.txt",
                "caf\u{e9}!\n",
                Some(save_as(encoding_rs::WINDOWS_1252)),
                Some(&stamp),
            )
            .unwrap();
            let read = read_file(dir.path(), "hello.txt").unwrap();
            write_file_encoded(
                dir.path(),
                "hello.txt",
                "x\n",
                Some(save_as(encoding_rs::WINDOWS_1252)),
                Some(&stamp_of(&read)),
            )
            .unwrap();
        }

        /// A character the encoding cannot hold stops the save before the file
        /// is touched, as a typed refusal the route can describe.
        #[test]
        fn an_unmappable_character_is_refused_and_nothing_is_written() {
            let dir = worktree();
            let latin1 = b"caf\xe9\n";
            std::fs::write(dir.path().join("latin1.txt"), latin1).unwrap();
            let read = read_file(dir.path(), "latin1.txt").unwrap();
            let err = write_file_encoded(
                dir.path(),
                "latin1.txt",
                "caf\u{e9} \u{2603}\n",
                Some(save_as(encoding_rs::WINDOWS_1252)),
                Some(&stamp_of(&read)),
            )
            .unwrap_err();
            let unmappable = err
                .downcast_ref::<crate::text_encoding::Unmappable>()
                .expect("typed refusal");
            assert_eq!(unmappable.character, '\u{2603}');
            assert_eq!((unmappable.line, unmappable.column), (1, 6));
            assert_eq!(
                std::fs::read(dir.path().join("latin1.txt")).unwrap(),
                latin1
            );
            // Not even a create: an unguarded save to a new path is refused too.
            assert!(
                write_file_encoded(
                    dir.path(),
                    "new.txt",
                    "\u{2603}",
                    Some(save_as(encoding_rs::WINDOWS_1252)),
                    None,
                )
                .is_err()
            );
            assert!(!dir.path().join("new.txt").exists());
        }

        /// A buffer that was ever opened over a non-UTF-8 file by a page that
        /// does not know about encodings (a draft kept from before the read
        /// refused such files, or any client that ignores the binary flag)
        /// holds a valid stamp for bytes it never saw. Its save states no
        /// encoding, and the guarded save refuses it, so the bytes survive.
        #[test]
        fn a_guarded_save_over_a_non_utf8_file_is_refused_and_the_bytes_survive() {
            let dir = worktree();
            let latin1 = b"caf\xe9 au lait\n";
            std::fs::write(dir.path().join("latin1.txt"), latin1).unwrap();
            let read = read_file(dir.path(), "latin1.txt").unwrap();
            let expected = FileStamp {
                modified: read.modified.clone(),
                size: read.size.unwrap(),
            };
            let err = write_file_checked(
                dir.path(),
                "latin1.txt",
                "typed into an empty buffer",
                Some(&expected),
            )
            .unwrap_err();
            assert!(
                err.downcast_ref::<WriteConflict>().is_none(),
                "this is a refusal, not a freshness conflict a reload could resolve"
            );
            assert!(err.to_string().contains("UTF-8"), "{err}");
            assert_eq!(
                std::fs::read(dir.path().join("latin1.txt")).unwrap(),
                latin1
            );
        }

        /// The whole reason the token is mtime PLUS size: two writes inside one
        /// coarse-clock tick share an mtime, and that is exactly the racing
        /// writer the guard exists for.
        #[test]
        fn a_same_mtime_change_of_size_is_still_refused() {
            let dir = worktree();
            let before = read_file(dir.path(), "hello.txt").unwrap();
            let expected = FileStamp {
                modified: before.modified.clone(),
                size: before.size.unwrap(),
            };
            let stamped = std::fs::metadata(dir.path().join("hello.txt"))
                .unwrap()
                .modified()
                .unwrap();
            std::fs::write(
                dir.path().join("hello.txt"),
                "a longer line from the agent\n",
            )
            .unwrap();
            set_mtime(&dir.path().join("hello.txt"), stamped);

            let err = write_file_checked(dir.path(), "hello.txt", "clobber\n", Some(&expected))
                .unwrap_err();
            assert!(
                err.downcast_ref::<WriteConflict>().is_some(),
                "an mtime-only token would have accepted this write: {err}"
            );
            assert_eq!(
                std::fs::read_to_string(dir.path().join("hello.txt")).unwrap(),
                "a longer line from the agent\n"
            );
        }

        /// Deleted underneath is its own rung: with a token, a missing file is
        /// a conflict, never a silent resurrection of a file someone removed.
        #[test]
        fn a_file_deleted_underneath_is_a_conflict_and_is_not_resurrected() {
            let dir = worktree();
            let before = read_file(dir.path(), "hello.txt").unwrap();
            let expected = FileStamp {
                modified: before.modified.clone(),
                size: before.size.unwrap(),
            };
            std::fs::remove_file(dir.path().join("hello.txt")).unwrap();

            let err = write_file_checked(
                dir.path(),
                "hello.txt",
                "back from the dead\n",
                Some(&expected),
            )
            .unwrap_err();
            let conflict = err.downcast_ref::<WriteConflict>().unwrap();
            assert!(conflict.deleted);
            assert!(conflict.current.is_none());
            assert!(
                !dir.path().join("hello.txt").exists(),
                "a conflicted save must not recreate the deleted file"
            );
        }

        /// Absent token = today's behavior, exactly: overwrite whatever is
        /// there, and create what is not.
        #[test]
        fn no_stamp_keeps_the_old_unconditional_behavior() {
            let dir = worktree();
            std::fs::write(dir.path().join("hello.txt"), "changed by someone else\n").unwrap();
            write_file_checked(dir.path(), "hello.txt", "overwritten\n", None).unwrap();
            assert_eq!(
                std::fs::read_to_string(dir.path().join("hello.txt")).unwrap(),
                "overwritten\n"
            );
            let fresh = write_file_checked(dir.path(), "brand-new.txt", "hello\n", None).unwrap();
            assert_eq!(
                std::fs::read_to_string(dir.path().join("brand-new.txt")).unwrap(),
                "hello\n"
            );
            assert_eq!(fresh.size, crate::numeric::usize_to_u64("hello\n".len()));
        }

        /// A guarded write shortens the file: the guard must ftruncate, not
        /// leave the tail of the previous, longer content behind.
        #[test]
        fn a_guarded_write_truncates_a_longer_previous_content() {
            let dir = worktree();
            std::fs::write(dir.path().join("hello.txt"), "a very long line indeed\n").unwrap();
            let before = read_file(dir.path(), "hello.txt").unwrap();
            let expected = FileStamp {
                modified: before.modified.clone(),
                size: before.size.unwrap(),
            };
            write_file_checked(dir.path(), "hello.txt", "no\n", Some(&expected)).unwrap();
            assert_eq!(
                std::fs::read_to_string(dir.path().join("hello.txt")).unwrap(),
                "no\n"
            );
        }

        /// The guard must not become a way around the symlink refusal.
        #[test]
        fn a_guarded_write_still_refuses_a_symlink_leaf() {
            let dir = worktree();
            let outside = tempfile::tempdir().unwrap();
            let secret = outside.path().join("secret.txt");
            std::fs::write(&secret, "top secret\n").unwrap();
            std::os::unix::fs::symlink(&secret, dir.path().join("link.txt")).unwrap();
            let stamp = FileStamp {
                modified: None,
                size: 0,
            };
            assert!(write_file_checked(dir.path(), "link.txt", "pwned", Some(&stamp)).is_err());
            assert_eq!(std::fs::read_to_string(&secret).unwrap(), "top secret\n");
        }

        /// The asymmetry that made every symlinked open file read as stale
        /// forever: the read stamps the TARGET it actually read from (an
        /// fstat of the opened descriptor), while the info route stats the
        /// LINK, deliberately and permanently, because the info panel
        /// describes the link itself. Comparing one against the other is
        /// comparing two different files, so the info route carries BOTH.
        #[test]
        fn a_symlinks_info_carries_its_targets_stamp_beside_the_links_own() {
            let dir = worktree();
            std::os::unix::fs::symlink(dir.path().join("hello.txt"), dir.path().join("link.txt"))
                .unwrap();

            let read = read_file(dir.path(), "link.txt").unwrap();
            let info = entry_info(dir.path(), "link.txt").unwrap();

            assert_eq!(info.kind, EntryKind::Symlink);
            // The link's own stat is untouched: the panel still describes the
            // link, and its size is the length of the stored target path.
            assert_ne!(info.size, read.size);
            // ...and the target's stat is what the editor's freshness check
            // has to compare its read against.
            assert_eq!(info.target_size, read.size);
            assert_eq!(info.target_modified, read.modified);
        }

        /// Only a symlink whose target stats gets the extra fields, so the
        /// client can tell "no target" from "target unchanged" by presence.
        #[test]
        fn a_plain_file_and_a_dangling_link_carry_no_target_stamp() {
            let dir = worktree();
            std::os::unix::fs::symlink("nowhere.txt", dir.path().join("dangling.txt")).unwrap();

            let plain = entry_info(dir.path(), "hello.txt").unwrap();
            assert_eq!(plain.target_modified, None);
            assert_eq!(plain.target_size, None);

            let dangling = entry_info(dir.path(), "dangling.txt").unwrap();
            assert_eq!(dangling.kind, EntryKind::Symlink);
            assert_eq!(dangling.target_modified, None);
            assert_eq!(dangling.target_size, None);
        }

        /// Reads that hand back no text still hand back a stamp. Without one
        /// the editor has no baseline at all for a binary or read-only tab,
        /// so it never checks and never notices the file moving.
        #[test]
        fn a_binary_and_a_read_only_read_still_carry_their_stamps() {
            let dir = worktree();
            std::fs::write(dir.path().join("blob.bin"), [0u8, 159, 146, 150]).unwrap();
            let binary = read_file(dir.path(), "blob.bin").unwrap();
            assert!(binary.binary && binary.content.is_empty());
            assert_eq!(binary.size, Some(4));
            assert!(binary.modified.is_some());

            std::os::unix::fs::symlink(dir.path().join("hello.txt"), dir.path().join("link.txt"))
                .unwrap();
            let read_only = read_file(dir.path(), "link.txt").unwrap();
            assert!(read_only.read_only);
            assert_eq!(
                read_only.size,
                Some(crate::numeric::usize_to_u64("hi\nthere\n".len()))
            );
            assert!(read_only.modified.is_some());
        }

        /// A token in hand means "update the file I read". When that file AND
        /// the directory it lived in are both gone, the honest answer is still
        /// the deleted conflict: the create-validation refusal that used to
        /// come out first answered a question nobody asked, and reached the
        /// browser as a 400 the conflict dialog cannot route.
        #[test]
        fn a_token_survives_the_parent_directory_going_too() {
            let dir = worktree();
            std::fs::create_dir(dir.path().join("sub")).unwrap();
            std::fs::write(dir.path().join("sub/note.txt"), "notes\n").unwrap();
            let before = read_file(dir.path(), "sub/note.txt").unwrap();
            let expected = FileStamp {
                modified: before.modified.clone(),
                size: before.size.unwrap(),
            };
            std::fs::remove_dir_all(dir.path().join("sub")).unwrap();

            let err = write_file_checked(dir.path(), "sub/note.txt", "back\n", Some(&expected))
                .unwrap_err();
            let conflict = err
                .downcast_ref::<WriteConflict>()
                .expect("a token plus a missing file is a conflict, not a create");
            assert!(conflict.deleted);
            assert!(!dir.path().join("sub").exists());
        }

        #[test]
        fn read_file_through_unresolvable_escaping_link_answers_escapes_worktree() {
            let dir = worktree();
            let outside = tempfile::tempdir().unwrap();
            std::os::unix::fs::symlink(
                outside.path().join("loop-b"),
                outside.path().join("loop-a"),
            )
            .unwrap();
            std::os::unix::fs::symlink(
                outside.path().join("loop-a"),
                outside.path().join("loop-b"),
            )
            .unwrap();
            std::os::unix::fs::symlink(outside.path().join("loop-a"), dir.path().join("out-loop"))
                .unwrap();
            std::os::unix::fs::symlink(
                outside.path().join("missing.txt"),
                dir.path().join("out-dangling"),
            )
            .unwrap();

            for rel in ["out-loop", "out-dangling"] {
                let err = read_file(dir.path(), rel).expect_err(rel);
                assert!(
                    matches!(
                        err.downcast_ref::<WorktreePathError>(),
                        Some(WorktreePathError::EscapesWorktree { .. })
                    ),
                    "{rel}: expected EscapesWorktree, got {err:?}"
                );
            }
        }

        #[test]
        fn entry_info_and_mutations_refuse_paths_leaving_and_returning_to_worktree() {
            let parent = tempfile::tempdir().unwrap();
            let wt = parent.path().join("wt");
            let outside = parent.path().join("outside");
            std::fs::create_dir_all(wt.join("sub")).unwrap();
            std::fs::create_dir_all(&outside).unwrap();
            std::fs::write(wt.join("inside.txt"), "hi\n").unwrap();
            std::fs::write(wt.join("sub/file.txt"), "hi\n").unwrap();
            std::os::unix::fs::symlink(&outside, wt.join("out")).unwrap();
            std::os::unix::fs::symlink(wt.join("inside.txt"), outside.join("back")).unwrap();
            std::os::unix::fs::symlink(wt.join("sub"), outside.join("back_dir")).unwrap();

            let is_escape = |err: &anyhow::Error| {
                err.chain().any(|c| {
                    matches!(
                        c.downcast_ref::<WorktreePathError>(),
                        Some(WorktreePathError::EscapesWorktree { .. })
                    )
                })
            };

            let err = entry_info(&wt, "out/back").expect_err("entry_info out/back");
            assert!(is_escape(&err), "entry_info out/back: {err:?}");

            let err =
                entry_info(&wt, "out/back_dir/file.txt").expect_err("entry_info out/back_dir");
            assert!(is_escape(&err), "entry_info out/back_dir: {err:?}");

            let err = write_file(&wt, "out/back_dir/file.txt", "nope\n").expect_err("write");
            assert!(is_escape(&err), "write: {err:?}");

            let err = create_file(&wt, "out/back_dir/new.txt").expect_err("create");
            assert!(is_escape(&err), "create: {err:?}");

            let err = rename_entry(&wt, "out/back", "moved.txt").expect_err("rename");
            assert!(is_escape(&err), "rename: {err:?}");

            let err = delete_entry(&wt, "out/back").expect_err("delete");
            assert!(is_escape(&err), "delete: {err:?}");

            assert!(outside.join("back").symlink_metadata().is_ok());
            assert!(!wt.join("sub/new.txt").exists());
        }
    }
}
