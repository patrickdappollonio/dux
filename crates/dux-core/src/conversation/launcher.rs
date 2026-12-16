//! The launcher script a CLI's hook runs when the hook's text has to stay the
//! same for every launch, because the CLI asks the person again whenever it
//! changes.
//!
//! It is `reporters/report` inside `~/.dux` on macOS and `~/.config/dux`
//! elsewhere: `DUX_HOME` and `XDG_CONFIG_HOME` do not move it, so every install
//! of one person uses one path. Its text never depends on the version: it runs
//! the dux the launch's `DUX_REPORT_BIN` names, and exits quietly outside dux.
//!
//! Only its owner can write to it or its folder. dux writes it when it is
//! missing or different, and never uses one somebody else could have changed.

use std::fs;
use std::io::{self, Write as _};
use std::os::unix::fs::{
    DirBuilderExt as _, MetadataExt as _, OpenOptionsExt as _, PermissionsExt as _,
};
use std::path::{Path, PathBuf};

use crate::file_modes::{PRIVATE_DIR_MODE, PRIVATE_PROGRAM_MODE, WRITABLE_BY_OTHERS};

/// The launcher's text, the same for every version and install.
pub const LAUNCHER_TEXT: &str = "#!/bin/sh\n\
[ -x \"$DUX_REPORT_BIN\" ] || exit 0\n\
exec \"$DUX_REPORT_BIN\" report-conversation \"$1\"\n";

/// The folder of dux's reporters for the person whose home is `home`.
pub fn reporters_dir(home: &Path) -> PathBuf {
    #[cfg(target_os = "macos")]
    let root = home.join(".dux");
    #[cfg(not(target_os = "macos"))]
    let root = home.join(".config").join("dux");
    root.join("reporters")
}

/// The launcher's path for the person whose home is `home`.
pub fn launcher_path(home: &Path) -> PathBuf {
    reporters_dir(home).join("report")
}

/// Why dux does not use the launcher.
#[derive(Debug)]
pub enum LauncherRefused {
    /// The folder or the script is a link.
    Link(PathBuf),
    /// It belongs to another user.
    OtherOwner(PathBuf),
    /// Its group or others can write to it.
    WritableByOthers(PathBuf),
    /// It is not a folder or a file, as its place needs.
    WrongKind(PathBuf),
    /// It could not be read or written.
    Io(PathBuf, io::Error),
}

impl std::fmt::Display for LauncherRefused {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Link(path) => write!(f, "{} is a link", path.display()),
            Self::OtherOwner(path) => write!(f, "{} belongs to another user", path.display()),
            Self::WritableByOthers(path) => {
                write!(f, "others than its owner can write to {}", path.display())
            }
            Self::WrongKind(path) => write!(f, "{} is not what dux keeps there", path.display()),
            Self::Io(path, err) => write!(f, "{} could not be used: {err}", path.display()),
        }
    }
}

impl std::error::Error for LauncherRefused {}

/// The launcher for the person whose home is `home`, written first when it is
/// missing or different.
///
/// # Errors
///
/// Why dux does not use it: a link, another owner, a folder or file others can
/// write to, or a failed read or write.
pub fn ensure_launcher(home: &Path) -> Result<PathBuf, LauncherRefused> {
    let folder = reporters_dir(home);
    match fs::symlink_metadata(&folder) {
        Ok(meta) => check_owned(&folder, &meta, Kind::Folder)?,
        Err(err) if err.kind() == io::ErrorKind::NotFound => create_folder(&folder)?,
        Err(err) => return Err(LauncherRefused::Io(folder, err)),
    }
    let script = folder.join("report");
    match fs::symlink_metadata(&script) {
        Ok(meta) => {
            check_owned(&script, &meta, Kind::File)?;
            let same = fs::read(&script).map_err(|err| LauncherRefused::Io(script.clone(), err))?
                == LAUNCHER_TEXT.as_bytes();
            if same && meta.permissions().mode() & 0o777 == PRIVATE_PROGRAM_MODE {
                return Ok(script);
            }
        }
        Err(err) if err.kind() == io::ErrorKind::NotFound => {}
        Err(err) => return Err(LauncherRefused::Io(script, err)),
    }
    write_script(&folder, &script)?;
    Ok(script)
}

/// [`ensure_launcher`] for this process's user, logging why when it is refused.
pub fn launcher_for_user() -> Option<PathBuf> {
    let home = home::home_dir()?;
    ensure_launcher(&home)
        .inspect_err(|refused| {
            crate::logger::warn(&format!(
                "dux does not use its report launcher: {refused}. Remove it so dux can write it again."
            ));
        })
        .ok()
}

#[derive(Clone, Copy)]
enum Kind {
    Folder,
    File,
}

fn check_owned(path: &Path, meta: &fs::Metadata, kind: Kind) -> Result<(), LauncherRefused> {
    let owned = || path.to_path_buf();
    if meta.file_type().is_symlink() {
        return Err(LauncherRefused::Link(owned()));
    }
    let right_kind = match kind {
        Kind::Folder => meta.is_dir(),
        Kind::File => meta.is_file(),
    };
    if !right_kind {
        return Err(LauncherRefused::WrongKind(owned()));
    }
    if meta.uid() != crate::control_socket::current_uid() {
        return Err(LauncherRefused::OtherOwner(owned()));
    }
    if meta.permissions().mode() & WRITABLE_BY_OTHERS != 0 {
        return Err(LauncherRefused::WritableByOthers(owned()));
    }
    Ok(())
}

fn create_folder(folder: &Path) -> Result<(), LauncherRefused> {
    let io_err = |err| LauncherRefused::Io(folder.to_path_buf(), err);
    if let Some(root) = folder.parent() {
        crate::file_modes::create_private_dir_all(root).map_err(io_err)?;
    }
    fs::DirBuilder::new()
        .mode(PRIVATE_DIR_MODE)
        .create(folder)
        .map_err(io_err)?;
    // The umask may have taken bits the mode asked for.
    fs::set_permissions(folder, fs::Permissions::from_mode(PRIVATE_DIR_MODE)).map_err(io_err)
}

/// Write the launcher beside `script` and rename it into place, so a CLI never
/// runs half of it.
fn write_script(folder: &Path, script: &Path) -> Result<(), LauncherRefused> {
    let temporary = folder.join(format!(".report.{}.tmp", uuid::Uuid::new_v4().simple()));
    let written = (|| {
        let mut file = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(PRIVATE_PROGRAM_MODE)
            .open(&temporary)?;
        file.write_all(LAUNCHER_TEXT.as_bytes())?;
        file.set_permissions(fs::Permissions::from_mode(PRIVATE_PROGRAM_MODE))?;
        file.sync_all()?;
        fs::rename(&temporary, script)
    })();
    written.map_err(|err| {
        let _ = fs::remove_file(&temporary);
        LauncherRefused::Io(script.to_path_buf(), err)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mode_of(path: &Path) -> u32 {
        fs::symlink_metadata(path)
            .expect("meta")
            .permissions()
            .mode()
            & 0o777
    }

    #[test]
    fn the_launcher_is_written_owner_only_and_restored_when_changed() {
        let home = tempfile::tempdir().expect("home");
        let script = ensure_launcher(home.path()).expect("written");
        assert_eq!(script, launcher_path(home.path()));
        assert_eq!(fs::read_to_string(&script).expect("read"), LAUNCHER_TEXT);
        assert_eq!(mode_of(&script), 0o700);
        assert_eq!(mode_of(&reporters_dir(home.path())), 0o700);

        fs::write(&script, "#!/bin/sh\necho changed\n").expect("change");
        ensure_launcher(home.path()).expect("restored");
        assert_eq!(fs::read_to_string(&script).expect("read"), LAUNCHER_TEXT);

        fs::set_permissions(&script, fs::Permissions::from_mode(0o600)).expect("chmod");
        ensure_launcher(home.path()).expect("restored");
        assert_eq!(
            mode_of(&script),
            0o700,
            "a launcher that cannot run is written again"
        );
        let leftovers: Vec<_> = fs::read_dir(reporters_dir(home.path()))
            .expect("list")
            .map(|entry| entry.expect("entry").file_name())
            .collect();
        assert_eq!(leftovers, vec![std::ffi::OsString::from("report")]);
    }

    #[test]
    fn a_folder_or_script_others_can_write_or_a_link_is_refused_and_left_alone() {
        let home = tempfile::tempdir().expect("home");
        let script = ensure_launcher(home.path()).expect("written");
        let folder = reporters_dir(home.path());

        fs::set_permissions(&folder, fs::Permissions::from_mode(0o770)).expect("chmod");
        assert!(matches!(
            ensure_launcher(home.path()),
            Err(LauncherRefused::WritableByOthers(path)) if path == folder
        ));
        assert_eq!(mode_of(&folder), 0o770, "dux does not change it");
        fs::set_permissions(&folder, fs::Permissions::from_mode(0o700)).expect("chmod");

        fs::set_permissions(&script, fs::Permissions::from_mode(0o720)).expect("chmod");
        assert!(matches!(
            ensure_launcher(home.path()),
            Err(LauncherRefused::WritableByOthers(path)) if path == script
        ));
        fs::remove_file(&script).expect("remove");

        let elsewhere = home.path().join("elsewhere");
        fs::write(&elsewhere, LAUNCHER_TEXT).expect("write");
        fs::set_permissions(&elsewhere, fs::Permissions::from_mode(0o700)).expect("chmod");
        std::os::unix::fs::symlink(&elsewhere, &script).expect("link");
        assert!(matches!(
            ensure_launcher(home.path()),
            Err(LauncherRefused::Link(path)) if path == script
        ));
    }

    #[test]
    fn the_launcher_names_no_dux_home_or_version_and_runs_the_launchs_dux() {
        let home = tempfile::tempdir().expect("home");
        #[cfg(not(target_os = "macos"))]
        assert_eq!(
            launcher_path(home.path()),
            home.path().join(".config/dux/reporters/report")
        );
        assert!(!LAUNCHER_TEXT.contains(env!("CARGO_PKG_VERSION")));
        let script = ensure_launcher(home.path()).expect("written");

        let outside = std::process::Command::new(&script)
            .arg("codex")
            .env_remove("DUX_REPORT_BIN")
            .output()
            .expect("run outside dux");
        assert!(outside.status.success());
        assert!(outside.stdout.is_empty() && outside.stderr.is_empty());

        let fake = home.path().join("fake-dux");
        fs::write(&fake, "#!/bin/sh\necho \"$@\"\n").expect("fake");
        fs::set_permissions(&fake, fs::Permissions::from_mode(0o700)).expect("chmod");
        let inside = std::process::Command::new(&script)
            .arg("codex")
            .env("DUX_REPORT_BIN", &fake)
            .output()
            .expect("run inside dux");
        assert_eq!(
            String::from_utf8_lossy(&inside.stdout),
            "report-conversation codex\n"
        );
    }
}
