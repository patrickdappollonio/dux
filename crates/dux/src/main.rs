//! The `dux` binary: the terminal UI, `dux server`, and the command line that talks to a running
//! dux.

#[cfg(test)]
mod cli_reference;
mod client_commands;
mod commands;
mod companion;

use anyhow::Result;
use clap::Parser;

/// A CLI's hook runs the report helper, which must answer at once and never
/// touch the config, the log or the signals of the dux that serves it; any
/// other start records this dux's own path for the hooks of its launches.
fn run_report_helper_if_asked() {
    let mut words = std::env::args_os().skip(1);
    if words
        .next()
        .is_some_and(|word| word == dux_core::conversation::helper::SUBCOMMAND)
    {
        dux_core::conversation::helper::run(&words.collect::<Vec<_>>());
    }
    if let Ok(binary) = std::env::current_exe() {
        dux_core::conversation::report::set_report_binary(binary);
    }
}

fn main() -> Result<()> {
    run_report_helper_if_asked();
    // Then: until the handler is installed, a hand reload's SIGUSR1 would end this
    // dux. A failure is reported where each serving mode starts, which installs it again.
    let _ = dux_core::reload_signal::install();
    // `dux config` owns every word after it, `--` and flag-looking words
    // included, so it is recognised before clap sees the line.
    let raw: Vec<String> = std::env::args().skip(1).collect();
    if let Some(config) = commands::split_config(&raw) {
        let selection = client_commands::Selection {
            remote: config.remote,
            local: config.local,
        };
        let remote = dux_core::config::DuxPaths::discover()
            .map_err(|error| {
                dux_core::client::CliError::new(
                    dux_core::client::Exit::Failed,
                    format!("{error:#}"),
                )
            })
            .and_then(|paths| selection.config_remote_name(&paths, &config.args));
        let remote = match remote {
            Ok(remote) => remote,
            Err(error) => client_commands::finish(Err(error)),
        };
        if let Err(message) = selection.check_config_target(remote.as_deref()) {
            usage_error(&message);
        }
        // A config command that ends with one of the command line's own codes
        // (a reload whose outcome is unknown) exits with it.
        if let Err(error) = dux_tui::run_config(&config.args) {
            return match error.downcast::<dux_core::client::CliError>() {
                Ok(cli) => client_commands::finish(Err(cli)),
                Err(error) => Err(error),
            };
        }
        return Ok(());
    }
    let cli = commands::Cli::parse();
    let selection = client_commands::Selection {
        remote: cli.remote.clone(),
        local: cli.local,
    };
    let local = selection.local_flag();
    match cli.command {
        None => {
            if let Err(message) =
                commands::check_terminal_ui_start_target(cli.remote.as_deref(), local)
            {
                usage_error(&message);
            }
            killing_live_child_groups(run_tui_with_flip())
        }
        Some(commands::Command::Server(server)) => {
            if let Err(message) = commands::listener_flags_with_subcommand(&server) {
                usage_error(&message);
            }
            if server.command.is_none()
                && let Err(message) =
                    commands::check_server_start_target(cli.remote.as_deref(), local)
            {
                usage_error(&message);
            }
            match server.command {
                None => killing_live_child_groups(run_server(&server.into_overrides())),
                Some(command) => client_commands::finish_with(|out, err| {
                    client_commands::server(command, &selection, out, err)
                }),
            }
        }
        // Every well-formed `config` line was split off above; clap only
        // reaches here for one that names both global flags, which it refuses.
        Some(commands::Command::Config(_)) => {
            usage_error("dux config takes --local or --remote before the word config, not both")
        }
        Some(commands::Command::Remote(remote)) => client_commands::finish_with(|_, err| {
            client_commands::remote(remote.command, &selection, err)
        }),
        Some(commands::Command::Reload(reload)) => {
            client_commands::finish(client_commands::reload(&reload, &selection))
        }
        Some(commands::Command::Operations(operations)) => client_commands::finish_with_code(
            client_commands::operations(operations.command, &selection),
        ),
        Some(commands::Command::Macros(macros)) => {
            client_commands::finish(client_commands::macros(macros.command, &selection))
        }
        Some(commands::Command::Providers(providers)) => client_commands::finish_with(|_, err| {
            client_commands::providers(providers.command, &selection, err)
        }),
        Some(commands::Command::Keys(keys)) => {
            client_commands::finish(client_commands::keys(keys.command, &selection))
        }
        Some(commands::Command::Themes(themes)) => {
            client_commands::finish(client_commands::themes(themes.command, &selection))
        }
        Some(commands::Command::Env(env)) => {
            client_commands::finish(client_commands::env(env.command, &selection))
        }
        Some(commands::Command::Projects(projects)) => client_commands::finish_with(|_, err| {
            client_commands::projects(projects.command, &selection, err)
        }),
        Some(commands::Command::Agents(agents)) => client_commands::finish_with(|_, err| {
            client_commands::agents(agents.command, &selection, err)
        }),
        Some(commands::Command::Terminals(terminals)) => client_commands::finish_with(|_, err| {
            client_commands::terminals(terminals.command, &selection, err)
        }),
    }
}

/// Return what a serving mode gave once its bounded git, gh and tailscale calls
/// are killed: each is in its own process group, beyond the terminal's reach.
fn killing_live_child_groups(ran: Result<()>) -> Result<()> {
    dux_core::kill_live_child_groups();
    ran
}

fn usage_error(message: &str) -> ! {
    client_commands::note(&mut std::io::stderr().lock(), message);
    std::process::exit(2);
}

/// Run the TUI; when it flips to the web server, serve the same engine here
/// until the server stops, then resume the TUI, until the user quits.
fn run_tui_with_flip() -> Result<()> {
    let mut next = dux_tui::run(Box::new(companion::WebCompanion::new()))?;
    loop {
        match next {
            dux_tui::TuiExit::Done => break,
            dux_tui::TuiExit::FlipToServer {
                engine,
                listeners,
                urls,
                startup,
            } => {
                // Read before the engine and listeners move into `serve_with_engine`.
                let theme_name = engine.config.ui.theme.clone();
                let paths = engine.paths.clone();
                let keys = engine.config.keys.clone();

                // The log buffer is shared by the web console (producer, in
                // serve_with_engine) and the status screen's viewer, so both get one handle.
                let activity = dux_core::activity::ActivityRing::new(
                    dux_core::config::effective_log_viewer_lines(
                        engine.config.server.log_viewer_lines,
                    ),
                );

                // The `RefCell` lets `serve_with_engine`'s two FnMut callbacks
                // borrow the screen in turn; a plain `&mut` capture would be two exclusive borrows.
                let screen = std::cell::RefCell::new(status_screen_or_line(
                    dux_tui::ServerStatusScreen::new(
                        &urls,
                        &theme_name,
                        &paths,
                        &keys,
                        activity.clone(),
                    ),
                    &urls,
                    &mut std::io::stderr().lock(),
                ));

                // Only a screen that took the terminal has anything to give back
                // or keys to read; without one, Ctrl-c is an ordinary signal.
                let hooks = if screen.borrow().is_some() {
                    dux_web::FlipHooks {
                        // A second stop signal mid-shutdown ends the process with
                        // no destructor run, so the terminal is given back first.
                        restore_terminal: Some(std::sync::Arc::new(dux_tui::restore_terminal)),
                    }
                } else {
                    dux_web::FlipHooks::default()
                };

                let (engine, exit) = dux_web::serve_with_engine(
                    *engine,
                    listeners,
                    activity,
                    &startup,
                    hooks,
                    dux_web::FlipTurns {
                        on_tick: || server_tick(screen.borrow_mut().as_mut()),
                        on_shutdown_status: |message: &str| {
                            // Through the status screen so it renders on its own themed
                            // line rather than as raw text wherever the cursor sits.
                            match screen.borrow_mut().as_mut() {
                                Some(screen) => screen.show_shutdown_message(message),
                                None => {
                                    client_commands::note(&mut std::io::stderr().lock(), message);
                                }
                            }
                        },
                        on_shutdown_wait: || {
                            // The screen holds the terminal in raw mode, so a second
                            // press of the quit key during the shutdown wait is a key it reads and redraws on each turn.
                            match screen.borrow_mut().as_mut() {
                                Some(screen) => screen.shutdown_tick(),
                                None => false,
                            }
                        },
                    },
                )?;

                // Serving has stopped: drop the screen to leave raw mode and the
                // alt screen before the TUI re-inits the terminal or any final message is printed.
                drop(screen.into_inner());

                match exit {
                    dux_web::ServerExit::QuitProcess => break,
                    dux_web::ServerExit::ForceQuit(handle) => {
                        // The screen was just dropped, so the reason lands on the
                        // shell's screen; the engine goes first so queued config writes land.
                        dux_web::finish_forced_quit(engine, &handle, |code| {
                            dux_core::kill_live_child_groups();
                            std::process::exit(code)
                        });
                        // Still here: the signal hatch took the exit and is
                        // ending the process; a second exit must not race it.
                        loop {
                            std::thread::park();
                        }
                    }
                    dux_web::ServerExit::ReturnToTui => {
                        next = dux_tui::resume_after_server(
                            Box::new(engine),
                            // A fresh companion per resumed TUI: the previous serve's runtime is gone,
                            // and so is anything that was holding it.
                            Box::new(companion::WebCompanion::new()),
                        )?;
                    }
                }
            }
        }
    }
    Ok(())
}

/// The status screen, or `None` after one plain line on `err` saying where dux
/// serves when the screen could not take the terminal; the server still runs.
fn status_screen_or_line(
    made: Result<dux_tui::ServerStatusScreen>,
    urls: &[String],
    err: &mut impl std::io::Write,
) -> Option<dux_tui::ServerStatusScreen> {
    match made {
        Ok(screen) => Some(screen),
        Err(error) => {
            client_commands::note(
                err,
                &format!(
                    "dux server running at {} (status screen unavailable: {error}). Press Ctrl-C \
                     to stop",
                    urls.join(", ")
                ),
            );
            None
        }
    }
}

/// What one turn of the flip's serve loop does: with the screen up, its keys drive the exit;
/// without it, only SIGINT/SIGTERM (handled inside serve) can stop it.
fn server_tick(screen: Option<&mut dux_tui::ServerStatusScreen>) -> dux_web::ServerTick {
    match screen.map(dux_tui::ServerStatusScreen::tick) {
        Some(dux_tui::ServerScreenTick::Continue) | None => dux_web::ServerTick::Continue,
        Some(dux_tui::ServerScreenTick::ReturnToTui) => dux_web::ServerTick::ReturnToTui,
        Some(dux_tui::ServerScreenTick::QuitProcess) => dux_web::ServerTick::QuitProcess,
    }
}

fn refuse_server_start(reason: &dyn std::fmt::Display) -> ! {
    client_commands::note(
        &mut std::io::stderr().lock(),
        &format!("error: dux server cannot start: {reason}"),
    );
    std::process::exit(1);
}

/// Creates the config folder owner-only: `dux server` never runs `DuxPaths::ensure_dirs`,
/// so a first run would otherwise leave it at the umask default.
fn create_config_root(paths: &dux_core::config::DuxPaths) -> Result<()> {
    dux_core::file_modes::create_private_dir_all(&paths.root)?;
    Ok(())
}

fn init_server_logger(
    logging: &dux_core::config::LoggingConfig,
    paths: &dux_core::config::DuxPaths,
) {
    let _ = dux_core::logger::init(logging, paths);
    // The folder was tightened before the log existed, dropping its warnings; tightening is
    // idempotent, so running it again puts them in the log.
    dux_core::file_modes::restrict_to_owner_best_effort(&paths.root, "directory");
}

fn run_server(overrides: &dux_core::config::ServerCliOverrides) -> Result<()> {
    let paths = dux_core::config::DuxPaths::discover()?;
    create_config_root(&paths)?;
    // `dux server` never calls `ensure_config`, so register the TUI's canonical
    // renderer or a first server-mode run writes a comment-free config.toml.
    dux_tui::install_canonical_renderer();
    // Fails closed: when [server.auth] cannot be read, dux does not serve
    // at all rather than serve with no password.
    let config = match dux_core::config::load_config(&paths) {
        Ok(config) => config,
        Err(error) => refuse_server_start(&error),
    };

    // Before either log opens: a log path naming one of dux's own files would
    // write into it.
    if let Some(refusal) = dux_core::config::log_path_refusal(&config, &paths) {
        refuse_server_start(&refusal);
    }

    // Initialize the logger early so later logging reaches dux.log; `OnceLock::set`
    // is idempotent, so the TUI having initialized it (a flip) is safe.
    init_server_logger(&config.logging, &paths);
    dux_core::logger::info("bootstrapping dux server");

    // Detected up front to feed the bind plan; the call is bounded. A failure
    // warns and proceeds on the configured host only, and `auto` keeps watching.
    let tailscale_mode =
        dux_core::config::effective_tailscale_mode(config.server.tailscale_mode(), overrides);
    // Warnings raised here print as the first lines of the server's log (the
    // same timestamped warning lines the flip's viewer shows), ahead of any bind.
    let mut startup_warnings = Vec::new();
    let mut undetected = None;
    let tailscale_ip = if tailscale_mode.wants_tailscale() {
        match dux_core::tailscale::detect_ip() {
            Ok(ip) => Some(ip),
            Err(reason) => {
                undetected = Some(reason);
                None
            }
        }
    } else {
        None
    };

    let plan = match dux_core::config::resolve_server_plan(&config.server, overrides, tailscale_ip)
    {
        Ok(plan) => plan,
        Err(e) => {
            // No log will ever open, so the detection warning goes to stderr
            // ahead of the error rather than vanishing with the start.
            let warning = undetected.map(|reason| {
                dux_core::tailscale::undetected_warning(
                    tailscale_mode,
                    &reason,
                    "the configured host",
                )
            });
            report_plan_failure(&mut std::io::stderr(), warning.as_deref(), &e.to_string());
            std::process::exit(1);
        }
    };

    // Worded once the plan says what is served; on a loopback-only plan these are
    // the flip's own words. It opens the log and echoes to a non-terminal stdout.
    if let Some(reason) = undetected {
        startup_warnings.push(dux_web::StartupWarning {
            text: dux_core::tailscale::undetected_warning(
                tailscale_mode,
                &reason,
                serving_without_tailscale(&plan),
            ),
            already_on_stderr: false,
        });
    }

    // Warn before binding a non-loopback address with no password: anyone who can
    // reach it can control your agents and worktrees, and the bind may then fail.
    let is_local = |a: &std::net::SocketAddr| a.ip().is_loopback() || Some(a.ip()) == tailscale_ip;
    let alarms: Vec<String> = plan
        .addrs
        .iter()
        .filter(|p| !is_local(&p.addr()))
        .filter_map(|p| non_loopback_warning(p.addr(), &config.server.auth))
        .collect();
    raise_security_alarms(
        &alarms,
        dux_core::serve_log::StdStreams::current(),
        &mut std::io::stderr(),
        &mut startup_warnings,
    );

    dux_web::run_server(
        &paths,
        plan,
        dux_core::display_version().to_string(),
        &startup_warnings,
    )
}

/// What a serve without its Tailscale leg is serving on, as the "Tailscale not
/// detected" warning names it: "loopback", the flip's word, or the configured host.
fn serving_without_tailscale(plan: &dux_core::config::ServerPlan) -> &'static str {
    if plan.addrs.iter().all(|a| a.addr().ip().is_loopback()) {
        "loopback"
    } else {
        "the configured host"
    }
}

/// Print the "NO password" alarms to stderr at once, before the engine loads,
/// and queue each for the log marked as already seen so it is echoed once.
fn raise_security_alarms(
    alarms: &[String],
    streams: dux_core::serve_log::StdStreams,
    stderr: &mut dyn std::io::Write,
    startup_warnings: &mut Vec<dux_web::StartupWarning>,
) {
    let early = streams.early_alarm_on_stderr();
    for alarm in alarms {
        if early {
            let _ = writeln!(stderr, "WARNING: {alarm}");
        }
        startup_warnings.push(dux_web::StartupWarning {
            text: alarm.clone(),
            already_on_stderr: early,
        });
    }
}

/// A start that failed while resolving what to bind: print the Tailscale
/// warning it had (no log is going to carry it) and then the error.
fn report_plan_failure(stderr: &mut dyn std::io::Write, warning: Option<&str>, error: &str) {
    if let Some(warning) = warning {
        let _ = writeln!(stderr, "WARNING: {warning}");
    }
    let _ = writeln!(stderr, "error: {error}");
}

/// The alarm for a listener beyond loopback and the machine's Tailscale address
/// with no password set; `None` when a password is set, whatever `require` says.
fn non_loopback_warning(
    addr: std::net::SocketAddr,
    auth: &dux_core::config::ServerAuthConfig,
) -> Option<String> {
    if auth.has_password() {
        return None;
    }
    Some(format!(
        "dux is binding {addr}, a non-loopback address, with NO password set. Anyone who can \
         reach this address can control your agents and worktrees. Set one with `dux config \
         set server.auth.password`, or only do this on a network you trust."
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn paths_in(root: &std::path::Path) -> dux_core::config::DuxPaths {
        dux_core::config::DuxPaths {
            root: root.to_path_buf(),
            config_path: root.join("config.toml"),
            sessions_db_path: root.join("sessions.sqlite3"),
            worktrees_root: root.join("worktrees"),
            lock_path: root.join("dux.lock"),
            socket_path: root.join("dux.sock"),
        }
    }

    #[test]
    fn a_symlinked_config_folder_warning_reaches_the_log_of_a_server_start() {
        let parent = std::env::temp_dir().join(format!("dux-server-link-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&parent);
        let target = parent.join("real");
        std::fs::create_dir_all(&target).unwrap();
        let link = parent.join("link");
        std::os::unix::fs::symlink(&target, &link).unwrap();
        let paths = paths_in(&link);

        create_config_root(&paths).unwrap();
        init_server_logger(&dux_core::config::LoggingConfig::default(), &paths);

        let log = std::fs::read_to_string(target.join("dux.log")).unwrap();
        let _ = std::fs::remove_dir_all(&parent);
        assert!(
            log.contains("is a symlink, so its permissions were left alone"),
            "the symlink warning was lost before the logger opened:\n{log}"
        );
    }

    #[test]
    fn server_start_creates_a_missing_config_folder_owner_only() {
        use std::os::unix::fs::PermissionsExt;
        let parent = std::env::temp_dir().join(format!("dux-server-root-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&parent);
        std::fs::create_dir_all(&parent).unwrap();
        let root = parent.join("fresh-home");

        create_config_root(&paths_in(&root)).unwrap();

        let mode = std::fs::metadata(&root).unwrap().permissions().mode() & 0o777;
        let _ = std::fs::remove_dir_all(&parent);
        assert_eq!(mode, 0o700);
    }

    /// The "NO password" alarm reaches stderr at once, before anything is loaded,
    /// so `dux server > access.log` still shows it and a failed start does not
    /// swallow it. It also opens the log, where the flip's viewer shows it too.
    #[test]
    fn the_security_alarm_goes_to_stderr_at_once_and_into_the_log() {
        let mut stderr = Vec::new();
        let mut startup_warnings = vec![dux_web::StartupWarning {
            text: "Tailscale not detected.".to_string(),
            already_on_stderr: false,
        }];
        // `dux server > access.log`: stdout a file, stderr the terminal.
        let streams = dux_core::serve_log::StdStreams {
            stdout_is_terminal: false,
            stderr_is_terminal: true,
            same_file: false,
        };
        raise_security_alarms(
            &[non_loopback_warning(
                "0.0.0.0:3890".parse().unwrap(),
                &dux_core::config::ServerAuthConfig::default(),
            )
            .unwrap()],
            streams,
            &mut stderr,
            &mut startup_warnings,
        );
        let printed = String::from_utf8(stderr).unwrap();
        assert!(
            printed.starts_with("WARNING: dux is binding 0.0.0.0:3890"),
            "{printed}"
        );
        assert_eq!(
            printed.lines().count(),
            1,
            "only the alarm, not the other warnings"
        );
        assert_eq!(startup_warnings.len(), 2);
        assert!(
            startup_warnings[1]
                .text
                .starts_with("dux is binding 0.0.0.0:3890")
        );
        assert!(
            startup_warnings[1].already_on_stderr,
            "so the log's stderr echo and a failed load leave it alone"
        );
        assert!(!startup_warnings[0].already_on_stderr);
    }

    /// On an interactive terminal the alarm is not printed early: the log line
    /// on that same terminal says it, and saying it twice is noise.
    #[test]
    fn on_a_terminal_the_alarm_is_left_to_the_log_line() {
        let streams = dux_core::serve_log::StdStreams {
            stdout_is_terminal: true,
            stderr_is_terminal: true,
            same_file: false,
        };
        let mut stderr = Vec::new();
        let mut startup_warnings = Vec::new();
        raise_security_alarms(
            &[non_loopback_warning(
                "0.0.0.0:3890".parse().unwrap(),
                &dux_core::config::ServerAuthConfig::default(),
            )
            .unwrap()],
            streams,
            &mut stderr,
            &mut startup_warnings,
        );
        assert_eq!(stderr, Vec::<u8>::new());
        assert_eq!(startup_warnings.len(), 1);
        assert!(
            !startup_warnings[0].already_on_stderr,
            "so a start that fails before the log prints it then"
        );
    }

    /// A bad `--bind` ends the start before the log exists, so the Tailscale
    /// warning would be swallowed: it goes to stderr ahead of the error.
    #[test]
    fn a_failed_plan_still_prints_the_tailscale_warning() {
        let mut stderr = Vec::new();
        report_plan_failure(
            &mut stderr,
            Some("Tailscale not detected (test)."),
            "--bind expects an IP:port",
        );
        assert_eq!(
            String::from_utf8(stderr).unwrap(),
            "WARNING: Tailscale not detected (test).\nerror: --bind expects an IP:port\n"
        );
    }

    #[test]
    fn a_flip_without_its_status_screen_says_where_it_serves_in_one_line() {
        let mut stderr = Vec::new();
        let screen = status_screen_or_line(
            Err(anyhow::anyhow!("no terminal")),
            &[
                "http://127.0.0.1:3890".to_string(),
                "http://[::1]:3890".to_string(),
            ],
            &mut stderr,
        );
        assert!(screen.is_none());
        assert_eq!(
            String::from_utf8(stderr).unwrap(),
            "dux server running at http://127.0.0.1:3890, http://[::1]:3890 (status screen \
             unavailable: no terminal). Press Ctrl-C to stop\n"
        );
    }

    #[test]
    fn a_loopback_plan_is_called_loopback_as_the_flip_calls_it() {
        let plan = |addrs: Vec<dux_core::config::PlanAddr>| dux_core::config::ServerPlan {
            primary: addrs[0].addr(),
            addrs,
            tailscale: dux_core::config::TailscaleMode::Auto,
            forced_no: false,
        };
        let loopback = plan(vec![dux_core::config::PlanAddr::required(
            "127.0.0.1:3890".parse().unwrap(),
        )]);
        assert_eq!(serving_without_tailscale(&loopback), "loopback");
        let wide = plan(vec![dux_core::config::PlanAddr::required(
            "0.0.0.0:3890".parse().unwrap(),
        )]);
        assert_eq!(serving_without_tailscale(&wide), "the configured host");
    }

    #[test]
    fn the_non_loopback_alarm_names_the_address_and_the_risk() {
        let open = dux_core::config::ServerAuthConfig::default();
        let w = non_loopback_warning("0.0.0.0:3890".parse().unwrap(), &open)
            .expect("no password: an alarm");
        assert!(w.starts_with("dux is binding 0.0.0.0:3890, a non-loopback address"));
        assert!(w.contains("NO password"), "{w}");
        assert!(w.contains("dux config set server.auth.password"), "{w}");
        assert!(
            !w.starts_with("WARNING:"),
            "the log line carries its own warning glyph"
        );
        let guarded = dux_core::config::ServerAuthConfig {
            password_hash: dux_core::auth::hash_password(&dux_core::auth::Password::new(
                "orbit velvet quarry lantern cobalt".to_string(),
            ))
            .unwrap(),
            ..Default::default()
        };
        assert_eq!(
            non_loopback_warning("0.0.0.0:3890".parse().unwrap(), &guarded),
            None,
            "with a password every client from the network signs in"
        );
    }
}
