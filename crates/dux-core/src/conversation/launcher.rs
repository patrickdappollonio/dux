//! The folder of dux's reporters: the launcher script a CLI's hook runs, and the
//! folders of files a CLI loads dux's hooks from. Their text is the same for every
//! version, install and launch.
//!
//! It is `reporters/` inside `~/.dux` on macOS and `~/.config/dux` elsewhere;
//! `DUX_HOME` and `XDG_CONFIG_HOME` do not move it, so every install of one person
//! uses one path. The launcher is `reporters/report`: it runs the dux the launch's
//! `DUX_REPORT_BIN` names and exits quietly outside dux. When that dux is gone, as
//! after an update that removed it, agy's title runs the person's own title
//! command, which the launch names in `DUX_REPORT_TITLE_COMMAND`.
//!
//! Only its owner can write to anything in it. dux writes a file when it is missing
//! or different and never uses one somebody else could have changed. It sets the
//! reporters folder, the folders in it and their files owner-only, and never changes
//! the mode of a folder above them. Nothing in it is ever removed, so a CLI that goes
//! on with a conversation later, inside dux or not, still finds what it started with.

use std::fs;
use std::io::{self, Read as _, Write as _};
use std::os::fd::{AsFd, OwnedFd};
use std::os::unix::fs::{DirBuilderExt as _, MetadataExt as _};
use std::path::{Path, PathBuf};

use rustix::fs::{AtFlags, Mode, OFlags};
use rustix::io::Errno;

use crate::file_modes::{PRIVATE_DIR_MODE, PRIVATE_PROGRAM_MODE, WRITABLE_BY_OTHERS};

/// The launcher's text, the same for every version and install.
pub const LAUNCHER_TEXT: &str = "#!/bin/sh\n\
[ -x \"$DUX_REPORT_BIN\" ] && exec \"$DUX_REPORT_BIN\" report-conversation \"$1\"\n\
[ \"$1\" = agy ] && [ -n \"$DUX_REPORT_TITLE_COMMAND\" ] && exec sh -c \"$DUX_REPORT_TITLE_COMMAND\"\n\
exit 0\n";

/// The launcher's file name inside [`reporters_dir`].
const SCRIPT_NAME: &str = "report";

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
    reporters_dir(home).join(SCRIPT_NAME)
}

/// Why dux does not use the launcher or a folder of its reporters.
#[derive(Debug)]
pub enum LauncherRefused {
    /// The folder or the file is a link.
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

impl LauncherRefused {
    /// The file or folder dux does not use.
    pub(crate) fn path(&self) -> &Path {
        match self {
            Self::Link(path)
            | Self::OtherOwner(path)
            | Self::WritableByOthers(path)
            | Self::WrongKind(path)
            | Self::Io(path, _) => path,
        }
    }

    /// The reason as a clause for a surface, its path as a name.
    pub(crate) fn prose(&self) -> crate::prose::Prose {
        let path = self.path().display().to_string();
        let prose = crate::prose::Prose::new();
        match self {
            Self::Link(_) => prose.name(path).text(" is a link"),
            Self::OtherOwner(_) => prose.name(path).text(" belongs to another user"),
            Self::WritableByOthers(_) => {
                prose.text("others than its owner can write to ").name(path)
            }
            Self::WrongKind(_) => prose.name(path).text(" is not what dux keeps there"),
            Self::Io(_, err) => prose.name(path).text(format!(" could not be used: {err}")),
        }
    }
}

impl std::error::Error for LauncherRefused {}

/// The launcher for the person whose home is `home`, written first when missing or
/// different. Everything inside the reporters folder is reached through the open
/// folder, so a link put in its place after the check is never followed; another dux
/// doing the same at once is no failure.
///
/// # Errors
///
/// A link, another owner, a folder or file others can write to, or a failed read or write.
pub fn ensure_launcher(home: &Path) -> Result<PathBuf, LauncherRefused> {
    let folder_path = reporters_dir(home);
    let folder = open_folder(&folder_path)?;
    let script = folder_path.join(SCRIPT_NAME);
    ensure_file(
        &folder,
        &script,
        LAUNCHER_TEXT.as_bytes(),
        PRIVATE_PROGRAM_MODE,
    )?;
    Ok(script)
}

/// The home whose reporters folder this process's launches use: this user's. A test
/// build uses only the home chosen with [`test_home::choose`], and none before.
pub(crate) fn launch_home() -> Option<PathBuf> {
    #[cfg(any(test, feature = "test-support"))]
    let home = test_home::chosen();
    #[cfg(not(any(test, feature = "test-support")))]
    let home = home::home_dir();
    home
}

/// The home a test process chose for its launches.
#[cfg(any(test, feature = "test-support"))]
pub mod test_home {
    use std::path::{Path, PathBuf};
    use std::sync::OnceLock;

    static CHOSEN: OnceLock<PathBuf> = OnceLock::new();

    /// Make `home` the home of every launch of this process.
    ///
    /// # Panics
    ///
    /// When the process already chose another home.
    pub fn choose(home: &Path) {
        let chosen = CHOSEN.get_or_init(|| home.to_path_buf());
        assert_eq!(chosen, home, "this test process already chose a home");
    }

    pub(crate) fn chosen() -> Option<PathBuf> {
        CHOSEN.get().cloned()
    }
}

/// [`ensure_launcher`] in [`launch_home`], logging why when it is refused.
pub fn launcher_for_user() -> Option<PathBuf> {
    let home = launch_home()?;
    ensure_launcher(&home)
        .inspect_err(|refused| {
            crate::logger::warn(&format!(
                "dux does not use its report launcher: {refused}. Remove it so dux can write it again."
            ));
        })
        .ok()
}

/// One file of a folder of dux's inside the reporters folder.
#[derive(Clone, Copy, Debug)]
pub struct ReporterFile<'a> {
    /// Where it is inside the folder: names joined by `/`.
    pub path: &'a str,
    /// What it holds.
    pub text: &'a [u8],
    /// Its mode.
    pub mode: u32,
}

/// The folder `name` inside the reporters folder of the person whose home is `home`,
/// holding `files`, each written first when missing or different, and checked and
/// written as [`ensure_launcher`] does the launcher.
///
/// # Errors
///
/// A link, another owner, a folder or file others can write to, or a failed read or write.
pub fn ensure_reporter_folder(
    home: &Path,
    name: &str,
    files: &[ReporterFile<'_>],
) -> Result<PathBuf, LauncherRefused> {
    let reporters = reporters_dir(home);
    let root = open_folder(&reporters)?;
    let path = reporters.join(name);
    let folder = open_child_folder(&root, &path)?;
    for file in files {
        let mut parent_path = path.clone();
        let mut parent = None;
        let (folders, _) = file.path.rsplit_once('/').unwrap_or(("", file.path));
        for part in folders.split('/').filter(|part| !part.is_empty()) {
            parent_path.push(part);
            let above = parent.as_ref().unwrap_or(&folder);
            parent = Some(open_child_folder(above, &parent_path)?);
        }
        ensure_file(
            parent.as_ref().unwrap_or(&folder),
            &path.join(file.path),
            file.text,
            file.mode,
        )?;
    }
    Ok(path)
}

/// The reporters folder, opened without following a link and created first
/// when it is missing, then checked by [`checked_folder`].
fn open_folder(path: &Path) -> Result<fs::File, LauncherRefused> {
    let open = || rustix::fs::open(path, folder_flags(), Mode::empty());
    let opened = match open() {
        Err(Errno::NOENT) => {
            create_folder(path)?;
            open()
        }
        other => other,
    };
    checked_folder(path, opened.map_err(|errno| refusal_of(path, errno))?)
}

/// The folder at `path` inside the open folder `parent`, opened through it as
/// [`open_folder`] opens the reporters folder.
fn open_child_folder(parent: &fs::File, path: &Path) -> Result<fs::File, LauncherRefused> {
    let name = path
        .file_name()
        .ok_or_else(|| LauncherRefused::WrongKind(path.to_path_buf()))?;
    let open = || rustix::fs::openat(parent.as_fd(), name, folder_flags(), Mode::empty());
    let opened = match open() {
        Err(Errno::NOENT) => {
            match rustix::fs::mkdirat(parent.as_fd(), name, Mode::RWXU) {
                Ok(()) | Err(Errno::EXIST) => {}
                Err(errno) => return Err(LauncherRefused::Io(path.to_path_buf(), errno.into())),
            }
            open()
        }
        other => other,
    };
    checked_folder(path, opened.map_err(|errno| refusal_of(path, errno))?)
}

fn folder_flags() -> OFlags {
    OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC
}

/// The open folder at `path`, refused when it is another user's or others can
/// write to it, and set to [`PRIVATE_DIR_MODE`] when others can only read it.
fn checked_folder(path: &Path, opened: OwnedFd) -> Result<fs::File, LauncherRefused> {
    let folder = fs::File::from(opened);
    let meta = folder
        .metadata()
        .map_err(|err| LauncherRefused::Io(path.to_path_buf(), err))?;
    check_owned(path, &meta)?;
    if meta.mode() & 0o777 != PRIVATE_DIR_MODE {
        crate::file_modes::set_mode_of_open(&folder, PRIVATE_DIR_MODE)
            .map_err(|err| LauncherRefused::Io(path.to_path_buf(), err))?;
    }
    Ok(folder)
}

/// Make the reporters folder and the folders above it that are missing; one that
/// exists is left as it is, and the open that follows checks it.
fn create_folder(folder: &Path) -> Result<(), LauncherRefused> {
    let made = match folder.parent() {
        Some(root) => fs::DirBuilder::new()
            .recursive(true)
            .mode(PRIVATE_DIR_MODE)
            .create(root),
        None => Ok(()),
    }
    .and_then(
        |()| match fs::DirBuilder::new().mode(PRIVATE_DIR_MODE).create(folder) {
            Err(err) if err.kind() == io::ErrorKind::AlreadyExists => Ok(()),
            other => other,
        },
    );
    made.map_err(|err| LauncherRefused::Io(folder.to_path_buf(), err))
}

/// Why opening `path` without following a link failed.
fn refusal_of(path: &Path, errno: Errno) -> LauncherRefused {
    let owned = path.to_path_buf();
    match errno {
        Errno::LOOP | Errno::NOTDIR => match fs::symlink_metadata(path) {
            Ok(meta) if meta.file_type().is_symlink() => LauncherRefused::Link(owned),
            Ok(_) => LauncherRefused::WrongKind(owned),
            Err(err) => LauncherRefused::Io(owned, err),
        },
        other => LauncherRefused::Io(owned, other.into()),
    }
}

/// Refuse what another user owns or others can write to.
fn check_owned(path: &Path, meta: &fs::Metadata) -> Result<(), LauncherRefused> {
    if meta.uid() != crate::control_socket::current_uid() {
        return Err(LauncherRefused::OtherOwner(path.to_path_buf()));
    }
    if meta.mode() & WRITABLE_BY_OTHERS != 0 {
        return Err(LauncherRefused::WritableByOthers(path.to_path_buf()));
    }
    Ok(())
}

/// Make the file at `path` in the open `folder` hold `text` with `mode`,
/// writing it when it is missing or different.
fn ensure_file(
    folder: &fs::File,
    path: &Path,
    text: &[u8],
    mode: u32,
) -> Result<(), LauncherRefused> {
    let name = path
        .file_name()
        .and_then(|name| name.to_str())
        .ok_or_else(|| LauncherRefused::WrongKind(path.to_path_buf()))?;
    if !file_is_current(folder, name, path, text, mode)? {
        write_file(folder, name, path, text, mode)?;
    }
    Ok(())
}

/// Whether the file `name` in `folder` holds `text` with `mode`; `false` when
/// it is missing.
fn file_is_current(
    folder: &fs::File,
    name: &str,
    path: &Path,
    text: &[u8],
    mode: u32,
) -> Result<bool, LauncherRefused> {
    let io_err = |err: io::Error| LauncherRefused::Io(path.to_path_buf(), err);
    // Non-blocking, so a FIFO in its place is not waited on.
    let flags = OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC;
    let mut file = match rustix::fs::openat(folder, name, flags, Mode::empty()) {
        Ok(fd) => fs::File::from(fd),
        Err(Errno::NOENT) => return Ok(false),
        Err(Errno::LOOP) => return Err(LauncherRefused::Link(path.to_path_buf())),
        Err(errno) => return Err(io_err(errno.into())),
    };
    let meta = file.metadata().map_err(io_err)?;
    if !meta.is_file() {
        return Err(LauncherRefused::WrongKind(path.to_path_buf()));
    }
    check_owned(path, &meta)?;
    let mut held = Vec::new();
    file.read_to_end(&mut held).map_err(io_err)?;
    Ok(held == text && meta.mode() & 0o777 == mode)
}

/// Write `text` beside the file `name` in `folder` and rename it into place,
/// so a CLI never reads half of it.
fn write_file(
    folder: &fs::File,
    name: &str,
    path: &Path,
    text: &[u8],
    mode: u32,
) -> Result<(), LauncherRefused> {
    let temporary = format!(".{name}.{}.tmp", uuid::Uuid::new_v4().simple());
    let written = (|| -> io::Result<()> {
        let flags =
            OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::NOFOLLOW | OFlags::CLOEXEC;
        let fd: OwnedFd = rustix::fs::openat(folder, temporary.as_str(), flags, Mode::RWXU)?;
        let mut file = fs::File::from(fd);
        file.write_all(text)?;
        crate::file_modes::set_mode_of_open(&file, mode)?;
        file.sync_all()?;
        rustix::fs::renameat(folder, temporary.as_str(), folder, name)?;
        Ok(())
    })();
    written.map_err(|err| {
        let _ = rustix::fs::unlinkat(folder, temporary.as_str(), AtFlags::empty());
        LauncherRefused::Io(path.to_path_buf(), err)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt as _;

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
    fn two_dux_that_set_the_launcher_up_at_the_same_moment_both_use_it() {
        const WRITERS: usize = 8;
        for _ in 0..20 {
            let home = tempfile::tempdir().expect("home");
            let start = std::sync::Barrier::new(WRITERS);
            let answers: Vec<_> = std::thread::scope(|scope| {
                let writers: Vec<_> = (0..WRITERS)
                    .map(|_| {
                        scope.spawn(|| {
                            start.wait();
                            ensure_launcher(home.path()).map_err(|refused| refused.to_string())
                        })
                    })
                    .collect();
                writers
                    .into_iter()
                    .map(|writer| writer.join().expect("writer"))
                    .collect()
            });
            for answer in answers {
                assert_eq!(answer, Ok(launcher_path(home.path())));
            }
            assert_eq!(
                fs::read_to_string(launcher_path(home.path())).expect("read"),
                LAUNCHER_TEXT
            );
        }
    }

    #[test]
    fn only_the_reporters_folder_is_tightened_and_never_through_a_link() {
        let home = tempfile::tempdir().expect("home");
        let folder = reporters_dir(home.path());
        let root = folder.parent().expect("a root").to_path_buf();
        fs::create_dir_all(&root).expect("root");
        fs::set_permissions(&root, fs::Permissions::from_mode(0o755)).expect("chmod");
        ensure_launcher(home.path()).expect("written");
        assert_eq!(mode_of(&root), 0o755, "the folder above is left as it was");
        assert_eq!(mode_of(&folder), 0o700);

        fs::set_permissions(&folder, fs::Permissions::from_mode(0o755)).expect("chmod");
        ensure_launcher(home.path()).expect("used");
        assert_eq!(
            mode_of(&folder),
            0o700,
            "one's own readable folder is tightened"
        );

        fs::remove_dir_all(&folder).expect("remove");
        let elsewhere = home.path().join("elsewhere");
        fs::create_dir(&elsewhere).expect("elsewhere");
        fs::set_permissions(&elsewhere, fs::Permissions::from_mode(0o755)).expect("chmod");
        std::os::unix::fs::symlink(&elsewhere, &folder).expect("link");
        assert!(matches!(
            ensure_launcher(home.path()),
            Err(LauncherRefused::Link(path)) if path == folder
        ));
        assert_eq!(
            mode_of(&elsewhere),
            0o755,
            "nothing is changed through the link"
        );
        assert!(!elsewhere.join("report").exists());
    }

    const FILES: [ReporterFile<'static>; 2] = [
        ReporterFile {
            path: ".meta/about.json",
            text: b"{}",
            mode: 0o600,
        },
        ReporterFile {
            path: "top",
            text: b"top",
            mode: 0o600,
        },
    ];

    #[test]
    fn a_reporter_folder_is_written_owner_only_beside_the_launcher_and_restored_when_changed() {
        let home = tempfile::tempdir().expect("home");
        let folder = ensure_reporter_folder(home.path(), "cli", &FILES).expect("written");
        assert_eq!(folder, reporters_dir(home.path()).join("cli"));
        let about = folder.join(".meta/about.json");
        assert_eq!(fs::read(&about).expect("read"), b"{}");
        assert_eq!(fs::read(folder.join("top")).expect("read"), b"top");
        assert_eq!(mode_of(&about), 0o600);
        assert_eq!(mode_of(&folder), 0o700);
        assert_eq!(mode_of(&folder.join(".meta")), 0o700);

        fs::write(&about, "changed").expect("change");
        fs::set_permissions(folder.join(".meta"), fs::Permissions::from_mode(0o755))
            .expect("chmod");
        ensure_reporter_folder(home.path(), "cli", &FILES).expect("restored");
        assert_eq!(fs::read(&about).expect("read"), b"{}");
        assert_eq!(mode_of(&folder.join(".meta")), 0o700);
        let mut names: Vec<_> = fs::read_dir(folder.join(".meta"))
            .expect("list")
            .map(|entry| entry.expect("entry").file_name())
            .collect();
        names.sort();
        assert_eq!(names, vec![std::ffi::OsString::from("about.json")]);
    }

    #[test]
    fn a_reporter_folder_others_can_write_or_a_link_in_it_is_refused_and_left_alone() {
        let home = tempfile::tempdir().expect("home");
        let folder = ensure_reporter_folder(home.path(), "cli", &FILES).expect("written");
        let meta = folder.join(".meta");

        fs::set_permissions(&meta, fs::Permissions::from_mode(0o770)).expect("chmod");
        assert!(matches!(
            ensure_reporter_folder(home.path(), "cli", &FILES),
            Err(LauncherRefused::WritableByOthers(path)) if path == meta
        ));
        assert_eq!(mode_of(&meta), 0o770, "dux does not change it");

        fs::remove_dir_all(&meta).expect("remove");
        let elsewhere = home.path().join("elsewhere");
        fs::create_dir(&elsewhere).expect("elsewhere");
        std::os::unix::fs::symlink(&elsewhere, &meta).expect("link");
        assert!(matches!(
            ensure_reporter_folder(home.path(), "cli", &FILES),
            Err(LauncherRefused::Link(path)) if path == meta
        ));
        assert!(
            !elsewhere.join("about.json").exists(),
            "nothing written through the link"
        );
    }

    const HOME_CHILD_ENV: &str = "DUX_TEST_LAUNCHER_HOME";

    /// Run only by `every_dux_home_and_config_home_get_the_same_launcher`, in a
    /// process of its own whose `HOME` it chose.
    #[test]
    #[ignore = "helper process for every_dux_home_and_config_home_get_the_same_launcher"]
    fn print_the_launcher_for_this_user() {
        if std::env::var_os(HOME_CHILD_ENV).is_none() {
            return;
        }
        test_home::choose(&home::home_dir().expect("the home this process was given"));
        let script = launcher_for_user().expect("the launcher");
        print!("{}", script.display());
    }

    #[test]
    fn every_dux_home_and_config_home_get_the_same_launcher() {
        let home = tempfile::tempdir().expect("home");
        let mut seen = Vec::new();
        for (dux_home, config_home) in [("one", "xdg-one"), ("two", "xdg-two")] {
            let out = std::process::Command::new(std::env::current_exe().expect("test binary"))
                .args([
                    "--exact",
                    "conversation::launcher::tests::print_the_launcher_for_this_user",
                    "--ignored",
                    "--nocapture",
                    "--quiet",
                ])
                .env(HOME_CHILD_ENV, "1")
                .env("HOME", home.path())
                .env("DUX_HOME", home.path().join(dux_home))
                .env("XDG_CONFIG_HOME", home.path().join(config_home))
                .output()
                .expect("run the child");
            assert!(out.status.success(), "{out:?}");
            let printed = String::from_utf8_lossy(&out.stdout);
            let script = launcher_path(home.path());
            assert!(printed.contains(&script.display().to_string()), "{printed}");
            seen.push(fs::read(&script).expect("read"));
            // The next run writes its own instead of finding this one.
            fs::remove_dir_all(reporters_dir(home.path())).expect("remove");
            assert!(!home.path().join(dux_home).exists());
            assert!(!home.path().join(config_home).exists());
        }
        assert_eq!(seen[0], LAUNCHER_TEXT.as_bytes());
        assert_eq!(seen[0], seen[1]);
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
        crate::conversation::test_scripts::wait_until_runnable(&script);

        let outside = std::process::Command::new(&script)
            .arg("codex")
            .env_remove("DUX_REPORT_BIN")
            .output()
            .expect("run outside dux");
        assert!(outside.status.success());
        assert!(outside.stdout.is_empty() && outside.stderr.is_empty());

        let fake = home.path().join("fake-dux");
        crate::conversation::test_scripts::write(&fake, "echo \"$@\"\n");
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

    /// An update that removed the dux an agy launch names leaves agy's title
    /// to the person's own title command, which gets agy's input.
    #[test]
    fn agys_title_command_runs_when_the_launchs_dux_is_gone() {
        use std::io::Write as _;
        let home = tempfile::tempdir().expect("home");
        let script = ensure_launcher(home.path()).expect("written");
        crate::conversation::test_scripts::wait_until_runnable(&script);
        assert!(LAUNCHER_TEXT.contains(crate::known_cli::agy::TITLE_COMMAND_VARIABLE));
        let run = |cli: &str| {
            let mut child = std::process::Command::new(&script)
                .arg(cli)
                .env("DUX_REPORT_BIN", home.path().join("removed-dux"))
                .env(
                    crate::known_cli::agy::TITLE_COMMAND_VARIABLE,
                    "printf 'title of '; cat",
                )
                .stdin(std::process::Stdio::piped())
                .stdout(std::process::Stdio::piped())
                .spawn()
                .expect("run the launcher");
            let sent = child
                .stdin
                .take()
                .expect("its input")
                .write_all(b"agy's input");
            // A command with nothing to run ends without reading its input.
            if let Err(err) = sent {
                assert_eq!(err.kind(), std::io::ErrorKind::BrokenPipe, "{err}");
            }
            let out = child.wait_with_output().expect("its output");
            assert!(out.status.success(), "{out:?}");
            String::from_utf8_lossy(&out.stdout).into_owned()
        };
        assert_eq!(run("agy"), "title of agy's input");
        assert_eq!(
            run("claude"),
            "",
            "only agy's title is the person's command"
        );
    }
}
