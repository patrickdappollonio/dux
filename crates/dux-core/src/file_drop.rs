//! Saving a file dropped onto an agent pane or a terminal pane in the web UI.
//!
//! An agent CLI takes a path, not bytes, so dux saves the file and the browser
//! pastes its path; the pasting half lives in the browser over its own PTY
//! socket, never through the upload route.
//!
//! A saved name is validated, never rewritten, except in an agent's upload
//! folder, which is slugified. Creation is atomic and never overwrites, a
//! symlink at any candidate refuses the request, an abandoned write removes what
//! it wrote, and a path that cannot be sent to a terminal is refused before
//! anything is written.

use std::io::Read;
use std::io::Write;
use std::os::fd::{AsRawFd, OwnedFd};
// AsFd is consumed only by the Linux body of verified_path_of (the
// /proc/self/fd readlink); importing it unconditionally leaves a dead import
// in the macOS compile, which builds the other body.
#[cfg(target_os = "linux")]
use std::os::fd::AsFd;
use std::path::{Path, PathBuf};

use rustix::fs::{AtFlags, Mode, OFlags};

/// How many suffixed candidates are tried after the dropped name itself before
/// the request is refused.
pub(crate) const MAX_COLLISION_ATTEMPTS: u32 = 64;

/// Byte limit assumed for a single path component when the filesystem will not
/// answer `pathconf(_PC_NAME_MAX)`.
pub(crate) const FALLBACK_NAME_MAX_BYTES: usize = 255;

/// Why a dropped filename is unusable.
///
/// Every variant is a refusal: the name is kept as dropped or the drop is
/// refused with a reason.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DropNameError {
    /// No name at all.
    Empty,
    /// `.` or `..`, which name a directory rather than a file.
    DotSegment,
    /// Contains a path separator, so it is a path and not a name. This is also
    /// what refuses a traversing name like `../../etc/passwd`.
    Separator,
    /// Contains a NUL, which no filesystem can store.
    NullByte,
    /// Contains an ASCII or Unicode control character: it cannot be typed back
    /// and it scrambles any terminal that prints the path.
    Control,
    /// Longer than this filesystem allows, in bytes as the kernel counts.
    TooLong {
        /// The filesystem's limit, in bytes.
        limit: usize,
    },
}

impl std::fmt::Display for DropNameError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Empty => write!(f, "the file has no name"),
            Self::DotSegment => write!(f, "\".\" and \"..\" are not file names"),
            Self::Separator => write!(f, "a file name cannot contain a path separator"),
            Self::NullByte => write!(f, "the file name contains a null byte"),
            Self::Control => write!(f, "the file name contains a control character"),
            Self::TooLong { limit } => write!(
                f,
                "the file name is longer than this filesystem allows ({limit} bytes)"
            ),
        }
    }
}

/// Why a folder's own path cannot be handed to a terminal: the path is what gets
/// sent, and one the terminal would rewrite or obey is refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UnreportablePath {
    /// Not absolute: a relative path can be read as an option by whatever is
    /// listening, and it names a different file from a different directory.
    NotAbsolute,
    /// Not valid UTF-8. Converting it lossily produces replacement characters,
    /// and the result names nothing at all.
    NotUtf8,
    /// Holds a control character: a line feed submits rather than typing, and an
    /// escape byte is obeyed by the line editor.
    Control,
    /// The path no longer names the directory that was pinned. The folder was
    /// removed, or it is only reachable under this name from somewhere else.
    Unverifiable,
}

impl std::fmt::Display for UnreportablePath {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NotAbsolute => write!(f, "its path is not absolute"),
            Self::NotUtf8 => write!(f, "its path is not valid UTF-8"),
            Self::Control => write!(f, "its path contains a control character"),
            Self::Unverifiable => {
                write!(f, "its path no longer names that folder")
            }
        }
    }
}

/// Why a directory named by the editor's file tree cannot receive a drop: the
/// same traversal and `.git` boundary the editor's own create, rename and delete
/// enforce.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TreeDirError {
    /// Absolute, or carrying a `..` or `.` segment, which names somewhere other
    /// than the row the user dropped on.
    Traversal,
    /// Holds a `.git` component, matched case-insensitively because a
    /// case-insensitive filesystem resolves `.GIT` to the same directory.
    GitDirectory,
}

impl std::fmt::Display for TreeDirError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Traversal => write!(
                f,
                "that folder is not inside the worktree, so nothing was saved"
            ),
            Self::GitDirectory => write!(
                f,
                "dux will not save a file inside the git directory, so nothing \
                 was saved"
            ),
        }
    }
}

/// Whether `relative` names a directory the editor's tree may drop into. Checked
/// on the raw string because `Path::components` drops a non-leading `.`; the
/// empty string is the worktree root.
pub(crate) fn validate_tree_drop_dir(relative: &str) -> Result<(), TreeDirError> {
    if relative.is_empty() {
        return Ok(());
    }
    if relative.starts_with('/') {
        return Err(TreeDirError::Traversal);
    }
    for segment in relative.split('/') {
        if segment == ".." || segment == "." {
            return Err(TreeDirError::Traversal);
        }
        if segment.eq_ignore_ascii_case(".git") {
            return Err(TreeDirError::GitDirectory);
        }
    }
    Ok(())
}

/// Why a destination folder cannot be used.
///
/// Every variant is a refusal; none is downgraded into writing elsewhere.
#[derive(Debug)]
pub enum DropDirError {
    /// The folder could not be opened, or a live process could not be asked
    /// where it is.
    Io {
        /// The folder, when the failure was about one dux could name.
        folder: Option<PathBuf>,
        /// What the system answered.
        err: std::io::Error,
    },
    /// The folder the drop needs was not there and could not be created.
    Create {
        /// The folder dux could not create.
        folder: PathBuf,
        /// What the system answered.
        err: std::io::Error,
    },
    /// The folder was pinned, but its path cannot be sent to a terminal without
    /// changing what it names. See [`UnreportablePath`].
    Unreportable(UnreportablePath),
    /// A component of the agent's upload directory is a symlink or a file
    /// rather than a directory; refused instead of followed.
    UploadPathBlocked {
        /// The path component that is in the way.
        component: String,
    },
    /// The directory the editor's file tree named is not a place a file may be
    /// put. See [`TreeDirError`].
    TreeDirRefused(TreeDirError),
    /// A component of the editor tree directory is a symlink or a file rather
    /// than a directory; refused for the same reason as [`Self::UploadPathBlocked`].
    TreePathBlocked {
        /// The path component that is a symlink.
        component: String,
    },
    /// A component of the editor tree directory is not there, usually because
    /// the tree's client-side cache is stale.
    TreeDirMissing {
        /// The path component that is missing.
        component: String,
    },
    /// The editor tree directory was removed while its handle was held.
    TreeDirVanished,
    /// The process runs in a different mount namespace, so the file's name
    /// would mean something else in the terminal's own view.
    ForeignMountNamespace,
    /// The foreground process group's leader exited and dux could not establish
    /// where the surviving members are.
    ForegroundGroupUnreadable,
}

impl std::fmt::Display for DropDirError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Io {
                folder: Some(folder),
                err,
            } => write!(
                f,
                // quote-ok: no surface prints this Display; file_drop_routes.rs words each failure.
                "could not open the destination folder \"{}\": {err}",
                folder.display()
            ),
            Self::Io { folder: None, err } => {
                write!(f, "could not open the destination folder: {err}")
            }
            Self::Create { folder, err } => write!(
                f,
                // quote-ok: no surface prints this Display; file_drop_routes.rs words each failure.
                "could not create the destination folder \"{}\": {err}",
                folder.display()
            ),
            Self::Unreportable(why) => write!(
                f,
                "the file was not saved, because {why}, so the path could not be \
                 sent to the terminal"
            ),
            Self::UploadPathBlocked { component } => write!(
                f,
                // quote-ok: no surface prints this Display; file_drop_routes.rs words each failure.
                "the upload folder could not be created because \"{component}\" is a \
                 symlink, or a file rather than a folder. Remove it, or point \
                 [ui] upload_directory somewhere else."
            ),
            Self::TreeDirRefused(why) => write!(f, "{why}"),
            Self::TreePathBlocked { component } => write!(
                f,
                // quote-ok: no surface prints this Display; file_drop_routes.rs words each failure.
                "the file was not saved because \"{component}\" is a symlink, or a \
                 file rather than a folder"
            ),
            Self::TreeDirMissing { component } => write!(
                f,
                // quote-ok: no surface prints this Display; file_drop_routes.rs words each failure.
                "the folder \"{component}\" is not there any more, so nothing was \
                 saved. Refresh the file explorer and drop it again."
            ),
            Self::TreeDirVanished => write!(
                f,
                "that folder was removed while the file was being saved, so nothing \
                 was saved"
            ),
            Self::ForeignMountNamespace => write!(
                f,
                "that terminal runs in a different mount namespace, so dux cannot \
                 name the folder in a way the terminal would understand"
            ),
            Self::ForegroundGroupUnreadable => write!(
                f,
                "the program running in that terminal has exited and dux could not \
                 tell where its replacement is; run the drop again"
            ),
        }
    }
}

impl std::error::Error for DropDirError {}

impl DropDirError {
    /// An [`Self::Io`] failure about `folder`.
    fn io(folder: &Path, err: impl Into<std::io::Error>) -> Self {
        Self::Io {
            folder: Some(folder.to_path_buf()),
            err: err.into(),
        }
    }

    /// An [`Self::Io`] failure about no folder dux could name.
    fn io_unnamed(err: impl Into<std::io::Error>) -> Self {
        Self::Io {
            folder: None,
            err: err.into(),
        }
    }

    /// The system's answer, when this is an [`Self::Io`] failure.
    fn io_error(&self) -> Option<&std::io::Error> {
        match self {
            Self::Io { err, .. } => Some(err),
            _ => None,
        }
    }
}

/// The path of a destination folder, checked for everything that would stop it
/// naming that folder once it reaches a terminal. Pure, so unconstructible cases
/// are still pinned by a test.
pub(crate) fn check_reportable_dir_path(path: &Path) -> Result<&str, UnreportablePath> {
    if !path.is_absolute() {
        return Err(UnreportablePath::NotAbsolute);
    }
    let text = path.to_str().ok_or(UnreportablePath::NotUtf8)?;
    if text.chars().any(char::is_control) {
        return Err(UnreportablePath::Control);
    }
    Ok(text)
}

/// Why saving a dropped file failed, in the words the user is shown.
#[derive(Debug)]
pub enum DropSaveError {
    /// The dropped name is unusable. See [`DropNameError`].
    Name(DropNameError),
    /// Something already at this name is a symlink; the request fails rather
    /// than being renamed around, for any candidate name.
    Symlink {
        /// The name the symlink is at.
        name: String,
    },
    /// Every candidate name was taken, or the name is too long for a suffixed
    /// candidate to fit; fails deterministically rather than looping.
    NoUsableName,
    /// The destination directory could not be opened or written.
    Io(std::io::Error),
}

impl std::fmt::Display for DropSaveError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Name(e) => write!(f, "{e}"),
            Self::Symlink { name } => write!(
                f,
                // quote-ok: no surface prints this Display; file_drop_routes.rs words each failure.
                "a symlink named \"{name}\" is already there, and dux will not write through it"
            ),
            Self::NoUsableName => {
                write!(f, "could not find a free name for this file in that folder")
            }
            Self::Io(e) => write!(f, "could not write the file: {e}"),
        }
    }
}

impl std::error::Error for DropSaveError {}

impl From<std::io::Error> for DropSaveError {
    fn from(e: std::io::Error) -> Self {
        Self::Io(e)
    }
}

/// A file that was saved, and under what name.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SavedDrop {
    /// The absolute path the file now lives at. This is what gets pasted.
    pub path: PathBuf,
    /// The name it was actually saved under.
    pub saved_name: String,
    /// True when the saved name differs from the dropped one, because the
    /// destination slugified it or a collision forced a suffix.
    pub renamed: bool,
}

/// Whether `name` is usable as a single filename on a filesystem whose
/// per-component limit is `name_max` bytes.
///
/// Validation, never repair; see [`DropNameError`] for each refusal.
pub(crate) fn validate_drop_name(name: &str, name_max: usize) -> Result<(), DropNameError> {
    if name.is_empty() {
        return Err(DropNameError::Empty);
    }
    if name == "." || name == ".." {
        return Err(DropNameError::DotSegment);
    }
    if name.contains('\0') {
        return Err(DropNameError::NullByte);
    }
    if name.contains('/') {
        return Err(DropNameError::Separator);
    }
    if name.chars().any(char::is_control) {
        return Err(DropNameError::Control);
    }
    if name.len() > name_max {
        return Err(DropNameError::TooLong { limit: name_max });
    }
    Ok(())
}

/// Split a filename into its stem and its extension, including the dot. A
/// leading dot is part of the stem; anything else splits at the last dot.
fn split_extension(name: &str) -> (&str, &str) {
    match name.rfind('.') {
        Some(0) | None => (name, ""),
        Some(idx) => (&name[..idx], &name[idx..]),
    }
}

/// The longest prefix of `s` that fits in `max_bytes` and ends on a character
/// boundary; a byte cut would panic or garble a name.
fn truncate_at_char_boundary(s: &str, max_bytes: usize) -> &str {
    &s[..s.floor_char_boundary(max_bytes)]
}

/// The `counter`th collision candidate for `name`, or `None` when no candidate
/// can fit within `name_max` bytes.
///
/// The suffix carries a timestamp and a counter; room for it is reserved before
/// the stem is truncated at a character boundary.
pub(crate) fn collision_candidate(
    name: &str,
    stamp: &str,
    counter: u32,
    name_max: usize,
) -> Option<String> {
    let suffix = format!("-{stamp}-{counter}");
    // One byte of stem is the minimum that makes a candidate worth having.
    if suffix.len() + 1 > name_max {
        return None;
    }
    let (stem_full, ext_full) = split_extension(name);
    let mut ext = truncate_at_char_boundary(ext_full, name_max - suffix.len() - 1);
    loop {
        let stem = truncate_at_char_boundary(stem_full, name_max - suffix.len() - ext.len());
        if !stem.is_empty() {
            return Some(format!("{stem}{suffix}{ext}"));
        }
        if ext.is_empty() {
            return None;
        }
        // The stem's first character is wider than the room left. Give a
        // character of the extension back and try again.
        ext = truncate_at_char_boundary(ext, ext.len() - 1);
    }
}

/// How a destination names the file it saves.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DropNaming {
    /// The name exactly as dropped.
    Exact,
    /// The name through [`slugify_drop_name`].
    Slugified,
}

/// The slugified form of a dropped name, fitted within `name_max` bytes.
///
/// The stem and last extension are slugified separately so the file keeps a
/// recognized type; a leading dot survives, and the stem is shortened to fit.
pub fn slugify_drop_name(name: &str, name_max: usize) -> String {
    let (dot, rest) = match name.strip_prefix('.') {
        Some(rest) => (".", rest),
        None => ("", name),
    };
    let (stem, ext) = match rest.rfind('.') {
        Some(idx) if idx > 0 => (&rest[..idx], &rest[idx + 1..]),
        _ => (rest, ""),
    };
    let mut stem = slug::slugify(stem);
    if stem.is_empty() {
        stem = "file".to_string();
    }
    let ext = slug::slugify(ext);
    let ext = if ext.is_empty() {
        String::new()
    } else {
        format!(".{ext}")
    };
    // One byte of stem is the least a name can have, so the extension gives way
    // first only when even that would not fit.
    let ext = truncate_at_char_boundary(&ext, name_max.saturating_sub(dot.len() + 1));
    let ext = if ext == "." { "" } else { ext };
    let room = name_max.saturating_sub(dot.len() + ext.len());
    // A cut can land just after a dash, and a slug never ends in one.
    let stem = truncate_at_char_boundary(&stem, room).trim_end_matches('-');
    format!("{dot}{stem}{ext}")
}

/// Whether the upload directory is seeded with its self-ignoring `.gitignore`,
/// whether dux just created the directory or it was already there.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum UploadGitignore {
    /// Write the `.gitignore` when the directory has none.
    Write,
    /// Write none.
    Skip,
}

/// A pinned handle to the directory a dropped file will be written into.
///
/// Creating relative to the open handle closes the window in which the path
/// could be repointed, and makes a shell's live working directory reachable.
pub struct DropDir {
    fd: OwnedFd,
    path: PathBuf,
}

impl std::fmt::Debug for DropDir {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DropDir")
            .field("path", &self.path)
            .finish_non_exhaustive()
    }
}

impl DropDir {
    /// Pin `dir` by opening it as a directory, and refuse it unless its own path
    /// can be sent to a terminal unchanged.
    ///
    /// # Errors
    ///
    /// Fails when the directory cannot be opened, or its path cannot be sent to a
    /// terminal unchanged.
    pub fn open(dir: &Path) -> Result<Self, DropDirError> {
        let fd = rustix::fs::open(
            dir,
            OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC,
            Mode::empty(),
        )
        .map_err(|e| DropDirError::io(dir, e))?;
        let path = reportable_path_of(&fd, dir)?;
        Ok(Self { fd, path })
    }

    /// Pin the agent upload directory inside `worktree`, creating it and any
    /// missing parent, and seeding its self-ignoring `.gitignore` when asked.
    ///
    /// `relative` must already have been through
    /// [`crate::config::effective_upload_directory`]. The walk opens one
    /// component at a time with `O_NOFOLLOW`, so a symlink anywhere fails the
    /// request rather than being followed.
    pub(crate) fn open_uploads(
        worktree: &Path,
        relative: &str,
        gitignore: UploadGitignore,
    ) -> Result<Self, DropDirError> {
        let mut fd = rustix::fs::open(
            worktree,
            OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC,
            Mode::empty(),
        )
        .map_err(|e| DropDirError::io(worktree, e))?;

        let mut opened_as = worktree.to_path_buf();
        for component in Path::new(relative).components() {
            let name = component.as_os_str();
            // `mkdirat` applies the process umask, so the directory gets the
            // permissions a user creating it by hand would get, and it is user
            // data rather than one of the files dux keeps for itself.
            match rustix::fs::mkdirat(&fd, name, Mode::from_bits_truncate(0o777)) {
                Ok(()) | Err(rustix::io::Errno::EXIST) => {}
                Err(e) => {
                    return Err(DropDirError::Create {
                        folder: opened_as.join(name),
                        err: e.into(),
                    });
                }
            }
            fd = match rustix::fs::openat(
                &fd,
                name,
                OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
                Mode::empty(),
            ) {
                Ok(fd) => fd,
                // With `O_DIRECTORY | O_NOFOLLOW`, a symlink reports ENOTDIR on
                // Linux, ELOOP on macOS and EMLINK on some BSDs; they are the
                // same refusal.
                Err(
                    rustix::io::Errno::LOOP | rustix::io::Errno::MLINK | rustix::io::Errno::NOTDIR,
                ) => {
                    return Err(DropDirError::UploadPathBlocked {
                        component: name.to_string_lossy().into_owned(),
                    });
                }
                Err(e) => return Err(DropDirError::io(&opened_as.join(name), e)),
            };
            opened_as.push(name);
        }

        if gitignore == UploadGitignore::Write {
            seed_uploads_gitignore(&fd);
        }

        let path = reportable_path_of(&fd, &opened_as)?;
        Ok(Self { fd, path })
    }

    /// Pin an existing directory inside `worktree` named by the editor's file
    /// tree, as the destination for a file that belongs in the project.
    ///
    /// [`validate_tree_drop_dir`] refuses the shape, and the walk then opens one
    /// component at a time with `O_NOFOLLOW`, so a symlink anywhere fails the
    /// request instead of being followed out of the tree.
    pub(crate) fn open_tree_dir(worktree: &Path, relative: &str) -> Result<Self, DropDirError> {
        validate_tree_drop_dir(relative).map_err(DropDirError::TreeDirRefused)?;

        let mut fd = rustix::fs::open(
            worktree,
            OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC,
            Mode::empty(),
        )
        .map_err(|e| DropDirError::io(worktree, e))?;

        let mut opened_as = worktree.to_path_buf();
        for segment in relative.split('/').filter(|s| !s.is_empty()) {
            fd = match rustix::fs::openat(
                &fd,
                segment,
                OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
                Mode::empty(),
            ) {
                Ok(fd) => fd,
                // The same errnos `open_uploads` folds together: with
                // `O_DIRECTORY | O_NOFOLLOW`, a symlink reports ENOTDIR on
                // Linux, ELOOP on macOS and EMLINK on some BSDs.
                Err(
                    rustix::io::Errno::LOOP | rustix::io::Errno::MLINK | rustix::io::Errno::NOTDIR,
                ) => {
                    return Err(DropDirError::TreePathBlocked {
                        component: segment.to_string(),
                    });
                }
                // The ordinary way to get here is a STALE tree: the browser's
                // listing is a lazy client-side cache, so a folder deleted in a
                // terminal or another tab is still a row until that directory
                // is re-read. It gets its own refusal because it is a sentence
                // the user can act on, where the errno underneath it is not.
                Err(rustix::io::Errno::NOENT) => {
                    return Err(DropDirError::TreeDirMissing {
                        component: segment.to_string(),
                    });
                }
                Err(e) => return Err(DropDirError::io(&opened_as.join(segment), e)),
            };
            opened_as.push(segment);
        }

        // `verified_path_of`, not `reportable_path_of`: a tree drop sends the
        // path nowhere, so only the identity check applies.
        let path = verified_path_of(&fd, &opened_as).map_err(|e| match e {
            DropDirError::Unreportable(UnreportablePath::Unverifiable) => {
                DropDirError::TreeDirVanished
            }
            other => other,
        })?;
        Ok(Self { fd, path })
    }

    /// The absolute path of the pinned directory, read back from the handle on
    /// Linux so it names what was actually pinned.
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// The filesystem's byte limit for a single name in this directory, asked of
    /// the filesystem and falling back to [`FALLBACK_NAME_MAX_BYTES`].
    pub(crate) fn name_max(&self) -> usize {
        // SAFETY: `fpathconf` only reads properties of the fd, which we own for
        // the duration of the call.
        let raw = unsafe { libc::fpathconf(self.fd.as_raw_fd(), libc::_PC_NAME_MAX) };
        if raw > 0 {
            usize::try_from(raw).expect("a positive c_long fits in a usize")
        } else {
            FALLBACK_NAME_MAX_BYTES
        }
    }

    /// Create `name` exclusively and without following a symlink. `O_CREAT |
    /// O_EXCL` closes the race between checking whether a name is free and using it.
    fn create_exclusive(&self, name: &str) -> rustix::io::Result<std::fs::File> {
        let fd = rustix::fs::openat(
            &self.fd,
            name,
            OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::NOFOLLOW | OFlags::CLOEXEC,
            Mode::from_bits_truncate(0o644),
        )?;
        Ok(std::fs::File::from(fd))
    }

    /// Whether `name` is a symlink. A failed probe is propagated, never read as
    /// `false`, because that would turn an I/O error into a silent rename.
    fn entry_is_symlink(&self, name: &str) -> rustix::io::Result<bool> {
        let stat = rustix::fs::statat(&self.fd, name, AtFlags::SYMLINK_NOFOLLOW)?;
        Ok(
            rustix::fs::FileType::from_raw_mode(rustix::fs::RawMode::from(stat.st_mode))
                == rustix::fs::FileType::Symlink,
        )
    }

    /// Remove `name` from this directory, ignoring failure. Used to clean up
    /// after a write that failed or was abandoned part-way.
    fn remove(&self, name: &str) {
        let _ = rustix::fs::unlinkat(&self.fd, name, AtFlags::empty());
    }
}

/// The whole content of the `.gitignore` dux seeds into the upload directory. A
/// single `*` ignores everything there, including the file and the directory.
pub(crate) const UPLOADS_GITIGNORE: &str = "*\n";

/// Create the self-ignoring `.gitignore` unless something is already there,
/// exclusively and best effort: a failure warns and the upload proceeds.
fn seed_uploads_gitignore(dir: &OwnedFd) {
    let created = rustix::fs::openat(
        dir,
        ".gitignore",
        OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::NOFOLLOW | OFlags::CLOEXEC,
        Mode::from_bits_truncate(0o644),
    );
    match created {
        Ok(fd) => {
            if let Err(e) = std::fs::File::from(fd).write_all(UPLOADS_GITIGNORE.as_bytes()) {
                crate::logger::warn(&format!(
                    "could not write the upload directory's .gitignore, so uploads will \
                     show up as untracked files: {e}"
                ));
            }
        }
        // Already there (including as a symlink, which `O_EXCL` refuses to
        // follow): the user's file wins and there is nothing to say.
        Err(rustix::io::Errno::EXIST) => {}
        Err(e) => crate::logger::warn(&format!(
            "could not create the upload directory's .gitignore, so uploads will show \
             up as untracked files: {e}"
        )),
    }
}

/// The path a pinned directory can be reported under, or why it has none.
///
/// The path is checked for the terminal and for still naming the pinned
/// directory; [`verified_path_of`] is the second check on its own.
fn reportable_path_of(fd: &OwnedFd, opened_as: &Path) -> Result<PathBuf, DropDirError> {
    let path = verified_path_of(fd, opened_as)?;
    check_reportable_dir_path(&path).map_err(DropDirError::Unreportable)?;
    Ok(path)
}

/// The path a pinned directory answers to, checked only to still name it.
///
/// The terminal-facing checks belong to [`reportable_path_of`]; the identity
/// check here applies to both callers, because it answers whether the handle
/// still refers to something reachable under this path.
fn verified_path_of(fd: &OwnedFd, opened_as: &Path) -> Result<PathBuf, DropDirError> {
    #[cfg(target_os = "linux")]
    let path = std::fs::read_link(format!("/proc/self/fd/{}", fd.as_fd().as_raw_fd()))
        .map_err(|e| DropDirError::io(opened_as, e))?;
    #[cfg(not(target_os = "linux"))]
    let path = opened_as.to_path_buf();

    if !path_names_the_pinned_directory(fd, &path) {
        return Err(DropDirError::Unreportable(UnreportablePath::Unverifiable));
    }
    Ok(path)
}

/// Whether resolving `path` from dux's own view lands on exactly the directory
/// `fd` is holding open, compared by device and inode; it catches a directory
/// removed while it was pinned.
fn path_names_the_pinned_directory(fd: &OwnedFd, path: &Path) -> bool {
    let (Ok(pinned), Ok(named)) = (rustix::fs::fstat(fd), rustix::fs::stat(path)) else {
        return false;
    };
    pinned.st_dev == named.st_dev && pinned.st_ino == named.st_ino
}

/// What to do after an exclusive create reported `EEXIST` and the entry sitting
/// there was probed.
///
/// Pure, because the failing branches cannot be built on a real filesystem
/// without privileges.
#[derive(Debug, PartialEq, Eq)]
enum CollisionStep {
    /// A symlink is sitting there. The whole request fails, at any candidate.
    RefuseSymlink,
    /// An ordinary entry is in the way. Try the next candidate name.
    NextCandidate,
    /// The entry vanished between the create and the probe, so retry the same
    /// candidate rather than skipping a name nothing is using.
    RetrySameCandidate,
    /// The probe itself failed; never read as "not a symlink".
    Failed(rustix::io::Errno),
}

fn collision_step(probe: rustix::io::Result<bool>) -> CollisionStep {
    match probe {
        Ok(true) => CollisionStep::RefuseSymlink,
        Ok(false) => CollisionStep::NextCandidate,
        Err(rustix::io::Errno::NOENT) => CollisionStep::RetrySameCandidate,
        Err(e) => CollisionStep::Failed(e),
    }
}

/// Save `bytes` into `dir` under `requested_name` (as `naming` shapes it), or
/// the next free candidate.
///
/// `stamp` is the timestamp half of the collision suffix, passed in rather than
/// read from the clock so the naming is testable.
///
/// # Errors
///
/// Fails when the name is not usable, a symlink is in the way, or the file
/// cannot be written.
pub fn save_drop(
    dir: &DropDir,
    requested_name: &str,
    naming: DropNaming,
    bytes: &[u8],
    stamp: &str,
) -> Result<SavedDrop, DropSaveError> {
    save_drop_from(dir, requested_name, naming, &mut &bytes[..], stamp)
}

/// Save whatever `source` yields into `dir`. See [`save_drop`].
///
/// A read or write failure part-way through removes the partial file, so an
/// abandoned upload leaves nothing behind.
pub(crate) fn save_drop_from<R: Read>(
    dir: &DropDir,
    requested_name: &str,
    naming: DropNaming,
    source: &mut R,
    stamp: &str,
) -> Result<SavedDrop, DropSaveError> {
    let name_max = dir.name_max();
    validate_drop_name(requested_name, name_max).map_err(DropSaveError::Name)?;
    let base = match naming {
        DropNaming::Exact => requested_name.to_string(),
        DropNaming::Slugified => {
            let slug = slugify_drop_name(requested_name, name_max);
            validate_drop_name(&slug, name_max).map_err(DropSaveError::Name)?;
            slug
        }
    };

    let mut counter = 0u32;
    let mut retries = 0u32;
    loop {
        let (candidate, renamed) = if counter == 0 {
            (base.clone(), base != requested_name)
        } else {
            match collision_candidate(&base, stamp, counter, name_max) {
                Some(c) => (c, true),
                None => return Err(DropSaveError::NoUsableName),
            }
        };

        match dir.create_exclusive(&candidate) {
            Ok(mut file) => {
                if let Err(e) = std::io::copy(source, &mut file).and_then(|_| file.flush()) {
                    drop(file);
                    dir.remove(&candidate);
                    return Err(DropSaveError::Io(e));
                }
                return Ok(SavedDrop {
                    path: dir.path().join(&candidate),
                    saved_name: candidate,
                    renamed,
                });
            }
            Err(rustix::io::Errno::EXIST) => {
                // A symlink in the way fails the whole request at any
                // candidate, rather than renaming around it.
                match collision_step(dir.entry_is_symlink(&candidate)) {
                    CollisionStep::RefuseSymlink => {
                        return Err(DropSaveError::Symlink { name: candidate });
                    }
                    CollisionStep::NextCandidate => {
                        counter += 1;
                        if counter > MAX_COLLISION_ATTEMPTS {
                            return Err(DropSaveError::NoUsableName);
                        }
                    }
                    CollisionStep::RetrySameCandidate => {
                        // The entry went away, so this name is free again;
                        // retry it, bounded by the same budget.
                        retries += 1;
                        if retries > MAX_COLLISION_ATTEMPTS {
                            return Err(DropSaveError::NoUsableName);
                        }
                    }
                    CollisionStep::Failed(e) => return Err(DropSaveError::Io(e.into())),
                }
            }
            // O_NOFOLLOW on an existing symlink reports ELOOP on Linux and
            // EMLINK on some BSDs. Either way it is the same refusal.
            Err(rustix::io::Errno::LOOP | rustix::io::Errno::MLINK) => {
                return Err(DropSaveError::Symlink { name: candidate });
            }
            Err(e) => return Err(DropSaveError::Io(e.into())),
        }
    }
}

/// Where a file dropped onto a pane will land: an agent's upload directory, a
/// directory in the editor's tree, or the terminal's live working directory.
#[derive(Debug, Clone)]
pub enum FileDropDestination {
    /// An agent pane: the agent's upload directory inside its worktree,
    /// invisible to git and created on first use.
    AgentUploads {
        /// The agent's worktree, the root the walk starts from.
        worktree: PathBuf,
        /// The upload directory relative to it, already normalized through
        /// [`crate::config::effective_upload_directory`].
        relative: String,
        /// Whether to seed the self-ignoring `.gitignore`
        /// (`ui.upload_write_gitignore`).
        write_gitignore: bool,
    },
    /// The editor's file tree: an ordinary, visible directory inside the agent's
    /// worktree, chosen by dropping on a row.
    WorktreeDirectory {
        /// The agent's worktree.
        worktree: PathBuf,
        /// The directory relative to it, as the tree names it. The empty
        /// string is the worktree root.
        relative: String,
    },
    /// A terminal pane: wherever that terminal actually is right now.
    Terminal(WorkingDirectory),
}

impl FileDropDestination {
    /// How a file saved here is named: only the agent's upload folder rewrites
    /// the name, into its slugified form.
    pub fn naming(&self) -> DropNaming {
        match self {
            Self::AgentUploads { .. } => DropNaming::Slugified,
            Self::WorktreeDirectory { .. } | Self::Terminal(_) => DropNaming::Exact,
        }
    }

    /// Pin the destination directory, creating the agent's upload directory on
    /// first use. Blocking, because it creates directories or reads a live
    /// process's working directory.
    ///
    /// # Errors
    ///
    /// Fails when a component of the upload directory is a symlink or a file, or
    /// the directory cannot be created or opened.
    pub fn open(&self) -> Result<DropDir, DropDirError> {
        match self {
            Self::AgentUploads {
                worktree,
                relative,
                write_gitignore,
            } => DropDir::open_uploads(
                worktree,
                relative,
                if *write_gitignore {
                    UploadGitignore::Write
                } else {
                    UploadGitignore::Skip
                },
            ),
            Self::WorktreeDirectory { worktree, relative } => {
                DropDir::open_tree_dir(worktree, relative)
            }
            Self::Terminal(plan) => plan.open(),
        }
    }
}

/// Is `path` the directory `root` itself, or something inside it, with both
/// sides taken as already resolved?
///
/// Component-wise, never as text: `/w/agent2` starts with `/w/agent` and is a
/// different directory, and `Path::starts_with` compares whole components.
pub(crate) fn resolved_path_is_within(root: &Path, path: &Path) -> bool {
    path.starts_with(root)
}

/// Did a dropped file land inside `root`?
///
/// Both sides are resolved first, because a worktree path is whatever was stored
/// for the session and a terminal's directory may sit behind a symlink. Blocking,
/// and a side that cannot be resolved is not containment.
pub fn saved_file_is_within(root: &Path, saved: &Path) -> bool {
    match (
        std::fs::canonicalize(root),
        // The file, not its directory: the FINAL path is the thing that has to
        // be inside the tree, and it exists by the time this is asked.
        std::fs::canonicalize(saved),
    ) {
        (Ok(root), Ok(saved)) => resolved_path_is_within(&root, &saved),
        _ => false,
    }
}

/// The plan for finding the directory a terminal is actually in: the foreground
/// process group first, then the shell, then the directory it was opened in.
///
/// Built by [`crate::pty::PtyClient::working_directory`], which owns the policy,
/// and carried off the engine thread so the probing blocks nothing.
#[derive(Debug, Clone)]
pub struct WorkingDirectory {
    /// The foreground process group leader, when one is running that is not the
    /// shell itself.
    pub(crate) foreground_pid: Option<u32>,
    /// The shell's own pid.
    pub(crate) shell_pid: Option<u32>,
    /// Where the terminal was opened. A shell's directory changes the moment
    /// someone types `cd`, so this is the last fallback and never the answer
    /// while a live process can be asked.
    pub spawn_dir: PathBuf,
}

/// What one process could tell us about its working directory. The distinction
/// between gone and unreadable is what keeps a refusal from becoming a wrong path.
#[derive(Debug)]
enum CwdProbe {
    /// The directory, pinned.
    Pinned(DropDir),
    /// The process is not there any more; the next candidate in the chain is
    /// the honest answer, so this is the only case that falls through.
    Gone,
    /// The process is alive and could not be read. A refusal.
    Failed(DropDirError),
}

/// Ask one live process where it is, and classify the failure. A permission
/// failure is taken at its word; anything else is disambiguated by asking
/// whether the process still exists.
fn probe_process_cwd(pid: u32) -> CwdProbe {
    match open_process_cwd(pid) {
        Ok(dir) => CwdProbe::Pinned(dir),
        Err(denied)
            if denied
                .io_error()
                .is_some_and(|e| e.kind() == std::io::ErrorKind::PermissionDenied) =>
        {
            CwdProbe::Failed(denied)
        }
        Err(e) => {
            if process_can_answer(pid) {
                CwdProbe::Failed(e)
            } else {
                CwdProbe::Gone
            }
        }
    }
}

/// Whether `pid` names a process that can still answer for itself. Signal 0
/// also succeeds for a zombie, which has nothing left to ask.
pub(crate) fn process_can_answer(pid: u32) -> bool {
    signal_zero_finds(pid) && !process_is_zombie(pid)
}

/// Whether signal 0 finds anything at `pid`. `EPERM` counts as found.
fn signal_zero_finds(pid: u32) -> bool {
    let Ok(pid) = i32::try_from(pid) else {
        return false;
    };
    let Some(pid) = rustix::process::Pid::from_raw(pid) else {
        return false;
    };
    !matches!(
        rustix::process::test_kill_process(pid),
        Err(rustix::io::Errno::SRCH)
    )
}

/// Whether `pid` has exited without being reaped, from the `Z` state field in
/// `/proc/<pid>/stat`. An unreadable stat is not read as a zombie.
#[cfg(target_os = "linux")]
fn process_is_zombie(pid: u32) -> bool {
    let Ok(stat) = std::fs::read(format!("/proc/{pid}/stat")) else {
        return false;
    };
    stat_process_state(&stat) == Some(b'Z')
}

/// The same question where there is no `/proc`: `ps -o state=` prints `Z` for a
/// zombie, and anything else leaves the signal-0 answer standing.
#[cfg(not(target_os = "linux"))]
fn process_is_zombie(pid: u32) -> bool {
    let Ok(out) = std::process::Command::new("ps")
        .args(["-o", "state=", "-p", &pid.to_string()])
        .output()
    else {
        return false;
    };
    String::from_utf8_lossy(&out.stdout)
        .trim_start()
        .starts_with('Z')
}

/// The members of a process group, and whether every process was inspected.
#[derive(Debug)]
enum ProcessGroup {
    /// The members, from a scan that saw everything there was to see. An empty
    /// one is a fact: the group has gone.
    Members(Vec<u32>),
    /// The members that could be identified, from a scan that could not inspect
    /// at least one process; an empty one says only that dux does not know.
    #[cfg_attr(
        not(any(target_os = "linux", test)),
        expect(
            dead_code,
            reason = "constructed only by the Linux scan; every platform matches on it"
        )
    )]
    Incomplete(Vec<u32>),
    /// This platform cannot answer at all. Not the same as "no members".
    Unknown,
}

/// What one process contributed to a group scan. Gated to Linux plus tests: the
/// scan runs only on Linux, but the classification is pure byte parsing.
#[cfg(any(target_os = "linux", test))]
#[derive(Debug, PartialEq, Eq)]
enum ScanEntry {
    Member,
    NotAMember,
    /// It could not be inspected. An inability to LOOK, never a fact about the
    /// world, so it makes the whole scan incomplete.
    Unreadable,
}

/// Classify one process from its `/proc/<pid>/stat`, read as bytes. Pure,
/// because a genuinely unreadable stat cannot be built on this machine.
#[cfg(any(target_os = "linux", test))]
fn group_scan_step(stat: std::io::Result<Vec<u8>>, pgid: u32) -> ScanEntry {
    match stat {
        Ok(stat) => match stat_process_group(&stat) {
            Some(found) if found == pgid => ScanEntry::Member,
            Some(_) => ScanEntry::NotAMember,
            // Present, readable, and not something this code can make sense of.
            None => ScanEntry::Unreadable,
        },
        // It exited between the listing and the read. ENOENT is the pid
        // directory gone before the open; ESRCH is procfs resolving the task at
        // read time, so a reaped process fails after a successful open. Both are
        // a fact that it is not a member, not an inability to look.
        Err(e)
            if e.kind() == std::io::ErrorKind::NotFound
                || e.raw_os_error() == Some(libc::ESRCH) =>
        {
            ScanEntry::NotAMember
        }
        Err(_) => ScanEntry::Unreadable,
    }
}

/// Every live process in group `pgid`, leader excluded. Linux answers from
/// `/proc`; elsewhere this is [`ProcessGroup::Unknown`] and the caller refuses.
///
/// A scan that could not inspect some process comes back as
/// [`ProcessGroup::Incomplete`], never as a short list that reads like the
/// whole group has gone.
#[cfg_attr(
    target_os = "linux",
    expect(
        clippy::similar_names,
        reason = "pid and pgid are the process table's own names for these ids"
    )
)]
fn process_group_members(pgid: u32) -> ProcessGroup {
    // Group 0 is not a group. Every kernel thread reports a process group of 0,
    // so scanning for it would sweep them all in and then refuse the drop the
    // moment one of them could not be read.
    if pgid == 0 {
        return ProcessGroup::Members(Vec::new());
    }
    #[cfg(target_os = "linux")]
    {
        let Ok(entries) = std::fs::read_dir("/proc") else {
            return ProcessGroup::Unknown;
        };
        let mut members = Vec::new();
        let mut complete = true;
        for entry in entries {
            // The listing itself failed part-way. Nothing was seen there, so
            // nothing may be concluded from what is missing.
            let Ok(entry) = entry else {
                complete = false;
                continue;
            };
            let Ok(pid) = entry.file_name().to_string_lossy().parse::<u32>() else {
                // Not a pid directory at all (`/proc/self`, `/proc/meminfo`).
                continue;
            };
            if pid == pgid {
                continue;
            }
            match group_scan_step(std::fs::read(format!("/proc/{pid}/stat")), pgid) {
                ScanEntry::Member => members.push(pid),
                ScanEntry::NotAMember => {}
                ScanEntry::Unreadable => complete = false,
            }
        }
        if complete {
            ProcessGroup::Members(members)
        } else {
            ProcessGroup::Incomplete(members)
        }
    }
    #[cfg(not(target_os = "linux"))]
    {
        // macOS answers Unknown deliberately: Linux enumerates a process group
        // from `/proc`, and the macOS equivalents are unverified here. A guessed
        // empty group would fall through to the shell's directory.
        let _ = pgid;
        ProcessGroup::Unknown
    }
}

/// The whitespace-separated fields of a `/proc/<pid>/stat` line that follow the
/// executable name, as bytes.
///
/// Split at the last `)`, because the name in parentheses can contain spaces and
/// parentheses; a process name is bytes, so the read must not assume UTF-8.
#[cfg(any(target_os = "linux", test))]
fn stat_fields_after_comm(stat: &[u8]) -> Option<impl Iterator<Item = &[u8]>> {
    let after_comm = &stat[stat.iter().rposition(|&b| b == b')')? + 1..];
    Some(
        after_comm
            .split(u8::is_ascii_whitespace)
            .filter(|field| !field.is_empty()),
    )
}

/// The process group id out of a `/proc/<pid>/stat` line.
#[cfg(any(target_os = "linux", test))]
fn stat_process_group(stat: &[u8]) -> Option<u32> {
    let field = stat_fields_after_comm(stat)?.nth(2)?;
    std::str::from_utf8(field).ok()?.parse().ok()
}

/// The state letter out of a `/proc/<pid>/stat` line: the first field after the
/// executable name, so `Z` for an exited-but-unreaped process.
#[cfg(target_os = "linux")]
fn stat_process_state(stat: &[u8]) -> Option<u8> {
    stat_fields_after_comm(stat)?.next()?.first().copied()
}

impl WorkingDirectory {
    /// Walk the chain and pin the first directory that answers: the foreground
    /// group (and its surviving members), then the shell, then the spawn
    /// directory. Falling through happens only when a process is genuinely gone.
    ///
    /// # Errors
    ///
    /// Fails when the terminal's working directory cannot be learned, or it
    /// cannot be opened.
    pub fn open(&self) -> Result<DropDir, DropDirError> {
        self.open_with(probe_process_cwd, process_group_members)
    }

    fn open_with<P, G>(&self, probe: P, members: G) -> Result<DropDir, DropDirError>
    where
        P: Fn(u32) -> CwdProbe,
        G: Fn(u32) -> ProcessGroup,
    {
        if let Some(foreground) = self.foreground_pid {
            match probe(foreground) {
                CwdProbe::Pinned(dir) => return Ok(dir),
                CwdProbe::Failed(e) => return Err(e),
                CwdProbe::Gone => {
                    // An incomplete scan is not an empty one: ask whatever it
                    // found, and refuse rather than fall through to the shell
                    // if none of them answers.
                    let (pids, complete) = match members(foreground) {
                        ProcessGroup::Members(pids) => (pids, true),
                        ProcessGroup::Incomplete(pids) => (pids, false),
                        ProcessGroup::Unknown => {
                            return Err(DropDirError::ForegroundGroupUnreadable);
                        }
                    };
                    for pid in pids {
                        match probe(pid) {
                            CwdProbe::Pinned(dir) => return Ok(dir),
                            CwdProbe::Failed(e) => return Err(e),
                            CwdProbe::Gone => {}
                        }
                    }
                    if !complete {
                        return Err(DropDirError::ForegroundGroupUnreadable);
                    }
                    // Every member was seen and every member is gone, so the
                    // foreground job really did end and the shell is next.
                }
            }
        }
        if let Some(shell) = self.shell_pid {
            match probe(shell) {
                CwdProbe::Pinned(dir) => return Ok(dir),
                CwdProbe::Failed(e) => return Err(e),
                CwdProbe::Gone => {}
            }
        }
        DropDir::open(&self.spawn_dir)
    }
}

/// Whether `pid` sees the same filesystem tree dux does, by comparing the two
/// `/proc/<pid>/ns/mnt` links. An unreadable link on dux's own side reads as
/// "the same", because a kernel without namespaces has none to differ in.
#[cfg(target_os = "linux")]
fn shares_our_mount_namespace(pid: u32) -> Result<bool, DropDirError> {
    let Ok(ours) = std::fs::read_link("/proc/self/ns/mnt") else {
        return Ok(true);
    };
    // Theirs is not forgiven: an error here is the process being gone or dux
    // not being allowed to look, and both must reach the caller's classifier.
    let theirs =
        std::fs::read_link(format!("/proc/{pid}/ns/mnt")).map_err(DropDirError::io_unnamed)?;
    Ok(ours == theirs)
}

/// Pin the current working directory of a live process.
///
/// Linux opens `/proc/<pid>/cwd` directly. macOS asks the kernel for the path and
/// opens it by path, so that reopen-by-path gap cannot be closed here.
pub(crate) fn open_process_cwd(pid: u32) -> Result<DropDir, DropDirError> {
    #[cfg(target_os = "linux")]
    {
        // Before anything is saved: a process in another mount namespace would
        // get a file whose path is read back in dux's own view, so refuse.
        if !shares_our_mount_namespace(pid)? {
            return Err(DropDirError::ForeignMountNamespace);
        }
        DropDir::open(Path::new(&format!("/proc/{pid}/cwd")))
    }
    #[cfg(not(target_os = "linux"))]
    {
        let cwd = process_cwds(&[pid]).found.remove(&pid).ok_or_else(|| {
            DropDirError::io_unnamed(std::io::Error::other(format!(
                "the working directory of process {pid} could not be read"
            )))
        })?;
        DropDir::open(&cwd)
    }
}

/// Where each of a set of processes is working. A process that is gone is in
/// neither list; one that is still there but unreadable is in `unknown`, and a
/// caller deciding whether a folder is free must treat it as possibly there.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub(crate) struct CwdReport {
    pub found: std::collections::HashMap<u32, PathBuf>,
    pub unknown: Vec<u32>,
    /// Why the unknown ones are unknown, in words, when there is one reason
    /// for all of them.
    pub failure: Option<String>,
}

/// The current working directory of each of `pids`, as the exact path bytes the
/// kernel reports. Fails closed: a process that is still there and could not be
/// asked is reported as unknown, never left out. Blocking.
pub(crate) fn process_cwds(pids: &[u32]) -> CwdReport {
    process_cwds_with(pids, read_process_cwd)
}

/// [`process_cwds`] with the per-process reader handed in, so a reader that
/// fails can be tested.
fn process_cwds_with(pids: &[u32], read: impl Fn(u32) -> Option<PathBuf>) -> CwdReport {
    let mut report = CwdReport::default();
    for pid in pids {
        match read(*pid) {
            Some(cwd) => {
                report.found.insert(*pid, cwd);
            }
            // Still there and not readable (another user's process, an
            // error): unknown. A process that is gone, or a zombie, is nowhere.
            None if process_can_answer(*pid) => report.unknown.push(*pid),
            None => {}
        }
    }
    report
}

#[cfg(target_os = "linux")]
fn read_process_cwd(pid: u32) -> Option<PathBuf> {
    std::fs::read_link(format!("/proc/{pid}/cwd")).ok()
}

#[cfg(target_os = "macos")]
fn read_process_cwd(pid: u32) -> Option<PathBuf> {
    let pid = libc::c_int::try_from(pid).ok()?;
    let size = std::mem::size_of::<libc::proc_vnodepathinfo>();
    // SAFETY: zeroed is a valid value for this plain-data struct.
    let mut info: libc::proc_vnodepathinfo = unsafe { std::mem::zeroed() };
    // SAFETY: the buffer is exactly the struct the flavor fills, and its size
    // is passed with it.
    let written = unsafe {
        libc::proc_pidinfo(
            pid,
            libc::PROC_PIDVNODEPATHINFO,
            0,
            (&raw mut info).cast::<libc::c_void>(),
            libc::c_int::try_from(size).ok()?,
        )
    };
    if usize::try_from(written).ok()? != size {
        return None;
    }
    let path = &info.pvi_cdir.vip_path;
    // SAFETY: the path field is a fixed array of `c_char`, viewed as bytes.
    let bytes = unsafe {
        std::slice::from_raw_parts(path.as_ptr().cast::<u8>(), std::mem::size_of_val(path))
    };
    path_from_nul_terminated(bytes)
}

/// The path in a NUL-terminated buffer the kernel filled, as its exact bytes;
/// `None` for an empty or unterminated buffer.
#[cfg(any(target_os = "macos", test))]
fn path_from_nul_terminated(bytes: &[u8]) -> Option<PathBuf> {
    use std::os::unix::ffi::OsStrExt;
    let end = bytes.iter().position(|byte| *byte == 0)?;
    (end > 0).then(|| PathBuf::from(std::ffi::OsStr::from_bytes(&bytes[..end])))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp() -> tempfile::TempDir {
        tempfile::tempdir().expect("temp dir")
    }

    #[test]
    fn a_folder_that_cannot_be_opened_is_named_in_the_error() {
        let dir = tmp();
        let missing = dir.path().join("not-here");
        let err = DropDir::open(&missing).expect_err("a missing folder cannot be pinned");
        assert!(
            err.to_string().contains(&*missing.to_string_lossy()),
            "got {err}"
        );
    }

    /// A folder the drop has to create but cannot says dux could not create it,
    /// naming the folder and git's reason; opening one keeps its own sentence.
    #[test]
    fn a_folder_that_cannot_be_created_is_said_as_that() {
        let dir = tmp();
        // A component longer than the filesystem allows cannot be created,
        // whatever the user's permissions are.
        let component = "u".repeat(300);
        let err = DropDir::open_uploads(dir.path(), &component, UploadGitignore::Skip)
            .expect_err("an uncreatable folder name must fail");
        let message = err.to_string();
        assert!(
            message.starts_with("could not create the destination folder"),
            "got {message}"
        );
        assert!(
            message.contains(&component),
            "the folder is named: {message}"
        );
        assert!(
            message.contains("File name too long"),
            "the reason is given: {message}"
        );

        let missing = dir.path().join("not-here");
        let opened = DropDir::open(&missing).expect_err("a missing folder cannot be pinned");
        assert!(
            opened
                .to_string()
                .starts_with("could not open the destination folder"),
            "opening keeps its sentence: {opened}"
        );
    }

    /// A reader that cannot answer fails closed: a live process is unknown,
    /// and a gone one is simply not there.
    #[test]
    fn an_unreadable_working_directory_leaves_a_live_process_unknown() {
        let me = std::process::id();
        let gone = u32::MAX - 7;
        let report = process_cwds_with(&[me, gone], |_| None);
        assert_eq!(report.unknown, vec![me]);
        assert!(report.found.is_empty());
    }

    /// dux runs no external tool to learn where a process works: `lsof`
    /// escapes names outside ASCII when the locale is not UTF-8, which made a
    /// process in `/Users/José/...` read as standing somewhere that does not
    /// exist. The guard keeps it from coming back.
    #[test]
    fn no_external_tool_reads_a_working_directory() {
        for (name, source) in [
            ("file_drop.rs", include_str!("file_drop.rs")),
            ("process_sessions.rs", include_str!("process_sessions.rs")),
        ] {
            let needle = concat!("Command::new(", "\"lsof\")");
            assert!(!source.contains(needle), "{name} runs lsof");
        }
    }

    #[test]
    fn this_processs_own_folder_is_read() {
        let found = process_cwds(&[std::process::id()]).found;
        assert_eq!(
            found.get(&std::process::id()),
            Some(&std::env::current_dir().unwrap())
        );
    }

    // ── Containment: did the file land in the tree git is watching? ──────────

    #[test]
    fn a_sibling_directory_sharing_a_text_prefix_is_not_inside_the_tree() {
        // The trap a string comparison walks into: `agent2` starts with
        // `agent` and is somewhere else entirely.
        let dir = tmp();
        let root = dir.path().join("agent");
        for (folder, file) in [
            ("agent", "shot.png"),
            ("agent/deep/nested", "shot.png"),
            ("agent2", "shot.png"),
            ("agent-extra", "shot.png"),
        ] {
            std::fs::create_dir_all(dir.path().join(folder)).expect("folder");
            std::fs::write(dir.path().join(folder).join(file), b"x").expect("write");
        }
        assert!(!saved_file_is_within(
            &root,
            &dir.path().join("agent2").join("shot.png")
        ));
        assert!(!saved_file_is_within(
            &root,
            &dir.path().join("agent-extra").join("shot.png")
        ));
        assert!(saved_file_is_within(&root, &root.join("shot.png")));
        assert!(saved_file_is_within(
            &root,
            &root.join("deep/nested/shot.png")
        ));
        // The directory itself counts as inside itself, which is what an agent
        // drop at the worktree root relies on.
        assert!(saved_file_is_within(&root, &root));
    }

    #[test]
    fn containment_follows_symlinks_on_both_sides() {
        // A worktree reached through a symlink, and a file written through
        // another one, are the same tree. Comparing the strings dux holds would
        // say no to both.
        let dir = tmp();
        let real = dir.path().join("real");
        std::fs::create_dir_all(real.join("inner")).expect("inner");
        std::fs::write(real.join("inner").join("shot.png"), b"x").expect("write");
        let link = dir.path().join("link");
        std::os::unix::fs::symlink(&real, &link).expect("symlink");

        assert!(saved_file_is_within(
            &link,
            &real.join("inner").join("shot.png")
        ));
        assert!(saved_file_is_within(
            &real,
            &link.join("inner").join("shot.png")
        ));
    }

    #[test]
    fn a_path_that_cannot_be_resolved_is_not_containment() {
        let dir = tmp();
        assert!(!saved_file_is_within(
            dir.path(),
            &dir.path().join("never-written.png")
        ));
        assert!(!saved_file_is_within(
            &dir.path().join("no-such-tree"),
            dir.path()
        ));
    }

    // ── Name validation: kept as given, or refused with a reason ─────────────

    #[test]
    fn keeps_ordinary_awkward_names_exactly_as_dropped() {
        // Spaces, parentheses and quotes are all legal in a filename and are
        // what a screenshot is actually called. A terminal or editor-tree drop
        // saves them unchanged; only the agent's upload folder slugifies.
        let dir = tmp();
        let pinned = DropDir::open(dir.path()).expect("pin");
        for name in [
            "Screen Shot 2026-08-01 at 12.00.00.png",
            "report (final).pdf",
            "it's a \"quote\".txt",
            "café ☕.png",
            "スクリーンショット.png",
            "Снимок экрана.png",
            ".env",
            "back\\slash.txt",
        ] {
            assert_eq!(
                validate_drop_name(name, 255),
                Ok(()),
                "{name} should be accepted unchanged"
            );
            let saved = save_drop(&pinned, name, DropNaming::Exact, b"x", "S").expect("save");
            assert_eq!(saved.saved_name, name);
            assert!(!saved.renamed, "{name} must not be reported as renamed");
        }
    }

    #[test]
    fn only_the_agent_upload_folder_slugifies() {
        let wt = tmp();
        let agent = FileDropDestination::AgentUploads {
            worktree: wt.path().to_path_buf(),
            relative: ".dux/uploads".to_string(),
            write_gitignore: true,
        };
        let tree = FileDropDestination::WorktreeDirectory {
            worktree: wt.path().to_path_buf(),
            relative: String::new(),
        };
        let terminal = FileDropDestination::Terminal(WorkingDirectory {
            foreground_pid: None,
            shell_pid: None,
            spawn_dir: wt.path().to_path_buf(),
        });
        assert_eq!(agent.naming(), DropNaming::Slugified);
        assert_eq!(tree.naming(), DropNaming::Exact);
        assert_eq!(terminal.naming(), DropNaming::Exact);
    }

    // ── Slugified names, for an agent's upload folder ───────────────────────

    #[test]
    fn a_slug_cleans_the_stem_and_the_extension_separately() {
        for (dropped, slug) in [
            ("Report Q3 (draft).PDF", "report-q3-draft.pdf"),
            ("archive.tar.gz", "archive-tar.gz"),
            ("it's \"final\".txt", "it-s-final.txt"),
            ("back\\slash.txt", "back-slash.txt"),
            ("Снимок экрана.png", "snimok-ekrana.png"),
            ("README", "readme"),
            ("trailing.", "trailing"),
        ] {
            assert_eq!(slugify_drop_name(dropped, 255), slug, "{dropped}");
        }
    }

    #[test]
    fn a_dotfile_keeps_its_leading_dot() {
        assert_eq!(slugify_drop_name(".env", 255), ".env");
        assert_eq!(slugify_drop_name(".Env Local", 255), ".env-local");
        assert_eq!(slugify_drop_name(".env.local", 255), ".env.local");
    }

    #[test]
    fn a_stem_with_nothing_left_becomes_file() {
        assert_eq!(slugify_drop_name("'''.txt", 255), "file.txt");
        assert_eq!(slugify_drop_name("\"\"", 255), "file");
        // An extension with nothing left is dropped rather than left as a dot.
        assert_eq!(slugify_drop_name("notes.'''", 255), "notes");
    }

    #[test]
    fn generated_paste_names_come_out_unchanged() {
        // The browser invents these for a pasted image or a long text paste.
        for name in [
            "pasted-2026-08-01-120000.png",
            "pasted-2026-08-01-120000.txt",
        ] {
            assert_eq!(slugify_drop_name(name, 255), name);
        }
    }

    #[test]
    #[expect(
        clippy::case_sensitive_file_extension_comparisons,
        reason = "the extension must survive byte for byte, case included"
    )]
    fn a_slug_that_grows_past_the_limit_is_cut_keeping_the_extension() {
        // Transliteration spells each glyph out, so 80 three-byte glyphs (240
        // bytes, under the limit) become far more than 255 bytes of letters.
        let dropped = format!("{}.png", "日".repeat(80));
        assert!(validate_drop_name(&dropped, 255).is_ok());
        let slug = slugify_drop_name(&dropped, 255);
        assert!(slug.len() <= 255, "{} bytes: {slug}", slug.len());
        assert!(slug.ends_with(".png"), "{slug}");
        assert!(
            !slug.contains("-.png"),
            "a cut must not leave a dash: {slug}"
        );
        assert_eq!(validate_drop_name(&slug, 255), Ok(()));
    }

    #[test]
    fn an_upload_is_saved_under_its_slug_and_reported_renamed() {
        let dir = tmp();
        let pinned = DropDir::open(dir.path()).expect("pin");
        let saved = save_drop(
            &pinned,
            "Report Q3 (draft).PDF",
            DropNaming::Slugified,
            b"x",
            "S",
        )
        .expect("save");
        assert_eq!(saved.saved_name, "report-q3-draft.pdf");
        assert!(saved.renamed);
        assert!(dir.path().join("report-q3-draft.pdf").exists());

        // A name that is already a slug is not a rename.
        let plain = save_drop(&pinned, "shot.png", DropNaming::Slugified, b"x", "S").expect("save");
        assert_eq!(plain.saved_name, "shot.png");
        assert!(!plain.renamed);
    }

    #[test]
    fn two_names_with_the_same_slug_collide_and_the_second_is_suffixed() {
        let dir = tmp();
        let pinned = DropDir::open(dir.path()).expect("pin");
        let first =
            save_drop(&pinned, "My Shot.png", DropNaming::Slugified, b"one", "S").expect("first");
        let second =
            save_drop(&pinned, "my_shot.PNG", DropNaming::Slugified, b"two", "S").expect("second");
        assert_eq!(first.saved_name, "my-shot.png");
        assert_eq!(second.saved_name, "my-shot-S-1.png");
        assert!(second.renamed);
        assert_eq!(std::fs::read(&first.path).unwrap(), b"one");
        assert_eq!(std::fs::read(&second.path).unwrap(), b"two");
    }

    #[test]
    fn a_name_that_is_not_a_name_is_refused_before_it_is_slugified() {
        // The slug would turn the separator into a dash; the refusal must not
        // depend on the destination.
        let dir = tmp();
        let pinned = DropDir::open(dir.path()).expect("pin");
        let err = save_drop(&pinned, "../escaped.png", DropNaming::Slugified, b"x", "S")
            .expect_err("must refuse");
        assert!(matches!(err, DropSaveError::Name(DropNameError::Separator)));
    }

    #[test]
    fn refuses_names_that_are_not_names() {
        assert_eq!(validate_drop_name("", 255), Err(DropNameError::Empty));
        assert_eq!(validate_drop_name(".", 255), Err(DropNameError::DotSegment));
        assert_eq!(
            validate_drop_name("..", 255),
            Err(DropNameError::DotSegment)
        );
        assert_eq!(
            validate_drop_name("a\0b.png", 255),
            Err(DropNameError::NullByte)
        );
        assert_eq!(
            validate_drop_name("a\nb.png", 255),
            Err(DropNameError::Control)
        );
        assert_eq!(
            validate_drop_name("a\x7fb.png", 255),
            Err(DropNameError::Control)
        );
    }

    #[test]
    fn refuses_a_traversing_name() {
        // The one that matters: a name is a NAME, so anything carrying a
        // separator is refused outright rather than being resolved.
        assert_eq!(
            validate_drop_name("../../etc/passwd", 255),
            Err(DropNameError::Separator)
        );
        assert_eq!(
            validate_drop_name("sub/shot.png", 255),
            Err(DropNameError::Separator)
        );
        assert_eq!(
            validate_drop_name("/etc/passwd", 255),
            Err(DropNameError::Separator)
        );
    }

    #[test]
    fn refuses_a_name_over_the_byte_limit() {
        // The limit is BYTES, not characters: 100 three-byte glyphs are 300
        // bytes and do not fit in 255.
        let wide = "日".repeat(100);
        assert_eq!(wide.chars().count(), 100);
        assert_eq!(
            validate_drop_name(&wide, 255),
            Err(DropNameError::TooLong { limit: 255 })
        );
        assert_eq!(validate_drop_name(&"a".repeat(255), 255), Ok(()));
        assert_eq!(
            validate_drop_name(&"a".repeat(256), 255),
            Err(DropNameError::TooLong { limit: 255 })
        );
    }

    // ── Collision candidates ────────────────────────────────────────────────

    #[test]
    fn a_candidate_keeps_the_extension_and_carries_a_counter() {
        assert_eq!(
            collision_candidate("shot.png", "20260801-120000", 1, 255).as_deref(),
            Some("shot-20260801-120000-1.png")
        );
        assert_eq!(
            collision_candidate("shot.png", "20260801-120000", 2, 255).as_deref(),
            Some("shot-20260801-120000-2.png")
        );
    }

    #[test]
    fn a_hidden_file_has_no_extension_to_keep() {
        // A LEADING dot is not an extension separator; `.env` is a whole name.
        assert_eq!(
            collision_candidate(".env", "S", 1, 255).as_deref(),
            Some(".env-S-1")
        );
    }

    #[test]
    fn a_multi_dot_name_keeps_only_its_last_extension() {
        assert_eq!(
            collision_candidate("archive.tar.gz", "S", 1, 255).as_deref(),
            Some("archive.tar-S-1.gz")
        );
    }

    #[test]
    #[expect(
        clippy::case_sensitive_file_extension_comparisons,
        reason = "the extension must survive byte for byte, case included"
    )]
    fn a_name_at_the_limit_still_gets_a_usable_collision_name() {
        // The case the design calls out by name: a name that PASSES validation
        // and would exceed the limit once a suffix is appended. Room is
        // reserved up front, the stem is truncated, the extension survives.
        let stem = "a".repeat(251);
        let name = format!("{stem}.png"); // exactly 255 bytes
        assert_eq!(name.len(), 255);
        let candidate = collision_candidate(&name, "20260801-120000", 1, 255)
            .expect("a name at the limit must still get a candidate");
        assert!(
            candidate.len() <= 255,
            "candidate is {} bytes, over the limit: {candidate}",
            candidate.len()
        );
        assert!(
            candidate.ends_with(".png"),
            "the extension must survive so the file is still recognized: {candidate}"
        );
        assert!(candidate.contains("-20260801-120000-1"));
    }

    #[test]
    fn truncation_never_splits_a_character() {
        // A name of wide glyphs truncated to fit must stay valid UTF-8 and must
        // not end mid-character. Byte slicing here is the bug this pins.
        let name = format!("{}.png", "日".repeat(84)); // 252 + 4 = 256 bytes
        let candidate =
            collision_candidate(&name, "S", 1, 255).expect("wide name must get a candidate");
        assert!(candidate.len() <= 255);
        assert!(candidate.ends_with("-S-1.png"));
        let stem = candidate.strip_suffix("-S-1.png").expect("stem");
        assert!(
            stem.chars().all(|c| c == '日'),
            "truncation split a character: {stem:?}"
        );
    }

    #[test]
    fn an_impossible_limit_fails_deterministically() {
        // The suffix alone leaves no room for a single byte of stem. It must
        // return None rather than loop or produce something unusable.
        assert_eq!(
            collision_candidate("shot.png", "20260801-120000", 1, 8),
            None
        );
    }

    // ── Saving ──────────────────────────────────────────────────────────────

    #[test]
    fn dropping_the_same_name_twice_produces_two_files() {
        // The journey: a user drops shot.png, then drops shot.png again in the
        // same second. Nothing is overwritten and the second is renamed, so the
        // browser can tell them what it is now called.
        let dir = tmp();
        let pinned = DropDir::open(dir.path()).expect("pin");

        let first = save_drop(
            &pinned,
            "shot.png",
            DropNaming::Exact,
            b"one",
            "20260801-120000",
        )
        .expect("first save");
        assert_eq!(first.saved_name, "shot.png");
        assert!(!first.renamed);

        let second = save_drop(
            &pinned,
            "shot.png",
            DropNaming::Exact,
            b"two",
            "20260801-120000",
        )
        .expect("second save");
        assert!(
            second.renamed,
            "the second drop must be reported as renamed"
        );
        assert_ne!(second.saved_name, "shot.png");
        assert_eq!(second.saved_name, "shot-20260801-120000-1.png");

        assert_eq!(std::fs::read(&first.path).unwrap(), b"one");
        assert_eq!(std::fs::read(&second.path).unwrap(), b"two");
    }

    #[test]
    fn a_non_latin_name_is_saved_exactly_as_dropped() {
        let dir = tmp();
        let pinned = DropDir::open(dir.path()).expect("pin");
        let saved = save_drop(
            &pinned,
            "スクリーンショット.png",
            DropNaming::Exact,
            b"x",
            "S",
        )
        .expect("save");
        assert_eq!(saved.saved_name, "スクリーンショット.png");
        assert!(saved.path.ends_with("スクリーンショット.png"));
        assert!(saved.path.exists());
    }

    #[test]
    fn a_symlink_at_the_destination_fails_the_request() {
        // Refusing to follow it is the safety property. Writing next to it
        // would hide the fact that something unexpected is sitting there.
        let dir = tmp();
        let outside = tmp();
        let victim = outside.path().join("victim.txt");
        std::fs::write(&victim, b"original").unwrap();
        std::os::unix::fs::symlink(&victim, dir.path().join("shot.png")).unwrap();

        let pinned = DropDir::open(dir.path()).expect("pin");
        let err = save_drop(&pinned, "shot.png", DropNaming::Exact, b"attacker", "S")
            .expect_err("must refuse");
        assert!(
            matches!(&err, DropSaveError::Symlink { name } if name == "shot.png"),
            "expected a symlink refusal, got {err:?}"
        );
        assert_eq!(
            std::fs::read(&victim).unwrap(),
            b"original",
            "the symlink target must be untouched"
        );
    }

    #[test]
    fn a_symlink_at_a_later_candidate_also_fails_the_request() {
        // "Any candidate name tried, not only the first" is the part that is
        // easy to get wrong: the loop must not skip past a symlink.
        let dir = tmp();
        let outside = tmp();
        let victim = outside.path().join("victim.txt");
        std::fs::write(&victim, b"original").unwrap();
        std::fs::write(dir.path().join("shot.png"), b"real file").unwrap();
        std::os::unix::fs::symlink(&victim, dir.path().join("shot-S-1.png")).unwrap();

        let pinned = DropDir::open(dir.path()).expect("pin");
        let err = save_drop(&pinned, "shot.png", DropNaming::Exact, b"attacker", "S")
            .expect_err("must refuse");
        assert!(
            matches!(&err, DropSaveError::Symlink { name } if name == "shot-S-1.png"),
            "expected a symlink refusal at the second candidate, got {err:?}"
        );
        assert_eq!(std::fs::read(&victim).unwrap(), b"original");
    }

    #[test]
    fn a_failed_symlink_probe_fails_the_request_instead_of_renaming_around_it() {
        // The probe must not swallow an error into `false`: an I/O or permission
        // failure is not an ordinary collision to advance past, because the one
        // look that could have seen a symlink is exactly the one that failed.
        //
        // These branches cannot be built on a real filesystem unprivileged,
        // because the same directory permission that makes `statat` fail also
        // makes the `openat` that reports EEXIST fail, so there is no EEXIST to
        // probe after. The decision is therefore a pure function and is pinned
        // here; the two reachable outcomes keep their end-to-end tests above.
        assert_eq!(collision_step(Ok(true)), CollisionStep::RefuseSymlink);
        assert_eq!(collision_step(Ok(false)), CollisionStep::NextCandidate);
        assert_eq!(
            collision_step(Err(rustix::io::Errno::ACCESS)),
            CollisionStep::Failed(rustix::io::Errno::ACCESS),
            "a probe dux was not allowed to make must not read as \"not a symlink\""
        );
        assert_eq!(
            collision_step(Err(rustix::io::Errno::IO)),
            CollisionStep::Failed(rustix::io::Errno::IO)
        );
        // "No longer there" is the one error that is not a failure: the name is
        // free again, so the SAME candidate is retried rather than skipped,
        // which would leave a gap in the numbering for nothing.
        assert_eq!(
            collision_step(Err(rustix::io::Errno::NOENT)),
            CollisionStep::RetrySameCandidate
        );
    }

    #[test]
    fn an_abandoned_upload_leaves_nothing_behind() {
        struct FailsHalfway {
            sent: bool,
        }
        impl Read for FailsHalfway {
            fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
                if self.sent {
                    return Err(std::io::Error::other("connection dropped"));
                }
                self.sent = true;
                buf[..4].copy_from_slice(b"part");
                Ok(4)
            }
        }

        let dir = tmp();
        let pinned = DropDir::open(dir.path()).expect("pin");
        let mut source = FailsHalfway { sent: false };
        let err = save_drop_from(&pinned, "shot.png", DropNaming::Exact, &mut source, "S")
            .expect_err("must fail");
        assert!(matches!(err, DropSaveError::Io(_)), "got {err:?}");

        let leftovers: Vec<_> = std::fs::read_dir(dir.path())
            .unwrap()
            .map(|e| e.unwrap().file_name())
            .collect();
        assert!(
            leftovers.is_empty(),
            "a failed upload must remove its partial file, found {leftovers:?}"
        );
    }

    #[test]
    fn a_traversing_name_never_reaches_the_filesystem() {
        let parent = tmp();
        let dir = parent.path().join("inner");
        std::fs::create_dir(&dir).unwrap();
        let pinned = DropDir::open(&dir).expect("pin");
        let err = save_drop(&pinned, "../escaped.png", DropNaming::Exact, b"x", "S")
            .expect_err("must refuse");
        assert!(
            matches!(err, DropSaveError::Name(DropNameError::Separator)),
            "got {err:?}"
        );
        assert!(!parent.path().join("escaped.png").exists());
    }

    #[test]
    fn a_pinned_directory_reports_its_own_absolute_path() {
        let dir = tmp();
        let pinned = DropDir::open(dir.path()).expect("pin");
        assert!(pinned.path().is_absolute());
        assert_eq!(
            std::fs::canonicalize(pinned.path()).unwrap(),
            std::fs::canonicalize(dir.path()).unwrap()
        );
    }

    #[test]
    fn name_max_is_the_filesystem_s_real_limit_and_not_an_assumption() {
        // Asserting a plausible RANGE proves nothing: a hard-coded 255 sits
        // inside it, and so does the fallback. The only honest proof is to use
        // the number the filesystem is claimed to have given, so the limit is
        // EXERCISED: a name of exactly that many bytes must be creatable, and one
        // byte more must be refused by the kernel for being too long.
        let dir = tmp();
        let pinned = DropDir::open(dir.path()).expect("pin");
        let limit = pinned.name_max();

        let at_limit = "a".repeat(limit);
        pinned
            .create_exclusive(&at_limit)
            .unwrap_or_else(|e| panic!("a {limit}-byte name must fit, but the kernel said {e:?}"));

        let over_limit = "a".repeat(limit + 1);
        let err = pinned
            .create_exclusive(&over_limit)
            .expect_err("a name one byte over the reported limit must not fit");
        assert_eq!(
            err,
            rustix::io::Errno::NAMETOOLONG,
            "the reported limit is not the filesystem's: {} bytes was refused with {err:?} \
             rather than ENAMETOOLONG",
            limit + 1
        );
    }

    // ── The destination folder's own path ───────────────────────────────────

    /// A directory whose NAME is exactly `raw`, which is how a folder holding a
    /// line feed, an escape byte or invalid UTF-8 gets built.
    fn dir_named(raw: &[u8]) -> (tempfile::TempDir, PathBuf) {
        use std::os::unix::ffi::OsStrExt;
        let parent = tmp();
        let child = parent.path().join(std::ffi::OsStr::from_bytes(raw));
        std::fs::create_dir(&child).expect("create the awkwardly named directory");
        (parent, child)
    }

    #[test]
    fn a_folder_whose_path_cannot_be_sent_refuses_the_drop_before_writing() {
        // BEFORE this check every one of these was ACCEPTED and the file was
        // saved, with a path that does not name it once it reaches a terminal:
        // the line feed is rewritten to a carriage return on the way through, so
        // the token submits instead of naming a file; the escape byte is obeyed
        // by the line editor or by whatever full-screen program is reading; and
        // the invalid UTF-8 came back as "dir\u{fffd}\u{fffd}name", which names
        // nothing at all. None of that is a shell problem, so no way of writing
        // the path protects against it.
        for (label, raw, want) in [
            (
                "a line feed",
                b"dir\nname".as_slice(),
                UnreportablePath::Control,
            ),
            (
                "an escape byte",
                b"dir\x1bname".as_slice(),
                UnreportablePath::Control,
            ),
            (
                "invalid UTF-8",
                b"dir\xff\xfename".as_slice(),
                UnreportablePath::NotUtf8,
            ),
        ] {
            // APFS, the macOS file system, refuses a name that is not UTF-8
            // (EILSEQ), so that row cannot be built on a Mac; the check it
            // reaches runs there in `a_path_that_is_not_utf8_is_refused_as_such`.
            if want == UnreportablePath::NotUtf8 && cfg!(target_os = "macos") {
                continue;
            }
            let (_parent, child) = dir_named(raw);
            let err = DropDir::open(&child)
                .err()
                .unwrap_or_else(|| panic!("a folder with {label} in its path must be refused"));
            assert!(
                matches!(&err, DropDirError::Unreportable(w) if *w == want),
                "{label}: expected {want:?}, got {err:?}"
            );
            assert!(
                std::fs::read_dir(&child).unwrap().next().is_none(),
                "{label}: the refusal must happen before anything is written"
            );
        }
    }

    #[test]
    fn the_folders_that_only_look_awkward_still_work() {
        // The other half of the rule, and the reason the check is about control
        // characters and encoding rather than "unusual characters". A dollar, a
        // backtick, a space and a single quote all reach the agent unchanged,
        // because the path is pasted bare and the receiving CLI takes the whole
        // string rather than splitting it into shell words. Refusing them would
        // break ordinary folders for no safety gain: a worktree path is built
        // from the project's name and routinely contains spaces.
        for name in [
            "with $dollar",
            "with `backtick`",
            "with space",
            "with'quote",
            "with\"double\"",
            "with;semicolon",
        ] {
            let parent = tmp();
            let child = parent.path().join(name);
            std::fs::create_dir(&child).unwrap();
            let pinned = DropDir::open(&child)
                .unwrap_or_else(|e| panic!("{name} must still be usable, got {e}"));
            let saved = save_drop(&pinned, "shot.png", DropNaming::Exact, b"x", "S")
                .unwrap_or_else(|e| panic!("{name} must still save, got {e}"));
            assert!(saved.path.exists(), "{name}: the file must be there");
            assert!(saved.path.to_str().unwrap().contains(name));
        }
    }

    #[test]
    fn a_relative_answer_is_refused_rather_than_read_as_an_option() {
        // Absoluteness was ASSUMED rather than checked. It cannot be constructed
        // through `DropDir::open` on Linux (the path is read back from the
        // handle and is therefore always absolute), so the rule is pinned where
        // it lives instead of being left unstated.
        assert_eq!(
            check_reportable_dir_path(Path::new("relative/dir")),
            Err(UnreportablePath::NotAbsolute)
        );
        assert_eq!(
            check_reportable_dir_path(Path::new("-rf")),
            Err(UnreportablePath::NotAbsolute)
        );
        assert_eq!(
            check_reportable_dir_path(Path::new("/tmp/fine")),
            Ok("/tmp/fine")
        );
    }

    /// Built in memory, so it runs where the file system refuses such names
    /// (macOS): a path that is not UTF-8 cannot be pasted losslessly.
    #[test]
    fn a_path_that_is_not_utf8_is_refused_as_such() {
        use std::os::unix::ffi::OsStrExt;
        assert_eq!(
            check_reportable_dir_path(Path::new(std::ffi::OsStr::from_bytes(b"/tmp/dir\xffname"))),
            Err(UnreportablePath::NotUtf8)
        );
    }

    #[test]
    fn a_folder_removed_while_pinned_is_refused_rather_than_reported() {
        // The handle still writes, and Linux still answers a path for it (with a
        // "(deleted)" marker), but that path names nothing. Verifying the path
        // against the pinned directory is what turns the reported path from a
        // hope into a fact.
        let parent = tmp();
        let child = parent.path().join("gone");
        std::fs::create_dir(&child).unwrap();
        let fd = rustix::fs::open(
            &child,
            OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC,
            Mode::empty(),
        )
        .expect("pin the directory");
        std::fs::remove_dir(&child).unwrap();

        let err = reportable_path_of(&fd, &child)
            .expect_err("a removed folder has no path that names it");
        assert!(
            matches!(
                err,
                DropDirError::Unreportable(UnreportablePath::Unverifiable)
            ),
            "got {err:?}"
        );
    }

    // ── Live working directory ──────────────────────────────────────────────

    #[test]
    fn a_live_process_reports_the_directory_it_is_actually_in() {
        // Proves the discovery is LIVE rather than the spawn directory: the
        // child is started somewhere and then changes directory itself.
        let start = tmp();
        let elsewhere = tmp();
        let target = std::fs::canonicalize(elsewhere.path()).unwrap();

        let mut child = std::process::Command::new("/bin/sh")
            .arg("-c")
            .arg(format!(
                "cd {} && echo ready && read _line",
                crate::shell_quote::single_quote(&target.to_string_lossy())
            ))
            .current_dir(start.path())
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .spawn()
            .expect("spawn sh");

        // Wait for the `cd` to have happened, using the child's own output
        // rather than a sleep, so the state is constructed and not raced for.
        let mut stdout = child.stdout.take().expect("stdout");
        let mut buf = [0u8; 6];
        stdout.read_exact(&mut buf).expect("read ready marker");
        assert_eq!(&buf, b"ready\n");

        let pinned = open_process_cwd(child.id()).expect("read the child's cwd");
        assert_eq!(
            std::fs::canonicalize(pinned.path()).unwrap(),
            target,
            "discovery returned the spawn directory instead of where the process actually is"
        );

        drop(stdout);
        drop(child.stdin.take());
        let _ = child.wait();
    }

    #[test]
    fn the_chain_falls_back_to_the_spawn_directory_when_nothing_answers() {
        let dir = tmp();
        let plan = WorkingDirectory {
            // Both pids are impossible, so neither can answer.
            foreground_pid: Some(0),
            shell_pid: Some(0),
            spawn_dir: dir.path().to_path_buf(),
        };
        let pinned = plan.open().expect("fall back to the spawn dir");
        assert_eq!(
            std::fs::canonicalize(pinned.path()).unwrap(),
            std::fs::canonicalize(dir.path()).unwrap()
        );
    }

    #[test]
    fn the_chain_prefers_the_foreground_process_over_the_shell() {
        // A file handed to a terminal belongs to whatever is reading it right
        // now, not to its suspended parent. Two live processes in two different
        // directories make the preference observable.
        let foreground_dir = tmp();
        let shell_dir = tmp();
        let spawn_dir = tmp();

        let mut foreground = park_in(foreground_dir.path());
        let mut shell = park_in(shell_dir.path());

        let plan = WorkingDirectory {
            foreground_pid: Some(foreground.id()),
            shell_pid: Some(shell.id()),
            spawn_dir: spawn_dir.path().to_path_buf(),
        };
        let pinned = plan.open().expect("open");
        assert_eq!(
            std::fs::canonicalize(pinned.path()).unwrap(),
            std::fs::canonicalize(foreground_dir.path()).unwrap(),
            "the shell's directory won over the foreground process's"
        );

        let _ = foreground.kill();
        let _ = foreground.wait();
        let _ = shell.kill();
        let _ = shell.wait();
    }

    #[test]
    fn a_process_dux_cannot_read_refuses_the_drop_instead_of_writing_elsewhere() {
        // A lookup error must not be discarded and the spawn directory opened
        // unconditionally: a terminal whose shell dux is not allowed to read
        // would then write into the spawn directory and the toast would
        // confidently name it.
        //
        // The seam is the probe, so the two failures are told apart by their
        // MEANING rather than by finding a real process of another user.
        let spawn = tmp();
        let plan = WorkingDirectory {
            foreground_pid: Some(4242),
            shell_pid: Some(4243),
            spawn_dir: spawn.path().to_path_buf(),
        };

        let err = plan
            .open_with(
                |_| {
                    CwdProbe::Failed(DropDirError::io_unnamed(std::io::Error::from(
                        std::io::ErrorKind::PermissionDenied,
                    )))
                },
                |_| ProcessGroup::Members(Vec::new()),
            )
            .expect_err("a process dux is not allowed to read must refuse the drop");
        assert!(
            err.io_error()
                .is_some_and(|e| e.kind() == std::io::ErrorKind::PermissionDenied),
            "got {err:?}"
        );
        assert!(
            std::fs::read_dir(spawn.path()).unwrap().next().is_none(),
            "nothing may be written to the spawn directory on a refusal"
        );

        // And the ONE case that legitimately falls through: the process is
        // genuinely gone, so the next candidate really is the honest answer.
        let pinned = plan
            .open_with(|_| CwdProbe::Gone, |_| ProcessGroup::Members(Vec::new()))
            .expect("a process that is gone falls through to the spawn directory");
        assert_eq!(
            std::fs::canonicalize(pinned.path()).unwrap(),
            std::fs::canonicalize(spawn.path()).unwrap()
        );
    }

    // Reads the real /proc, which exists only on Linux; the pure half of
    // this behavior is pinned by the cross-platform byte-parsing tests.
    #[cfg(target_os = "linux")]
    #[test]
    fn permission_denied_and_not_found_are_told_apart_on_a_real_process() {
        // The seam above is only honest if the REAL probe classifies the same
        // way, so both halves are exercised against real pids. Pid 1 is running
        // and owned by root on any machine dux runs on, so a non-root test
        // process is refused when it looks; a pid that does not exist is Gone.
        //
        // Running as root would make the first half meaningless rather than
        // failing, so it is stated instead of silently passing.
        if rustix::process::geteuid().is_root() {
            eprintln!("SKIPPED: running as root, so /proc/1 is readable and proves nothing");
        } else {
            let denied = open_process_cwd(1).expect_err("root's pid 1 must not be readable");
            assert!(
                denied
                    .io_error()
                    .is_some_and(|e| e.kind() == std::io::ErrorKind::PermissionDenied),
                "expected a permission failure for pid 1, got {denied:?}"
            );
            assert!(
                matches!(probe_process_cwd(1), CwdProbe::Failed(_)),
                "a live process dux cannot read must classify as a refusal, not as gone"
            );
        }

        // A pid the kernel will never hand out: nothing to read, nothing alive.
        assert!(!process_can_answer(0));
        assert!(
            matches!(probe_process_cwd(0), CwdProbe::Gone),
            "a process that does not exist must classify as gone so the chain continues"
        );
    }

    // Linux only: only Linux can list a process group's members, and macOS
    // refuses this drop rather than guessing, which
    // `a_platform_that_cannot_enumerate_the_group_refuses_rather_than_guessing`
    // covers there.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_surviving_group_member_answers_when_the_foreground_leader_has_exited() {
        // A pipeline whose first stage finished is ordinary: the group still owns
        // the terminal, so the shell's directory is NOT where the user is.
        //
        // Constructed rather than raced for. The leader exits immediately; a
        // grandchild in the SAME process group stays alive in another directory,
        // and its own "ready" line is the marker that it got there.
        use std::os::unix::process::CommandExt;

        let member_dir = tmp();
        let shell_dir = tmp();
        let spawn_dir = tmp();
        let member_target = std::fs::canonicalize(member_dir.path()).unwrap();

        let mut leader = std::process::Command::new("/bin/sh")
            .arg("-c")
            .arg(format!(
                "(cd {} && echo ready && exec sleep 300) & exit 0",
                crate::shell_quote::single_quote(&member_target.to_string_lossy())
            ))
            .stdout(std::process::Stdio::piped())
            // A new process group whose id is this child's pid, so killing the
            // leader leaves a group with a dead leader and a live member.
            .process_group(0)
            .spawn()
            .expect("spawn the group leader");
        let pgid = leader.id();
        let mut stdout = leader.stdout.take().expect("stdout");
        let mut buf = [0u8; 6];
        stdout.read_exact(&mut buf).expect("read ready marker");
        assert_eq!(&buf, b"ready\n");
        leader.wait().expect("the leader must exit");

        let mut shell = park_in(shell_dir.path());
        let plan = WorkingDirectory {
            foreground_pid: Some(pgid),
            shell_pid: Some(shell.id()),
            spawn_dir: spawn_dir.path().to_path_buf(),
        };

        let pinned = plan.open().expect("a surviving member must answer");
        assert_eq!(
            std::fs::canonicalize(pinned.path()).unwrap(),
            member_target,
            "the dead leader's group still owns the terminal, so a surviving \
             member's directory is the answer, not the shell's"
        );

        if let Ok(pgid) = i32::try_from(pgid)
            && let Some(pgid) = rustix::process::Pid::from_raw(pgid)
        {
            let _ = rustix::process::kill_process_group(pgid, rustix::process::Signal::KILL);
        }
        let _ = shell.kill();
        let _ = shell.wait();
    }

    // Reads the real /proc, which exists only on Linux; the pure half of
    // this behavior is pinned by the cross-platform byte-parsing tests.
    #[cfg(target_os = "linux")]
    #[test]
    fn an_exited_but_unreaped_process_is_gone_rather_than_alive() {
        // A zombie: the process has exited and nobody has reaped it, so the pid
        // is still allocated (it is holding an exit status for its parent) but
        // there is nothing behind it. On the Linux kernel this was measured on,
        // /proc/<pid>/cwd and /proc/<pid>/ns/mnt both answer ENOENT while
        // kill(pid, 0) SUCCEEDS.
        //
        // So signal 0 cannot tell "gone" from "alive but not ours" here, and a
        // finished process must not be classified CwdProbe::Failed, which refuses
        // the whole drop.
        //
        // The state is CONSTRUCTED, not raced for: the child is never waited
        // on, and the test does not continue until /proc says its state is Z.
        let mut child = std::process::Command::new("/bin/sh")
            .arg("-c")
            .arg("exit 0")
            .spawn()
            .expect("spawn a child that exits at once");
        let pid = child.id();
        wait_until_zombie(pid);

        assert!(
            signal_zero_finds(pid),
            "the premise of the bug: a zombie still answers signal 0"
        );
        assert!(
            process_is_zombie(pid),
            "the state was built wrong: this pid is not a zombie"
        );
        assert!(
            !process_can_answer(pid),
            "an exited-but-unreaped process cannot answer for itself and must \
             read as gone, or the chain refuses instead of continuing"
        );
        assert!(
            matches!(probe_process_cwd(pid), CwdProbe::Gone),
            "a zombie must classify as gone so a surviving group member or the \
             shell gets its turn"
        );

        child.wait().expect("reap the child");
    }

    // Reads the real /proc, which exists only on Linux; the pure half of
    // this behavior is pinned by the cross-platform byte-parsing tests.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_surviving_member_answers_for_a_leader_that_was_never_reaped() {
        // The end-to-end shape of the zombie case, which the existing
        // surviving-group test does not cover: that one calls `wait` on the
        // leader, which is exactly what a terminal's shell does NOT do
        // instantly. The drop must land in the live member's folder, not be
        // refused with an I/O error for the leader.
        use std::os::unix::process::CommandExt;

        let member_dir = tmp();
        let shell_dir = tmp();
        let spawn_dir = tmp();
        let member_target = std::fs::canonicalize(member_dir.path()).unwrap();

        let mut leader = std::process::Command::new("/bin/sh")
            .arg("-c")
            .arg(format!(
                "(cd {} && echo ready && exec sleep 300) & exit 0",
                crate::shell_quote::single_quote(&member_target.to_string_lossy())
            ))
            .stdout(std::process::Stdio::piped())
            .process_group(0)
            .spawn()
            .expect("spawn the group leader");
        let pgid = leader.id();
        let mut stdout = leader.stdout.take().expect("stdout");
        let mut buf = [0u8; 6];
        stdout.read_exact(&mut buf).expect("read ready marker");
        assert_eq!(&buf, b"ready\n");
        // Deliberately NOT reaped, so the leader sits there as a zombie.
        wait_until_zombie(pgid);

        let mut shell = park_in(shell_dir.path());
        let plan = WorkingDirectory {
            foreground_pid: Some(pgid),
            shell_pid: Some(shell.id()),
            spawn_dir: spawn_dir.path().to_path_buf(),
        };

        let pinned = plan
            .open()
            .expect("an unreaped leader must not refuse the drop");
        assert_eq!(
            std::fs::canonicalize(pinned.path()).unwrap(),
            member_target,
            "the leader is finished, so the live member of its group is the answer"
        );

        if let Ok(raw) = i32::try_from(pgid)
            && let Some(raw) = rustix::process::Pid::from_raw(raw)
        {
            let _ = rustix::process::kill_process_group(raw, rustix::process::Signal::KILL);
        }
        let _ = leader.wait();
        let _ = shell.kill();
        let _ = shell.wait();
    }

    /// Block until `pid` is an exited-but-unreaped process, reading the kernel's
    /// own answer rather than sleeping for a guessed interval.
    #[cfg(target_os = "linux")]
    fn wait_until_zombie(pid: u32) {
        for _ in 0..2000 {
            if process_is_zombie(pid) {
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        panic!("process {pid} never became a zombie");
    }

    #[test]
    fn a_group_scan_that_could_not_read_a_process_is_not_an_empty_group() {
        // A scan that cannot fully inspect a group must not come back as an
        // EMPTY group, which the chain reads as "the whole job ended" and falls
        // through to the shell.
        //
        // The classification is a pure function because a real unreadable
        // /proc/<pid>/stat cannot be built here: the file is world-readable, and
        // the kernel's own way of hiding a process (hidepid) removes the whole
        // directory from the listing instead, which is a different thing.
        assert_eq!(
            group_scan_step(Ok(b"1 (sh) S 0 4242 0".to_vec()), 4242),
            ScanEntry::Member
        );
        assert_eq!(
            group_scan_step(Ok(b"1 (sh) S 0 7 0".to_vec()), 4242),
            ScanEntry::NotAMember
        );
        // A process name is a filename, and a filename is BYTES. An ordinary,
        // legal name that is not valid UTF-8 must be stepped over like any
        // other, not read as "could not inspect this process": doing that
        // marked the whole scan incomplete and refused an ordinary drop.
        assert_eq!(
            group_scan_step(Ok(b"1 (sh\xffell) S 0 4242 0".to_vec()), 4242),
            ScanEntry::Member
        );
        assert_eq!(
            group_scan_step(Ok(b"1 (sh\xffell) S 0 7 0".to_vec()), 4242),
            ScanEntry::NotAMember
        );
        // And a name holding the delimiters themselves still parses, which is
        // why the LAST `)` is the split point.
        assert_eq!(
            group_scan_step(Ok(b"1 (od(d )na\xffme) S 0 4242 0".to_vec()), 4242),
            ScanEntry::Member
        );
        // Gone between listing /proc and reading its stat: ordinary churn, and a
        // FACT about the world (it is not in the group any more), so it must not
        // spoil the scan.
        assert_eq!(
            group_scan_step(
                Err(std::io::Error::from(std::io::ErrorKind::NotFound)),
                4242
            ),
            ScanEntry::NotAMember
        );
        // Anything else is an inability to LOOK, never a fact.
        assert_eq!(
            group_scan_step(
                Err(std::io::Error::from(std::io::ErrorKind::PermissionDenied)),
                4242
            ),
            ScanEntry::Unreadable
        );
        // Present, readable, and not something this code can parse. Also an
        // inability to look.
        assert_eq!(
            group_scan_step(Ok(b"nonsense with no paren".to_vec()), 4242),
            ScanEntry::Unreadable
        );
    }

    #[cfg(target_os = "linux")]
    // Reads the real /proc, which exists only on Linux; the pure half of
    // this behavior is pinned by the cross-platform byte-parsing tests.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_process_reaped_between_the_open_and_the_read_is_not_a_member() {
        // The production read is `std::fs::read`, which OPENS and then READS,
        // and procfs resolves the task at READ time. So a process reaped in
        // between opens perfectly and then fails, and the errno is ESRCH rather
        // than the ENOENT the case above covers. Rust has no `ErrorKind` for
        // ESRCH, so it arrives as `Uncategorized` and was classified as "dux
        // could not look", which marked the whole scan INCOMPLETE and refused a
        // perfectly ordinary drop because some unrelated program on the machine
        // happened to exit while dux was scanning.
        //
        // The window is held open with a real dependency rather than provoked
        // with load: open a live child's stat, reap the child, then read the
        // handle already held. That is exactly the production window, made
        // deterministic. The errno is taken from the KERNEL here rather than
        // written down, so this test cannot pass by agreeing with a constant
        // that is wrong.
        let mut child = std::process::Command::new("/bin/sh")
            .arg("-c")
            .arg("exit 0")
            .spawn()
            .expect("spawn a short-lived child");
        let pid = child.id();
        let mut file = std::fs::File::open(format!("/proc/{pid}/stat")).expect("open a live stat");
        child.wait().expect("reap the child");

        let mut buf = Vec::new();
        let err = file
            .read_to_end(&mut buf)
            .expect_err("a reaped process's stat must stop reading");
        assert_ne!(
            err.kind(),
            std::io::ErrorKind::NotFound,
            "if this ever becomes NotFound the case above already covers it and \
             this test is no longer about anything; got {err:?}"
        );
        assert_eq!(
            group_scan_step(Err(err), 4242),
            ScanEntry::NotAMember,
            "a process that exited is a FACT about the world, not an inability \
             to look at it"
        );
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_stat_line_is_parsed_out_of_its_bytes() {
        // The state letter and the group id are both ASCII; only the name
        // between them is arbitrary bytes. Pinning the parser directly, because
        // this is where reading the file as text lost both answers at once.
        assert_eq!(stat_process_state(b"1 (sh) Z 0 4242 0"), Some(b'Z'));
        assert_eq!(stat_process_state(b"1 (sh\xffell) Z 0 4242 0"), Some(b'Z'));
        assert_eq!(stat_process_state(b"1 (sh\xffell) S 0 4242 0"), Some(b'S'));
        assert_eq!(stat_process_group(b"1 (sh\xffell) Z 0 4242 0"), Some(4242));
        // A name carrying the delimiter, with and without valid text in it.
        assert_eq!(stat_process_state(b"1 (od)d) Z 0 7 0"), Some(b'Z'));
        assert_eq!(stat_process_group(b"1 (od)d\xff) Z 0 7 0"), Some(7));
        // Nothing to parse is None, never a guess.
        assert_eq!(stat_process_state(b"no paren here"), None);
        assert_eq!(stat_process_group(b"no paren here"), None);
        assert_eq!(stat_process_state(b"1 (sh)"), None);
        assert_eq!(stat_process_group(b"1 (sh) Z 0"), None);
    }

    #[test]
    fn an_incomplete_group_scan_refuses_instead_of_falling_through_to_the_shell() {
        // The whole point of carrying the difference: an empty INCOMPLETE scan
        // must refuse exactly as an unreadable directory does, while an empty
        // COMPLETE scan still lets the shell answer.
        let spawn = tmp();
        let shell_dir = tmp();
        let mut shell = park_in(shell_dir.path());
        let plan = WorkingDirectory {
            foreground_pid: Some(4242),
            shell_pid: Some(shell.id()),
            spawn_dir: spawn.path().to_path_buf(),
        };
        let probe = |pid: u32| {
            if pid == 4242 {
                CwdProbe::Gone
            } else {
                probe_process_cwd(pid)
            }
        };

        let err = plan
            .open_with(probe, |_| ProcessGroup::Incomplete(Vec::new()))
            .expect_err("a group dux could not fully inspect must refuse");
        assert!(
            matches!(err, DropDirError::ForegroundGroupUnreadable),
            "got {err:?}"
        );
        assert!(
            std::fs::read_dir(spawn.path()).unwrap().next().is_none(),
            "nothing may be written on a refusal"
        );

        // And a member that DID answer still answers: an incomplete scan is only
        // a refusal when nothing in it could tell us where the job is.
        let member_dir = tmp();
        let mut member = park_in(member_dir.path());
        let member_pid = member.id();
        let pinned = plan
            .open_with(probe, move |_| ProcessGroup::Incomplete(vec![member_pid]))
            .expect("a member that answered is an answer");
        assert_eq!(
            std::fs::canonicalize(pinned.path()).unwrap(),
            std::fs::canonicalize(member_dir.path()).unwrap()
        );

        let _ = member.kill();
        let _ = member.wait();
        let _ = shell.kill();
        let _ = shell.wait();
    }

    // Reads the real /proc, which exists only on Linux; the pure half of
    // this behavior is pinned by the cross-platform byte-parsing tests.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_real_group_scan_finds_a_live_member() {
        // The pure classifier above is only honest if the real scan agrees, so
        // the ordinary case is exercised against real processes: a member in a
        // group of its own must be found.
        //
        // The scan reads every process on the machine, so whether it calls
        // itself complete is a fact about the MACHINE at that instant: any
        // unrelated program dux cannot inspect makes it incomplete, and nothing
        // here owns those. So the verdict is read for the member rather than
        // for the completeness flag, which is what the pure tests pin.
        use std::os::unix::process::CommandExt;

        let dir = tmp();
        let mut child = std::process::Command::new("/bin/sh")
            .arg("-c")
            .arg("echo ready && read _line")
            .current_dir(dir.path())
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .process_group(0)
            .spawn()
            .expect("spawn sh in its own group");
        let mut stdout = child.stdout.take().expect("stdout");
        let mut buf = [0u8; 6];
        stdout.read_exact(&mut buf).expect("read ready marker");

        // The child IS the leader of its own group, and the leader is excluded,
        // so the group reads as complete and empty. A grandchild joins it.
        let mut inner = std::process::Command::new("/bin/sh")
            .arg("-c")
            .arg("echo ready && read _line")
            .current_dir(dir.path())
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .process_group(child.id().cast_signed())
            .spawn()
            .expect("spawn a second member of the same group");
        let mut inner_out = inner.stdout.take().expect("stdout");
        inner_out.read_exact(&mut buf).expect("read ready marker");

        let found = match process_group_members(child.id()) {
            ProcessGroup::Members(pids) | ProcessGroup::Incomplete(pids) => pids,
            ProcessGroup::Unknown => {
                panic!("Linux enumerates the group from /proc, so it must answer here")
            }
        };
        assert!(
            found.contains(&inner.id()),
            "the live member {} was not found in {found:?}",
            inner.id()
        );
        assert_eq!(
            scan_entry(inner.id(), child.id()),
            ScanEntry::Member,
            "the production classifier must read the live member as one"
        );

        let _ = inner.kill();
        let _ = inner.wait();
        let _ = child.kill();
        let _ = child.wait();
    }

    #[test]
    fn a_platform_that_cannot_enumerate_the_group_refuses_rather_than_guessing() {
        // "Prefer a surviving member, or refuse." A platform with no way to list
        // the group takes the second branch: falling through to the shell would
        // be the same guess this whole rule exists to stop, and it is the branch
        // every non-Linux build takes.
        let spawn = tmp();
        let shell_dir = tmp();
        let mut shell = park_in(shell_dir.path());
        let plan = WorkingDirectory {
            foreground_pid: Some(4242),
            shell_pid: Some(shell.id()),
            spawn_dir: spawn.path().to_path_buf(),
        };
        let err = plan
            .open_with(
                |pid| {
                    if pid == 4242 {
                        CwdProbe::Gone
                    } else {
                        probe_process_cwd(pid)
                    }
                },
                |_| ProcessGroup::Unknown,
            )
            .expect_err("an unreadable foreground group must refuse");
        assert!(
            matches!(err, DropDirError::ForegroundGroupUnreadable),
            "got {err:?}"
        );
        let _ = shell.kill();
        let _ = shell.wait();
    }

    #[test]
    fn a_group_that_is_entirely_gone_lets_the_shell_answer() {
        // The other side of the same rule: when every member really has exited,
        // the foreground job ended and the shell IS the honest next answer. Only
        // "cannot tell" refuses.
        let spawn = tmp();
        let shell_dir = tmp();
        let mut shell = park_in(shell_dir.path());
        let plan = WorkingDirectory {
            foreground_pid: Some(4242),
            shell_pid: Some(shell.id()),
            spawn_dir: spawn.path().to_path_buf(),
        };
        let pinned = plan
            .open_with(
                |pid| {
                    if pid == 4242 {
                        CwdProbe::Gone
                    } else {
                        probe_process_cwd(pid)
                    }
                },
                |_| ProcessGroup::Members(Vec::new()),
            )
            .expect("the shell answers once the whole group is gone");
        assert_eq!(
            std::fs::canonicalize(pinned.path()).unwrap(),
            std::fs::canonicalize(shell_dir.path()).unwrap()
        );
        let _ = shell.kill();
        let _ = shell.wait();
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_process_in_our_own_mount_namespace_is_not_refused() {
        // The namespace check must not fire on the ordinary case, which is every
        // terminal dux spawns. A child of this process shares our namespace, so
        // it has to be readable; a pid that is gone must report GONE rather than
        // a namespace complaint, or the chain would refuse instead of continuing.
        let dir = tmp();
        let mut child = park_in(dir.path());
        assert!(
            shares_our_mount_namespace(child.id()).expect("read the child's namespace"),
            "a child of this process shares its mount namespace"
        );
        assert!(open_process_cwd(child.id()).is_ok());
        let _ = child.kill();
        let _ = child.wait();

        let err = shares_our_mount_namespace(0).expect_err("pid 0 has no namespace link");
        assert!(
            err.io_error()
                .is_some_and(|e| e.kind() == std::io::ErrorKind::NotFound),
            "a missing process must surface as NotFound so the chain can continue, got {err:?}"
        );
    }

    /// A path that runs `/bin/sh` under a name whose bytes are NOT valid UTF-8.
    ///
    /// A filename on Linux is a byte string, so this is an ordinary, legal name
    /// rather than a hostile one. The kernel copies the basename of the path
    /// handed to `execve` into the process's `comm`, which is what
    /// `/proc/<pid>/stat` prints between parentheses, so a process started this
    /// way has a stat line that no text decoder can read. Six bytes, so it
    /// survives `comm`'s 15-byte limit with the invalid byte still inside.
    ///
    /// A SYMLINK rather than a copy: `comm` comes from the path as given and not
    /// from what it resolves to, and copying an executable makes the exec race
    /// with any other thread that forked while the copy's write handle was open
    /// (the kernel reports `ETXTBSY`). Nothing here writes to an executable.
    #[cfg(target_os = "linux")]
    fn odd_named_shell(dir: &Path) -> PathBuf {
        use std::os::unix::ffi::OsStrExt;
        let path = dir.join(std::ffi::OsStr::from_bytes(b"sh\xffell"));
        std::os::unix::fs::symlink("/bin/sh", &path).expect("link /bin/sh to an odd name");
        path
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_finished_process_whose_name_is_not_text_still_reads_as_gone() {
        // The zombie check read /proc/<pid>/stat as TEXT. A process name is
        // bytes, so a perfectly legal executable name can make that read fail
        // outright, and a failed read left the signal-0 answer standing: a
        // process that had FINISHED classified as alive-but-unreadable, which
        // refuses the drop.
        let dir = tmp();
        let program = odd_named_shell(dir.path());
        let mut child = std::process::Command::new(&program)
            .arg("-c")
            .arg("exit 0")
            .spawn()
            .expect("spawn a child whose name is not valid UTF-8");
        let pid = child.id();

        // The premise, asserted rather than assumed: this stat line really is
        // unreadable as text, and really does say Z.
        for _ in 0..2000 {
            let raw = std::fs::read(format!("/proc/{pid}/stat")).expect("read stat as bytes");
            if raw[raw.iter().rposition(|&b| b == b')').expect("comm") + 1..].contains(&b'Z') {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        assert!(
            std::fs::read_to_string(format!("/proc/{pid}/stat")).is_err(),
            "the premise of this test: the process name is not valid text"
        );

        assert!(
            process_is_zombie(pid),
            "an unreadable-as-text stat line still says Z, and the state must be \
             read out of the bytes"
        );
        assert!(
            !process_can_answer(pid),
            "a finished process cannot answer for itself, whatever it is called"
        );
        assert!(
            matches!(probe_process_cwd(pid), CwdProbe::Gone),
            "it must classify as gone so the chain continues instead of refusing"
        );

        child.wait().expect("reap the child");
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn an_unrelated_process_with_an_odd_name_does_not_refuse_an_ordinary_drop() {
        // The group scan reads EVERY process on the machine. Reading each stat
        // as text meant one unrelated process anywhere whose name is not valid
        // UTF-8 made a read fail, which counted as "could not inspect", which
        // marked the whole scan INCOMPLETE, which refuses the drop. Somebody
        // else's oddly named program must not be able to do that.
        let dir = tmp();
        let program = odd_named_shell(dir.path());
        let mut odd = std::process::Command::new(&program)
            .arg("-c")
            .arg("echo ready && read _line")
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .spawn()
            .expect("spawn a live process whose name is not valid UTF-8");
        let mut odd_out = odd.stdout.take().expect("stdout");
        let mut buf = [0u8; 6];
        odd_out.read_exact(&mut buf).expect("read ready marker");

        assert_eq!(
            scan_entry(odd.id(), 4242),
            ScanEntry::NotAMember,
            "a process dux CAN read must be classified rather than spoil the \
             scan, and pid {} is alive",
            odd.id()
        );
        if let ProcessGroup::Unknown = process_group_members(4242) {
            panic!("Linux enumerates the group from /proc, so it must answer here");
        }

        // And end to end: the foreground job has genuinely ended, so the shell
        // is the honest answer and the drop must land there.
        let spawn = tmp();
        let shell_dir = tmp();
        let mut shell = park_in(shell_dir.path());
        let plan = WorkingDirectory {
            foreground_pid: Some(4242),
            shell_pid: Some(shell.id()),
            spawn_dir: spawn.path().to_path_buf(),
        };
        let odd_pid = odd.id();
        let pinned = plan
            .open_with(
                |pid| {
                    if pid == 4242 {
                        CwdProbe::Gone
                    } else {
                        probe_process_cwd(pid)
                    }
                },
                // The real scan over the whole machine, narrowed to the one
                // process this test owns: every other program on the machine is
                // noise that would make the drop refuse for reasons that have
                // nothing to do with the name.
                move |pgid| match scan_entry(odd_pid, pgid) {
                    ScanEntry::Member => ProcessGroup::Members(vec![odd_pid]),
                    ScanEntry::NotAMember => ProcessGroup::Members(Vec::new()),
                    ScanEntry::Unreadable => ProcessGroup::Incomplete(Vec::new()),
                },
            )
            .expect("an unrelated odd name must not refuse the drop");
        assert_eq!(
            std::fs::canonicalize(pinned.path()).unwrap(),
            std::fs::canonicalize(shell_dir.path()).unwrap()
        );

        let _ = shell.kill();
        let _ = shell.wait();
        let _ = odd.kill();
        let _ = odd.wait();
    }

    /// Classify one live process the way the production scan does, straight
    /// from its own `/proc` entry rather than through a walk of the machine.
    #[cfg(target_os = "linux")]
    #[expect(
        clippy::similar_names,
        reason = "pid, ppid and pgid are the process table's own names for these ids"
    )]
    fn scan_entry(pid: u32, pgid: u32) -> ScanEntry {
        group_scan_step(std::fs::read(format!("/proc/{pid}/stat")), pgid)
    }

    /// Start a process that sits in `dir` until it is killed, and wait until it
    /// has actually got there. Deterministic: the marker is the child's own
    /// output, not a sleep.
    fn park_in(dir: &Path) -> std::process::Child {
        let mut child = std::process::Command::new("/bin/sh")
            .arg("-c")
            .arg("echo ready && read _line")
            .current_dir(dir)
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .spawn()
            .expect("spawn sh");
        let mut stdout = child.stdout.take().expect("stdout");
        let mut buf = [0u8; 6];
        stdout.read_exact(&mut buf).expect("read ready marker");
        child.stdout = Some(stdout);
        child
    }

    // ── A working directory is bytes, and bytes are what a path is ───────────

    /// A directory whose name is not valid UTF-8 is read back with its exact
    /// bytes: nothing decodes, escapes or replaces them on the way.
    /// The decode macOS reads a working directory with keeps bytes that are
    /// not UTF-8 exactly, and stops at the terminator. Built in memory.
    #[test]
    fn a_working_directory_buffer_that_is_not_utf8_is_decoded_exactly() {
        use std::os::unix::ffi::OsStrExt;
        let path = path_from_nul_terminated(b"/tmp/od\xffd\0left over").expect("a path");
        assert_eq!(path.as_os_str().as_bytes(), b"/tmp/od\xffd");
        assert_eq!(path_from_nul_terminated(b"\0"), None, "an empty answer");
        assert_eq!(path_from_nul_terminated(b"/no/end"), None, "no terminator");
    }

    // Linux only: APFS, the macOS file system, refuses a name that is not
    // UTF-8 (EILSEQ), so this fixture cannot be built on a Mac. The decode
    // macOS uses runs there in
    // `a_working_directory_buffer_that_is_not_utf8_is_decoded_exactly`.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_working_directory_that_is_not_valid_utf8_is_read_back_exactly() {
        use std::os::unix::ffi::{OsStrExt, OsStringExt};
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp
            .path()
            .join(std::ffi::OsString::from_vec(b"od\xffd".to_vec()));
        std::fs::create_dir_all(&dir).unwrap();
        let dir = dir.canonicalize().unwrap();
        let mut child = std::process::Command::new("sleep")
            .arg("30")
            .current_dir(&dir)
            .spawn()
            .unwrap();
        let report = process_cwds(&[child.id()]);
        let _ = child.kill();
        let _ = child.wait();
        let found = report.found.get(&child.id()).expect("read");
        assert_eq!(found.as_os_str().as_bytes(), dir.as_os_str().as_bytes());
        assert!(found.to_str().is_none(), "the name really is not UTF-8");
    }
}

#[cfg(test)]
mod independent_path_safety_check {
    use super::*;
    use std::os::unix::ffi::OsStrExt;

    /// A path dux cannot paste losslessly must be refused BEFORE anything is
    /// written. Saving a file and handing back a reference that names something
    /// else is worse than refusing the drop.
    #[test]
    fn a_directory_dux_cannot_name_is_refused_before_writing() {
        let root = tempfile::tempdir().expect("tempdir");
        for raw in [
            b"dir\nname".as_slice(),
            b"dir\x1bname".as_slice(),
            b"dir\xffname".as_slice(),
        ] {
            // APFS, the macOS file system, refuses a name that is not UTF-8
            // (EILSEQ), so that row cannot be built on a Mac; the check it
            // reaches runs there in
            // `tests::a_path_that_is_not_utf8_is_refused_as_such`.
            if std::str::from_utf8(raw).is_err() && cfg!(target_os = "macos") {
                continue;
            }
            let name = std::ffi::OsStr::from_bytes(raw);
            let dir = root.path().join(name);
            std::fs::create_dir(&dir).expect("create dir");
            let opened = DropDir::open(&dir);
            assert!(
                opened.is_err(),
                "must refuse a directory it cannot name: {dir:?}"
            );
            assert!(
                std::fs::read_dir(&dir).expect("read").next().is_none(),
                "and must not have written anything into it"
            );
        }
    }

    /// Awkward but SAFE directory shapes must keep working, or the refusal has
    /// over-corrected into refusing ordinary directories.
    #[test]
    fn ordinary_awkward_directories_still_work() {
        let root = tempfile::tempdir().expect("tempdir");
        for name in [
            "has space",
            "has$dollar",
            "has`backtick",
            "has'quote",
            "has(parens)",
        ] {
            let dir = root.path().join(name);
            std::fs::create_dir(&dir).expect("create dir");
            assert!(DropDir::open(&dir).is_ok(), "must still accept {name:?}");
        }
    }
}

#[cfg(test)]
mod uploads_dir {
    use super::*;

    fn worktree() -> tempfile::TempDir {
        tempfile::tempdir().expect("worktree")
    }

    #[test]
    fn the_upload_directory_is_created_with_its_parents_and_a_self_ignoring_gitignore() {
        let wt = worktree();
        let dir = DropDir::open_uploads(wt.path(), ".dux/uploads", UploadGitignore::Write)
            .expect("open uploads");

        let expected = wt.path().join(".dux").join("uploads");
        assert_eq!(
            std::fs::canonicalize(dir.path()).unwrap(),
            std::fs::canonicalize(&expected).unwrap(),
            "the pinned directory must be the configured one, parents and all"
        );
        // A single `*` is what makes the directory invisible to git INCLUDING
        // the ignore file itself; anything else leaves the user with untracked
        // files to discard by hand, which is the whole problem being solved.
        assert_eq!(
            std::fs::read_to_string(expected.join(".gitignore")).unwrap(),
            "*\n"
        );
    }

    #[test]
    fn write_gitignore_false_creates_the_directory_and_nothing_else() {
        // The opt-out is for a user who INTENDS to commit what they drop, so
        // the directory still has to exist and the file must stay visible.
        let wt = worktree();
        let dir = DropDir::open_uploads(wt.path(), ".dux/uploads", UploadGitignore::Skip)
            .expect("open uploads");
        assert!(dir.path().is_dir());
        assert!(
            !wt.path().join(".dux/uploads/.gitignore").exists(),
            "no .gitignore may be written when the setting is off"
        );
    }

    #[test]
    fn an_existing_gitignore_is_never_overwritten() {
        // The user's own ignore rules win. Rewriting them would silently change
        // what git reports in a directory dux does not own the contents of.
        let wt = worktree();
        let uploads = wt.path().join("uploads");
        std::fs::create_dir_all(&uploads).unwrap();
        std::fs::write(uploads.join(".gitignore"), "!keep-me\n").unwrap();

        DropDir::open_uploads(wt.path(), "uploads", UploadGitignore::Write).expect("open uploads");

        assert_eq!(
            std::fs::read_to_string(uploads.join(".gitignore")).unwrap(),
            "!keep-me\n"
        );
    }

    #[test]
    fn creating_the_upload_directory_twice_changes_nothing() {
        // Every upload calls this, so it has to be idempotent: the second call
        // must not fail, must not move the directory, and must not disturb a
        // file already sitting in it.
        let wt = worktree();
        let first = DropDir::open_uploads(wt.path(), ".dux/uploads", UploadGitignore::Write)
            .expect("first");
        std::fs::write(first.path().join("already-here.png"), b"x").unwrap();

        let second = DropDir::open_uploads(wt.path(), ".dux/uploads", UploadGitignore::Write)
            .expect("second");

        assert_eq!(first.path(), second.path());
        assert_eq!(
            std::fs::read(second.path().join("already-here.png")).unwrap(),
            b"x"
        );
        assert_eq!(
            std::fs::read_to_string(second.path().join(".gitignore")).unwrap(),
            "*\n"
        );
    }

    #[test]
    fn a_deleted_gitignore_is_written_again_by_the_next_upload() {
        // The headline reason the seeding runs on EVERY upload rather than only
        // on the mkdir that created the directory. Without this the setting
        // would be true of the folder's first moment and of nothing after it:
        // delete the file (or turn the setting on for a folder created while it
        // was off) and every upload from then on would be visible to git while
        // the config still said otherwise.
        let wt = worktree();
        let first = DropDir::open_uploads(wt.path(), ".dux/uploads", UploadGitignore::Write)
            .expect("first");
        let ignore = first.path().join(".gitignore");
        std::fs::remove_file(&ignore).expect("remove the ignore file");

        DropDir::open_uploads(wt.path(), ".dux/uploads", UploadGitignore::Write).expect("second");

        assert_eq!(std::fs::read_to_string(&ignore).unwrap(), UPLOADS_GITIGNORE);
    }

    #[test]
    fn a_directory_created_while_the_setting_was_off_is_repaired_when_it_is_turned_on() {
        // The same repair from the other direction, and the one a user actually
        // hits: they dropped a file with `upload_write_gitignore = false`, saw
        // the untracked screenshot, and turned the setting on.
        let wt = worktree();
        let first =
            DropDir::open_uploads(wt.path(), "uploads", UploadGitignore::Skip).expect("first");
        assert!(!first.path().join(".gitignore").exists());

        let second =
            DropDir::open_uploads(wt.path(), "uploads", UploadGitignore::Write).expect("second");

        assert_eq!(
            std::fs::read_to_string(second.path().join(".gitignore")).unwrap(),
            UPLOADS_GITIGNORE
        );
    }

    #[test]
    fn two_concurrent_opens_both_succeed_and_leave_exactly_one_gitignore() {
        // Two files dropped at once really do race here: `mkdirat` may report
        // EEXIST to the loser and both writers reach for the same `.gitignore`.
        // `O_CREAT | O_EXCL` is what makes that safe, and the observable proof
        // is the file's CONTENT: a second writer appending or truncating would
        // leave something other than one copy of the ignore rule behind.
        let wt = worktree();
        let root = wt.path().to_path_buf();
        let barrier = std::sync::Arc::new(std::sync::Barrier::new(2));

        let handles: Vec<_> = (0..2)
            .map(|_| {
                let root = root.clone();
                let barrier = std::sync::Arc::clone(&barrier);
                std::thread::spawn(move || {
                    barrier.wait();
                    DropDir::open_uploads(&root, ".dux/uploads", UploadGitignore::Write)
                        .map(|dir| dir.path().to_path_buf())
                })
            })
            .collect();

        let paths: Vec<PathBuf> = handles
            .into_iter()
            .map(|h| h.join().expect("thread").expect("open uploads"))
            .collect();

        assert_eq!(paths[0], paths[1], "both must pin the same directory");
        assert_eq!(
            std::fs::read_to_string(paths[0].join(".gitignore")).unwrap(),
            UPLOADS_GITIGNORE,
            "exactly one writer may have written it"
        );
    }

    #[test]
    fn a_symlinked_component_is_refused_rather_than_followed() {
        // The one way a relative, traversal-free upload directory could still
        // land outside the worktree. The shape check in `config` cannot see it;
        // this walk is what actually stops it.
        let wt = worktree();
        let outside = tempfile::tempdir().expect("outside");
        std::os::unix::fs::symlink(outside.path(), wt.path().join(".dux")).unwrap();

        let err = DropDir::open_uploads(wt.path(), ".dux/uploads", UploadGitignore::Write)
            .expect_err("a symlinked component must be refused");
        assert!(
            matches!(&err, DropDirError::UploadPathBlocked { component } if component == ".dux"),
            "got {err:?}"
        );
        assert!(
            !outside.path().join("uploads").exists(),
            "nothing may be created on the other side of the link"
        );
    }

    #[test]
    fn a_file_sitting_where_a_component_should_be_is_refused() {
        // Not a security hazard like the symlink, but the same answer: dux did
        // not create that file and must not write around it silently.
        let wt = worktree();
        std::fs::write(wt.path().join(".dux"), b"not a directory").unwrap();

        let err = DropDir::open_uploads(wt.path(), ".dux/uploads", UploadGitignore::Write)
            .expect_err("a file in the way must be refused");
        assert!(
            matches!(&err, DropDirError::UploadPathBlocked { component } if component == ".dux"),
            "got {err:?}"
        );
    }

    #[test]
    fn a_saved_upload_lands_in_the_upload_directory_and_inside_the_worktree() {
        // The end-to-end shape the route depends on: the pinned handle is a
        // normal drop destination, so the existing save path works unchanged,
        // and the file is still inside the worktree so the Changes pane refresh
        // check keeps answering yes.
        let wt = worktree();
        let dir = DropDir::open_uploads(wt.path(), ".dux/uploads", UploadGitignore::Write)
            .expect("open uploads");
        let saved = save_drop(
            &dir,
            "shot.png",
            DropNaming::Slugified,
            b"png",
            "20260809-120000",
        )
        .expect("save");

        assert_eq!(
            saved.path.parent().unwrap(),
            dir.path(),
            "the file must land in the upload directory"
        );
        assert!(saved_file_is_within(wt.path(), &saved.path));
    }
}

/// The OTHER intent: a file dropped onto the editor's file tree is "add this to
/// my project", so it lands in the tree directory the user dropped on, as an
/// ordinary visible file. Everything about naming, collisions and symlinks is
/// the upload path's, unchanged; the only new thing is WHERE, and the guards on
/// getting there.
#[cfg(test)]
mod tree_drop_dir {
    use super::*;

    fn worktree() -> tempfile::TempDir {
        tempfile::tempdir().expect("worktree")
    }

    #[test]
    fn an_empty_relative_path_pins_the_worktree_root() {
        // Dropping on empty tree space targets the root, and the root is
        // spelled as the empty string on the wire.
        let wt = worktree();
        let dir = DropDir::open_tree_dir(wt.path(), "").expect("open root");
        assert_eq!(
            std::fs::canonicalize(dir.path()).unwrap(),
            std::fs::canonicalize(wt.path()).unwrap()
        );
    }

    #[test]
    fn an_existing_subdirectory_is_pinned() {
        let wt = worktree();
        std::fs::create_dir_all(wt.path().join("src/ui")).unwrap();
        let dir = DropDir::open_tree_dir(wt.path(), "src/ui").expect("open src/ui");
        assert_eq!(
            std::fs::canonicalize(dir.path()).unwrap(),
            std::fs::canonicalize(wt.path().join("src/ui")).unwrap()
        );
    }

    #[test]
    fn a_missing_directory_is_refused_and_never_created() {
        // The editor's tree only shows directories that exist, so a missing one
        // means the tree is stale or the request was made up. Creating it would
        // put a folder in the user's project they never asked for, which is the
        // opposite of what `open_uploads` is allowed to do and why this is a
        // different function rather than a flag on that one.
        //
        // The variant is asserted rather than just "some error", because a bare
        // `Io` here is what produced the raw `No such file or directory (os
        // error 2)` the user was shown: an errno is not a sentence, and every
        // other refusal on this path is written in the user's words.
        let wt = worktree();
        let err = DropDir::open_tree_dir(wt.path(), "nope/deeper").expect_err("must refuse");
        assert!(
            matches!(&err, DropDirError::TreeDirMissing { component } if component == "nope"),
            "got {err:?}"
        );
        let message = err.to_string();
        assert!(
            message.contains("nope") && message.contains("nothing was saved"),
            "the refusal must name the folder in the user's words: {message}"
        );
        assert!(
            !message.contains("os error"),
            "an errno is not a sentence: {message}"
        );
        assert!(!wt.path().join("nope").exists());
    }

    /// A control character in a DIRECTORY NAME is legal on both supported
    /// platforms and the file tree will happily show such a folder, so dropping
    /// into it must work.
    ///
    /// It did not: this destination inherited `reportable_path_of`, whose
    /// checks exist because the pane drop SENDS the path to a terminal, where a
    /// line feed submits and an escape byte is obeyed. A tree drop sends the
    /// path nowhere at all, so the requirement does not apply to it and the
    /// refusal it produced ("so the path could not be sent to the terminal")
    /// described something that was never going to happen.
    ///
    /// What is deliberately KEPT from that function is the identity check, that
    /// the path still names the pinned directory. That one is about correctness
    /// rather than about the terminal.
    #[test]
    fn a_directory_whose_name_holds_a_control_character_still_accepts_a_drop() {
        let wt = worktree();
        std::fs::create_dir(wt.path().join("we\nird")).unwrap();
        let dir = DropDir::open_tree_dir(wt.path(), "we\nird").expect("open the odd folder");
        let saved = save_drop(
            &dir,
            "logo.png",
            DropNaming::Exact,
            b"png",
            "20260809-120000",
        )
        .expect("save");
        // The saved path is the folder as the filesystem resolves it, which
        // differs from the spelling the test built when the temporary folder
        // sits behind a symbolic link (macOS).
        assert_eq!(
            saved.path,
            wt.path().canonicalize().unwrap().join("we\nird/logo.png")
        );
        assert_eq!(std::fs::read(&saved.path).unwrap(), b"png");
    }

    #[test]
    fn a_traversing_directory_is_refused() {
        let wt = worktree();
        for bad in ["..", "../outside", "src/../..", "/etc", "src/./x"] {
            let Err(err) = DropDir::open_tree_dir(wt.path(), bad) else {
                panic!("{bad} must be refused");
            };
            assert!(
                matches!(err, DropDirError::TreeDirRefused(TreeDirError::Traversal)),
                "{bad}: got {err:?}"
            );
        }
    }

    #[test]
    fn the_git_directory_is_refused() {
        let wt = worktree();
        std::fs::create_dir_all(wt.path().join(".git/hooks")).unwrap();
        for bad in [".git", ".git/hooks", ".GIT"] {
            let err = DropDir::open_tree_dir(wt.path(), bad).expect_err("must refuse");
            assert!(
                matches!(
                    err,
                    DropDirError::TreeDirRefused(TreeDirError::GitDirectory)
                ),
                "{bad}: got {err:?}"
            );
        }
    }

    #[test]
    fn a_symlinked_component_is_refused_rather_than_followed() {
        // Same property the upload walk has, and the reason is the same: a
        // symlink is how a relative, traversal-free directory still lands
        // outside the worktree.
        let wt = worktree();
        let outside = tempfile::tempdir().expect("outside");
        std::fs::create_dir(outside.path().join("inner")).unwrap();
        std::os::unix::fs::symlink(outside.path(), wt.path().join("escape")).unwrap();

        let err = DropDir::open_tree_dir(wt.path(), "escape/inner").expect_err("must refuse");
        assert!(
            matches!(&err, DropDirError::TreePathBlocked { component } if component == "escape"),
            "got {err:?}"
        );
    }

    #[test]
    fn a_saved_file_is_visible_to_git_and_carries_no_gitignore() {
        // The whole point of this destination: an ORDINARY file. Nothing may be
        // written to hide it, which is exactly what the agent-uploads walk does
        // and must not happen here.
        let wt = worktree();
        std::fs::create_dir(wt.path().join("assets")).unwrap();
        let dir = DropDir::open_tree_dir(wt.path(), "assets").expect("open assets");
        let saved = save_drop(
            &dir,
            "logo.png",
            DropNaming::Exact,
            b"png",
            "20260809-120000",
        )
        .expect("save");

        assert_eq!(saved.saved_name, "logo.png");
        assert!(!saved.renamed);
        // The saved path is the folder as the filesystem resolves it, which
        // differs from the spelling the test built when the temporary folder
        // sits behind a symbolic link (macOS).
        assert_eq!(
            saved.path,
            wt.path().canonicalize().unwrap().join("assets/logo.png")
        );
        assert!(
            !wt.path().join("assets/.gitignore").exists(),
            "a durable drop must not hide itself from git"
        );
        assert!(saved_file_is_within(wt.path(), &saved.path));
    }

    #[test]
    fn a_non_latin_name_survives_exactly_as_dropped() {
        let wt = worktree();
        let dir = DropDir::open_tree_dir(wt.path(), "").expect("open root");
        let saved = save_drop(
            &dir,
            "設計メモ.md",
            DropNaming::Exact,
            b"x",
            "20260809-120000",
        )
        .expect("save");
        assert_eq!(saved.saved_name, "設計メモ.md");
        assert!(wt.path().join("設計メモ.md").exists());
    }

    #[test]
    fn an_occupied_name_gets_a_suffix_and_the_existing_file_is_untouched() {
        let wt = worktree();
        std::fs::write(wt.path().join("notes.md"), "mine\n").unwrap();
        let dir = DropDir::open_tree_dir(wt.path(), "").expect("open root");
        let saved = save_drop(
            &dir,
            "notes.md",
            DropNaming::Exact,
            b"theirs",
            "20260809-120000",
        )
        .expect("save");

        assert!(saved.renamed);
        assert_ne!(saved.saved_name, "notes.md");
        assert_eq!(
            std::fs::read_to_string(wt.path().join("notes.md")).unwrap(),
            "mine\n",
            "not one byte of the existing file may change"
        );
    }
}

#[cfg(test)]
mod working_directory_read_tests {
    use super::*;

    /// The macOS reader, fed what `lsof` prints when dux runs without a
    /// UTF-8 locale (a launchd service, an ssh session with no LANG): every
    /// byte outside ASCII comes back as a `\xNN` escape, so a process
    /// standing in `/Users/José/...` is reported at a path that does not
    /// exist and is judged to stand nowhere near the folder.
    #[test]
    fn a_working_directory_with_a_non_ascii_name_is_read_back_exactly() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("José");
        std::fs::create_dir_all(&dir).unwrap();
        let dir = dir.canonicalize().unwrap();
        let mut child = std::process::Command::new("sleep")
            .arg("30")
            .current_dir(&dir)
            .spawn()
            .unwrap();
        let pid = child.id();
        // The reader dux uses, native on every platform now (no `lsof`).
        let report = process_cwds(&[pid]);
        let _ = child.kill();
        let _ = child.wait();
        assert_eq!(
            report.found.get(&pid),
            Some(&dir),
            "the working directory was read back as something else: {report:?}"
        );
    }
}
