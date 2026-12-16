//! Files a launch keeps for itself: a CLI's settings that hold the person's own,
//! which must not reach a command line other users of the machine can read.
//!
//! They live in `launch-files/` inside the dux directory, a folder only its
//! owner can enter, each file readable by its owner only. A file is named for
//! the dux process and the launch, and goes when its launch is over; the files
//! of an earlier dux process are removed when the next dux takes the directory.

use std::fs;
use std::io::{self, Write as _};
use std::os::unix::fs::{DirBuilderExt as _, MetadataExt as _, OpenOptionsExt as _};
use std::path::{Path, PathBuf};
use std::sync::{PoisonError, RwLock};

use super::KnownCli;
use crate::file_modes::{PRIVATE_DIR_MODE, PRIVATE_FILE_MODE};

/// The folder's name inside the dux directory.
const FOLDER_NAME: &str = "launch-files";

/// The folder of the dux directory this process holds, once it holds one.
static FOLDER: RwLock<Option<PathBuf>> = RwLock::new(None);

/// Take the launch files folder of the dux directory `root`, which this
/// process now holds alone: remove what an earlier dux process left there, and
/// keep this process's files there from now on.
pub(crate) fn take_folder(root: &Path) {
    let folder = root.join(FOLDER_NAME);
    remove_left_over(&folder, std::process::id());
    *FOLDER.write().unwrap_or_else(PoisonError::into_inner) = Some(folder);
}

/// The file launch `launch_id` of `cli` may keep, or `None` before this
/// process holds a dux directory.
pub(crate) fn path_for(cli: KnownCli, launch_id: u64) -> Option<PathBuf> {
    let folder = FOLDER
        .read()
        .unwrap_or_else(PoisonError::into_inner)
        .clone()?;
    Some(folder.join(file_name(cli, launch_id, std::process::id())))
}

fn file_name(cli: KnownCli, launch_id: u64, pid: u32) -> String {
    format!("{}-{pid}-{launch_id}.json", cli.as_str())
}

/// The dux process that made the file named `name`, when dux made it.
fn maker_of(name: &str) -> Option<u32> {
    let stem = name.strip_suffix(".json")?;
    let mut parts = stem.rsplitn(3, '-');
    let _launch: u64 = parts.next()?.parse().ok()?;
    let pid = parts.next()?.parse().ok()?;
    KnownCli::parse(parts.next()?)?;
    Some(pid)
}

/// Remove every file in `folder` that a dux process other than `pid` made.
fn remove_left_over(folder: &Path, pid: u32) {
    let Ok(entries) = fs::read_dir(folder) else {
        return;
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        let made_by = name.to_str().and_then(maker_of);
        if made_by.is_some_and(|maker| maker != pid)
            && let Err(err) = fs::remove_file(entry.path())
        {
            crate::logger::warn(&format!(
                "could not remove {}, which an earlier dux left: {err}",
                entry.path().display()
            ));
        }
    }
}

/// Write `contents` as the new file at `path`, readable by its owner only, in
/// a folder only its owner can enter, made first when it is missing.
///
/// # Errors
///
/// Fails when the folder is a link, belongs to another user or others can
/// enter it, or when the file exists already or cannot be written.
pub(crate) fn write_private(path: &Path, contents: &[u8]) -> io::Result<()> {
    let folder = path
        .parent()
        .ok_or_else(|| io::Error::other("the file has no folder"))?;
    fs::DirBuilder::new()
        .recursive(true)
        .mode(PRIVATE_DIR_MODE)
        .create(folder)?;
    let meta = fs::symlink_metadata(folder)?;
    if !meta.is_dir() || meta.uid() != rustix::process::getuid().as_raw() {
        return Err(io::Error::other(format!(
            "{} is not a folder of this user's",
            folder.display()
        )));
    }
    if meta.mode() & 0o077 != 0 {
        return Err(io::Error::other(format!(
            "others than its owner can enter {}",
            folder.display()
        )));
    }
    let mut file = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(PRIVATE_FILE_MODE)
        .custom_flags(rustix::fs::OFlags::NOFOLLOW.bits().cast_signed())
        .open(path)?;
    file.write_all(contents)?;
    file.sync_all()
}

/// A launch's own file, removed off the engine's thread when the last holder
/// lets go of it.
#[derive(Debug)]
pub(crate) struct RemovedWhenDone(PathBuf);

impl RemovedWhenDone {
    pub(crate) fn new(path: PathBuf) -> Self {
        Self(path)
    }
}

impl Drop for RemovedWhenDone {
    fn drop(&mut self) {
        let path = std::mem::take(&mut self.0);
        let removal = std::thread::Builder::new()
            .name("dux-launch-file".to_string())
            .spawn(move || match fs::remove_file(&path) {
                Ok(()) => {}
                Err(err) if err.kind() == io::ErrorKind::NotFound => {}
                Err(err) => crate::logger::warn(&format!(
                    "could not remove the launch file {}: {err}",
                    path.display()
                )),
            });
        if let Err(err) = removal {
            crate::logger::warn(&format!(
                "could not start removing a launch file, which the next start removes: {err}"
            ));
        }
    }
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::PermissionsExt as _;
    use std::time::{Duration, Instant};

    use super::*;

    #[test]
    fn a_launch_file_is_its_owners_alone_in_a_folder_only_its_owner_enters() {
        let root = tempfile::tempdir().expect("root");
        let path =
            root.path()
                .join(FOLDER_NAME)
                .join(file_name(KnownCli::Claude, 7, std::process::id()));
        write_private(&path, b"{}").expect("written");
        let mode = |path: &Path| fs::metadata(path).expect("meta").permissions().mode() & 0o777;
        assert_eq!(mode(&path), PRIVATE_FILE_MODE);
        assert_eq!(mode(path.parent().expect("folder")), PRIVATE_DIR_MODE);
        assert!(write_private(&path, b"{}").is_err(), "never written twice");

        let open = root.path().join("open");
        fs::create_dir(&open).expect("folder");
        fs::set_permissions(&open, fs::Permissions::from_mode(0o755)).expect("mode");
        assert!(write_private(&open.join("claude-1-1.json"), b"{}").is_err());
    }

    #[test]
    fn a_new_dux_removes_what_an_earlier_one_left_and_keeps_its_own() {
        let root = tempfile::tempdir().expect("root");
        let folder = root.path().join(FOLDER_NAME);
        let earlier = folder.join(file_name(KnownCli::Claude, 3, 1));
        let own = folder.join(file_name(KnownCli::Claude, 3, std::process::id()));
        let foreign = folder.join("notes.txt");
        write_private(&earlier, b"{}").expect("earlier");
        write_private(&own, b"{}").expect("own");
        fs::write(&foreign, "x").expect("foreign");
        remove_left_over(&folder, std::process::id());
        assert!(!earlier.exists(), "an earlier dux's file goes");
        assert!(own.exists() && foreign.exists());
    }

    #[test]
    fn a_launch_file_goes_when_its_last_holder_lets_go() {
        let root = tempfile::tempdir().expect("root");
        let path = root.path().join("claude-1-1.json");
        fs::write(&path, "{}").expect("write");
        let held = std::sync::Arc::new(RemovedWhenDone::new(path.clone()));
        let other = std::sync::Arc::clone(&held);
        drop(held);
        assert!(path.exists(), "still held");
        drop(other);
        let deadline = Instant::now() + Duration::from_secs(10);
        while path.exists() {
            assert!(Instant::now() < deadline, "the file stayed");
            std::thread::sleep(Duration::from_millis(10));
        }
    }
}
