//! One-level lazy listing and deletion for a standalone agent's dux-created
//! plain folder (one with no git repository).

use std::collections::HashMap;
use std::ffi::{CString, OsString};
use std::fs;
use std::os::fd::OwnedFd;
use std::os::unix::ffi::{OsStrExt as _, OsStringExt as _};
use std::os::unix::fs::MetadataExt as _;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};

use rustix::fs::{
    AtFlags, Dir, FileType, Mode, OFlags, Stat, fstat, open, openat, statat, unlinkat,
};
use rustix::io::Errno;

use crate::agent_folders::MARKER_FILE_NAME;
use crate::config::DEFAULT_PLAIN_FOLDER_LINE_COUNT_MAX_BYTES;
use crate::destructive::Cleared;
use crate::git::{DiffStat, UNTRACKED_STATS_MAX_FILES, untracked_regular_file_stat_within};
use crate::logger;
use crate::model::{ChangedFile, ChangedFileKind, is_lexically_normal_path};
use crate::prose::Prose;

/// Upper bound on cached directories held in [`LineCountCache`].
const MAX_CACHED_DIRS: usize = 512;

/// The refusal a git-only action (stage, unstage, commit, a diff) gives for a
/// dux-created folder with no git repository, whose files the pane still lists.
pub const GIT_ONLY_ACTION_REFUSAL: &str = "This folder has no git repository, so that action is \
     not available here. Run git init in it and dux will track its changes.";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct FileStamp {
    dev: u64,
    ino: u64,
    size: u64,
    mtime: i64,
    mtime_nsec: i64,
    ctime: i64,
    ctime_nsec: i64,
}

impl FileStamp {
    fn from_stat(stat: &Stat) -> Self {
        Self {
            dev: stat.st_dev,
            ino: stat.st_ino,
            size: u64::try_from(stat.st_size).unwrap_or_default(),
            mtime: stat.st_mtime,
            mtime_nsec: i64::try_from(stat.st_mtime_nsec).unwrap_or_default(),
            ctime: stat.st_ctime,
            ctime_nsec: i64::try_from(stat.st_ctime_nsec).unwrap_or_default(),
        }
    }
}

type DirLineCounts = HashMap<OsString, (FileStamp, DiffStat)>;

/// Per-directory line-count cache keyed by each file's stat stamp so refresh
/// ticks skip reading unchanged files.
#[derive(Debug, Default)]
pub struct LineCountCache {
    dirs: Mutex<HashMap<PathBuf, DirLineCounts>>,
    content_reads: AtomicUsize,
}

impl LineCountCache {
    /// Create an empty cache.
    pub fn new() -> Self {
        Self::default()
    }

    /// Number of times this cache missed and opened a file to count its lines.
    pub fn content_reads(&self) -> usize {
        self.content_reads.load(Ordering::Relaxed)
    }

    fn snapshot_dir(&self, abs_dir: &Path) -> DirLineCounts {
        self.dirs
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(abs_dir)
            .cloned()
            .unwrap_or_default()
    }

    fn store_dir(&self, abs_dir: PathBuf, entries: DirLineCounts) {
        let mut dirs = self
            .dirs
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if dirs.len() >= MAX_CACHED_DIRS && !dirs.contains_key(&abs_dir) {
            dirs.clear();
        }
        dirs.insert(abs_dir, entries);
    }

    fn note_content_read(&self) {
        self.content_reads.fetch_add(1, Ordering::Relaxed);
    }
}

/// Why listing one level of a plain folder failed.
#[derive(Debug)]
pub enum PlainFolderListError {
    /// The requested subdirectory path is malformed (empty, absolute, `.` or `..`).
    InvalidPath,
    /// The requested path names the folder's `.dux-agent-folder` marker.
    ProtectedMarker,
    /// The requested entry is a symbolic link.
    Symlink,
    /// An ancestor component of the requested path is a symbolic link.
    SymlinkTraversal,
    /// The requested path resolves outside the agent's folder.
    EscapesFolder,
    /// No entry exists at the requested path.
    NotFound,
    /// The entry at the requested path is not a directory.
    NotADirectory,
    /// The entry's on-disk name is not valid UTF-8, so it cannot be addressed by a lossy path.
    NonUtf8Name,
    /// Reading the directory failed.
    Io(std::io::Error),
}

impl std::fmt::Display for PlainFolderListError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::InvalidPath => f.write_str("invalid folder path inside the agent's folder"),
            Self::ProtectedMarker => f.write_str("cannot list the dux folder marker"),
            Self::Symlink => f.write_str("entry is a symbolic link"),
            Self::SymlinkTraversal => f.write_str("path goes through a symbolic link"),
            Self::EscapesFolder => f.write_str("path leaves the agent's folder"),
            Self::NotFound => f.write_str("folder does not exist"),
            Self::NotADirectory => f.write_str("entry is not a folder"),
            Self::NonUtf8Name => f.write_str("entry name is not valid UTF-8"),
            Self::Io(err) => err.fmt(f),
        }
    }
}

impl std::error::Error for PlainFolderListError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io(err) => Some(err),
            Self::InvalidPath
            | Self::ProtectedMarker
            | Self::Symlink
            | Self::SymlinkTraversal
            | Self::EscapesFolder
            | Self::NotFound
            | Self::NotADirectory
            | Self::NonUtf8Name => None,
        }
    }
}

/// Why deleting an entry from a plain folder failed.
#[derive(Debug)]
pub enum PlainFolderDeleteError {
    /// The path is malformed (empty, absolute, `.` or `..`, or targets the root).
    InvalidPath,
    /// The path names the folder's `.dux-agent-folder` marker.
    ProtectedMarker,
    /// The path is another spelling that resolves to (or cannot be told apart from) the marker file.
    SameFileAsMarker,
    /// An ancestor component of the path is a symbolic link.
    SymlinkTraversal,
    /// The path leaves the agent's folder through a symlink or resolves outside it.
    EscapesFolder,
    /// No entry exists at that path.
    NotFound,
    /// The entry's on-disk name is not valid UTF-8, so it cannot be deleted by its lossy spelling.
    NonUtf8Name,
    /// Another agent, worktree, or project occupies the target path.
    Occupied(Prose),
    /// The entry changed between inspection and deletion, so nothing was removed.
    Changed,
    /// Removing the entry failed on disk.
    Io(std::io::Error),
}

impl PlainFolderDeleteError {
    /// The refusal sentence for both surfaces (web toasts/answers and TUI status
    /// line), with every path and marker name as a prose name segment.
    pub fn into_prose(self, path: &str) -> Prose {
        match self {
            Self::InvalidPath => Prose::new()
                .name(path)
                .text(" is not a valid path inside this agent's folder, so dux did not delete it."),
            Self::ProtectedMarker => Prose::new().name(MARKER_FILE_NAME).text(
                " marks this folder as one dux created, so dux will not delete it from the \
                     Changes pane.",
            ),
            Self::SameFileAsMarker => Prose::new()
                .name(path)
                .text(" is the same file as ")
                .name(MARKER_FILE_NAME)
                .text(
                    ", which marks this folder as one dux created, so dux will not delete it \
                     from the Changes pane.",
                ),
            Self::SymlinkTraversal => Prose::new()
                .name(path)
                .text(" goes through a symbolic link, so dux did not delete it."),
            Self::EscapesFolder => Prose::new()
                .name(path)
                .text(" leaves this agent's folder, so dux did not delete it."),
            Self::NotFound => Prose::new()
                .name(path)
                .text(" is not in this folder anymore; it may already have been deleted."),
            Self::NonUtf8Name => Prose::new()
                .name(path)
                .text(" cannot be deleted from this pane because its name is not valid UTF-8."),
            Self::Occupied(prose) => prose,
            Self::Changed => Prose::new().name(path).text(
                " changed while dux was checking it, so nothing was deleted. Refresh the list \
                 and try again.",
            ),
            Self::Io(err) => Prose::new()
                .text("Could not delete ")
                .name(path)
                .text(format!(
                    ": {}.",
                    err.to_string().trim().trim_end_matches('.')
                )),
        }
    }
}

/// What a plain-folder discard removes, named the way the confirmation and the
/// toast name it: one entry by its label, or several by how many of each kind.
#[derive(Clone, Copy, Debug)]
pub enum PlainDiscardTarget<'a> {
    /// One file, folder or symlink, with the label shown for it (a folder has a
    /// trailing slash).
    One(&'a str),
    /// Several entries, counted by kind.
    Many {
        /// How many of them are files.
        files: usize,
        /// How many of them are folders.
        folders: usize,
    },
}

impl PlainDiscardTarget<'_> {
    fn words(self) -> String {
        match self {
            Self::One(name) => name.to_string(),
            Self::Many { files, folders } => {
                let mut parts = Vec::new();
                if files > 0 || folders == 0 {
                    parts.push(crate::model::count_words(files, "file", "files"));
                }
                if folders > 0 {
                    parts.push(crate::model::count_words(folders, "folder", "folders"));
                }
                parts.join(" and ")
            }
        }
    }
}

/// The confirmation's title for a plain-folder discard.
pub fn discard_title_prose(target: PlainDiscardTarget<'_>) -> Prose {
    let mut prose = Prose::new().text("Discard ");
    match target {
        PlainDiscardTarget::One(name) => prose = prose.name(name),
        PlainDiscardTarget::Many { .. } => prose = prose.text(target.words()),
    }
    prose.text("?")
}

/// The confirmation's body for a plain-folder discard.
pub fn discard_body_prose(target: PlainDiscardTarget<'_>) -> Prose {
    let mut prose = Prose::new();
    match target {
        PlainDiscardTarget::One(name) => prose = prose.name(name),
        PlainDiscardTarget::Many { .. } => prose = prose.text(target.words()),
    }
    prose.text(" will be permanently DELETED from disk. This action cannot be undone.")
}

/// The sentence that confirms a plain-folder discard deleted what it named.
pub fn discard_done_prose(target: PlainDiscardTarget<'_>) -> Prose {
    let mut prose = Prose::new().text("Deleted ");
    match target {
        PlainDiscardTarget::One(name) => prose = prose.name(name),
        PlainDiscardTarget::Many { .. } => prose = prose.text(target.words()),
    }
    prose.text(" from disk.")
}

/// The refusal for a discard asked of a folder the pane does not list.
pub fn discard_refusal_prose() -> Prose {
    Prose::new().text(
        "dux only discards files from this pane in a standalone folder it created that has no \
         git repository.",
    )
}

impl std::fmt::Display for PlainFolderDeleteError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::InvalidPath => f.write_str("invalid path inside the agent's folder"),
            Self::ProtectedMarker => f.write_str("cannot delete the dux folder marker"),
            Self::SameFileAsMarker => {
                f.write_str("entry is the same file as the dux folder marker")
            }
            Self::SymlinkTraversal => f.write_str("path goes through a symbolic link"),
            Self::EscapesFolder => f.write_str("path leaves the agent's folder"),
            Self::NotFound => f.write_str("entry does not exist"),
            Self::NonUtf8Name => f.write_str("entry name is not valid UTF-8"),
            Self::Occupied(prose) => f.write_str(&prose.plain()),
            Self::Changed => f.write_str("entry changed before it could be deleted"),
            Self::Io(err) => err.fmt(f),
        }
    }
}

impl std::error::Error for PlainFolderDeleteError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io(err) => Some(err),
            Self::InvalidPath
            | Self::ProtectedMarker
            | Self::SameFileAsMarker
            | Self::SymlinkTraversal
            | Self::EscapesFolder
            | Self::NotFound
            | Self::NonUtf8Name
            | Self::Occupied(_)
            | Self::Changed => None,
        }
    }
}

/// List one level of a plain folder (`rel_dir = ""` lists the root), hiding
/// `.dux-agent-folder` at the root and never reading inside subdirectories.
///
/// # Errors
///
/// Fails when `rel_dir` is invalid or leaves the folder, is not a real directory,
/// or cannot be read.
pub fn list_level(folder: &Path, rel_dir: &str) -> Result<Vec<ChangedFile>, PlainFolderListError> {
    list_level_cached(
        folder,
        rel_dir,
        DEFAULT_PLAIN_FOLDER_LINE_COUNT_MAX_BYTES,
        None,
    )
}

/// List one level of a plain folder with an explicit per-file byte limit for
/// line counting and an optional [`LineCountCache`] so unchanged files are not
/// read again on refresh ticks.
///
/// # Errors
///
/// Fails when `rel_dir` is invalid or leaves the folder, is not a real directory,
/// or cannot be read.
pub fn list_level_cached(
    folder: &Path,
    rel_dir: &str,
    max_line_count_bytes: u64,
    cache: Option<&LineCountCache>,
) -> Result<Vec<ChangedFile>, PlainFolderListError> {
    let abs_dir = resolve_list_dir(folder, rel_dir)?;
    #[cfg(test)]
    tests::run_before_list_open_hook();
    // The names come from a descriptor the walk opened component by component
    // without following a link, so a subfolder swapped for a link after the
    // checks is refused rather than read.
    let dir_fd = open_list_dir(folder, rel_dir)?;
    #[cfg(test)]
    tests::run_after_list_open_hook();
    let names = dir_entry_names(&dir_fd).map_err(|err| match err.kind() {
        std::io::ErrorKind::NotFound => PlainFolderListError::NotFound,
        std::io::ErrorKind::NotADirectory => PlainFolderListError::NotADirectory,
        _ => PlainFolderListError::Io(err),
    })?;

    // An entry's path is built from the listing's path, not from the descriptor,
    // so it may be read only while that path still names the directory the
    // listing opened: a subfolder swapped for a link after the open gets counts
    // or fingerprints from the descriptor, never from where the link points.
    let path_names_opened_dir = fs::metadata(&abs_dir).is_ok_and(|meta| {
        rustix::fs::fstat(&dir_fd)
            .is_ok_and(|stat| stat.st_dev == meta.dev() && stat.st_ino == meta.ino())
    });

    let mut stat_pass = LineStatPass {
        max_bytes: max_line_count_bytes,
        budget: UNTRACKED_STATS_MAX_FILES,
        prev: cache.map_or_default(|c| c.snapshot_dir(&abs_dir)),
        next: HashMap::new(),
        cache,
    };
    let (pending, name_counts) = collect_pending_entries(&dir_fd, names, &abs_dir, rel_dir);

    let mut used_names: std::collections::HashSet<String> = pending
        .iter()
        .filter(|entry| !entry.non_utf8)
        .map(|entry| entry.lossy_name.clone())
        .collect();
    let mut rows: Vec<ChangedFile> = Vec::with_capacity(pending.len());
    for entry in pending {
        let name = entry.display_name(&name_counts, &mut used_names);
        let path = if rel_dir.is_empty() {
            name
        } else {
            format!("{rel_dir}/{name}")
        };
        let mut row = if entry.file_type == FileType::Symlink {
            ChangedFile::new("?".to_string(), path, ChangedFileKind::Symlink)
        } else if entry.file_type == FileType::Directory {
            let fingerprint = Some(dir_stat_fingerprint(&entry.stat));
            ChangedFile::new(
                "?".to_string(),
                path,
                ChangedFileKind::LazyDirectory { fingerprint },
            )
        } else {
            let mut file = ChangedFile::new("?".to_string(), path, ChangedFileKind::File);
            if entry.file_type == FileType::RegularFile {
                let readable = path_names_opened_dir.then_some(entry.path.as_path());
                stat_pass.apply(&mut file, entry.raw_name, &entry.stat, readable);
            }
            file
        };
        row.non_utf8_name = entry.non_utf8;
        rows.push(row);
    }

    if let Some(c) = cache {
        c.store_dir(abs_dir, stat_pass.next);
    }

    rows.sort_by(|a, b| {
        (a.path.as_str(), a.status.as_str()).cmp(&(b.path.as_str(), b.status.as_str()))
    });
    Ok(rows)
}

struct PendingEntry {
    raw_name: OsString,
    lossy_name: String,
    non_utf8: bool,
    file_type: FileType,
    stat: Stat,
    path: PathBuf,
}

fn collect_pending_entries(
    dir_fd: &OwnedFd,
    names: Vec<CString>,
    dir_path: &Path,
    rel_dir: &str,
) -> (Vec<PendingEntry>, HashMap<String, usize>) {
    let mut pending = Vec::new();
    let mut name_counts: HashMap<String, usize> = HashMap::new();
    for name in names {
        let raw_name = OsString::from_vec(name.clone().into_bytes());
        let (lossy_name, non_utf8) = match raw_name.clone().into_string() {
            Ok(valid) => (valid, false),
            Err(os) => (os.to_string_lossy().into_owned(), true),
        };
        if rel_dir.is_empty() && !non_utf8 && lossy_name == MARKER_FILE_NAME {
            continue;
        }
        // The type comes from the directory this listing opened, so a name
        // re-pointed at a link after the open cannot be reported as a folder.
        let stat = match statat(dir_fd, &name, AtFlags::SYMLINK_NOFOLLOW) {
            Ok(stat) => stat,
            Err(err) => {
                logger::warn(&format!(
                    "plain_folder::list_level: skipping entry {lossy_name}: {}",
                    std::io::Error::from(err)
                ));
                continue;
            }
        };
        let file_type = FileType::from_raw_mode(stat.st_mode);
        *name_counts.entry(lossy_name.clone()).or_insert(0) += 1;
        pending.push(PendingEntry {
            path: dir_path.join(&raw_name),
            raw_name,
            lossy_name,
            non_utf8,
            file_type,
            stat,
        });
    }
    (pending, name_counts)
}

impl PendingEntry {
    fn display_name(
        &self,
        name_counts: &HashMap<String, usize>,
        used_names: &mut std::collections::HashSet<String>,
    ) -> String {
        if self.non_utf8 && name_counts.get(&self.lossy_name).copied().unwrap_or(0) > 1 {
            let base = format_non_utf8_disambiguated(self.raw_name.as_bytes());
            let mut candidate = base.clone();
            let mut n = 2_usize;
            while !used_names.insert(candidate.clone()) {
                candidate = format!("{base} (non-UTF-8 #{n})");
                n += 1;
            }
            candidate
        } else {
            used_names.insert(self.lossy_name.clone());
            self.lossy_name.clone()
        }
    }
}

struct LineStatPass<'a> {
    max_bytes: u64,
    budget: usize,
    prev: DirLineCounts,
    next: DirLineCounts,
    cache: Option<&'a LineCountCache>,
}

impl LineStatPass<'_> {
    fn apply(
        &mut self,
        file: &mut ChangedFile,
        raw_name: OsString,
        entry_stat: &Stat,
        readable_path: Option<&Path>,
    ) {
        if self.budget == 0 || self.max_bytes == 0 {
            return;
        }
        if FileType::from_raw_mode(entry_stat.st_mode) != FileType::RegularFile
            || u64::try_from(entry_stat.st_size).unwrap_or(u64::MAX) > self.max_bytes
        {
            return;
        }
        self.budget -= 1;
        let stamp = FileStamp::from_stat(entry_stat);
        let stat = match self.prev.get(&raw_name) {
            Some((prev_stamp, prev_stat)) if *prev_stamp == stamp => Some(*prev_stat),
            _ => {
                let Some(entry_path) = readable_path else {
                    return;
                };
                if let Some(c) = self.cache {
                    c.note_content_read();
                }
                untracked_regular_file_stat_within(entry_path, self.max_bytes)
            }
        };
        if let Some(stat) = stat {
            self.next.insert(raw_name, (stamp, stat));
            match stat {
                DiffStat::Text(additions, deletions) => {
                    file.additions = additions;
                    file.deletions = deletions;
                }
                DiffStat::Binary => file.binary = true,
            }
        }
    }
}

fn format_non_utf8_disambiguated(bytes: &[u8]) -> String {
    use std::fmt::Write as _;
    let mut out = String::with_capacity(bytes.len() + 8);
    for chunk in bytes.utf8_chunks() {
        out.push_str(chunk.valid());
        if !chunk.invalid().is_empty() {
            out.push('\u{FFFD}');
            out.push('<');
            for byte in chunk.invalid() {
                let _ = write!(out, "{byte:02x}");
            }
            out.push('>');
        }
    }
    out
}

fn non_utf8_raw_matches_segment(raw_bytes: &[u8], segment: &str) -> bool {
    if std::str::from_utf8(raw_bytes).is_ok() {
        return false;
    }
    if String::from_utf8_lossy(raw_bytes) == segment {
        return true;
    }
    let disambiguated = format_non_utf8_disambiguated(raw_bytes);
    disambiguated == segment
        || segment
            .strip_prefix(&disambiguated)
            .is_some_and(|rest| rest.starts_with(" (non-UTF-8 #"))
}

/// True when `parent` holds a non-UTF-8 entry whose shown spelling matches `segment`.
pub(crate) fn has_non_utf8_lossy_match(parent: &Path, segment: &str) -> bool {
    if !segment.contains('\u{FFFD}') {
        return false;
    }
    let Ok(read_dir) = fs::read_dir(parent) else {
        return false;
    };
    read_dir
        .flatten()
        .any(|entry| non_utf8_raw_matches_segment(entry.file_name().as_bytes(), segment))
}

/// True when `rel_path` does not name a valid UTF-8 entry on disk under `root`
/// because some segment matches the shown spelling of a non-UTF-8 entry there.
pub fn path_has_non_utf8_match(root: &Path, rel_path: &str) -> bool {
    if !rel_path.contains('\u{FFFD}') || !is_lexically_normal_path(rel_path) {
        return false;
    }
    let mut cursor = root.to_path_buf();
    for segment in rel_path.split('/') {
        let parent = cursor.clone();
        cursor.push(segment);
        match fs::symlink_metadata(&cursor) {
            Ok(_) => {}
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                return has_non_utf8_lossy_match(&parent, segment);
            }
            Err(_) => return false,
        }
    }
    false
}

/// Resolve `rel_dir` inside `folder` without traversing any symlink, verifying
/// canonical containment and that the leaf is a real directory.
fn resolve_list_dir(folder: &Path, rel_dir: &str) -> Result<PathBuf, PlainFolderListError> {
    if rel_dir.is_empty() {
        return Ok(folder.to_path_buf());
    }
    if !is_lexically_normal_path(rel_dir) {
        return Err(PlainFolderListError::InvalidPath);
    }
    if rel_dir == MARKER_FILE_NAME {
        return Err(PlainFolderListError::ProtectedMarker);
    }
    let canon_root = folder.canonicalize().map_err(PlainFolderListError::Io)?;
    let mut current = folder.to_path_buf();
    let segments: Vec<&str> = rel_dir.split('/').collect();
    for (index, segment) in segments.iter().enumerate() {
        let is_last = index + 1 == segments.len();
        let parent = current.clone();
        current.push(segment);
        let meta = fs::symlink_metadata(&current).map_err(|err| match err.kind() {
            std::io::ErrorKind::NotFound => {
                if has_non_utf8_lossy_match(&parent, segment) {
                    PlainFolderListError::NonUtf8Name
                } else {
                    PlainFolderListError::NotFound
                }
            }
            std::io::ErrorKind::NotADirectory => PlainFolderListError::NotADirectory,
            _ => PlainFolderListError::Io(err),
        })?;
        if meta.file_type().is_symlink() {
            return Err(if is_last {
                PlainFolderListError::Symlink
            } else {
                PlainFolderListError::SymlinkTraversal
            });
        }
        if !meta.is_dir() {
            return Err(PlainFolderListError::NotADirectory);
        }
    }
    let canon_dir = current.canonicalize().map_err(PlainFolderListError::Io)?;
    if !canon_dir.starts_with(&canon_root) {
        return Err(PlainFolderListError::EscapesFolder);
    }
    Ok(current)
}

/// Open the directory [`resolve_list_dir`] verified, one component at a time
/// without following a link, so a subfolder swapped for a link after the checks
/// fails the listing instead of being read.
fn open_list_dir(folder: &Path, rel_dir: &str) -> Result<OwnedFd, PlainFolderListError> {
    let mut fd: OwnedFd = open(
        folder,
        OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC,
        Mode::empty(),
    )
    .map_err(|err| match err {
        Errno::NOENT => PlainFolderListError::NotFound,
        Errno::NOTDIR => PlainFolderListError::NotADirectory,
        err => PlainFolderListError::Io(err.into()),
    })?;
    let segments: Vec<&str> = rel_dir.split('/').filter(|s| !s.is_empty()).collect();
    for (index, segment) in segments.iter().enumerate() {
        let is_last = index + 1 == segments.len();
        fd = openat(
            &fd,
            *segment,
            OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC | OFlags::NOFOLLOW,
            Mode::empty(),
        )
        .map_err(|err| match err {
            Errno::NOENT => PlainFolderListError::NotFound,
            // With `O_DIRECTORY | O_NOFOLLOW`, a link reports ENOTDIR on Linux,
            // ELOOP on macOS and EMLINK on some BSDs; they are the same refusal.
            Errno::LOOP | Errno::MLINK | Errno::NOTDIR => {
                if is_last {
                    PlainFolderListError::Symlink
                } else {
                    PlainFolderListError::SymlinkTraversal
                }
            }
            err => PlainFolderListError::Io(err.into()),
        })?;
    }
    Ok(fd)
}

/// O(1) directory stat fingerprint (inode, mtime, ctime) without reading inside.
fn dir_stat_fingerprint(stat: &Stat) -> u64 {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for value in [
        stat.st_dev,
        stat.st_ino,
        stat.st_mtime.cast_unsigned(),
        u64::from(stat.st_mtime_nsec),
        stat.st_ctime.cast_unsigned(),
        u64::from(stat.st_ctime_nsec),
    ] {
        for byte in value.to_le_bytes() {
            hash ^= u64::from(byte);
            hash = hash.wrapping_mul(0x0100_0000_01b3);
        }
    }
    hash
}

/// Inspect and pin an entry inside `folder` for deletion without traversing
/// symlinks or touching `.dux-agent-folder`.
///
/// # Errors
///
/// Fails with [`PlainFolderDeleteError`] when the path is invalid, protected,
/// traverses a symlink, escapes the folder, is non-UTF-8, is missing, or changed
/// while opening.
pub fn prepare_delete(
    folder: &Path,
    rel_path: &str,
) -> Result<PreparedDelete, PlainFolderDeleteError> {
    inspect_delete_target(folder, rel_path)
}

/// An entry inspected and pinned by open descriptors, ready to be verified and
/// removed by [`PreparedDelete::delete`].
pub struct PreparedDelete {
    target: PathBuf,
    parent_fd: OwnedFd,
    leaf: String,
    leaf_stat: Stat,
    kind: DeleteKind,
}

impl std::fmt::Debug for PreparedDelete {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PreparedDelete")
            .field("target", &self.target)
            .field("leaf", &self.leaf)
            .field("is_symlink", &self.is_symlink())
            .finish_non_exhaustive()
    }
}

impl PreparedDelete {
    /// The full path of the inspected entry inside its folder.
    pub fn target(&self) -> &Path {
        &self.target
    }

    /// True when the inspected entry is a symbolic link.
    pub fn is_symlink(&self) -> bool {
        FileType::from_raw_mode(self.leaf_stat.st_mode) == FileType::Symlink
    }

    /// Verify the pinned entry has not changed since [`prepare_delete`], obtain
    /// occupancy clearance, and remove it.
    ///
    /// # Errors
    ///
    /// Fails with [`PlainFolderDeleteError::Changed`] if the entry changed before
    /// removal, [`PlainFolderDeleteError::Occupied`] if `clear` refuses, or
    /// [`PlainFolderDeleteError::NotFound`] / [`PlainFolderDeleteError::Io`].
    pub fn delete<'c>(
        self,
        clear: impl FnOnce() -> Result<Cleared<'c>, Prose>,
    ) -> Result<(), PlainFolderDeleteError> {
        let cleared = clear().map_err(PlainFolderDeleteError::Occupied)?;
        cleared.require(&self.target).map_err(|_| {
            PlainFolderDeleteError::Occupied(
                Prose::new()
                    .text("dux did not touch ")
                    .name(crate::home_path::shorten_home(&self.target))
                    .text(": it was not the folder that was checked for anything living in it."),
            )
        })?;

        let verify_unchanged = || -> Result<(), PlainFolderDeleteError> {
            let cur =
                statat(&self.parent_fd, &self.leaf, AtFlags::SYMLINK_NOFOLLOW).map_err(|err| {
                    if err == Errno::NOENT {
                        PlainFolderDeleteError::NotFound
                    } else {
                        PlainFolderDeleteError::Io(err.into())
                    }
                })?;
            if !same_entry(&cur, &self.leaf_stat) {
                return Err(PlainFolderDeleteError::Changed);
            }
            Ok(())
        };

        verify_unchanged()?;
        match self.kind {
            DeleteKind::NonDirectory => {
                unlinkat(&self.parent_fd, &self.leaf, AtFlags::empty())
                    .map_err(|err| PlainFolderDeleteError::Io(err.into()))?;
            }
            DeleteKind::Directory(dir_fd) => {
                remove_dir_contents(dir_fd).map_err(PlainFolderDeleteError::Io)?;
                verify_unchanged()?;
                unlinkat(&self.parent_fd, &self.leaf, AtFlags::REMOVEDIR)
                    .map_err(|err| PlainFolderDeleteError::Io(err.into()))?;
            }
        }
        Ok(())
    }
}

enum DeleteKind {
    NonDirectory,
    Directory(OwnedFd),
}

fn same_inode(a: &Stat, b: &Stat) -> bool {
    a.st_dev == b.st_dev && a.st_ino == b.st_ino
}

fn same_entry(a: &Stat, b: &Stat) -> bool {
    same_inode(a, b) && FileType::from_raw_mode(a.st_mode) == FileType::from_raw_mode(b.st_mode)
}

fn dir_entry_names(dir_fd: &OwnedFd) -> std::io::Result<Vec<CString>> {
    // Open "." relative to `dir_fd` for an independent directory stream at offset 0.
    let stream_fd = openat(
        dir_fd,
        ".",
        OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC,
        Mode::empty(),
    )
    .map_err(std::io::Error::from)?;
    let mut dir = Dir::new(stream_fd).map_err(std::io::Error::from)?;
    let mut names = Vec::new();
    for entry in dir.by_ref() {
        let entry = entry.map_err(std::io::Error::from)?;
        let raw = entry.file_name().to_bytes();
        if raw == b"." || raw == b".." {
            continue;
        }
        names.push(entry.file_name().to_owned());
    }
    Ok(names)
}

fn has_non_utf8_lossy_match_in_fd(dir_fd: &OwnedFd, segment: &str) -> bool {
    if !segment.contains('\u{FFFD}') {
        return false;
    }
    let Ok(names) = dir_entry_names(dir_fd) else {
        return false;
    };
    names
        .into_iter()
        .any(|raw| non_utf8_raw_matches_segment(raw.as_bytes(), segment))
}

/// How a file write affects the entry at its target path.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MarkerAccess {
    /// Unlinks, renames, creates, or moves a directory entry without modifying another link's bytes.
    EntryOnly,
    /// Writes bytes to the file's inode in place, so any hard link to the mark would overwrite it.
    OverwriteContent,
}

/// Why a write in a dux-created folder was refused to protect `.dux-agent-folder`.
#[derive(Debug)]
pub enum MarkerProtectionError {
    /// The path targets `.dux-agent-folder` at the folder's root.
    ProtectedMarker,
    /// The path holds a component dux cannot judge against the mark (an unresolved `..`,
    /// an absolute path, or a name that is not UTF-8), so it may name the mark.
    Unjudgeable,
    /// The path names another spelling that is (or cannot be told apart from) the same file as `.dux-agent-folder`.
    SameFileAsMarker,
    /// Reading `.dux-agent-folder` failed with an error other than its absence.
    Io(std::io::Error),
}

impl std::fmt::Display for MarkerProtectionError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::ProtectedMarker => f.write_str("cannot modify the dux folder marker"),
            Self::Unjudgeable => {
                f.write_str("path cannot be judged against the dux folder marker")
            }
            Self::SameFileAsMarker => {
                f.write_str("entry is the same file as the dux folder marker")
            }
            Self::Io(err) => err.fmt(f),
        }
    }
}

impl std::error::Error for MarkerProtectionError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io(err) => Some(err),
            Self::ProtectedMarker | Self::Unjudgeable | Self::SameFileAsMarker => None,
        }
    }
}

/// Refuse any write in a dux-created folder that would delete, move, replace, or
/// overwrite `.dux-agent-folder`, while allowing distinct hard links for entry-only
/// operations and failing closed if reading the mark fails.
///
/// # Errors
///
/// Fails with [`MarkerProtectionError`] when `rel_path` targets the mark or its file,
/// or when reading the mark fails with an error other than its absence.
pub fn check_marker_write(
    folder: &Path,
    rel_path: &str,
    access: MarkerAccess,
) -> Result<(), MarkerProtectionError> {
    check_marker_write_in_folders(folder, rel_path, &[folder.to_path_buf()], access)
}

/// Refuse any write under `root` at `rel_path` that would delete, move, replace, or
/// overwrite `.dux-agent-folder` inside any folder in `created_folders`.
///
/// # Errors
///
/// Fails with [`MarkerProtectionError`] when `rel_path` targets a protected mark or
/// its file, cannot be judged, or when reading a relevant mark fails with an error
/// other than its absence.
pub fn check_marker_write_in_folders(
    root: &Path,
    rel_path: &str,
    created_folders: &[PathBuf],
    access: MarkerAccess,
) -> Result<(), MarkerProtectionError> {
    use std::path::Component;
    if created_folders.is_empty() {
        return Ok(());
    }
    let mut segments: Vec<&str> = Vec::new();
    for component in Path::new(rel_path).components() {
        match component {
            Component::Normal(os) => {
                // A path whose segments cannot be read may still hold the mark:
                // refuse rather than allow it.
                let Some(seg) = os.to_str() else {
                    return Err(MarkerProtectionError::Unjudgeable);
                };
                segments.push(seg);
            }
            Component::CurDir => {}
            // An unresolved `..` and an absolute path may resolve to the mark,
            // so both are refused rather than allowed.
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                return Err(MarkerProtectionError::Unjudgeable);
            }
        }
    }
    if segments.is_empty() {
        return Ok(());
    }

    let mut parent_path = root.to_path_buf();
    let mut step_parents: Vec<Option<(u64, u64)>> = Vec::with_capacity(segments.len());
    for (index, segment) in segments.iter().enumerate() {
        let id = fs::metadata(&parent_path)
            .ok()
            .map(|meta| (meta.dev(), meta.ino()));
        step_parents.push(id);
        if index + 1 < segments.len() {
            parent_path.push(segment);
        }
    }
    let leaf_path = parent_path.join(segments[segments.len() - 1]);
    let leaf_meta = (access == MarkerAccess::OverwriteContent)
        .then(|| fs::symlink_metadata(&leaf_path).ok())
        .flatten();
    let target_lexical = root.join(rel_path);

    for folder in created_folders {
        let folder_meta = match fs::metadata(folder) {
            Ok(meta) => meta,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => continue,
            Err(err) => {
                if crate::worktree_ops::folder_contains_lexical(folder, &target_lexical) {
                    return Err(MarkerProtectionError::Io(err));
                }
                continue;
            }
        };
        let folder_id = (folder_meta.dev(), folder_meta.ino());
        let mut opened: Option<(OwnedFd, Option<Stat>)> = None;

        for (index, segment) in segments.iter().enumerate() {
            let is_last = index + 1 == segments.len();
            if step_parents[index] == Some(folder_id) {
                if *segment == MARKER_FILE_NAME {
                    return Err(MarkerProtectionError::ProtectedMarker);
                }
                let (dir_handle, marker_stat) = open_folder_and_marker(folder, &mut opened)?;
                if let Some(marker) = marker_stat
                    && let Ok(st) = statat(dir_handle, *segment, AtFlags::SYMLINK_NOFOLLOW)
                    && same_inode(&st, marker)
                {
                    let distinct_hard_link = access == MarkerAccess::EntryOnly
                        && is_last
                        && dir_entry_names(dir_handle)
                            .is_ok_and(|names| has_distinct_marker_and_leaf(&names, segment));
                    if !distinct_hard_link {
                        return Err(MarkerProtectionError::SameFileAsMarker);
                    }
                }
            } else if is_last
                && let Some(meta) = &leaf_meta
                && !meta.file_type().is_symlink()
                && meta.is_file()
                && meta.dev() == folder_meta.dev()
                && meta.nlink() > 1
            {
                let (_, marker_stat) = open_folder_and_marker(folder, &mut opened)?;
                if let Some(marker) = marker_stat
                    && meta.dev() == marker.st_dev
                    && meta.ino() == marker.st_ino
                {
                    return Err(MarkerProtectionError::SameFileAsMarker);
                }
            }
        }
    }
    Ok(())
}

fn open_folder_and_marker<'a>(
    folder: &Path,
    slot: &'a mut Option<(OwnedFd, Option<Stat>)>,
) -> Result<(&'a OwnedFd, Option<&'a Stat>), MarkerProtectionError> {
    let (fd, marker) = if let Some(pair) = slot {
        pair
    } else {
        let fd = open(
            folder,
            OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC,
            Mode::empty(),
        )
        .map_err(|err| MarkerProtectionError::Io(err.into()))?;
        let marker = stat_marker(&fd).map_err(MarkerProtectionError::Io)?;
        slot.insert((fd, marker))
    };
    Ok((fd, marker.as_ref()))
}

pub(crate) fn stat_marker(root_fd: &OwnedFd) -> Result<Option<Stat>, std::io::Error> {
    match statat(root_fd, MARKER_FILE_NAME, AtFlags::SYMLINK_NOFOLLOW) {
        Ok(st) => Ok(Some(st)),
        Err(Errno::NOENT) => Ok(None),
        Err(err) => Err(err.into()),
    }
}

pub(crate) fn has_distinct_marker_and_leaf(names: &[CString], leaf: &str) -> bool {
    let leaf_bytes = leaf.as_bytes();
    let marker_bytes = MARKER_FILE_NAME.as_bytes();
    leaf_bytes != marker_bytes
        && names.iter().any(|n| n.as_bytes() == marker_bytes)
        && names.iter().any(|n| n.as_bytes() == leaf_bytes)
}

fn inspect_delete_target(
    folder: &Path,
    rel_path: &str,
) -> Result<PreparedDelete, PlainFolderDeleteError> {
    inspect_delete_target_with(folder, rel_path, stat_marker, dir_entry_names)
}

fn inspect_delete_target_with(
    folder: &Path,
    rel_path: &str,
    read_marker_stat: impl FnOnce(&OwnedFd) -> Result<Option<Stat>, std::io::Error>,
    read_dir_names: impl FnOnce(&OwnedFd) -> std::io::Result<Vec<CString>>,
) -> Result<PreparedDelete, PlainFolderDeleteError> {
    if !is_lexically_normal_path(rel_path) {
        return Err(PlainFolderDeleteError::InvalidPath);
    }
    if rel_path == MARKER_FILE_NAME {
        return Err(PlainFolderDeleteError::ProtectedMarker);
    }
    let root_fd = open(
        folder,
        OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC,
        Mode::empty(),
    )
    .map_err(|err| PlainFolderDeleteError::Io(err.into()))?;
    let root_stat = fstat(&root_fd).map_err(|err| PlainFolderDeleteError::Io(err.into()))?;
    let marker_stat = read_marker_stat(&root_fd).map_err(PlainFolderDeleteError::Io)?;
    let canon_root = folder.canonicalize().map_err(PlainFolderDeleteError::Io)?;
    let canon_marker = canon_root.join(MARKER_FILE_NAME);
    let target = folder.join(rel_path);

    let mut current_fd = root_fd;
    let mut cursor = folder.to_path_buf();
    let segments: Vec<&str> = rel_path.split('/').collect();
    for segment in &segments[..segments.len() - 1] {
        cursor.push(segment);
        match openat(
            &current_fd,
            *segment,
            OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
            Mode::empty(),
        ) {
            Ok(next_fd) => current_fd = next_fd,
            Err(_) => {
                return Err(classify_ancestor_error(
                    &current_fd,
                    segment,
                    &cursor,
                    &target,
                    &canon_root,
                    &canon_marker,
                ));
            }
        }
    }

    let parent_stat = fstat(&current_fd).map_err(|err| PlainFolderDeleteError::Io(err.into()))?;
    let leaf = segments[segments.len() - 1];
    if same_inode(&parent_stat, &root_stat) && leaf == MARKER_FILE_NAME {
        return Err(PlainFolderDeleteError::ProtectedMarker);
    }

    let leaf_stat = statat(&current_fd, leaf, AtFlags::SYMLINK_NOFOLLOW).map_err(|err| {
        if err == Errno::NOENT {
            if has_non_utf8_lossy_match_in_fd(&current_fd, leaf) {
                PlainFolderDeleteError::NonUtf8Name
            } else {
                PlainFolderDeleteError::NotFound
            }
        } else {
            PlainFolderDeleteError::Io(err.into())
        }
    })?;
    // At the root, an entry sharing the mark's file is allowed only when the directory
    // lists it as a distinct entry (a hard link under another name); otherwise refuse.
    if same_inode(&parent_stat, &root_stat)
        && marker_stat
            .as_ref()
            .is_some_and(|marker| same_inode(&leaf_stat, marker))
        && !read_dir_names(&current_fd)
            .is_ok_and(|names| has_distinct_marker_and_leaf(&names, leaf))
    {
        return Err(PlainFolderDeleteError::SameFileAsMarker);
    }
    if same_inode(&leaf_stat, &root_stat) {
        return Err(PlainFolderDeleteError::InvalidPath);
    }

    let leaf_ft = FileType::from_raw_mode(leaf_stat.st_mode);
    let kind = if leaf_ft == FileType::Directory {
        let dir_fd = openat(
            &current_fd,
            leaf,
            OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
            Mode::empty(),
        )
        .map_err(|err| PlainFolderDeleteError::Io(err.into()))?;
        let opened_stat = fstat(&dir_fd).map_err(|err| PlainFolderDeleteError::Io(err.into()))?;
        if !same_entry(&opened_stat, &leaf_stat) {
            return Err(PlainFolderDeleteError::Changed);
        }
        DeleteKind::Directory(dir_fd)
    } else {
        DeleteKind::NonDirectory
    };

    Ok(PreparedDelete {
        target,
        parent_fd: current_fd,
        leaf: leaf.to_string(),
        leaf_stat,
        kind,
    })
}

fn classify_ancestor_error(
    parent_fd: &OwnedFd,
    segment: &str,
    cursor: &Path,
    target: &Path,
    canon_root: &Path,
    canon_marker: &Path,
) -> PlainFolderDeleteError {
    match statat(parent_fd, segment, AtFlags::SYMLINK_NOFOLLOW) {
        Ok(st) if FileType::from_raw_mode(st.st_mode) == FileType::Symlink => {
            if target.canonicalize().ok().as_deref() == Some(canon_marker) {
                return PlainFolderDeleteError::ProtectedMarker;
            }
            let resolves_inside = cursor
                .canonicalize()
                .is_ok_and(|canon| canon.starts_with(canon_root));
            if !resolves_inside {
                return PlainFolderDeleteError::EscapesFolder;
            }
            PlainFolderDeleteError::SymlinkTraversal
        }
        Ok(_) => PlainFolderDeleteError::NotFound,
        Err(Errno::NOENT) => {
            if has_non_utf8_lossy_match_in_fd(parent_fd, segment) {
                PlainFolderDeleteError::NonUtf8Name
            } else {
                PlainFolderDeleteError::NotFound
            }
        }
        Err(err) => PlainFolderDeleteError::Io(err.into()),
    }
}

/// Remove every entry inside `dir_fd` using only descriptor-relative calls and
/// `O_NOFOLLOW`, so symlinks at any depth are unlinked rather than followed.
fn remove_dir_contents(dir_fd: OwnedFd) -> std::io::Result<()> {
    /// One directory still being emptied; a directory nested thousands of
    /// levels deep costs one of these on the heap, never the caller's stack.
    struct Level {
        dir: OwnedFd,
        /// The name this directory has in its parent, which the parent unlinks
        /// once this directory is empty; `None` for `dir_fd` itself.
        name: Option<CString>,
        /// Entries of the current pass not handled yet.
        remaining: std::collections::VecDeque<CString>,
        /// How many passes have listed this directory's entries, out of the 16
        /// that entries arriving during the deletion allow.
        passes: u8,
    }
    let mut levels = vec![Level {
        dir: dir_fd,
        name: None,
        remaining: std::collections::VecDeque::new(),
        passes: 0,
    }];
    loop {
        let top = levels.len() - 1;
        if levels[top].remaining.is_empty() && levels[top].passes < 16 {
            levels[top].remaining = dir_entry_names(&levels[top].dir)?.into();
            levels[top].passes += 1;
        }
        let Some(name) = levels[top].remaining.pop_front() else {
            let finished = levels.pop().expect("the level being emptied");
            let Some(name) = finished.name else {
                return Ok(());
            };
            let parent = levels.last().expect("the parent of a nested level");
            match unlinkat(&parent.dir, &name, AtFlags::REMOVEDIR) {
                Ok(()) | Err(Errno::NOENT) => {}
                Err(err) => return Err(err.into()),
            }
            continue;
        };
        let st = match statat(&levels[top].dir, &name, AtFlags::SYMLINK_NOFOLLOW) {
            Ok(st) => st,
            Err(Errno::NOENT) => continue,
            Err(err) => return Err(err.into()),
        };
        if FileType::from_raw_mode(st.st_mode) == FileType::Directory {
            let child_fd = match openat(
                &levels[top].dir,
                &name,
                OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
                Mode::empty(),
            ) {
                Ok(fd) => fd,
                Err(Errno::NOENT) => continue,
                Err(err) => return Err(err.into()),
            };
            levels.push(Level {
                dir: child_fd,
                name: Some(name),
                remaining: std::collections::VecDeque::new(),
                passes: 0,
            });
        } else {
            match unlinkat(&levels[top].dir, &name, AtFlags::empty()) {
                Ok(()) | Err(Errno::NOENT) => {}
                Err(err) => return Err(err.into()),
            }
        }
    }
}

/// Permanently delete a file, symlink, or directory inside a plain folder,
/// refusing `.dux-agent-folder` and any path outside or escaping the folder.
///
/// # Errors
///
/// Fails with [`PlainFolderDeleteError`] when the path is invalid, protected,
/// escapes the folder, is missing, is occupied, or cannot be removed.
pub fn delete_entry<'c>(
    folder: &Path,
    rel_path: &str,
    clear: impl FnOnce() -> Result<Cleared<'c>, Prose>,
) -> Result<(), PlainFolderDeleteError> {
    prepare_delete(folder, rel_path)?.delete(clear)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent_folders::{MARKER_FILE_NAME, create_agent_folder};
    use crate::model::ChangedFileKind;
    use std::os::unix::fs::PermissionsExt;

    thread_local! {
        static BEFORE_LIST_OPEN: std::cell::RefCell<Option<Box<dyn FnOnce()>>> =
            const { std::cell::RefCell::new(None) };
        static AFTER_LIST_OPEN: std::cell::RefCell<Option<Box<dyn FnOnce()>>> =
            const { std::cell::RefCell::new(None) };
    }

    /// Runs, once, the hook a test armed for the moment between the listing's
    /// containment check and its read.
    pub(super) fn run_before_list_open_hook() {
        if let Some(hook) = BEFORE_LIST_OPEN.with(|slot| slot.borrow_mut().take()) {
            hook();
        }
    }

    /// A subfolder swapped for an escaping link between the containment check
    /// and the read is refused, never listed from outside the folder.
    #[test]
    fn listing_subfolder_swapped_for_an_escaping_link_is_refused() {
        let tmp = crate::test_scratch::ScratchDir::new();
        let root = tmp.path().join("agent");
        let outside = tmp.path().join("outside");
        std::fs::create_dir_all(root.join("data")).unwrap();
        std::fs::create_dir(&outside).unwrap();
        std::fs::write(outside.join("secret.txt"), "secret\n").unwrap();
        let folder = root.clone();
        let elsewhere = outside.clone();
        BEFORE_LIST_OPEN.with(|slot| {
            *slot.borrow_mut() = Some(Box::new(move || {
                std::fs::remove_dir(folder.join("data")).unwrap();
                std::os::unix::fs::symlink(&elsewhere, folder.join("data")).unwrap();
            }));
        });
        let result = list_level(&root, "data");
        assert!(
            result.is_err(),
            "a swapped link must be refused, not listed: {result:?}"
        );
    }

    /// Runs, once, the hook a test armed for the moment after the listing
    /// opened the directory it reads.
    pub(super) fn run_after_list_open_hook() {
        if let Some(hook) = AFTER_LIST_OPEN.with(|slot| slot.borrow_mut().take()) {
            hook();
        }
    }

    /// A subfolder swapped for an escaping link after the listing opened it lets
    /// the listing read nothing from the folder the link points at: no line
    /// count, no binary flag, and no fingerprint of its entries.
    #[test]
    fn listing_reads_nothing_from_a_subfolder_swapped_after_the_open() {
        let tmp = crate::test_scratch::ScratchDir::new();
        let root = tmp.path().join("agent");
        let outside = tmp.path().join("outside");
        std::fs::create_dir_all(root.join("data")).unwrap();
        std::fs::create_dir(&outside).unwrap();
        std::fs::write(root.join("data/notes.md"), "inside\n").unwrap();
        std::fs::write(outside.join("notes.md"), "1\n2\n3\n4\n5\n6\n").unwrap();
        std::fs::write(root.join("data/blob.bin"), "text\n").unwrap();
        std::fs::write(outside.join("blob.bin"), [0_u8, 1, 2, 3]).unwrap();
        std::fs::create_dir(root.join("data/nested")).unwrap();
        std::fs::create_dir(outside.join("nested")).unwrap();
        let inside_fingerprint = {
            let fd = open_list_dir(&root, "data").unwrap();
            let stat = statat(&fd, "nested", AtFlags::SYMLINK_NOFOLLOW).unwrap();
            dir_stat_fingerprint(&stat)
        };
        let inside_fingerprint = Some(inside_fingerprint);
        let folder = root.clone();
        let elsewhere = outside.clone();
        AFTER_LIST_OPEN.with(|slot| {
            *slot.borrow_mut() = Some(Box::new(move || {
                std::fs::rename(folder.join("data"), folder.join("data-moved")).unwrap();
                std::os::unix::fs::symlink(&elsewhere, folder.join("data")).unwrap();
            }));
        });
        let entries = list_level(&root, "data").expect("list the folder it opened");
        let notes = entries
            .iter()
            .find(|e| e.path == "data/notes.md")
            .expect("notes.md listed");
        let blob = entries
            .iter()
            .find(|e| e.path == "data/blob.bin")
            .expect("blob.bin listed");
        let nested = entries
            .iter()
            .find(|e| e.path == "data/nested")
            .expect("nested listed");
        let expected = ChangedFileKind::LazyDirectory {
            fingerprint: inside_fingerprint,
        };
        let mut read_outside = Vec::new();
        if notes.additions != 0 {
            read_outside.push(format!("notes.md has {} line(s)", notes.additions));
        }
        if blob.binary {
            read_outside.push("blob.bin is flagged binary".to_string());
        }
        if nested.kind != expected {
            read_outside.push(format!("nested has {:?}", nested.kind));
        }
        assert!(
            read_outside.is_empty(),
            "the listing read from the folder the link points at: {read_outside:?}"
        );
    }

    #[test]
    fn empty_folder_holding_only_marker_lists_nothing() {
        let tmp = crate::test_scratch::ScratchDir::new();
        let created = create_agent_folder(tmp.path(), "scratch").expect("create agent folder");
        assert!(created.path.join(MARKER_FILE_NAME).exists());

        let entries = list_level(&created.path, "").expect("list root");
        assert!(
            entries.is_empty(),
            "folder with only .dux-agent-folder must list empty, got {entries:?}"
        );
    }

    #[test]
    fn top_level_lists_files_with_counts_binary_flag_and_folded_dirs_sorted_together() {
        let tmp = crate::test_scratch::ScratchDir::new();
        let created = create_agent_folder(tmp.path(), "scratch").expect("create agent folder");
        let root = &created.path;
        std::fs::create_dir(root.join("data")).unwrap();
        std::fs::write(root.join("data/input.json"), "1\n2\n3\n4\n5\n").unwrap();
        std::fs::create_dir(root.join("scripts")).unwrap();
        std::fs::write(root.join("scripts/run.sh"), "#!/bin/sh\necho hi\n").unwrap();
        std::fs::write(root.join("notes.md"), "a\nb\nc\nd\ne\n").unwrap();
        std::fs::write(root.join("plan.md"), "1\n2\n3\n4\n5\n6").unwrap();
        std::fs::write(root.join("img.bin"), [0_u8, 1, 2, 3]).unwrap();

        let entries = list_level(root, "").expect("list root");
        let paths: Vec<&str> = entries.iter().map(|e| e.path.as_str()).collect();
        assert_eq!(
            paths,
            vec!["data", "img.bin", "notes.md", "plan.md", "scripts"],
            "entries must sort alphabetically with folders and files together, hiding marker"
        );
        assert!(matches!(
            entries[0].kind,
            ChangedFileKind::LazyDirectory {
                fingerprint: Some(_)
            }
        ));
        assert_eq!(entries[0].status, "?");
        assert_eq!(entries[0].additions, 0);

        assert!(entries[1].binary);
        assert_eq!(entries[1].additions, 0);
        assert_eq!(entries[1].kind, ChangedFileKind::File);

        assert!(!entries[2].binary);
        assert_eq!(entries[2].additions, 5);
        assert_eq!(entries[2].deletions, 0);

        assert_eq!(entries[3].additions, 6);
        assert!(matches!(
            entries[4].kind,
            ChangedFileKind::LazyDirectory {
                fingerprint: Some(_)
            }
        ));
    }

    #[test]
    fn folded_folder_is_not_read_until_opened() {
        let tmp = crate::test_scratch::ScratchDir::new();
        let root = tmp.path().join("agent");
        std::fs::create_dir(&root).unwrap();
        let locked = root.join("huge-locked");
        std::fs::create_dir(&locked).unwrap();
        std::fs::write(locked.join("secret.txt"), "hello\n").unwrap();
        std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o000)).unwrap();

        let result = list_level(&root, "");
        // Restore permissions before asserting so cleanup never fails.
        std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o755)).unwrap();

        let entries = result.expect("listing top level must not read inside folded folders");
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].path, "huge-locked");
        assert!(matches!(
            entries[0].kind,
            ChangedFileKind::LazyDirectory { .. }
        ));
    }

    #[test]
    fn listing_subfolder_returns_one_level_and_refuses_escapes_and_symlinks() {
        let tmp = crate::test_scratch::ScratchDir::new();
        let root = tmp.path().join("agent");
        let outside = tmp.path().join("outside");
        std::fs::create_dir_all(root.join("data/nested")).unwrap();
        std::fs::create_dir(&outside).unwrap();
        std::fs::write(root.join("data/input.json"), "a\nb\n").unwrap();
        std::fs::write(root.join("data/nested/deep.txt"), "deep\n").unwrap();
        std::fs::write(outside.join("secret.txt"), "secret\n").unwrap();
        std::os::unix::fs::symlink(&outside, root.join("escape")).unwrap();

        let top = list_level(&root, "").expect("list root");
        let escape_row = top
            .iter()
            .find(|e| e.path == "escape")
            .expect("symlink listed");
        assert_eq!(
            escape_row.kind,
            ChangedFileKind::Symlink,
            "a symlink to a dir must be listed as a symlink without following it"
        );
        assert_eq!(escape_row.additions, 0);

        let children = list_level(&root, "data").expect("list data");
        let paths: Vec<&str> = children.iter().map(|e| e.path.as_str()).collect();
        assert_eq!(paths, vec!["data/input.json", "data/nested"]);
        assert_eq!(children[0].additions, 2);
        assert!(matches!(
            children[1].kind,
            ChangedFileKind::LazyDirectory { .. }
        ));

        assert!(matches!(
            list_level(&root, "../outside"),
            Err(PlainFolderListError::InvalidPath)
        ));
        assert!(matches!(
            list_level(&root, "/etc"),
            Err(PlainFolderListError::InvalidPath)
        ));
        assert!(matches!(
            list_level(&root, "escape"),
            Err(PlainFolderListError::Symlink)
        ));
        assert!(matches!(
            list_level(&root, MARKER_FILE_NAME),
            Err(PlainFolderListError::ProtectedMarker)
        ));
    }

    #[test]
    fn delete_entry_removes_file_and_folder_and_refuses_marker_and_escapes() {
        let tmp = crate::test_scratch::ScratchDir::new();
        let created = create_agent_folder(tmp.path(), "scratch").expect("create agent folder");
        let root = &created.path;
        let outside = tmp.path().join("outside");
        std::fs::create_dir(&outside).unwrap();
        let victim = outside.join("victim.txt");
        std::fs::write(&victim, "keep me\n").unwrap();

        std::fs::write(root.join("notes.md"), "hello\n").unwrap();
        std::fs::create_dir_all(root.join("data/sub")).unwrap();
        std::fs::write(root.join("data/sub/a.txt"), "a\n").unwrap();
        std::os::unix::fs::symlink(&outside, root.join("escape-dir")).unwrap();
        std::os::unix::fs::symlink(&victim, root.join("escape-file")).unwrap();

        // Deleting the marker is always refused.
        assert!(matches!(
            delete_entry(root, MARKER_FILE_NAME, || Ok(Cleared::any_for_tests())),
            Err(PlainFolderDeleteError::ProtectedMarker)
        ));
        assert!(root.join(MARKER_FILE_NAME).exists());

        // Paths outside the folder or leaving it through links are refused.
        for bad in ["", ".", "..", "../outside/victim.txt", "/tmp/x", "a/../b"] {
            assert!(
                matches!(
                    delete_entry(root, bad, || Ok(Cleared::any_for_tests())),
                    Err(PlainFolderDeleteError::InvalidPath)
                ),
                "expected InvalidPath for {bad:?}"
            );
        }
        assert!(matches!(
            delete_entry(root, "escape-dir/victim.txt", || Ok(
                Cleared::any_for_tests()
            )),
            Err(PlainFolderDeleteError::EscapesFolder)
        ));
        // Discarding a symlink itself removes only the link, never its outside target.
        delete_entry(root, "escape-file", || Ok(Cleared::any_for_tests()))
            .expect("unlink escape-file");
        assert!(fs::symlink_metadata(root.join("escape-file")).is_err());
        assert!(victim.exists(), "outside file must never be deleted");

        // Deleting a missing file reports NotFound.
        assert!(matches!(
            delete_entry(root, "no-such-file.txt", || Ok(Cleared::any_for_tests())),
            Err(PlainFolderDeleteError::NotFound)
        ));

        // Occupancy refusal stops the delete before touching disk.
        assert!(matches!(
            delete_entry(root, "notes.md", || Err(Prose::new().text("occupied"))),
            Err(PlainFolderDeleteError::Occupied(_))
        ));
        assert!(root.join("notes.md").exists());

        // Deleting a file and a folder succeed and remove them from disk.
        delete_entry(root, "notes.md", || Ok(Cleared::any_for_tests())).expect("delete file");
        assert!(!root.join("notes.md").exists());
        delete_entry(root, "data", || Ok(Cleared::any_for_tests())).expect("delete folder");
        assert!(!root.join("data").exists());
        assert!(root.join(MARKER_FILE_NAME).exists());
    }

    #[test]
    fn delete_entry_never_deletes_marker_through_symlinks_or_folders_containing_links() {
        let tmp = crate::test_scratch::ScratchDir::new();
        let created = create_agent_folder(tmp.path(), "scratch").expect("create agent folder");
        let root = &created.path;
        std::fs::write(root.join("notes.md"), "hello\n").unwrap();
        std::os::unix::fs::symlink(".", root.join("self")).unwrap();
        std::fs::create_dir(root.join("sub")).unwrap();
        std::os::unix::fs::symlink("..", root.join("sub/up")).unwrap();
        std::os::unix::fs::symlink(format!("../{MARKER_FILE_NAME}"), root.join("sub/mark"))
            .unwrap();

        assert!(matches!(
            delete_entry(root, &format!("self/{MARKER_FILE_NAME}"), || Ok(
                Cleared::any_for_tests()
            )),
            Err(PlainFolderDeleteError::ProtectedMarker)
        ));
        assert!(root.join(MARKER_FILE_NAME).exists());

        assert!(matches!(
            delete_entry(root, &format!("self/self/{MARKER_FILE_NAME}"), || Ok(
                Cleared::any_for_tests()
            )),
            Err(PlainFolderDeleteError::ProtectedMarker)
        ));
        assert!(root.join(MARKER_FILE_NAME).exists());

        assert!(matches!(
            delete_entry(root, &format!("sub/up/{MARKER_FILE_NAME}"), || Ok(
                Cleared::any_for_tests()
            )),
            Err(PlainFolderDeleteError::ProtectedMarker)
        ));
        assert!(root.join(MARKER_FILE_NAME).exists());

        // Traversing an in-folder symlink to reach another file or folder is also refused.
        assert!(
            delete_entry(root, "self/notes.md", || Ok(Cleared::any_for_tests())).is_err(),
            "discard must not traverse a symlink ancestor"
        );
        assert!(root.join("notes.md").exists());

        // Discarding a folder holding links back to root or the marker removes only that folder.
        delete_entry(root, "sub", || Ok(Cleared::any_for_tests())).expect("delete sub");
        assert!(!root.join("sub").exists());
        assert!(root.join(MARKER_FILE_NAME).exists());

        // Discarding the link to `.` removes only the link itself, keeping the folder and marker.
        delete_entry(root, "self", || Ok(Cleared::any_for_tests())).expect("delete self link");
        assert!(fs::symlink_metadata(root.join("self")).is_err());
        assert!(root.join(MARKER_FILE_NAME).exists());
        assert!(root.join("notes.md").exists());
    }

    /// A folder nested 192 levels deep is deleted on a thread whose stack
    /// cannot hold one frame per level, so the walk keeps the depth on the
    /// heap. The test fits the 256 open files macOS allows by default and
    /// never raises the limit.
    #[test]
    fn a_folder_192_levels_deep_is_deleted_on_a_stack_too_small_for_a_frame_per_level() {
        // The walk holds one open descriptor per level while it empties the
        // tree (building it holds two at a time), plus `MARGIN` for the
        // harness's own files.
        const DEPTH: u64 = 192;
        const MARGIN: u64 = 64;
        // Far less than one frame per level of a recursive walk needs.
        const STACK_BYTES: usize = 64 * 1024;
        let allowed = rustix::process::getrlimit(rustix::process::Resource::Nofile)
            .current
            .unwrap_or(u64::MAX);
        // A machine that cannot cover the tree cannot stand for the walk this
        // test is about, so it says what stopped it instead of passing on a
        // shallow tree.
        assert!(
            allowed >= DEPTH + MARGIN,
            "this machine allows {allowed} open files, too few for the {DEPTH}-level tree and this \
             test's own; raise the open-file limit and run it again"
        );
        let tmp = crate::test_scratch::ScratchDir::new();
        let created = create_agent_folder(tmp.path(), "scratch").expect("create agent folder");
        let mut level = open(
            &created.path,
            OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC,
            Mode::empty(),
        )
        .expect("open the created folder");
        for _ in 0..DEPTH {
            rustix::fs::mkdirat(&level, "deep", Mode::from_bits_truncate(0o755))
                .expect("make a level");
            let next = openat(
                &level,
                "deep",
                OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
                Mode::empty(),
            )
            .expect("open the level below");
            level = next;
        }
        drop(level);

        let path = created.path.clone();
        std::thread::Builder::new()
            .stack_size(STACK_BYTES)
            .spawn(move || delete_entry(&path, "deep", || Ok(Cleared::any_for_tests())))
            .expect("spawn the delete")
            .join()
            .expect("the walking thread finishes")
            .expect("delete the deep folder");
        assert!(!created.path.join("deep").exists());
        assert!(created.path.join(MARKER_FILE_NAME).exists());
    }

    #[test]
    fn delete_entry_survives_ancestor_swap_for_symlink_between_check_and_removal() {
        let tmp = crate::test_scratch::ScratchDir::new();
        let created = create_agent_folder(tmp.path(), "scratch").expect("create agent folder");
        let root = &created.path;
        let outside = tmp.path().join("outside");
        std::fs::create_dir_all(outside.join("tree")).unwrap();
        let outside_file = outside.join("tree/secret.txt");
        std::fs::write(&outside_file, "keep me\n").unwrap();

        // Swap `sub` for a link to `.` inside the clear closure: the root marker must survive
        // and the original checked entry inside `sub` (now `sub-moved`) is what gets removed.
        std::fs::create_dir(root.join("sub")).unwrap();
        std::fs::write(
            root.join("sub").join(MARKER_FILE_NAME),
            "not the root mark\n",
        )
        .unwrap();
        let sub_swap_root = root.clone();
        delete_entry(root, &format!("sub/{MARKER_FILE_NAME}"), move || {
            std::fs::rename(sub_swap_root.join("sub"), sub_swap_root.join("sub-moved")).unwrap();
            std::os::unix::fs::symlink(".", sub_swap_root.join("sub")).unwrap();
            Ok(Cleared::any_for_tests())
        })
        .expect("delete original checked entry inside moved sub");
        assert!(
            root.join(MARKER_FILE_NAME).exists(),
            "dux's mark file must never be deleted when `sub` is swapped for a link to `.`"
        );
        assert!(
            !root.join("sub-moved").join(MARKER_FILE_NAME).exists(),
            "the original checked entry must be what was removed"
        );

        // Swap `sub2` for a link to `outside` inside the clear closure: outside files must survive
        // and the original checked tree inside `sub2` (now `sub2-moved`) is what gets removed.
        std::fs::create_dir_all(root.join("sub2/tree")).unwrap();
        std::fs::write(root.join("sub2/tree/inner.txt"), "inner\n").unwrap();
        let outside_for_swap = outside.clone();
        let outside_swap_root = root.clone();
        delete_entry(root, "sub2/tree", move || {
            std::fs::rename(
                outside_swap_root.join("sub2"),
                outside_swap_root.join("sub2-moved"),
            )
            .unwrap();
            std::os::unix::fs::symlink(&outside_for_swap, outside_swap_root.join("sub2")).unwrap();
            Ok(Cleared::any_for_tests())
        })
        .expect("delete original checked tree inside moved sub2");
        assert!(
            outside_file.exists(),
            "outside files must never be deleted when `sub2` is swapped for a link to outside"
        );
        assert!(
            !root.join("sub2-moved/tree").exists(),
            "the original checked tree must be what was removed"
        );
    }

    #[test]
    fn list_level_skips_line_count_for_file_larger_than_default_limit() {
        let tmp = crate::test_scratch::ScratchDir::new();
        let created = create_agent_folder(tmp.path(), "scratch").expect("create agent folder");
        let root = &created.path;
        // Write a >1 MiB text file (550_000 two-byte lines = 1_100_000 bytes).
        let big = "a\n".repeat(550_000);
        assert!(big.len() > 1024 * 1024);
        std::fs::write(root.join("huge.txt"), &big).unwrap();
        std::fs::write(root.join("small.txt"), "one\ntwo\n").unwrap();

        let entries = list_level(root, "").expect("list root");
        let huge = entries.iter().find(|e| e.path == "huge.txt").expect("huge");
        let small = entries
            .iter()
            .find(|e| e.path == "small.txt")
            .expect("small");
        assert_eq!(small.additions, 2);
        assert_eq!(
            huge.additions, 0,
            "file over the line-count byte limit must show no +N"
        );
        assert!(
            !huge.binary,
            "file over the line-count byte limit must not be flagged binary"
        );
    }

    #[test]
    fn list_level_cached_reuses_unchanged_line_counts_and_skips_files_over_byte_limit() {
        let tmp = crate::test_scratch::ScratchDir::new();
        let created = create_agent_folder(tmp.path(), "scratch").expect("create agent folder");
        let root = &created.path;
        std::fs::write(root.join("small.txt"), "one\ntwo\nthree\n").unwrap();
        std::fs::write(root.join("large.txt"), "a\n".repeat(100)).unwrap();

        let cache = LineCountCache::new();
        let first = list_level_cached(root, "", 100, Some(&cache)).expect("first list");
        assert_eq!(
            first
                .iter()
                .find(|e| e.path == "small.txt")
                .unwrap()
                .additions,
            3
        );
        let large = first.iter().find(|e| e.path == "large.txt").unwrap();
        assert_eq!(large.additions, 0);
        assert!(!large.binary);
        assert_eq!(
            cache.content_reads(),
            1,
            "only small.txt should be read; large.txt is over the limit"
        );

        // Second tick with nothing changed: zero new file content reads.
        let second = list_level_cached(root, "", 100, Some(&cache)).expect("second list");
        assert_eq!(
            second
                .iter()
                .find(|e| e.path == "small.txt")
                .unwrap()
                .additions,
            3
        );
        assert_eq!(
            cache.content_reads(),
            1,
            "unchanged files must not be read again on refresh ticks"
        );

        // Modifying small.txt invalidates only its cached entry.
        std::fs::write(root.join("small.txt"), "1\n2\n3\n4\n5\n").unwrap();
        let third = list_level_cached(root, "", 100, Some(&cache)).expect("third list");
        assert_eq!(
            third
                .iter()
                .find(|e| e.path == "small.txt")
                .unwrap()
                .additions,
            5
        );
        assert_eq!(cache.content_reads(), 2);

        // Raising the limit reads large.txt without re-reading unchanged small.txt.
        let fourth = list_level_cached(root, "", 500, Some(&cache)).expect("fourth list");
        assert_eq!(
            fourth
                .iter()
                .find(|e| e.path == "large.txt")
                .unwrap()
                .additions,
            100
        );
        assert_eq!(cache.content_reads(), 3);

        // Setting the limit to 0 skips line counting for every file without reading.
        let disabled = list_level_cached(root, "", 0, Some(&cache)).expect("disabled list");
        assert!(disabled.iter().all(|e| e.additions == 0 && !e.binary));
        assert_eq!(cache.content_reads(), 3);
    }

    #[test]
    fn prepare_delete_refuses_with_changed_when_entry_is_swapped_before_delete() {
        let tmp = crate::test_scratch::ScratchDir::new();
        let created = create_agent_folder(tmp.path(), "scratch").expect("create agent folder");
        let root = &created.path;
        let outside = tmp.path().join("outside");
        std::fs::create_dir(&outside).unwrap();
        let entry = root.join("entry");
        std::os::unix::fs::symlink(&outside, &entry).unwrap();

        let prepared = prepare_delete(root, "entry").expect("prepare symlink");
        assert!(prepared.is_symlink());

        // Swap the symlink for a real directory before deletion runs.
        std::fs::remove_file(&entry).unwrap();
        std::fs::create_dir(&entry).unwrap();
        std::fs::write(entry.join("keep.txt"), "keep\n").unwrap();

        let err = prepared
            .delete(|| Ok(Cleared::any_for_tests()))
            .expect_err("swapped entry must be refused");
        assert!(
            matches!(err, PlainFolderDeleteError::Changed),
            "expected Changed, got {err:?}"
        );
        assert!(entry.join("keep.txt").exists());
    }

    #[test]
    fn marker_protection_allows_distinct_hard_link_refuses_alias_and_fails_closed_on_marker_error()
    {
        let tmp = crate::test_scratch::ScratchDir::new();
        let created = create_agent_folder(tmp.path(), "scratch").expect("create agent folder");
        let root = &created.path;
        let marker_bytes = fs::read(root.join(MARKER_FILE_NAME)).unwrap();
        let link = root.join("user-hardlink.txt");
        fs::hard_link(root.join(MARKER_FILE_NAME), &link).unwrap();

        // When the directory cannot tell the entry apart from the mark (e.g. a case-insensitive
        // alias not listed separately, or an unreadable directory), refuse with SameFileAsMarker.
        let alias_err = inspect_delete_target_with(root, "user-hardlink.txt", stat_marker, |_| {
            Ok(vec![CString::new(MARKER_FILE_NAME).unwrap()])
        })
        .expect_err("entry sharing mark inode without its own directory entry must be refused");
        assert!(matches!(
            alias_err,
            PlainFolderDeleteError::SameFileAsMarker
        ));

        let unreadable_dir_err =
            inspect_delete_target_with(root, "user-hardlink.txt", stat_marker, |_| {
                Err(std::io::Error::from_raw_os_error(libc::EACCES))
            })
            .expect_err("unreadable directory must fail closed with SameFileAsMarker");
        assert!(matches!(
            unreadable_dir_err,
            PlainFolderDeleteError::SameFileAsMarker
        ));

        // An error reading the mark (other than absence) refuses the discard rather than skipping.
        let marker_read_err = inspect_delete_target_with(
            root,
            "user-hardlink.txt",
            |_| {
                Err(std::io::Error::new(
                    std::io::ErrorKind::PermissionDenied,
                    "denied",
                ))
            },
            dir_entry_names,
        )
        .expect_err("error reading mark must refuse discard");
        assert!(matches!(
            marker_read_err,
            PlainFolderDeleteError::Io(ref err) if err.kind() == std::io::ErrorKind::PermissionDenied
        ));

        // On a filesystem that lists the hard link separately, deleting it succeeds and keeps the mark.
        delete_entry(root, "user-hardlink.txt", || Ok(Cleared::any_for_tests()))
            .expect("distinct hard link should be deletable");
        assert!(fs::symlink_metadata(&link).is_err());
        assert_eq!(fs::read(root.join(MARKER_FILE_NAME)).unwrap(), marker_bytes);
    }

    /// A path the guard cannot judge is refused rather than allowed: it cannot
    /// tell whether it names the mark.
    #[test]
    fn check_marker_write_refuses_a_path_it_cannot_judge() {
        let tmp = crate::test_scratch::ScratchDir::new();
        let created = create_agent_folder(tmp.path(), "scratch").expect("create agent folder");
        let root = &created.path;
        fs::create_dir(root.join("sub")).unwrap();
        for rel_path in [
            format!("sub/../{MARKER_FILE_NAME}"),
            format!("/elsewhere/{MARKER_FILE_NAME}"),
        ] {
            assert!(
                matches!(
                    check_marker_write(root, &rel_path, MarkerAccess::OverwriteContent),
                    Err(MarkerProtectionError::Unjudgeable)
                ),
                "{rel_path} must be refused as a path the guard cannot judge"
            );
        }
    }

    #[test]
    fn check_marker_write_distinguishes_entry_only_from_content_overwrite_and_subfolders() {
        let tmp = crate::test_scratch::ScratchDir::new();
        let created = create_agent_folder(tmp.path(), "scratch").expect("create agent folder");
        let root = &created.path;
        fs::create_dir(root.join("sub")).unwrap();
        fs::hard_link(root.join(MARKER_FILE_NAME), root.join("sub/hard.txt")).unwrap();
        fs::write(root.join("sub").join(MARKER_FILE_NAME), "user file\n").unwrap();

        assert!(matches!(
            check_marker_write(root, MARKER_FILE_NAME, MarkerAccess::EntryOnly),
            Err(MarkerProtectionError::ProtectedMarker)
        ));
        assert!(matches!(
            check_marker_write(root, "sub/hard.txt", MarkerAccess::OverwriteContent),
            Err(MarkerProtectionError::SameFileAsMarker)
        ));
        assert!(check_marker_write(root, "sub/hard.txt", MarkerAccess::EntryOnly).is_ok());
        assert!(
            check_marker_write(
                root,
                &format!("sub/{MARKER_FILE_NAME}"),
                MarkerAccess::OverwriteContent
            )
            .is_ok()
        );
    }
}
