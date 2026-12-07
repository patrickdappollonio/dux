//! One-level lazy listing and deletion for a standalone agent's dux-created
//! plain folder (one with no git repository).

use std::fs;
use std::os::unix::fs::MetadataExt as _;
use std::path::{Path, PathBuf};

use crate::agent_folders::MARKER_FILE_NAME;
use crate::destructive::Cleared;
use crate::git::{DiffStat, UNTRACKED_STATS_MAX_FILES, untracked_file_stat};
use crate::logger;
use crate::model::{ChangedFile, ChangedFileKind, is_lexically_normal_path};
use crate::prose::Prose;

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
    /// Removing the entry failed on disk.
    Io(std::io::Error),
}

impl std::fmt::Display for PlainFolderDeleteError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::InvalidPath => f.write_str("invalid path inside the agent's folder"),
            Self::ProtectedMarker => f.write_str("cannot delete the dux folder marker"),
            Self::SymlinkTraversal => f.write_str("path goes through a symbolic link"),
            Self::EscapesFolder => f.write_str("path leaves the agent's folder"),
            Self::NotFound => f.write_str("entry does not exist"),
            Self::NonUtf8Name => f.write_str("entry name is not valid UTF-8"),
            Self::Occupied(prose) => f.write_str(&prose.plain()),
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
            | Self::SymlinkTraversal
            | Self::EscapesFolder
            | Self::NotFound
            | Self::NonUtf8Name
            | Self::Occupied(_) => None,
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
    let abs_dir = resolve_list_dir(folder, rel_dir)?;
    let read_dir = fs::read_dir(&abs_dir).map_err(|err| match err.kind() {
        std::io::ErrorKind::NotFound => PlainFolderListError::NotFound,
        std::io::ErrorKind::NotADirectory => PlainFolderListError::NotADirectory,
        _ => PlainFolderListError::Io(err),
    })?;

    let mut rows: Vec<ChangedFile> = Vec::new();
    let mut stat_budget = UNTRACKED_STATS_MAX_FILES;
    for entry in read_dir {
        let entry = match entry {
            Ok(e) => e,
            Err(e) => {
                logger::warn(&format!("plain_folder::list_level: skipping entry: {e}"));
                continue;
            }
        };
        let (name, non_utf8) = match entry.file_name().into_string() {
            Ok(valid) => (valid, false),
            Err(os) => (os.to_string_lossy().into_owned(), true),
        };
        if rel_dir.is_empty() && !non_utf8 && name == MARKER_FILE_NAME {
            continue;
        }
        let ft = match entry.file_type() {
            Ok(ft) => ft,
            Err(e) => {
                logger::warn(&format!(
                    "plain_folder::list_level: skipping entry {name}: {e}"
                ));
                continue;
            }
        };
        let path = if rel_dir.is_empty() {
            name
        } else {
            format!("{rel_dir}/{name}")
        };
        let entry_path = entry.path();
        if ft.is_symlink() {
            rows.push(ChangedFile::new(
                "?".to_string(),
                path,
                ChangedFileKind::Symlink,
            ));
        } else if ft.is_dir() {
            let fingerprint = dir_stat_fingerprint(&entry_path);
            rows.push(ChangedFile::new(
                "?".to_string(),
                path,
                ChangedFileKind::LazyDirectory { fingerprint },
            ));
        } else {
            let mut file = ChangedFile::new("?".to_string(), path, ChangedFileKind::File);
            if ft.is_file() && stat_budget > 0 {
                stat_budget -= 1;
                match untracked_file_stat(&entry_path) {
                    DiffStat::Text(additions, deletions) => {
                        file.additions = additions;
                        file.deletions = deletions;
                    }
                    DiffStat::Binary => file.binary = true,
                }
            }
            rows.push(file);
        }
    }

    rows.sort_by(|a, b| {
        (a.path.as_str(), a.status.as_str()).cmp(&(b.path.as_str(), b.status.as_str()))
    });
    Ok(rows)
}

/// True when `parent` holds a non-UTF-8 entry whose lossy spelling matches `segment`.
pub(crate) fn has_non_utf8_lossy_match(parent: &Path, segment: &str) -> bool {
    if !segment.contains('\u{FFFD}') {
        return false;
    }
    let Ok(read_dir) = fs::read_dir(parent) else {
        return false;
    };
    read_dir.flatten().any(|entry| {
        let raw = entry.file_name();
        raw.to_str().is_none() && raw.to_string_lossy() == segment
    })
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

/// O(1) directory stat fingerprint (inode, mtime, ctime) without reading inside.
fn dir_stat_fingerprint(path: &Path) -> Option<u64> {
    let meta = fs::symlink_metadata(path).ok()?;
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for value in [
        meta.dev(),
        meta.ino(),
        meta.mtime().cast_unsigned(),
        meta.mtime_nsec().cast_unsigned(),
        meta.ctime().cast_unsigned(),
        meta.ctime_nsec().cast_unsigned(),
    ] {
        for byte in value.to_le_bytes() {
            hash ^= u64::from(byte);
            hash = hash.wrapping_mul(0x0100_0000_01b3);
        }
    }
    Some(hash)
}

/// Validate that `rel_path` names a deletable entry inside `folder` without
/// traversing symlinks or touching `.dux-agent-folder`. Returns `Ok(true)` when
/// the target itself is a symbolic link (which is unlinked without following).
///
/// # Errors
///
/// Fails with [`PlainFolderDeleteError`] when the path is invalid, protected,
/// traverses a symlink, escapes the folder, is non-UTF-8, or is missing.
pub fn validate_delete_target(
    folder: &Path,
    rel_path: &str,
) -> Result<bool, PlainFolderDeleteError> {
    inspect_delete_target(folder, rel_path).map(|(_, meta)| meta.file_type().is_symlink())
}

fn inspect_delete_target(
    folder: &Path,
    rel_path: &str,
) -> Result<(PathBuf, fs::Metadata), PlainFolderDeleteError> {
    if !is_lexically_normal_path(rel_path) {
        return Err(PlainFolderDeleteError::InvalidPath);
    }
    if rel_path == MARKER_FILE_NAME {
        return Err(PlainFolderDeleteError::ProtectedMarker);
    }
    let canon_root = folder.canonicalize().map_err(PlainFolderDeleteError::Io)?;
    let canon_marker = canon_root.join(MARKER_FILE_NAME);
    let target = folder.join(rel_path);

    // Never traverse a symlink ancestor: refuse marker aliases as ProtectedMarker,
    // outside targets as EscapesFolder, and in-folder link traversal as SymlinkTraversal.
    let mut cursor = folder.to_path_buf();
    let segments: Vec<&str> = rel_path.split('/').collect();
    for segment in &segments[..segments.len() - 1] {
        let parent = cursor.clone();
        cursor.push(segment);
        match fs::symlink_metadata(&cursor) {
            Ok(meta) => {
                if meta.file_type().is_symlink() {
                    if target.canonicalize().ok().as_deref() == Some(canon_marker.as_path()) {
                        return Err(PlainFolderDeleteError::ProtectedMarker);
                    }
                    let resolves_inside = cursor
                        .canonicalize()
                        .is_ok_and(|canon| canon.starts_with(&canon_root));
                    if !resolves_inside {
                        return Err(PlainFolderDeleteError::EscapesFolder);
                    }
                    return Err(PlainFolderDeleteError::SymlinkTraversal);
                }
                if !meta.is_dir() {
                    return Err(PlainFolderDeleteError::NotFound);
                }
            }
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                if has_non_utf8_lossy_match(&parent, segment) {
                    return Err(PlainFolderDeleteError::NonUtf8Name);
                }
                return Err(PlainFolderDeleteError::NotFound);
            }
            Err(err) => return Err(PlainFolderDeleteError::Io(err)),
        }
    }

    let parent = target.parent().unwrap_or(folder);
    let canon_parent = parent.canonicalize().map_err(|err| match err.kind() {
        std::io::ErrorKind::NotFound => PlainFolderDeleteError::NotFound,
        _ => PlainFolderDeleteError::Io(err),
    })?;
    if !canon_parent.starts_with(&canon_root) {
        return Err(PlainFolderDeleteError::EscapesFolder);
    }
    let leaf = segments[segments.len() - 1];
    if canon_parent == canon_root && leaf == MARKER_FILE_NAME {
        return Err(PlainFolderDeleteError::ProtectedMarker);
    }

    let meta = fs::symlink_metadata(&target).map_err(|err| match err.kind() {
        std::io::ErrorKind::NotFound => {
            if has_non_utf8_lossy_match(parent, leaf) {
                PlainFolderDeleteError::NonUtf8Name
            } else {
                PlainFolderDeleteError::NotFound
            }
        }
        _ => PlainFolderDeleteError::Io(err),
    })?;

    // A symlink leaf is unlinked itself without following its target; real files
    // and directories must resolve strictly inside the folder and off the marker.
    if !meta.file_type().is_symlink()
        && let Ok(canon) = target.canonicalize()
    {
        if canon == canon_marker || canon_marker.starts_with(&canon) {
            return Err(PlainFolderDeleteError::ProtectedMarker);
        }
        if canon == canon_root || !canon.starts_with(&canon_root) {
            return Err(PlainFolderDeleteError::InvalidPath);
        }
    }
    Ok((target, meta))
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
    let (target, meta) = inspect_delete_target(folder, rel_path)?;

    let cleared = clear().map_err(PlainFolderDeleteError::Occupied)?;
    cleared.require(&target).map_err(|_| {
        PlainFolderDeleteError::Occupied(
            Prose::new()
                .text("dux did not touch ")
                .name(crate::home_path::shorten_home(&target))
                .text(": it was not the folder that was checked for anything living in it."),
        )
    })?;

    if meta.file_type().is_symlink() || meta.is_file() {
        fs::remove_file(&target).map_err(PlainFolderDeleteError::Io)?;
    } else {
        fs::remove_dir_all(&target).map_err(PlainFolderDeleteError::Io)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent_folders::{MARKER_FILE_NAME, create_agent_folder};
    use crate::model::ChangedFileKind;
    use std::os::unix::fs::PermissionsExt;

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
}
