//! Dux TUI library: the terminal user-interface surface over `dux-core`.

mod app;
mod cli;
mod clipboard;
mod config;
mod config_cli;
mod config_saver;
mod config_spec;
mod diff;
mod host_keys;
// The terminal-focus grace state machine is core-owned (`dux_core::focus`),
// shared by rule with the web's viewed-ping grace.
pub(crate) use dux_core::focus;
mod key_decode;
mod key_encode;
mod keybindings;
mod numeric;
#[cfg(test)]
mod pty_child;
mod raw_input;
mod resize_wake;
mod screen_backend;
mod server_screen;
mod terminal_input;
mod theme;
mod tui_color;

pub(crate) use config_saver::TuiConfigSurface;

/// Which icon set `[ui] nerd_font_icons` selects, so the binary hands the server
/// status screen the set the terminal UI draws.
pub use theme::IconSet;

/// Server status screen the binary shows while serving after a TUI↔server
/// flip; re-exported so `crates/dux/src/main.rs` can drive it as a tick.
pub use server_screen::{ServerScreenTick, ServerStatusScreen, restore_terminal};

/// Register the fully-commented config renderer with `dux-core`, so every
/// surface that creates `config.toml` writes the documented template.
pub use config::install_canonical_renderer;
pub use config_spec::config_command;

/// The hidden password prompt `dux remote login` signs in with.
pub use config_cli::{SecretInput, read_env_value, read_sign_in_password};

// Domain modules live in dux-core; re-exported at the crate root so the
// binary's `crate::<mod>::…` paths keep resolving unchanged.
pub(crate) use dux_core::{
    editor, git, io_retry, lockfile, logger, model, pty, startup, statusline, storage,
};

use std::io::Write as _;
use std::path::Path;

use anyhow::Result;

use dux_core::engine::Engine;

/// How the TUI surface exited: `Done` ends the process, and `FlipToServer`
/// hands the live engine and its listeners to the binary for the web server.
pub enum TuiExit {
    /// The user quit: the process ends.
    Done,
    /// The user switched to the web server, which takes over this process.
    FlipToServer {
        /// The live engine, its PTYs still running and the single-instance lock
        /// inside it.
        engine: Box<Engine>,
        /// The listeners already bound for the server to accept on.
        listeners: Vec<std::net::TcpListener>,
        /// The URL each listener is reached at, in the same order.
        urls: Vec<String>,
        /// What the pre-flight learned, so the server's log opens with the
        /// same lines `dux server` prints.
        startup: dux_core::serve_log::StartupNotes,
    },
}

impl std::fmt::Debug for TuiExit {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Done => f.write_str("Done"),
            Self::FlipToServer { urls, .. } => f
                .debug_struct("FlipToServer")
                .field("urls", urls)
                .finish_non_exhaustive(),
        }
    }
}

/// Run `dux config <args>`, given the arguments after the word `config` exactly
/// as typed; every message and exit code is the config code's own.
///
/// # Errors
///
/// When the config folder cannot be located or locked, or when the
/// subcommand refuses or fails; the error carries the message it prints.
pub fn run_config(config_args: &[String]) -> Result<()> {
    cli::finish_config(run_config_command(config_args))
}

/// The body of [`run_config`], whose result its caller prints.
fn run_config_command(config_args: &[String]) -> Result<()> {
    let paths = config::DuxPaths::discover()?;
    // Help anywhere in a config command (before a literal `--`) prints the
    // config help, before any lock is taken.
    if cli::asks_for_help(config_args) {
        return cli::run(&["--help".to_string()], &paths);
    }
    let _lock = match lock_for_config_subcommand(config_args, &paths)? {
        ConfigLock::Held(lock) => Some(lock),
        ConfigLock::NotNeeded => None,
        ConfigLock::NothingToReset => {
            writeln!(
                cli::ResultOut(std::io::stdout()),
                "nothing to reset: {} does not exist",
                paths.root.display()
            )?;
            return Ok(());
        }
    };

    cli::run(config_args, &paths)
}

/// Run the terminal UI; the `dux` binary calls it when no command was given.
/// `companion` is the background web server it may serve through, which the binary implements.
///
/// # Errors
///
/// When the config folder cannot be located or created, when the terminal UI
/// cannot start (the config, the session database or the terminal refuses),
/// or when its event loop stops on an error.
pub fn run(
    companion: Box<dyn dux_core::background_serve::BackgroundServeCompanion>,
) -> Result<TuiExit> {
    let paths = config::DuxPaths::discover()?;

    // Before the lock: `kill -USR1` reaches whoever holds it, and the signal's
    // default action would end this process. Idempotent.
    if let Err(err) = dux_core::reload_signal::install() {
        // backtick-ok: printed to the terminal dux was started from, never a status.
        line_to_stderr(format_args!(
            "warning: {err}; `kill -USR1` cannot reload this dux, use Reload config in it"
        ));
    }

    // Create the root directory (so the lockfile can be opened), then the lock;
    // bootstrap creates everything else, so a losing process touches nothing more.
    create_private_root(&paths)?;
    let lock = acquire_lock_or_exit(&paths.lock_path);
    let app = app::App::bootstrap_with_lock(paths, lock)?;
    run_app(app, companion)
}

/// Resume the TUI after the web server hands the engine back, rebuilding the
/// App view state around the live engine (no session relaunch) and running the loop.
///
/// # Errors
///
/// When the terminal cannot be taken back or the event loop stops on an
/// error.
pub fn resume_after_server(
    engine: Box<Engine>,
    companion: Box<dyn dux_core::background_serve::BackgroundServeCompanion>,
) -> Result<TuiExit> {
    run_app(resumed_app(engine)?, companion)
}

/// The App that takes the terminal back from the server, holding what the
/// status screen left unread.
fn resumed_app(mut engine: Box<Engine>) -> Result<app::App> {
    // Back under the TUI: `auto`/`mirror` identity resolves against the real host
    // terminal again; running PTYs keep their spawn-time env until relaunched.
    engine.surface_kind = dux_core::term_identity::SurfaceKind::Tui;
    // Capture stayed on while the server owned the host; drop the accumulated
    // passthrough backlog so the resumed TUI does not replay it to the terminal.
    engine.discard_passthrough_backlog();
    let mut app = app::App::resume(*engine)?;
    app.take_unread_input_from_last_surface();
    Ok(app)
}

/// Run an App's event loop and translate its [`app::RunExit`] into a
/// [`TuiExit`]; on a flip the engine moves out of the App and is boxed for the caller.
fn run_app(
    mut app: app::App,
    companion: Box<dyn dux_core::background_serve::BackgroundServeCompanion>,
) -> Result<TuiExit> {
    // Installed here, before the loop, so `App::run` can honor
    // `[server] serve_while_tui` on its very first iteration.
    app.companion = Some(companion);
    let exit = app.run()?;
    Ok(tui_exit(app, exit))
}

/// What the binary does next once `app`'s loop has ended with `exit`.
fn tui_exit(mut app: app::App, exit: app::RunExit) -> TuiExit {
    match exit {
        app::RunExit::Quit => TuiExit::Done,
        app::RunExit::FlipToServer {
            listeners,
            urls,
            startup,
        } => {
            app.leave_unread_input_for_next_surface();
            // Serving headless: `auto` identity resolves to the forced ghostty
            // identity; existing PTYs keep their spawn-time env until relaunch.
            let mut engine = app.into_engine();
            engine.surface_kind = dux_core::term_identity::SurfaceKind::WebHeadless;
            // Drop any TUI-era passthrough backlog so the server does not inherit a
            // stale ring; capture continues under the server for the web bridge.
            engine.discard_passthrough_backlog();
            TuiExit::FlipToServer {
                engine: Box::new(engine),
                listeners,
                urls,
                startup,
            }
        }
    }
}

/// What the lock decision for a `config` subcommand came to.
enum ConfigLock {
    Held(lockfile::SingleInstanceLock),
    NotNeeded,
    /// A reset with no config folder to reset: nothing to lock or do.
    NothingToReset,
}

/// Take the single-instance lock for the `config` subcommands that mutate shared
/// on-disk state, creating the config folder owner-only first.
fn lock_for_config_subcommand(
    config_args: &[String],
    paths: &config::DuxPaths,
) -> Result<ConfigLock> {
    let sub = config_args.first().map_or("", std::string::String::as_str);
    Ok(match sub {
        // Decided here, so a missing root is not created just to take a lock.
        "reset" if !paths.root.exists() => ConfigLock::NothingToReset,
        "reset" => {
            create_private_root(paths)?;
            ConfigLock::Held(acquire_lock_or_exit(&paths.lock_path))
        }

        // Locked before any write, so a TUI cannot start between creating
        // the root and writing the config.
        "regenerate" if config_args.iter().any(|a| a == "--yes") => {
            create_private_root(paths)?;
            ConfigLock::Held(acquire_lock_or_exit(&paths.lock_path))
        }

        // `set` runs beside a live dux, which holds this lock for its whole
        // life; its write takes the config file's own lock instead.
        _ => ConfigLock::NotNeeded,
    })
}

/// One line on standard error, for what the terminal UI says on its way in or
/// out. A line that cannot be written is dropped: there is nowhere else to say it.
pub(crate) fn line_to_stderr(line: std::fmt::Arguments<'_>) {
    let _ = writeln!(std::io::stderr().lock(), "{line}");
}

/// Create the config folder owner-only, before any path opens the lock file in it.
fn create_private_root(paths: &config::DuxPaths) -> Result<()> {
    dux_core::file_modes::create_private_dir_all(&paths.root)?;
    Ok(())
}

fn acquire_lock_or_exit(path: &Path) -> lockfile::SingleInstanceLock {
    match lockfile::SingleInstanceLock::acquire(path) {
        Ok(lock) => lock,
        Err(err) => {
            line_to_stderr(format_args!("{err}"));
            std::process::exit(1);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn config_reset_tightens_an_existing_loose_folder_and_a_missing_one_is_left_alone() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("restored-home");
        std::fs::create_dir(&root).unwrap();
        std::fs::set_permissions(&root, std::fs::Permissions::from_mode(0o755)).unwrap();
        let paths = config::DuxPaths {
            root: root.clone(),
            config_path: root.join("config.toml"),
            sessions_db_path: root.join("sessions.sqlite3"),
            worktrees_root: root.join("worktrees"),
            lock_path: root.join("dux.lock"),
            socket_path: root.join("dux.sock"),
        };

        let lock = lock_for_config_subcommand(&["reset".to_string()], &paths).unwrap();
        assert!(matches!(lock, ConfigLock::Held(_)));
        drop(lock);
        let mode = std::fs::metadata(&root).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o700);

        let missing = dir.path().join("never-created");
        let absent = config::DuxPaths {
            root: missing.clone(),
            lock_path: missing.join("dux.lock"),
            socket_path: missing.join("dux.sock"),
            ..paths
        };
        assert!(matches!(
            lock_for_config_subcommand(&["reset".to_string()], &absent).unwrap(),
            ConfigLock::NothingToReset
        ));
        assert!(!missing.exists());
    }

    #[test]
    fn the_config_folder_is_created_owner_only_before_the_lock_file_exists() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("fresh-home");
        let paths = config::DuxPaths {
            root: root.clone(),
            config_path: root.join("config.toml"),
            sessions_db_path: root.join("sessions.sqlite3"),
            worktrees_root: root.join("worktrees"),
            lock_path: root.join("dux.lock"),
            socket_path: root.join("dux.sock"),
        };

        create_private_root(&paths).unwrap();

        let mode = std::fs::metadata(&root).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o700);
        assert!(!paths.lock_path.exists());
    }
}
