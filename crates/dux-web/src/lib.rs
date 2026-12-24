//! The web layer: exposes the `dux-core` engine over HTTP/WebSocket so a browser
//! SPA can drive the same agent sessions the TUI does.
//!
//! Entry points:
//!
//! - [`run_server`] boots the engine on its own thread and serves axum on a
//!   self-built tokio runtime until SIGINT or SIGTERM.
//! - [`serve_with_engine`] serves over an EXISTING live engine, PTYs intact, on the
//!   caller's thread, returning the engine when serving stops so the TUI can resume
//!   around the same agents.
//!
//! [`server`] holds the axum router and the same-origin WebSocket check;
//! [`engine_actor`] holds the `EngineHandle` and the loop that owns the `!Send`
//! engine on its thread.
//!
//! This crate depends on `dux-core`, never `dux-tui`. The `dep-isolation` CI job
//! runs `cargo tree -p dux-web` and fails if any TUI-only crate appears.

pub mod answer;
#[cfg(test)]
mod answer_contract_tests;
pub mod auth;
pub mod background;
pub mod bootstrap;
pub mod bootstrap_routes;
pub mod browse_routes;
pub mod build_routes;
pub mod changes;
pub mod changes_routes;
#[cfg(test)]
mod command_line_ordering_tests;
/// The asset extensions the embedded web UI carries Brotli-compressed.
pub mod compressible_exts;
pub mod config_routes;
pub mod console;
pub mod control_socket;
mod conversation_routes;
pub mod engine_actor;
pub mod event_bus;
pub mod exposure;
pub mod file_drop_routes;
pub mod file_routes;
pub mod first_load_routes;
pub mod git_routes;
pub mod hint_routes;
pub mod host_guard;
mod media_files;
pub mod operation_routes;
pub(crate) mod ownership_publish;
pub mod project_actions;
pub mod project_reads;
pub mod pty_log;
/// The PTY input-ownership registry, re-exported from `dux-core`: a rule two
/// surfaces obey belongs in the crate both can see. A glob, because some names
/// are used only by this crate's test modules.
pub(crate) mod pty_owners {
    pub(crate) use dux_core::pty_owners::*;
}
pub(crate) mod pty_sizes;
pub(crate) mod reload_signal;
pub mod resource_routes;
pub mod rest_common;
pub(crate) mod row_asker;
pub mod serve_legs;
pub mod server;
pub mod server_inspect_routes;
pub mod session_actions;
pub mod startup_logs;
pub mod tab_actions;
pub mod terminal_actions;
pub mod web_assets;
pub mod workspace_routes;

/// The engine thread tests run against and its stop, shared with the integration
/// tests in `tests/`.
#[cfg(any(test, feature = "test-support"))]
pub mod test_engine;

/// Crate-wide test helpers shared by the per-module route test suites (a single
/// headless engine handle + a plain router builder), so each REST route module
/// can exercise its handlers without duplicating the bootstrap recipe.
#[cfg(test)]
pub(crate) mod test_support;

use std::io::{IsTerminal, Write as _};
use std::net::{IpAddr, SocketAddr};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use anyhow::Result;
use axum::Router;
use axum::serve::ListenerExt;
use dux_core::config::{DuxPaths, PlanAddr, ServerPlan, TailscaleMode, TailscaleModeOutcome};
use dux_core::engine::Engine;
use dux_core::tailscale::TailscaleUnavailable;

use crate::console::Console;
use crate::engine_actor::LoopControl;
use crate::serve_legs::{
    FirstLook, LegCommand, LegStatus, LegStep, ModeStep, NoTailscaleFlag, ServeShutdown,
    StartupLeg, TailscaleModeControl, WATCH_PERIOD, Watch, WatchEvent, WatchScope,
    admitted_own_name, desired_leg, identity_news, plan_leg_step, plan_mode_change, serve_hint,
    tailnet_urls, wait_for_leg_shutdown, waiting_note, watch_tailscale,
};
use crate::server::RouterParams;
use dux_core::serve_log::{Banner, ListenerRow, StartupNotes};
use dux_core::tailscale::TailscaleIdentity;

/// Boot the engine on its own thread and serve the web UI on every address in
/// the plan, blocking until the serve ends.
///
/// `version` labels the console banner; `startup_warnings` are printed as the
/// log's first lines. The TUI flip uses [`serve_with_engine`] instead, which
/// captures its console.
///
/// # Errors
///
/// When the engine does not bootstrap, the runtime cannot be built, a required
/// address does not bind, or a required listener fails while serving.
pub fn run_server(
    paths: &DuxPaths,
    plan: ServerPlan,
    version: String,
    startup_warnings: &[StartupWarning],
) -> Result<()> {
    run_plain_http(paths, plan, version, startup_warnings)
}

/// A warning `dux server` raised before anything was loaded, for the head of
/// its log.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StartupWarning {
    /// The warning's sentence, as the log prints it.
    pub text: String,
    /// Already printed to stderr by the caller, so the log's stderr echo and a
    /// failed load do not print it again.
    pub already_on_stderr: bool,
}

/// Log a WARN when this binary has no web UI compiled in, or claims a build but
/// embedded almost nothing. The same message reaches the served page and the
/// startup banner, because the operator may never open a browser.
fn warn_if_ui_not_built() {
    if let Some(warning) = web_assets::ui_startup_warning() {
        dux_core::logger::warn(&format!("[server] {warning}"));
    }
}

/// Build the `dux server` console from `[server] color` and `access_log`,
/// warning about an unrecognized color. The flip uses a capturing console.
fn build_console(
    config: &dux_core::config::Config,
    paths: &DuxPaths,
) -> (Console, server::AccessLog) {
    let setting = &config.server.color;
    let coloring = crate::console::detect(setting);
    let mut console = Console::stdout(coloring, dux_core::serve_log::StdStreams::current());
    if let Some(log) = open_server_log(config, paths) {
        console = console.with_server_log(log);
    }
    // dux.log already has it: config load logs every value it reads.
    if !crate::console::is_known_color_setting(setting) {
        console.warn(&crate::console::unknown_color_warning(setting));
    }
    // Only on a terminal: a QR code in a piped log is a screenful of blocks
    // nobody can scan.
    if config.server.qr_codes && std::io::stdout().is_terminal() {
        console.show_qr_codes();
    }
    (console, server::AccessLog::of(&config.server))
}

/// Open `server.log` for a serve. One that cannot be opened is a warning in `dux.log`
/// and never stops the serve: the terminal (or the flip's viewer) still shows every line.
pub(crate) fn open_server_log(
    config: &dux_core::config::Config,
    paths: &DuxPaths,
) -> Option<Arc<dux_core::logger::ServerLog>> {
    match dux_core::logger::open_server_log(&config.server, paths) {
        Ok(log) => Some(Arc::new(log)),
        Err(error) => {
            dux_core::logger::warn(&format!(
                "[server] could not open the server log at {}: {error}. The server runs \
                 without writing server.log; change [server] log_path to somewhere dux can \
                 write.",
                dux_core::logger::resolve_server_log_path(&config.server, paths).display()
            ));
            None
        }
    }
}

/// The WARN shown when a best-effort Tailscale listener cannot bind: names the
/// address, the cause, and both remedies. Pure, so it is unit-testable.
fn tailscale_bind_warning(addr: SocketAddr, err: &std::io::Error) -> String {
    dux_core::serve_log::tailscale_bind_warning(addr, err)
}

/// A bound listener paired with its requested address and [`PlanAddr`] required
/// tag, so the URL list and banner come from what actually bound.
#[derive(Debug)]
struct BoundListener {
    addr: SocketAddr,
    required: bool,
    listener: tokio::net::TcpListener,
}

/// Whether a serving leg's death ends the whole serve.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum LegNeed {
    /// It does: there is nothing to serve without it.
    Required,
    /// It does not: dux says so and keeps serving its other legs.
    BestEffort,
}

/// Bind every [`PlanAddr`]: a required failure is fatal, a best-effort one
/// becomes a warning and the serve continues on the rest. Binding nothing at all
/// is fatal. Returns the bound listeners and the best-effort warnings.
async fn bind_plan_addrs(addrs: &[PlanAddr]) -> Result<(Vec<BoundListener>, Vec<String>)> {
    let mut bound = Vec::with_capacity(addrs.len());
    let mut warnings = Vec::new();
    for plan_addr in addrs {
        let addr = plan_addr.addr();
        match tokio::net::TcpListener::bind(addr).await {
            Ok(listener) => bound.push(BoundListener {
                addr,
                required: plan_addr.is_required(),
                listener,
            }),
            Err(err) if plan_addr.skips_bind_failure(&err) => {
                dux_core::logger::debug(&format!(
                    "[server] not serving on {addr}: this machine has no IPv6 ({err})"
                ));
            }
            Err(err) if plan_addr.is_required() => {
                // The operator named this address; refuse to serve silently without it.
                dux_core::logger::error(&format!(
                    "[server] could not bind the listen address {addr}: {err}. Something else \
                     is already listening there. Stop that process or change the configured \
                     address/port."
                ));
                return Err(anyhow::anyhow!(
                    "could not bind the listen address {addr}: {err} \
                     (is something already listening there?)"
                ));
            }
            Err(err) => {
                // Best-effort (Tailscale) leg: warn loudly, keep serving the rest.
                let warning = tailscale_bind_warning(addr, &err);
                dux_core::logger::warn(&format!("[server] {warning}"));
                warnings.push(warning);
            }
        }
    }
    if bound.is_empty() {
        anyhow::bail!(
            "could not bind any of the requested server addresses; nothing left to serve. \
             Check that the configured ports are free."
        );
    }
    Ok((bound, warnings))
}

/// Build the plain-HTTP startup banner from the bound legs, labeling each by
/// what it is. The missing-web-UI warning is listed first, ahead of any
/// per-address degradation.
fn plain_http_banner(
    version: &str,
    bound: &[(SocketAddr, bool)],
    bind_warnings: &[String],
    security_note: Option<String>,
    ui_warning: Option<&'static str>,
) -> Banner {
    let listeners: Vec<ListenerRow> = bound
        .iter()
        .map(|(addr, required)| {
            let label = if addr.ip().is_loopback() {
                "Local (loopback)"
            } else if !required {
                "Tailscale"
            } else {
                "Listen"
            };
            ListenerRow {
                label: label.to_string(),
                url: format!("http://{addr}"),
            }
        })
        .collect();
    let mut warnings = Vec::with_capacity(bind_warnings.len() + 1);
    if let Some(ui_warning) = ui_warning {
        warnings.push(ui_warning.to_string());
    }
    warnings.extend(bind_warnings.iter().cloned());
    Banner {
        version: version.to_string(),
        mode: "plain HTTP".to_string(),
        warnings,
        listeners,
        security_note,
    }
}

/// Whether a Tailscale address was found before binding.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum TailscaleDetection {
    /// One was.
    Found,
    /// None was.
    NotFound,
}

/// The startup banner every serving mode prints, from the legs that bound and
/// whether a Tailscale address was detected before binding.
pub(crate) fn serve_banner(
    version: &str,
    bound: &[(SocketAddr, bool)],
    bind_warnings: &[String],
    tailscale: TailscaleMode,
    detection: TailscaleDetection,
    auth: &dux_core::config::ServerAuthConfig,
) -> Banner {
    let bound_plan_addrs: Vec<PlanAddr> = bound
        .iter()
        .map(|(addr, required)| {
            if *required {
                PlanAddr::required(*addr)
            } else {
                PlanAddr::best_effort(*addr)
            }
        })
        .collect();
    let leg_bound = bound
        .iter()
        .any(|(addr, required)| !required && !addr.ip().is_loopback());
    let startup_leg = match (detection, leg_bound) {
        (_, true) => StartupLeg::Bound,
        (TailscaleDetection::Found, false) => StartupLeg::BindFailed,
        (TailscaleDetection::NotFound, false) => StartupLeg::Undetected,
    };
    let note = safety_note(&bound_plan_addrs, tailscale, auth);
    let mut warnings = bind_warnings.to_vec();
    warnings.extend(waiting_note(tailscale, startup_leg));
    plain_http_banner(
        version,
        bound,
        &warnings,
        note,
        web_assets::ui_startup_warning(),
    )
}

/// How far the bound legs reach, worst-wins: public, then Tailscale, then
/// loopback only.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Reachability {
    /// Every bound leg is genuine loopback: nothing off-host can reach it.
    LoopbackOnly,
    /// A best-effort (Tailscale local-mode) non-loopback leg is bound, and no
    /// public/LAN leg is.
    Tailscale,
    /// A required non-loopback leg (an explicit `--bind` public/LAN entry)
    /// is bound.
    Public,
}

fn reachability(bound: &[(SocketAddr, bool)]) -> Reachability {
    let mut result = Reachability::LoopbackOnly;
    for (addr, required) in bound {
        if addr.ip().is_loopback() {
            continue;
        }
        if *required {
            return Reachability::Public;
        }
        result = Reachability::Tailscale;
    }
    result
}

/// What a reachability note says about the password: with none, how to set one;
/// with one, who is asked for it.
fn tailnet_password_clause(auth: &dux_core::config::ServerAuthConfig) -> &'static str {
    use dux_core::config::AuthRequire;
    match (auth.has_password(), auth.require) {
        (false, _) => {
            // backtick-ok: the startup banner's safety note, printed to the
            // serve's console only.
            " with no password set. Set one with `dux config set server.auth.password`, or set \
             tailscale = \"no\" under [server] to serve without that address."
        }
        (true, AuthRequire::Network) => {
            ". Tailnet devices need no password under [server.auth] require = \"network\"; \
             set it to \"tailnet\" to ask them too."
        }
        (true, AuthRequire::Tailnet | AuthRequire::Everywhere) => {
            ", and they must sign in with the password."
        }
    }
}

/// The note for a serve on loopback plus the Tailscale leg.
pub fn safety_note_tailnet(auth: &dux_core::config::ServerAuthConfig) -> String {
    format!(
        "Reachable by other devices on your tailnet whenever this machine is connected to it{}",
        tailnet_password_clause(auth)
    )
}

/// The tailnet note for a serve that is watching the interface (`auto`) rather
/// than holding a Tailscale listener right now; it covers the whole run.
pub fn safety_note_tailnet_watched(auth: &dux_core::config::ServerAuthConfig) -> String {
    format!(
        "Reachable by other devices on your tailnet whenever this machine is connected to it, \
         including after a reconnect (dux binds your Tailscale address by itself when the \
         interface appears){}",
        tailnet_password_clause(auth)
    )
}

/// The note for a serve bound on a required non-loopback (public/LAN) address.
pub fn safety_note_public(auth: &dux_core::config::ServerAuthConfig) -> String {
    if auth.has_password() {
        "Reachable on your network; every request from it must sign in with the password. Over \
         plain HTTP the password and the session can be overheard on the way, so prefer HTTPS \
         (tailscale serve, or an HTTPS front end of your own with [server.auth] require = \"everywhere\")."
            .to_string()
    } else {
        // backtick-ok: the startup banner's safety note, printed to the serve's
        // console only.
        "Reachable on your network with NO password set. Anyone who can reach this address \
         controls your agents and worktrees. Set one with `dux config set \
         server.auth.password`, or put dux behind Tailscale."
            .to_string()
    }
}

/// Suffix appended to [`safety_note_public`] when a Tailscale best-effort leg
/// is ALSO bound alongside the required public/LAN primary.
pub const SAFETY_NOTE_TAILSCALE_ALSO_BOUND: &str = " (The Tailscale address is bound too.)";

/// Operator-facing safety note for the bound addresses and Tailscale mode;
/// `None` when the serve is loopback-only and cannot grow a tailnet leg.
pub fn safety_note(
    addrs: &[PlanAddr],
    tailscale: TailscaleMode,
    auth: &dux_core::config::ServerAuthConfig,
) -> Option<String> {
    let pairs: Vec<(SocketAddr, bool)> =
        addrs.iter().map(|a| (a.addr(), a.is_required())).collect();
    match reachability(&pairs) {
        Reachability::LoopbackOnly | Reachability::Tailscale if tailscale.watches_interface() => {
            Some(safety_note_tailnet_watched(auth))
        }
        Reachability::LoopbackOnly => None,
        Reachability::Tailscale => Some(safety_note_tailnet(auth)),
        Reachability::Public => {
            let has_tailscale = pairs
                .iter()
                .any(|(addr, required)| !addr.ip().is_loopback() && !required);
            let mut msg = safety_note_public(auth);
            if has_tailscale {
                msg.push_str(SAFETY_NOTE_TAILSCALE_ALSO_BOUND);
            }
            Some(msg)
        }
    }
}

/// The plain-HTTP serve path: one task per listener plus the Tailscale watcher
/// on `auto`. A failed best-effort bind warns to `dux.log` and the startup banner,
/// and the serve continues on the rest.
fn run_plain_http(
    paths: &DuxPaths,
    plan: ServerPlan,
    version: String,
    startup_warnings: &[StartupWarning],
) -> Result<()> {
    warn_if_ui_not_built();
    let mut engine = bootstrap_or_report(paths, startup_warnings, &mut std::io::stderr())?;
    // The lock is held and the config read, so the control socket is bound
    // now, before anything is served; a dux without it still serves the web.
    let socket_path = engine.paths.socket_path.clone();
    let socket_warning =
        dux_core::control_socket::open(&mut engine.single_instance_lock, &socket_path);
    let control_listener = control_socket::listener_of(&engine);
    // Build the vite-style CLI console (color from [server] color) + the access-log
    // toggle before the engine moves into the actor thread.
    let (console, access_log) = build_console(&engine.config, paths);
    print_startup_warnings(&console, startup_warnings, socket_warning.as_deref());
    // A second stop signal and the engine's shutdown share this, so a forced
    // quit kills the children and logs what the flip logs.
    let quit = Arc::new(QuitForce::default());
    // Held past the serve so the run's last lines (its shutdown) are flushed to
    // the terminal before the process exits.
    let exit_console = console.clone();
    // The engine thread's handle, kept so the run joins it (the engine drops and
    // its queued config writes land) before the process ends.
    let engine_thread: Arc<std::sync::Mutex<Option<std::thread::JoinHandle<()>>>> = Arc::default();
    flushing(&exit_console, || {
        serve_on_own_runtime(
            PlainServe {
                plan,
                version,
                // The router's whole `[server]` input, snapshotted before the
                // engine moves into the actor thread.
                router_config: engine.config.clone(),
                engine,
                console,
                access_log,
                control_listener,
                engine_thread: Arc::clone(&engine_thread),
                quit: Arc::clone(&quit),
            }
            .run(),
            || join_engine_thread(&engine_thread, &quit, &exit_console),
        )
    })
}

/// Run the plain serve on a runtime of its own, run `after_serve` once the serve
/// ended, then tear the runtime down, bounded, and report the serve's result.
/// `Runtime::drop` blocks on parked `spawn_blocking` tasks, so a request in
/// flight that never returns must not hold the process after the first stop signal.
fn serve_on_own_runtime(
    serve: impl std::future::Future<Output = Result<()>>,
    after_serve: impl FnOnce(),
) -> Result<()> {
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()?;
    let result = runtime.block_on(serve);
    after_serve();
    runtime.shutdown_timeout(RUNTIME_SHUTDOWN_TIMEOUT);
    result
}

/// Everything the `dux server` run's serving future takes over from the setup
/// that ran before the runtime existed.
struct PlainServe {
    plan: ServerPlan,
    version: String,
    router_config: dux_core::config::Config,
    engine: Engine,
    console: Console,
    access_log: server::AccessLog,
    control_listener: Option<std::os::unix::net::UnixListener>,
    /// Where the engine thread's handle is left, for the run to join.
    engine_thread: Arc<std::sync::Mutex<Option<std::thread::JoinHandle<()>>>>,
    quit: Arc<QuitForce>,
}

impl PlainServe {
    /// Bind, serve until a stop signal or a required listener's death, then
    /// wind the engine down.
    async fn run(self) -> Result<()> {
        let Self {
            plan:
                ServerPlan {
                    addrs,
                    primary,
                    tailscale,
                    forced_no,
                },
            version,
            router_config,
            engine,
            console,
            access_log,
            control_listener,
            engine_thread,
            quit,
        } = self;
        let no_tailscale = if forced_no {
            NoTailscaleFlag::Given
        } else {
            NoTailscaleFlag::Absent
        };
        // Bind every address first: a required failure aborts here, a best-effort
        // one is dropped with a warning that rides into the post-bind banner.
        let (bound, bind_warnings) = bind_plan_addrs(&addrs).await?;

        // The post-bind banner is built from what actually bound, projected into
        // (addr, required) pairs for the pure builder.
        let banner_legs: Vec<(SocketAddr, bool)> =
            bound.iter().map(|b| (b.addr, b.required)).collect();
        let initial_tailscale_leg = bound
            .iter()
            .find(|b| !b.required && !b.addr.ip().is_loopback())
            .map(|b| b.addr);
        // The PLAN says whether an address was detected (a best-effort address
        // is only in it when one was); `bound` says whether it bound.
        console.banner(&serve_banner(
            &version,
            &banner_legs,
            &bind_warnings,
            tailscale,
            if addrs.iter().any(|p| !p.is_required()) {
                TailscaleDetection::Found
            } else {
                TailscaleDetection::NotFound
            },
            &router_config.server.auth,
        ));

        // Spawn the engine on its own std thread (it runs the synchronous engine
        // loop, not a tokio task). Its shutdown progress prints on this console.
        let (handle, join) = engine_actor::spawn_engine_thread_with_console(
            engine,
            console.clone(),
            Arc::clone(&quit),
        );
        *engine_thread
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(join);

        // The shared shutdown primitive, and the live-mode cells created BEFORE
        // the router so the Host guard reads the mode the serve loop writes.
        let (mode_control, mode_requests) =
            live_mode_control(tokio::runtime::Handle::current(), tailscale, &handle);
        let shutdown = ServeShutdown::new(mode_control.watched());
        // The IPs the server bound to, captured before the listeners move into
        // the serve tasks, for the host allowlist.
        let bound_ips: Vec<std::net::IpAddr> = bound.iter().map(|b| b.addr.ip()).collect();

        // Build ONE app and clone it across listeners. The host allowlist is
        // threaded in so `build_app` wraps the router with the guard outermost.
        let app = server::build_app(
            handle.clone(),
            axum::Router::new(),
            router_params(
                &router_config,
                console.clone(),
                access_log,
                bound_ips,
                BackgroundHooks::default(),
            )
            // `router_params` derives rule 5 from the CONFIGURED mode; this run
            // serves under the EFFECTIVE one, so the live cell is what the guard reads.
            .with_tailscale_host_literals(host_guard::TailscaleLiteralRule::for_mode(tailscale))
            .with_live_tailscale_host_literals(mode_control.host_literals())
            .with_live_own_magicdns_name(mode_control.own_magicdns_name())
            .with_live_exposure(mode_control.exposure())
            .with_tailscale_mode_control(mode_control.clone(), no_tailscale),
        );

        spawn_stop_signals(&shutdown, &handle, &console, &quit);

        let control_leg = spawn_plain_control_leg(control_listener, &app, &shutdown, &console);

        let shared = LegShared {
            app,
            shutdown: shutdown.clone(),
            console: console.clone(),
            status: LegStatus::new(handle.clone()),
        };
        let tasks = spawn_bound_legs(bound, &shared);

        let (tailscale_loop, leg_commands) = plain_http_tailscale_loop(
            tailscale,
            no_tailscale,
            primary,
            initial_tailscale_leg,
            &mode_control,
            &shared,
        )
        .await;

        run_serve_loop(tasks, shared, leg_commands, mode_requests, tailscale_loop).await;
        // SIGTERM the agents (they save state for a later resume), mark their
        // sessions Detached, then exit; Drop hard-kills any straggler.
        shutdown.trigger();
        if let Some(control_leg) = control_leg {
            let _ = tokio::time::timeout(SERVER_JOIN_TIMEOUT, control_leg).await;
        }
        handle.shutdown().await;
        shutdown.take_error().map_or(Ok(()), Err)
    }
}

/// Print what the caller learned before anything was loaded, and the control
/// socket's warning, ahead of the bind.
fn print_startup_warnings(
    console: &Console,
    startup_warnings: &[StartupWarning],
    socket_warning: Option<&str>,
) {
    for warning in startup_warnings {
        if warning.already_on_stderr {
            console.warn_already_on_stderr(&warning.text);
        } else {
            console.warn(&warning.text);
        }
    }
    if let Some(warning) = socket_warning {
        console.warn(warning);
    }
}

/// Translate SIGINT/SIGTERM into a trip of `shutdown`, and run the engine actor's
/// reload on SIGUSR1 until the serve stops. Needs an entered runtime.
fn spawn_stop_signals(
    shutdown: &ServeShutdown,
    handle: &engine_actor::EngineHandle,
    console: &Console,
    quit: &Arc<QuitForce>,
) {
    {
        let shutdown = shutdown.clone();
        let force_exit = ForceExit::new(console.clone(), None, Arc::clone(quit));
        tokio::spawn(async move {
            shutdown_signal(force_exit).await;
            shutdown.trigger();
        });
    }
    tokio::spawn(reload_signal::reload_on_signal(
        handle.clone(),
        shutdown.subscribe(),
    ));
}

/// Serve the control socket with the same router as every web leg, stopped by the
/// same trigger; one that cannot be served is logged and skipped.
fn spawn_plain_control_leg(
    control_listener: Option<std::os::unix::net::UnixListener>,
    app: &Router,
    shutdown: &ServeShutdown,
    console: &Console,
) -> Option<tokio::task::JoinHandle<()>> {
    control_listener.and_then(|listener| {
        control_socket::spawn_control_leg(
            app.clone(),
            listener,
            crate::serve_legs::wait_for_shutdown(shutdown.subscribe()),
        )
        .inspect_err(|err| {
            let message = format!(
                "could not serve the control socket: {err}. Command-line clients \
                 cannot reach this dux until it restarts."
            );
            dux_core::logger::error(&format!("[server] {message}"));
            console.warn(&message);
        })
        .ok()
    })
}

/// Serve every bound address on its own leg and stop lane, so the Tailscale leg
/// can be added and dropped without disturbing the required one.
fn spawn_bound_legs(bound: Vec<BoundListener>, shared: &LegShared) -> tokio::task::JoinSet<()> {
    let mut tasks = tokio::task::JoinSet::new();
    for BoundListener {
        listener,
        addr,
        required,
    } in bound
    {
        spawn_leg(
            &mut tasks,
            shared,
            listener,
            addr,
            if required {
                LegNeed::Required
            } else {
                LegNeed::BestEffort
            },
        );
    }
    tasks
}

/// The `dux server` Tailscale loop after its first look, with its watcher
/// started and the command lane the serve loop listens on.
async fn plain_http_tailscale_loop(
    tailscale: TailscaleMode,
    no_tailscale: NoTailscaleFlag,
    primary: SocketAddr,
    initial_tailscale_leg: Option<SocketAddr>,
    mode_control: &TailscaleModeControl,
    shared: &LegShared,
) -> (
    TailscaleLoop,
    tokio::sync::mpsc::Receiver<(u64, WatchEvent)>,
) {
    let identity_port = primary.port();
    let first_look = if tailscale.wants_tailscale() {
        Some(
            tokio::task::spawn_blocking(move || {
                dux_core::tailscale::detect_identity(identity_port)
            })
            .await
            .unwrap_or(Err(TailscaleUnavailable::CommandFailed)),
        )
    } else {
        None
    };

    // On `auto`, watch the Tailscale interface for the rest of the run.
    let mut tailscale_loop = TailscaleLoop::new(
        tailscale,
        no_tailscale,
        Some(primary),
        initial_tailscale_leg,
        mode_control,
        Arc::new(dux_core::tailscale::detect_ip),
    )
    .with_identity(
        Arc::new(move || dux_core::tailscale::detect_identity(identity_port)),
        None,
    );
    // Apply the first look before the watcher starts, so a look that succeeded
    // leaves it parked rather than looking again at once.
    if let Some(look) = first_look {
        tailscale_loop.apply_look(look, &shared.console, &shared.status);
    }
    let leg_commands = tailscale_loop.take_leg_receiver();
    tailscale_loop.start_watcher_if_wanted();
    tailscale_loop.say_not_checking(&shared.console);
    tailscale_loop.say_serve_hint_once(&shared.console);
    (tailscale_loop, leg_commands)
}

/// Join the engine thread once the serve is over, so queued config writes land,
/// and exit the process when a second stop signal forced the quit.
fn join_engine_thread(
    engine_thread: &std::sync::Mutex<Option<std::thread::JoinHandle<()>>>,
    quit: &QuitForce,
    console: &Console,
) {
    let join = engine_thread
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .take();
    if let Some(join) = join {
        match finish_engine_thread(join, quit, console, FORCE_SETTLE_BOUND) {
            OwnerExit::Normal => {}
            // A second signal forced the quit and this thread took the exit:
            // the engine is dropped and the log flushed, so it can go.
            OwnerExit::Forced => {
                dux_core::kill_live_child_groups();
                std::process::exit(130)
            }
            // The hatch took the exit because this thread was late; it is
            // exiting now, and a second exit must not race it.
            OwnerExit::HatchExiting => loop {
                std::thread::park();
            },
        }
    }
}

/// Run `body`, then flush `console` (bounded) whichever way it returned, so the
/// lines logged before an early failure still reach their stream.
pub(crate) fn flushing<T>(console: &Console, body: impl FnOnce() -> Result<T>) -> Result<T> {
    let result = body();
    console.flush();
    result
}

/// How the engine's owner ends a `dux server` run, once the serve is over.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum OwnerExit {
    /// No forced quit: return normally.
    Normal,
    /// A forced quit, and this thread took the exit: exit 130.
    Forced,
    /// A forced quit, and the signal hatch took the exit first: it is exiting,
    /// so this thread must not call exit again.
    HatchExiting,
}

/// Wait up to `bound` for the engine thread to finish, so queued config writes
/// land, flush the log, then report how the run ends. A panic or a miss of the
/// bound is written to `dux.log` rather than dropped.
pub(crate) fn finish_engine_thread(
    join: std::thread::JoinHandle<()>,
    quit: &QuitForce,
    console: &Console,
    bound: Duration,
) -> OwnerExit {
    let deadline = std::time::Instant::now() + bound;
    while !join.is_finished() && std::time::Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(10));
    }
    if join.is_finished() {
        if let Err(payload) = join.join() {
            let why = payload
                .downcast_ref::<&str>()
                .map(|why| (*why).to_string())
                .or_else(|| payload.downcast_ref::<String>().cloned())
                .unwrap_or_else(|| "a panic with no message".to_string());
            dux_core::logger::error(&format!("[server] the engine thread panicked: {why}"));
        }
    } else {
        dux_core::logger::warn(&format!(
            "[server] the engine thread did not finish within {bound:?}; a queued config.toml \
             write may not have landed."
        ));
    }
    console.flush();
    if !quit.is_requested() {
        OwnerExit::Normal
    } else if quit.claim_exit() {
        OwnerExit::Forced
    } else {
        OwnerExit::HatchExiting
    }
}

/// Load the engine for `dux server`; on failure, print the startup warnings to
/// `err` before giving up.
pub(crate) fn bootstrap_or_report(
    paths: &DuxPaths,
    startup_warnings: &[StartupWarning],
    err: &mut dyn std::io::Write,
) -> Result<Engine> {
    bootstrap::bootstrap_engine(paths).inspect_err(|_| {
        for warning in startup_warnings.iter().filter(|w| !w.already_on_stderr) {
            let _ = writeln!(err, "WARNING: {}", warning.text);
        }
    })
}

/// What the status-screen tick asks `serve_with_engine` to do after the current
/// iteration.
#[derive(Debug)]
pub enum ServerTick {
    /// Keep serving.
    Continue,
    /// Stop serving and give the terminal back to the TUI, agents still running.
    ReturnToTui,
    /// Stop serving and quit, winding the agents down.
    QuitProcess,
}

/// How `serve_with_engine` exited, so the binary's orchestration loop knows
/// whether to resume the TUI or quit.
#[derive(Debug)]
pub enum ServerExit {
    /// Resume the TUI around the same, still running agents.
    ReturnToTui,
    /// Quit: the agents have been wound down.
    QuitProcess,
    /// A second Ctrl-c cut the shutdown wait short. The caller hands the handle to
    /// [`finish_forced_quit`], which drops the engine and exits 130 unless the hatch did.
    ForceQuit(ForceQuitHandle),
}

/// The flip's forced quit, carried to the binary so it and the signal hatch
/// agree on which of them exits.
#[derive(Clone, Default)]
pub struct ForceQuitHandle(pub(crate) Arc<QuitForce>);

impl std::fmt::Debug for ForceQuitHandle {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_tuple("ForceQuitHandle").finish_non_exhaustive()
    }
}

/// What the flip's status screen lends the serve when it is on screen; both are
/// `None` without one.
#[derive(Default)]
pub struct FlipHooks {
    /// Gives the terminal back before a second stop SIGNAL forces the process
    /// out, because that exit runs no destructor.
    pub restore_terminal: Option<RestoreTerminal>,
}

impl std::fmt::Debug for FlipHooks {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("FlipHooks")
            .field("restore_terminal", &self.restore_terminal.is_some())
            .finish()
    }
}

/// Upper bound on how long the flip waits for the axum server task after
/// graceful shutdown; a wedged client must not hang the flip back to the TUI.
const SERVER_JOIN_TIMEOUT: Duration = Duration::from_secs(3);

/// Upper bound on the runtime teardown. `Runtime::drop` blocks on parked
/// `spawn_blocking` tasks and cannot abort them; `shutdown_timeout` detaches them.
const RUNTIME_SHUTDOWN_TIMEOUT: Duration = Duration::from_secs(2);

/// Depth of the watcher-to-serve-loop command channel, so a wedged serve loop
/// cannot let the watcher grow memory.
const LEG_COMMAND_QUEUE: usize = 8;

/// What every serve leg shares: the router, the shutdown lanes, and the console
/// and status a leg's news goes to. Cheap to clone.
#[derive(Clone)]
pub(crate) struct LegShared {
    pub(crate) app: Router,
    pub(crate) shutdown: ServeShutdown,
    pub(crate) console: Console,
    pub(crate) status: LegStatus,
}

/// Spawn one listener's serve task on its own stop lane. A required leg's death
/// is fatal; a best-effort leg's is logged and isolated.
fn spawn_leg(
    tasks: &mut tokio::task::JoinSet<()>,
    shared: &LegShared,
    listener: tokio::net::TcpListener,
    addr: SocketAddr,
    need: LegNeed,
) {
    let LegShared {
        app,
        shutdown,
        console,
        status,
    } = shared.clone();
    let (leg_lane, own_lane) = shutdown.register_leg(addr);
    let parent_lane = shutdown.subscribe();
    tasks.spawn(async move {
        // Serve with each connection's ends recorded for the auth layer, and
        // Nagle off: terminal traffic is many tiny packets that would otherwise
        // arrive in laggy clumps.
        let result = axum::serve(
            crate::auth::provenance::Recorded(listener.tap_io(|stream| {
                let _ = stream.set_nodelay(true);
            })),
            app.into_make_service_with_connect_info::<crate::auth::Arrival>(),
        )
        .with_graceful_shutdown(wait_for_leg_shutdown(parent_lane, leg_lane))
        .await;
        match (&result, need) {
            (Ok(()), _) => {
                shutdown.forget_leg(addr, &own_lane);
            }
            (Err(err), LegNeed::Required) => {
                // The accept loop died while serving (graceful shutdown returns
                // Ok). Record the error and trip the parent so the others wind down.
                dux_core::logger::error(&format!(
                    "[server] the listener on {addr} failed; shutting the server down: {err}"
                ));
                shutdown.record_failure(anyhow::anyhow!("web server listener failed: {err}"));
            }
            (Err(err), LegNeed::BestEffort) => {
                report_best_effort_death(
                    &shutdown,
                    &console,
                    &status,
                    addr,
                    &anyhow::anyhow!("{err}"),
                    &own_lane,
                );
            }
        }
    });
}

/// Tell the console and the surfaces that a best-effort leg stopped, unless its
/// address already belonged to a listener that replaced it: that one is serving.
fn report_best_effort_death(
    shutdown: &ServeShutdown,
    console: &Console,
    status: &LegStatus,
    addr: SocketAddr,
    err: &anyhow::Error,
    own: &tokio::sync::watch::Sender<bool>,
) {
    let Some(warning) = shutdown.record_best_effort_failure(addr, err, own) else {
        return;
    };
    console.bind_degraded(&format!(
        "the Tailscale listener on {addr} stopped serving: {err}"
    ));
    // The console is `dux server`'s terminal and nothing else, so the surfaces
    // get the fuller sentence that names the way back.
    status.degraded(&warning);
}

/// Everything one serve knows about its Tailscale leg: the mode, the live-mode
/// collaborators, and the watcher generation. Only the serve loop writes it.
pub(crate) struct TailscaleLoop {
    /// The mode the serve is in right now, which is NOT necessarily the
    /// configured one: `--no-tailscale` forces `no`, and a live change moves it.
    mode: TailscaleMode,
    /// Set by `--no-tailscale`. Refuses every live mode that wants Tailscale for
    /// as long as this run lasts; the config value still saves for the next one.
    no_tailscale: NoTailscaleFlag,
    /// The primary listener's address, where the leg's port comes from. `None` when
    /// it could not be read, so there is nothing to hang a leg on.
    primary: Option<SocketAddr>,
    /// What is bound right now. One cell per serve, written only here, read by
    /// whichever watcher is current.
    bound: Arc<std::sync::Mutex<Option<SocketAddr>>>,
    /// Whether the Host guard admits Tailscale IP literals.
    host_literals: Arc<AtomicBool>,
    /// Whether a watcher is running, so a dying best-effort leg's warning stays
    /// truthful across a live mode change.
    watched: Arc<AtomicBool>,
    /// The sender the loop keeps for the whole serve, so the command lane never
    /// closes under it. Each watcher gets a clone stamped with its generation.
    leg_tx: tokio::sync::mpsc::Sender<(u64, WatchEvent)>,
    /// Taken once by the serve path and handed to the loop.
    leg_rx: Option<tokio::sync::mpsc::Receiver<(u64, WatchEvent)>>,
    /// The current generation, bumped by every watcher stop and every one-shot
    /// detection, so a command from a watcher the mode left is dropped.
    generation: u64,
    /// The current watcher's stop flag, per watcher rather than per serve: a mode
    /// change stops exactly the watcher it is replacing.
    watcher_stop: Option<Arc<AtomicBool>>,
    /// The Tailscale address probe. Injected so the loop's mode transitions are
    /// testable without a Tailscale binary.
    detect: Arc<dyn Fn() -> Result<IpAddr, TailscaleUnavailable> + Send + Sync>,
    /// The name probe: this machine's `MagicDNS` name and the `tailscale serve`
    /// routes that end at dux. Injected for the same reason as `detect`.
    identify: IdentityProbe,
    /// The identity this serve holds. Written only here; the URL lists read it.
    identity: crate::serve_legs::IdentityCell,
    /// The name the Host guard admits (rule 6). Written only here.
    own_name: crate::host_guard::LiveHostNames,
    /// Whether the one-time `tailscale serve` tip has been given this run.
    serve_hint_given: bool,
    /// The URLs the QR codes last showed, so they are shown again only when
    /// those change. `None` until the loop's first look.
    last_qr: Option<Vec<String>>,
    /// The URL list last handed to the surfaces, for the same reason.
    last_urls: Option<Vec<String>>,
    /// The tailnet address rows last printed, for the same reason.
    last_rows: Vec<ListenerRow>,
    /// Whether the held identity is current: set by a successful look, cleared by
    /// a failed one, and while clear the Host guard admits no name.
    identity_confirmed: Arc<AtomicBool>,
    /// How long a watcher parks between looks. [`WATCH_PERIOD`] outside tests.
    watch_period: Duration,
    /// What dux knows about a Funnel or forward to its port, which decides how a
    /// loopback request is classified. Written only here.
    exposure: crate::exposure::ExposureCell,
    /// Whether a password is set, which decides what a Funnel means and so
    /// what the news about one says.
    password_set: crate::host_guard::PasswordSet,
    /// Whether dux runs inside a container, where a Tailscale outside it is
    /// invisible. Read once; injected by tests.
    container: Container,
    /// Whether any look has landed yet, so the container warning is said at
    /// start or not at all.
    first_look_landed: bool,
    /// Test-only: refuse to start watcher threads, standing in for a system
    /// that cannot spawn one.
    #[cfg(test)]
    refuse_watcher_threads: bool,
}

/// Whether dux runs inside a container, where a Tailscale outside it is
/// invisible.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Container {
    /// Inside one.
    Inside,
    /// Not inside one.
    Outside,
}

/// The injected name probe, see [`TailscaleLoop::with_identity`].
pub(crate) type IdentityProbe =
    Arc<dyn Fn() -> Result<TailscaleIdentity, TailscaleUnavailable> + Send + Sync>;

/// A one-shot detection the loop is waiting on, kept OUT of the mode arm so the
/// parent lane, leg deaths and watcher commands keep flowing while it runs.
struct PendingDetect {
    /// The generation this detection belongs to. A newer request bumps the
    /// counter, and the answer of an older one is discarded.
    generation: u64,
    reply: tokio::sync::oneshot::Sender<TailscaleModeOutcome>,
    task: tokio::task::JoinHandle<OneShotLook>,
}

/// What a one-shot `yes` detection found: the address, and the name.
type OneShotLook = (
    Result<IpAddr, TailscaleUnavailable>,
    Result<TailscaleIdentity, TailscaleUnavailable>,
);

impl TailscaleLoop {
    pub(crate) fn new(
        mode: TailscaleMode,
        no_tailscale: NoTailscaleFlag,
        primary: Option<SocketAddr>,
        initial_leg: Option<SocketAddr>,
        control: &TailscaleModeControl,
        detect: Arc<dyn Fn() -> Result<IpAddr, TailscaleUnavailable> + Send + Sync>,
    ) -> Self {
        let (leg_tx, leg_rx) = tokio::sync::mpsc::channel(LEG_COMMAND_QUEUE);
        Self {
            mode,
            no_tailscale,
            primary,
            bound: {
                let bound = control.bound_leg();
                *bound
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner) = initial_leg;
                bound
            },
            host_literals: control.host_literals(),
            watched: control.watched(),
            leg_tx,
            leg_rx: Some(leg_rx),
            generation: 0,
            watcher_stop: None,
            detect,
            identify: Arc::new(|| Err(TailscaleUnavailable::CommandMissing)),
            identity: control.identity(),
            own_name: control.own_magicdns_name(),
            serve_hint_given: false,
            last_qr: None,
            last_urls: None,
            last_rows: Vec::new(),
            identity_confirmed: Arc::new(AtomicBool::new(false)),
            watch_period: WATCH_PERIOD,
            exposure: control.exposure(),
            password_set: control.password_set(),
            // Unit tests default to a plain host, so a suite run inside a
            // container is not told about it by every test.
            container: if !cfg!(test) && dux_core::container::running_in_container() {
                Container::Inside
            } else {
                Container::Outside
            },
            first_look_landed: false,
            #[cfg(test)]
            refuse_watcher_threads: false,
        }
    }

    /// Say whether dux runs inside a container, instead of asking the system.
    #[cfg(test)]
    pub(crate) fn in_container(mut self, container: Container) -> Self {
        self.container = container;
        self
    }

    /// Fail every watcher start, as a system that cannot spawn a thread would.
    #[cfg(test)]
    pub(crate) fn refusing_watcher_threads(mut self) -> Self {
        self.refuse_watcher_threads = true;
        self
    }

    /// Look every `period` instead of every [`WATCH_PERIOD`], so a test of what
    /// a later look finds does not wait seconds for it.
    #[cfg(test)]
    pub(crate) fn with_watch_period(mut self, period: Duration) -> Self {
        self.watch_period = period;
        self
    }

    /// Give the loop its name probe and, when the serve path already looked, the
    /// identity it found, so the Host guard admits it before the first request.
    pub(crate) fn with_identity(
        mut self,
        identify: IdentityProbe,
        initial: Option<TailscaleIdentity>,
    ) -> Self {
        self.identify = identify;
        if let Some(identity) = initial {
            self.hold_identity(Some(identity));
        }
        self
    }

    /// Hold `identity` (or forget the one held) and move the Host guard with it,
    /// answering with the identity it replaced.
    fn hold_identity(&self, identity: Option<TailscaleIdentity>) -> Option<TailscaleIdentity> {
        self.identity_confirmed
            .store(identity.is_some(), Ordering::SeqCst);
        // The name itself, Funnel or not: the Host guard withdraws it while a
        // Funnel is on with no password, reading both live.
        let admitted: Vec<String> = identity
            .as_ref()
            .and_then(|identity| admitted_own_name(identity, crate::serve_legs::Password::Set))
            .into_iter()
            .collect();
        self.exposure
            .set_identity(identity.as_ref().map(crate::exposure::IdentityFacts::of));
        let previous = {
            let mut slot = self
                .identity
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            std::mem::replace(&mut *slot, identity)
        };
        self.own_name.replace(&admitted);
        previous
    }

    /// A look at the identity failed after one succeeded: stop admitting the name
    /// until a look succeeds again, keeping it held for the URLs on screen.
    fn identity_lost(&self) {
        self.identity_confirmed.store(false, Ordering::SeqCst);
        self.own_name.replace(&[]);
        self.exposure.set_identity(None);
        dux_core::logger::debug(
            "[server] could not read this machine's Tailscale name and Funnel state; dux stops \
             answering to the name until the next look succeeds.",
        );
    }

    /// Adopt an identity the watcher (or a one-shot look) read, and say what
    /// changed about it: a rename, a serve route arriving or leaving, Funnel.
    fn apply_identity(
        &mut self,
        identity: &TailscaleIdentity,
        console: &Console,
        status: &LegStatus,
    ) {
        self.first_look_landed = true;
        let previous = self.hold_identity(Some(identity.clone()));
        self.settle_funnel_state(
            crate::serve_legs::funnel_state_after_look(identity),
            crate::serve_legs::Because::Look,
            console,
            status,
        );
        for (tone, message) in identity_news(
            previous.as_ref(),
            identity,
            crate::serve_legs::Password::now(&self.password_set),
        ) {
            say(tone, &message, console, status);
        }
        self.say_serve_hint_once(console);
    }

    /// A look at Tailscale failed: withdraw the name, and let the reason decide the
    /// Funnel state (a Funnel an earlier answer saw stays one).
    fn look_failed(
        &mut self,
        reason: &TailscaleUnavailable,
        console: &Console,
        status: &LegStatus,
    ) {
        let first_look = !std::mem::replace(&mut self.first_look_landed, true);
        if self.identity_confirmed.load(Ordering::SeqCst) {
            self.identity_lost();
        }
        let next = crate::serve_legs::funnel_state_after_failure(self.exposure.funnel(), reason);
        self.settle_funnel_state(
            next,
            crate::serve_legs::Because::NoTailscaleHere,
            console,
            status,
        );
        // Inside a container, "no Tailscale here" says nothing about a Tailscale
        // outside it. dux serves anyway and says so once, at start.
        if first_look
            && self.container == Container::Inside
            && matches!(
                reason,
                TailscaleUnavailable::CommandMissing | TailscaleUnavailable::DaemonStopped
            )
        {
            say(
                dux_core::statusline::StatusTone::Warning,
                &crate::serve_legs::container_warning(crate::serve_legs::Password::now(
                    &self.password_set,
                )),
                console,
                status,
            );
        }
    }

    /// Adopt the outcome of a look the serve path ran itself (`dux server`'s
    /// startup look), exactly as a watcher's would be.
    pub(crate) fn apply_look(
        &mut self,
        look: Result<TailscaleIdentity, TailscaleUnavailable>,
        console: &Console,
        status: &LegStatus,
    ) {
        match look {
            Ok(identity) => self.apply_identity(&identity, console, status),
            Err(reason) => self.look_failed(&reason, console, status),
        }
    }

    /// Move the Funnel state and say so when that is news.
    fn settle_funnel_state(
        &self,
        next: crate::exposure::FunnelState,
        because: crate::serve_legs::Because,
        console: &Console,
        status: &LegStatus,
    ) {
        let before = self.exposure.set_funnel(next);
        if let Some((tone, message)) = crate::serve_legs::funnel_state_news(
            before,
            next,
            because,
            crate::serve_legs::Password::now(&self.password_set),
        ) {
            say(tone, &message, console, status);
        }
    }

    /// Say once, at start, that this serve does not consult Tailscale and what
    /// that costs.
    pub(crate) fn say_not_checking(&self, console: &Console) {
        if self.no_tailscale == NoTailscaleFlag::Given || !self.mode.wants_tailscale() {
            let message = crate::serve_legs::not_checking_tailscale(self.no_tailscale);
            dux_core::logger::warn(&format!("[server] {message}"));
            console.bind_degraded(&message);
        }
    }

    /// Say once per run, on the console only, that `tailscale serve` would give dux
    /// an HTTPS address when the identity says it would help.
    pub(crate) fn say_serve_hint_once(&mut self, console: &Console) {
        if self.serve_hint_given {
            return;
        }
        let Some(port) = self.primary.map(|primary| primary.port()) else {
            return;
        };
        let hint = self
            .identity
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .as_ref()
            .and_then(|identity| serve_hint(identity, port));
        if let Some(hint) = hint {
            self.serve_hint_given = true;
            dux_core::logger::info(&format!("[server] {hint}"));
            console.leg_changed(&hint);
        }
    }

    /// Hand the surfaces the serve's URL list and the QR codes when they change;
    /// `legs` is `None` when the leg registry could not be read.
    pub(crate) fn refresh_surfaces(&mut self, legs: Option<Vec<SocketAddr>>, console: &Console) {
        let Some(legs) = legs else {
            return;
        };
        let identity = self.held_identity();
        let urls = tailnet_urls(
            &legs,
            identity.as_ref(),
            host_guard::TailscaleLiteralRule::of_cell(&self.host_literals),
            crate::serve_legs::Password::now(&self.password_set),
        );
        let listed: Vec<String> = legs
            .iter()
            .map(|addr| format!("http://{addr}"))
            .chain(urls.extra())
            .collect();
        if self.last_urls.as_ref() != Some(&listed) {
            console.serve_urls(&listed);
            self.last_urls = Some(listed);
        }
        // Addresses the banner could not name, listed again whenever they change,
        // in the banner's own row style on both surfaces.
        let rows: Vec<ListenerRow> = urls
            .name
            .iter()
            .map(|url| ListenerRow {
                label: "Tailscale (MagicDNS)".to_string(),
                url: url.clone(),
            })
            .chain(urls.serve.iter().map(|url| ListenerRow {
                label: "Tailscale (HTTPS, tailscale serve)".to_string(),
                url: url.clone(),
            }))
            .collect();
        if self.last_rows != rows {
            if !rows.is_empty() {
                console.tailnet_rows(&rows);
            }
            self.last_rows = rows;
        }
        // No codes before the first look lands: an IP-only code would be
        // superseded a moment later, and every request answers "checking" until then.
        if self.exposure.funnel() == crate::exposure::FunnelState::Checking {
            return;
        }
        let magic_dns = urls.magic_dns().map(str::to_string);
        let pair: Vec<String> = urls.ip.into_iter().chain(magic_dns).collect();
        if self.last_qr.as_ref() == Some(&pair) {
            return;
        }
        let shown_before = self.last_qr.as_ref().is_some_and(|last| !last.is_empty());
        if !pair.is_empty() || shown_before {
            console.qr_codes(&pair);
        }
        self.last_qr = Some(pair);
    }

    fn held_identity(&self) -> Option<TailscaleIdentity> {
        self.identity
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    /// The command lane the serve loop listens on. Taken once.
    pub(crate) fn take_leg_receiver(&mut self) -> tokio::sync::mpsc::Receiver<(u64, WatchEvent)> {
        self.leg_rx.take().expect("the leg receiver is taken once")
    }

    /// Start the startup watcher on every mode but `no`: parked before its first
    /// address look, but looking up an unknown name at once (`yes` watches the name).
    pub(crate) fn start_watcher_if_wanted(&mut self) {
        match self.mode {
            TailscaleMode::Auto => {
                self.start_watcher(FirstLook::AfterPeriod, WatchScope::AddressAndName);
            }
            TailscaleMode::Yes => {
                self.start_watcher(FirstLook::AfterPeriod, WatchScope::NameOnly);
            }
            TailscaleMode::No => {}
        }
    }

    fn bound_addr(&self) -> Option<SocketAddr> {
        self.bound.lock().ok().and_then(|slot| *slot)
    }

    /// End the running watcher, if any, and move the generation on so a command
    /// from a watcher already past its probe is dropped as stale.
    fn stop_watcher(&mut self) {
        if let Some(stop) = self.watcher_stop.take() {
            stop.store(true, Ordering::SeqCst);
        }
        self.generation += 1;
        self.watched.store(false, Ordering::SeqCst);
    }

    /// Spawn a watcher over the bound cell and command sender, stamped with the
    /// current generation, on a dedicated std thread: the probe blocks.
    fn start_watcher(&mut self, first: FirstLook, scope: WatchScope) -> bool {
        self.stop_watcher();
        let addresses = scope == WatchScope::AddressAndName;
        // Without a primary there is no port to hang the Tailscale leg on, but the
        // Funnel check still has to run, so such a serve watches the name alone.
        let (primary, addresses) = if let Some(primary) = self.primary {
            (primary, addresses)
        } else {
            if addresses {
                dux_core::logger::warn(
                    "[server] not watching for the Tailscale address: the address of the \
                     primary listener could not be read, so there is no port to serve the \
                     Tailscale leg on. dux still checks Tailscale for a Funnel.",
                );
            }
            (SocketAddr::from(([127, 0, 0, 1], 0)), false)
        };
        #[cfg(test)]
        if self.refuse_watcher_threads {
            self.watcher_failed_to_start();
            return false;
        }
        let generation = self.generation;
        let stop = Arc::new(AtomicBool::new(false));
        let watcher_stop = Arc::clone(&stop);
        let bound = Arc::clone(&self.bound);
        let tx = self.leg_tx.clone();
        let detect = Arc::clone(&self.detect);
        let name_probe = Arc::clone(&self.identify);
        let identity = Arc::clone(&self.identity);
        let confirmed = Arc::clone(&self.identity_confirmed);
        let period = self.watch_period;
        let started = std::thread::Builder::new()
            .name("dux-tailscale-watch".to_string())
            .spawn(move || {
                watch_tailscale(&Watch {
                    primary,
                    period,
                    probe_first: first == FirstLook::Immediately,
                    addresses,
                    detect: &*detect,
                    identify: &*name_probe,
                    bound: &|| bound.lock().ok().and_then(|slot| *slot),
                    // An identity that is not current counts as unknown, so the
                    // next successful look is sent and re-admits the name.
                    known_identity: &|| {
                        if !confirmed.load(Ordering::SeqCst) {
                            return None;
                        }
                        identity
                            .lock()
                            .unwrap_or_else(std::sync::PoisonError::into_inner)
                            .clone()
                    },
                    emit: &|event| tx.blocking_send((generation, event)).is_ok(),
                    stop: &|| watcher_stop.load(Ordering::SeqCst),
                });
            })
            .is_ok();
        if started {
            self.watcher_stop = Some(stop);
            // Only an ADDRESS watcher binds the leg again, which is what this
            // flag tells a dying leg it may promise.
            self.watched.store(addresses, Ordering::SeqCst);
        } else {
            self.watcher_failed_to_start();
        }
        started
    }

    /// A thread dux cannot start is not a reason to refuse to serve: say the
    /// Tailscale leg is static for this run, and stop answering to the name.
    fn watcher_failed_to_start(&mut self) {
        self.identity_lost();
        // Nothing will look again, so the Funnel state cannot be known until a
        // restart: unknown, whatever an earlier look said (a Funnel stays one).
        if self.exposure.funnel() != crate::exposure::FunnelState::Funnel {
            self.exposure
                .set_funnel(crate::exposure::FunnelState::Unconfirmed);
        }
        dux_core::logger::warn(
            "[server] could not start the Tailscale watcher. dux is serving on the addresses it \
             bound at startup, and stops answering to this machine's MagicDNS name because \
             nothing would notice a Tailscale Funnel being switched on; restart dux to watch \
             again.",
        );
    }

    /// Serving is over: let the current watcher finish its park and exit rather
    /// than probing a server that has stopped.
    pub(crate) fn shutdown(&mut self) {
        self.stop_watcher();
    }

    /// The "what is bound" cell, so a test can read what the loop did without
    /// opening a socket to look.
    #[cfg(test)]
    pub(crate) fn bound_cell(&self) -> Arc<std::sync::Mutex<Option<SocketAddr>>> {
        Arc::clone(&self.bound)
    }

    /// A generation-stamping sender, so a test can play the part of a watcher.
    #[cfg(test)]
    pub(crate) fn leg_sender(&self) -> tokio::sync::mpsc::Sender<(u64, WatchEvent)> {
        self.leg_tx.clone()
    }
}

/// The serve loop: hold the per-leg serve tasks, act on watcher commands and live
/// mode changes, and end only when the shutdown lane is tripped. An empty task set
/// is a legitimate mid-life state, so it is never the exit condition.
async fn run_serve_loop(
    mut tasks: tokio::task::JoinSet<()>,
    shared: LegShared,
    mut commands: tokio::sync::mpsc::Receiver<(u64, WatchEvent)>,
    mut mode_requests: tokio::sync::mpsc::Receiver<crate::serve_legs::ModeRequest>,
    mut ts: TailscaleLoop,
) {
    let LegShared {
        shutdown,
        console,
        status,
        ..
    } = &shared;
    let mut parent = shutdown.subscribe();
    // The address whose bind failed last time, so a permanently occupied port is
    // reported once instead of every period. The retry itself is deliberate.
    let mut last_bind_failure: Option<SocketAddr> = None;
    let mut pending_detect: Option<PendingDetect> = None;
    let mut mode_lane_open = true;
    while !*parent.borrow_and_update() {
        // Every arm below can move a URL the QR codes carry, so the codes are
        // checked once per turn rather than at each of those places.
        ts.refresh_surfaces(shutdown.leg_addrs(), console);
        tokio::select! {
            _ = parent.changed() => {}
            request = mode_requests.recv(), if mode_lane_open => {
                match request {
                    Some(request) => {
                        apply_mode_request(
                            request,
                            &mut ts,
                            &mut pending_detect,
                            &mut tasks,
                            &shared,
                            &mut last_bind_failure,
                        )
                        .await;
                    }
                    // Every control handle is gone, so nothing can ask for a mode
                    // change: disable the arm, or a closed receiver spins forever.
                    None => mode_lane_open = false,
                }
            }
            detected = async {
                (&mut pending_detect
                    .as_mut()
                    .expect("guarded by the arm's condition")
                    .task)
                    .await
            }, if pending_detect.is_some() => {
                let pending = pending_detect
                    .take()
                    .expect("guarded by the arm's condition");
                finish_detection(
                    pending,
                    detected.unwrap_or((
                        Err(TailscaleUnavailable::CommandFailed),
                        Err(TailscaleUnavailable::CommandFailed),
                    )),
                    &mut ts,
                    &mut tasks,
                    &shared,
                    &mut last_bind_failure,
                )
                .await;
            }
            Some(joined) = tasks.join_next(), if !tasks.is_empty() => {
                finish_leg_task(joined, shutdown, &ts.bound, &mut last_bind_failure);
            }
            // The dwell a leg transition is held for; the console line and the log
            // went out at once. A sleep, so a loop with nothing held waits on nothing.
            due = async {
                let due = status
                    .pending_deadline()
                    .expect("guarded by the arm's condition");
                tokio::time::sleep_until(tokio::time::Instant::from_std(due)).await;
                due
            }, if status.pending_deadline().is_some() => {
                // The deadline itself, not the clock: a timer that fires a fraction
                // early would otherwise re-arm on a deadline already past.
                status.flush_due(due);
            }
            command = commands.recv() => {
                apply_current_generation_command(
                    command,
                    &mut ts,
                    &mut tasks,
                    &shared,
                    &mut last_bind_failure,
                )
                .await;
            }
        }
    }
    // An in-flight detection has nobody left to report to; say so rather than
    // dropping its lane, which the caller would read as "not serving".
    if let Some(pending) = pending_detect.take() {
        pending.task.abort();
        let _ = pending.reply.send(TailscaleModeOutcome::NotServing);
    }
    ts.shutdown();
    reap_legs(&mut tasks).await;
}

/// Reap every leg task, bounded: the lane is tripped and `trigger` has fanned out
/// to each of them, but a request in flight that never returns must not keep the
/// serve alive after it stopped listening.
async fn reap_legs(tasks: &mut tokio::task::JoinSet<()>) {
    let _ = tokio::time::timeout(SERVER_JOIN_TIMEOUT, async {
        while tasks.join_next().await.is_some() {}
    })
    .await;
}

/// Act on a watcher's leg command unless its generation is stale, which would
/// re-bind the leg a mode change just let go.
async fn apply_current_generation_command(
    command: Option<(u64, WatchEvent)>,
    ts: &mut TailscaleLoop,
    tasks: &mut tokio::task::JoinSet<()>,
    shared: &LegShared,
    last_bind_failure: &mut Option<SocketAddr>,
) {
    let LegShared {
        console, status, ..
    } = shared;
    let Some((generation, event)) = command else {
        return;
    };
    if generation != ts.generation {
        return;
    }
    let command = match event {
        WatchEvent::Leg(command) => command,
        WatchEvent::IdentityFailed(reason) => {
            ts.look_failed(&reason, console, status);
            return;
        }
        WatchEvent::Identity(identity) => {
            ts.apply_identity(&identity, console, status);
            return;
        }
    };
    apply_leg_command(command, tasks, shared, &ts.bound, last_bind_failure).await;
}

/// Account for one serve leg's task ending: a panic trips the lane so the server
/// does not limp on, and an address the registry no longer backs is cleared from
/// the watcher-facing cell, keeping the serve loop its one writer.
fn finish_leg_task(
    joined: Result<(), tokio::task::JoinError>,
    shutdown: &ServeShutdown,
    bound_tailscale: &Arc<std::sync::Mutex<Option<SocketAddr>>>,
    last_bind_failure: &mut Option<SocketAddr>,
) {
    if let Err(join_err) = joined {
        dux_core::logger::error(&format!(
            "[server] a serve task panicked: {join_err}. Shutting the other \
             listeners down so the server does not limp on half-dead."
        ));
        shutdown.record_failure(anyhow::anyhow!("a serve task panicked: {join_err}"));
    }
    reconcile_bound_tailscale(shutdown, bound_tailscale, last_bind_failure);
}

/// Carry out one live `[server] tailscale` change and answer the caller exactly
/// once, in [`finish_detection`] for a `yes`.
async fn apply_mode_request(
    request: crate::serve_legs::ModeRequest,
    ts: &mut TailscaleLoop,
    pending_detect: &mut Option<PendingDetect>,
    tasks: &mut tokio::task::JoinSet<()>,
    shared: &LegShared,
    last_bind_failure: &mut Option<SocketAddr>,
) {
    let LegShared {
        console, status, ..
    } = shared;
    let crate::serve_legs::ModeRequest { mode, reply } = request;
    // A request that arrives while a probe is in flight replaces it. The older
    // caller is told so rather than being left holding a lane that never answers.
    if let Some(previous) = pending_detect.take() {
        previous.task.abort();
        let _ = previous.reply.send(TailscaleModeOutcome::Superseded);
    }

    let steps = plan_mode_change(ts.mode, mode, ts.bound_addr(), ts.no_tailscale);
    // Before the first step: without a primary there is no port for a leg, so a
    // mode that wants one must not open the guard's rule or move the recorded mode.
    if !matches!(steps.first(), Some(ModeStep::Refuse))
        && mode.wants_tailscale()
        && ts.primary.is_none()
    {
        let _ = reply.send(TailscaleModeOutcome::NoPrimary);
        return;
    }
    let mut detached = false;
    for step in steps {
        match step {
            ModeStep::Refuse => {
                let _ = reply.send(TailscaleModeOutcome::RefusedForcedNo);
                return;
            }
            ModeStep::StopWatcher => ts.stop_watcher(),
            ModeStep::SetHostLiterals(allowed) => {
                // Coming back from `no`, nothing is known about Funnel yet, so
                // nothing is served until this mode's first look lands.
                if allowed && matches!(ts.mode, TailscaleMode::No) {
                    ts.exposure
                        .set_funnel(crate::exposure::FunnelState::Checking);
                }
                ts.host_literals.store(allowed, Ordering::SeqCst);
            }
            ModeStep::ForgetIdentity => {
                ts.hold_identity(None);
                // `no` does not consult Tailscale at all, so it cannot rule out a
                // Funnel or forward: loopback stays the network, and the change is said.
                let before = ts
                    .exposure
                    .set_funnel(crate::exposure::FunnelState::Unchecked);
                if before != crate::exposure::FunnelState::Unchecked {
                    say(
                        dux_core::statusline::StatusTone::Warning,
                        &crate::serve_legs::no_longer_checking_funnel().into(),
                        console,
                        status,
                    );
                }
            }
            ModeStep::Unbind(addr) => {
                apply_leg_command(
                    LegCommand::Unbind(addr),
                    tasks,
                    shared,
                    &ts.bound,
                    last_bind_failure,
                )
                .await;
                detached = true;
            }
            ModeStep::StartWatcher { probe_now } => {
                ts.mode = mode;
                // The primary is there, so the only failure left is a thread that
                // would not start; either way the caller learns nothing is watching.
                let first = if probe_now {
                    FirstLook::Immediately
                } else {
                    FirstLook::AfterPeriod
                };
                if !ts.start_watcher(first, WatchScope::AddressAndName) {
                    let _ = reply.send(TailscaleModeOutcome::NoPrimary);
                    return;
                }
            }
            ModeStep::DetectAndBind => {
                ts.mode = mode;
                // A generation of its own, so a watcher this change replaced
                // cannot land a command against the answer of this probe.
                ts.generation += 1;
                let detect = Arc::clone(&ts.detect);
                let identify = Arc::clone(&ts.identify);
                *pending_detect = Some(PendingDetect {
                    generation: ts.generation,
                    reply,
                    // `spawn_blocking`, never the loop: the probes are blocking
                    // subprocess calls, and awaiting them inline would stop the legs.
                    task: tokio::task::spawn_blocking(move || (detect(), identify())),
                });
                return;
            }
        }
    }
    ts.mode = mode;
    let outcome = if detached {
        TailscaleModeOutcome::Detached
    } else {
        TailscaleModeOutcome::Applied {
            bound: ts.bound_addr(),
        }
    };
    let _ = reply.send(outcome);
}

/// Act on a one-shot detection's answer and resolve the request that asked for
/// it. A failed probe leaves a leg that is already serving alone.
async fn finish_detection(
    pending: PendingDetect,
    (detected, identified): OneShotLook,
    ts: &mut TailscaleLoop,
    tasks: &mut tokio::task::JoinSet<()>,
    shared: &LegShared,
    last_bind_failure: &mut Option<SocketAddr>,
) {
    let LegShared {
        console, status, ..
    } = shared;
    let PendingDetect {
        generation,
        reply,
        task: _,
    } = pending;
    if generation != ts.generation {
        let _ = reply.send(TailscaleModeOutcome::Superseded);
        return;
    }
    let Some(primary) = ts.primary else {
        let _ = reply.send(TailscaleModeOutcome::NoPrimary);
        return;
    };
    // The name is read whatever became of the address: `yes` is the mode's one
    // look, and a name that answered is worth holding either way.
    match identified {
        Ok(identity) => ts.apply_identity(&identity, console, status),
        // A failed look is handled exactly as a watcher's: the name is
        // withdrawn and the reason decides the Funnel state.
        Err(reason) => ts.look_failed(&reason, console, status),
    }
    // `yes` looked for the address once and never again; it keeps watching the
    // name, so a Funnel switched on later is noticed. Its first look waits a period.
    if matches!(ts.mode, TailscaleMode::Yes) {
        ts.start_watcher(FirstLook::AfterPeriod, WatchScope::NameOnly);
    }
    let already = ts.bound_addr();
    if detected.is_err() {
        let _ = reply.send(match already {
            Some(addr) => TailscaleModeOutcome::Applied { bound: Some(addr) },
            None => TailscaleModeOutcome::NothingDetected,
        });
        return;
    }
    let desired = desired_leg(primary, detected);
    // An address already bound plans `Nothing`, so choosing the mode dux is in
    // never re-binds its own port and reports EADDRINUSE.
    for command in match plan_leg_step(already, desired) {
        LegStep::Nothing => Vec::new(),
        LegStep::Bind(addr) => vec![LegCommand::Bind(addr)],
        LegStep::Unbind(addr) => vec![LegCommand::Unbind(addr)],
        LegStep::Rebind { old, new } => vec![LegCommand::Unbind(old), LegCommand::Bind(new)],
    } {
        apply_leg_command(command, tasks, shared, &ts.bound, last_bind_failure).await;
    }
    let bound = ts.bound_addr();
    let _ = reply.send(match (desired, bound) {
        // A leg was wanted and none is up: the address is there but its listener
        // would not bind.
        (Some(_), None) => TailscaleModeOutcome::BindFailed,
        _ => TailscaleModeOutcome::Applied { bound },
    });
}

/// Reconcile the watcher-facing "what is bound" cell against the leg registry. A
/// leg that left without the serve loop asking must stop looking bound, and the
/// cell stays single-writer so a rebind cannot blank a fresh address.
fn reconcile_bound_tailscale(
    shutdown: &ServeShutdown,
    bound_tailscale: &Arc<std::sync::Mutex<Option<SocketAddr>>>,
    last_bind_failure: &mut Option<SocketAddr>,
) {
    let Ok(mut slot) = bound_tailscale.lock() else {
        return;
    };
    if let Some(addr) = *slot
        && !shutdown.has_leg(addr)
    {
        *slot = None;
        *last_bind_failure = None;
        dux_core::logger::debug(&format!(
            "[server] the Tailscale leg on {addr} is no longer serving; the watcher will \
             bind it again on its next period while the interface is there."
        ));
    }
}

/// Act on one watcher command: bind and serve the Tailscale leg, or stop it,
/// recording what is bound so the next period compares against reality.
async fn apply_leg_command(
    command: LegCommand,
    tasks: &mut tokio::task::JoinSet<()>,
    shared: &LegShared,
    bound_tailscale: &Arc<std::sync::Mutex<Option<SocketAddr>>>,
    last_bind_failure: &mut Option<SocketAddr>,
) {
    let LegShared {
        shutdown,
        console,
        status,
        ..
    } = shared;
    match command {
        LegCommand::Bind(addr) => match tokio::net::TcpListener::bind(addr).await {
            Ok(listener) => {
                *last_bind_failure = None;
                spawn_leg(tasks, shared, listener, addr, LegNeed::BestEffort);
                if let Ok(mut slot) = bound_tailscale.lock() {
                    *slot = Some(addr);
                }
                let message = crate::serve_legs::leg_back_message(addr);
                dux_core::logger::info(&format!("[server] {message}"));
                console.leg_changed(&message);
                status.changed(&message);
            }
            Err(err) => {
                // Best-effort: say so and carry on; the watcher asks again next
                // period. Say it once per streak, so a held port is not repeated forever.
                let warning = dux_core::serve_log::tailscale_bind_warning_text(addr, &err);
                if *last_bind_failure == Some(addr) {
                    dux_core::logger::debug(&format!("[server] still {warning}"));
                } else {
                    dux_core::logger::warn(&format!("[server] {warning}"));
                    console.bind_degraded(&warning);
                    status.degraded(&warning);
                }
                *last_bind_failure = Some(addr);
                if let Ok(mut slot) = bound_tailscale.lock() {
                    *slot = None;
                }
            }
        },
        LegCommand::Unbind(addr) => {
            let stopped = shutdown.stop_leg(addr);
            if let Ok(mut slot) = bound_tailscale.lock() {
                *slot = None;
            }
            // The interface went away, so the once-per-streak suppression ends here:
            // a port still busy after a flap deserves to be said out loud again.
            *last_bind_failure = None;
            if stopped {
                let message = crate::serve_legs::leg_gone_message(addr);
                dux_core::logger::info(&format!("[server] {message}"));
                console.leg_changed(&message);
                status.changed(&message);
            }
        }
    }
}

/// Say one Tailscale sentence everywhere it belongs: the log, the console, and
/// both surfaces.
fn say(
    tone: dux_core::statusline::StatusTone,
    message: &dux_core::status_text::StatusText,
    console: &Console,
    status: &LegStatus,
) {
    if tone == dux_core::statusline::StatusTone::Warning {
        dux_core::logger::warn(&format!("[server] {message}"));
        console.bind_degraded(message);
    } else {
        dux_core::logger::info(&format!("[server] {message}"));
        console.leg_changed(message);
    }
    status.identity_news(tone, message);
}

/// The hooks a serve with a screen of its own wants: this serve's ownership
/// publisher, and a gauge for its live browser count.
#[derive(Default)]
pub(crate) struct BackgroundHooks {
    /// See [`RouterParams::with_ownership_publisher`].
    pub(crate) ownership_publisher:
        Option<Arc<std::sync::OnceLock<crate::ownership_publish::OwnershipPublisher>>>,
    /// See [`RouterParams::with_connections_gauge`].
    pub(crate) connections_gauge: Option<Arc<std::sync::atomic::AtomicUsize>>,
}

/// Build the router parameters every serve path derives from the same `[server]`
/// fields, so a new limit reaches all of them.
fn router_params(
    config: &dux_core::config::Config,
    console: Console,
    access_log: server::AccessLog,
    bound_ips: Vec<std::net::IpAddr>,
    hooks: BackgroundHooks,
) -> RouterParams {
    let BackgroundHooks {
        ownership_publisher,
        connections_gauge,
    } = hooks;
    let server = &config.server;
    let params = RouterParams::plain_http()
        .with_console(console, access_log)
        .with_max_websocket_connections(
            server.max_websocket_events_connections,
            server.max_websocket_agent_connections,
            server.max_websocket_terminal_connections,
            server.max_websocket_tab_connections,
            server.max_websocket_tabs_per_agent,
        )
        .with_search_index_max_files(server.search_index_max_files)
        .with_pty_send_timeout_seconds(
            dux_core::config_effective::effective_pty_send_timeout_seconds(
                server.pty_send_timeout_seconds,
            ),
        )
        .with_heartbeat_deadline_seconds(
            dux_core::config_effective::effective_heartbeat_deadline_seconds(
                server.heartbeat_deadline_seconds,
                server.heartbeat_seconds,
            ),
        )
        .with_tree_list_max_concurrency(server.tree_list_max_concurrency)
        .with_release_notes_max_concurrency(server.release_notes_max_concurrency)
        .with_file_drop_limits(server.file_drop_max_bytes, server.file_drop_max_concurrency)
        .with_host_allowlist(
            bound_ips,
            server.allowed_hosts.clone(),
            host_guard::TailscaleLiteralRule::for_mode(server.tailscale_mode()),
        );
    let params = match ownership_publisher {
        Some(slot) => params.with_ownership_publisher(slot),
        None => params,
    };
    match connections_gauge {
        Some(gauge) => params.with_connections_gauge(gauge),
        None => params,
    }
}

/// The serve's live Tailscale-mode handle and the request lane its serve loop
/// answers, created before the router so the Host guard shares the mode cell.
fn live_mode_control(
    runtime: tokio::runtime::Handle,
    tailscale: TailscaleMode,
    handle: &engine_actor::EngineHandle,
) -> (
    TailscaleModeControl,
    tokio::sync::mpsc::Receiver<crate::serve_legs::ModeRequest>,
) {
    let (mode_control, mode_requests) = TailscaleModeControl::new(
        runtime,
        Arc::new(AtomicBool::new(tailscale.watches_interface())),
        Arc::new(AtomicBool::new(tailscale.wants_tailscale())),
    );
    let mode_control = mode_control.with_password_set(password_set_of(handle));
    handle.set_tailscale_mode_control(mode_control.clone());
    (mode_control, mode_requests)
}

/// Whether the web password is set, read live from the engine's `[server.auth]`.
fn password_set_of(handle: &engine_actor::EngineHandle) -> crate::host_guard::PasswordSet {
    let auth = handle.live_limits().auth();
    Arc::new(move || auth.has_password())
}

/// Whether a serve owns the process's stop signals.
pub(crate) enum SignalPolicy {
    /// Install the tokio SIGINT/SIGTERM handler and trip `flag` when one arrives.
    /// `restore_terminal` gives the terminal back before a second signal forces the
    /// exit, which runs no destructor.
    Adopt {
        flag: Arc<AtomicBool>,
        restore_terminal: Option<RestoreTerminal>,
        quit: Arc<QuitForce>,
    },
    /// Install nothing: another surface's handlers already own the process, and two
    /// sets for one signal race over who tears down what.
    Inherited,
}

/// One serving lifetime: the runtime, the shutdown lanes, the Tailscale watcher's
/// stop flag and the supervisor holding the legs. The runtime is the reaper:
/// dropping it ends everything `build_app` spawned, so the next serve starts fresh.
pub(crate) struct ServeCore {
    /// Torn down by [`Self::finish`], never by an implicit drop if it can be
    /// helped: `Runtime::drop` blocks on parked `spawn_blocking` tasks.
    runtime: tokio::runtime::Runtime,
    shutdown: ServeShutdown,
    /// The live Tailscale-mode handle this serve built, so a surface outside the
    /// router can change the mode.
    tailscale_mode: TailscaleModeControl,
    /// Taken by [`Self::wind_down`], which joins it. `None` afterwards.
    supervisor: Option<tokio::task::JoinHandle<()>>,
    /// Which branch of [`SignalPolicy`] this serve took, so "installs no signal
    /// handlers" is a checkable fact.
    installed_signal_handlers: bool,
    /// The control socket's serve task, when this core serves the socket.
    control: Option<ControlLeg>,
    /// Flipped when this core starts handing the engine over, so the operation
    /// waits its router holds answer at once.
    hand_over: Arc<tokio::sync::watch::Sender<bool>>,
}

/// One core's serve task over its clone of the control socket, with its own stop
/// lane so taken requests finish before the next core.
struct ControlLeg {
    stop: tokio::sync::watch::Sender<bool>,
    task: tokio::task::JoinHandle<()>,
    /// How many requests this leg has begun handling.
    #[cfg(any(test, feature = "test-support"))]
    started: Arc<std::sync::atomic::AtomicUsize>,
}

impl ControlLeg {
    /// Serve `app` on `listener` until this leg's lane or the parent lane trips; a
    /// listener that cannot be adopted is logged and skipped.
    fn spawn(
        app: Router,
        listener: std::os::unix::net::UnixListener,
        shutdown: &ServeShutdown,
    ) -> Option<Self> {
        let (stop, own_lane) = tokio::sync::watch::channel(false);
        let parent_lane = shutdown.subscribe();
        #[cfg(any(test, feature = "test-support"))]
        let started = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        #[cfg(any(test, feature = "test-support"))]
        let app = control_socket::counting_requests(app, Arc::clone(&started));
        match control_socket::spawn_control_leg(
            app,
            listener,
            wait_for_leg_shutdown(parent_lane, own_lane),
        ) {
            Ok(task) => Some(Self {
                stop,
                task,
                #[cfg(any(test, feature = "test-support"))]
                started,
            }),
            Err(err) => {
                dux_core::logger::error(&format!(
                    "[server] could not serve the control socket: {err}. Command-line clients \
                     cannot reach this dux until it restarts."
                ));
                None
            }
        }
    }
}

/// The pre-bound listeners a serve adopts: its web legs, and the control
/// socket when this serve also serves that.
pub(crate) struct ServeListeners {
    pub(crate) web: Vec<std::net::TcpListener>,
    pub(crate) control: Option<std::os::unix::net::UnixListener>,
}

/// Adopt the pre-bound std listeners into `runtime`; the listeners are already
/// bound, so there is no rebind race. A failure is logged with its address.
fn adopt_listeners(
    runtime: &tokio::runtime::Runtime,
    listeners: Vec<std::net::TcpListener>,
) -> Result<Vec<tokio::net::TcpListener>> {
    let _guard = runtime.enter();
    let mut out = Vec::with_capacity(listeners.len());
    for listener in listeners {
        let addr = listener
            .local_addr()
            .map_or_else(|_| "<unknown address>".to_string(), |a| a.to_string());
        if let Err(err) = listener.set_nonblocking(true) {
            dux_core::logger::error(&format!(
                "[server] could not adopt the pre-bound listener on {addr} \
                 (set_nonblocking failed): {err}"
            ));
            return Err(err.into());
        }
        match tokio::net::TcpListener::from_std(listener) {
            Ok(l) => out.push(l),
            Err(err) => {
                dux_core::logger::error(&format!(
                    "[server] could not adopt the pre-bound listener on {addr} \
                     (tokio from_std failed): {err}"
                ));
                return Err(err.into());
            }
        }
    }
    Ok(out)
}

/// An in-app serve's Tailscale loop, its watcher started. Neither in-app mode is
/// ever a forced-no run: `--no-tailscale` is a `dux server` flag.
fn in_app_tailscale_loop(
    config: &dux_core::config::Config,
    primary: Option<SocketAddr>,
    tailscale_leg: Option<SocketAddr>,
    mode_control: &TailscaleModeControl,
    console: &Console,
) -> TailscaleLoop {
    let mut tailscale_loop = TailscaleLoop::new(
        config.server.tailscale_mode(),
        NoTailscaleFlag::Absent,
        // No loopback listener address means no port to hang the leg on,
        // so this deliberately starts no watcher rather than guessing one.
        primary,
        tailscale_leg,
        mode_control,
        Arc::new(dux_core::tailscale::detect_ip),
    );
    // Not read here: this runs on the terminal UI's thread, which must not wait on
    // a subprocess. Every leg shares one port; the configured one is the fallback.
    let identity_port = primary
        .or(tailscale_leg)
        .map_or(config.server.port, |addr| addr.port());
    tailscale_loop = tailscale_loop.with_identity(
        Arc::new(move || dux_core::tailscale::detect_identity(identity_port)),
        None,
    );
    tailscale_loop.start_watcher_if_wanted();
    tailscale_loop.say_not_checking(console);
    tailscale_loop
}

/// Serve every adopted listener on a leg of its own: loopback is required, the
/// Tailscale leg best-effort, and an unreadable address served best-effort.
fn spawn_adopted_legs(
    tokio_listeners: Vec<tokio::net::TcpListener>,
    shared: &LegShared,
) -> tokio::task::JoinSet<()> {
    let mut legs = tokio::task::JoinSet::new();
    for tokio_listener in tokio_listeners {
        let (addr, required) = match tokio_listener.local_addr() {
            Ok(addr) => (addr, addr.ip().is_loopback()),
            Err(err) => {
                dux_core::logger::warn(&format!(
                    "[server] serving a pre-bound listener whose address could not be \
                     read ({err}); it is treated as best-effort, so its failure alone \
                     will not stop the server. The web UI is still reachable on the \
                     addresses dux reported."
                ));
                (SocketAddr::from(([127, 0, 0, 1], 0)), false)
            }
        };
        spawn_leg(
            &mut legs,
            shared,
            tokio_listener,
            addr,
            if required {
                LegNeed::Required
            } else {
                LegNeed::BestEffort
            },
        );
    }
    legs
}

/// Take the branch of [`SignalPolicy`] a serve was started with, answering
/// whether it installed signal handlers.
fn install_signal_policy(
    runtime: &tokio::runtime::Runtime,
    signals: SignalPolicy,
    console: &Console,
    reload_handle: engine_actor::EngineHandle,
    shutdown: &ServeShutdown,
) -> bool {
    match signals {
        SignalPolicy::Adopt {
            flag,
            restore_terminal,
            quit,
        } => {
            let force_exit = ForceExit::new(console.clone(), restore_terminal, quit);
            runtime.spawn(async move {
                shutdown_signal(force_exit).await;
                flag.store(true, Ordering::SeqCst);
            });
            // The flip owns the engine, so SIGUSR1 runs the reload here.
            runtime.spawn(reload_signal::reload_on_signal(
                reload_handle,
                shutdown.subscribe(),
            ));
            true
        }
        // Nothing installed on purpose. See `SignalPolicy::Inherited`.
        SignalPolicy::Inherited => false,
    }
}

impl ServeCore {
    /// Adopt pre-bound std listeners and start serving: the caller binds first, so
    /// a port collision is a status-line message and nothing has been torn down.
    pub(crate) fn start(
        handle: engine_actor::EngineHandle,
        listeners: ServeListeners,
        config: &dux_core::config::Config,
        console: &Console,
        access_log: server::AccessLog,
        signals: SignalPolicy,
        // Passed straight through to `build_app`; default for every serve but the
        // background one.
        hooks: BackgroundHooks,
    ) -> Result<Self> {
        let ServeListeners {
            web: listeners,
            control: control_socket,
        } = listeners;
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .build()?;

        // Read everything the router and the watcher need before the conversion
        // loop below moves the listeners into the tokio set.
        let bound_addrs = bound_addresses(&listeners);
        let bound_ips: Vec<std::net::IpAddr> =
            bound_addrs.iter().map(std::net::SocketAddr::ip).collect();
        // Both in-app serves are LOCAL MODE: loopback plus, when wanted, the
        // Tailscale leg. The primary is the loopback listener.
        let tailscale = config.server.tailscale_mode();
        let primary = bound_addrs.iter().copied().find(|a| a.ip().is_loopback());
        let tailscale_leg = bound_addrs.iter().copied().find(|a| !a.ip().is_loopback());

        let tokio_listeners = adopt_listeners(&runtime, listeners)?;

        // The live-mode collaborators, created BEFORE the router so the Host guard
        // reads the mode from the same cell the serve loop writes.
        let (mode_control, mode_requests) =
            live_mode_control(runtime.handle().clone(), tailscale, &handle);

        // The shutdown primitive both serve paths share; a dying listener flips it
        // via `record_failure`.
        let shutdown = ServeShutdown::new(mode_control.watched());
        let hand_over = Arc::new(tokio::sync::watch::Sender::new(false));

        // Build ONE app, shared across listeners. `build_app` spawns the changes
        // poller, which needs an entered runtime.
        let app = {
            let _guard = runtime.enter();
            server::build_app(
                handle.clone(),
                axum::Router::new(),
                router_params(config, console.clone(), access_log, bound_ips, hooks)
                    .with_hand_over(Arc::clone(&hand_over))
                    .with_live_tailscale_host_literals(mode_control.host_literals())
                    .with_live_own_magicdns_name(mode_control.own_magicdns_name())
                    .with_live_exposure(mode_control.exposure())
                    .with_tailscale_mode_control(mode_control.clone(), NoTailscaleFlag::Absent),
            )
        };

        // On `auto`, watch the Tailscale interface for the rest of the serve.
        let mut tailscale_loop = {
            let _guard = runtime.enter();
            in_app_tailscale_loop(config, primary, tailscale_leg, &mode_control, console)
        };
        let leg_commands = tailscale_loop.take_leg_receiver();

        // Every web leg and the watcher loop run as one supervisor task, so teardown
        // is one bounded join; the control socket's leg stands apart.
        let control;
        let supervisor = {
            let shared = LegShared {
                app: app.clone(),
                shutdown: shutdown.clone(),
                console: console.clone(),
                // Cloned before `handle` is dropped below: the leg's news is owed to
                // the terminal UI beside this serve as much as to the browsers.
                status: LegStatus::new(handle.clone()),
            };
            let guard = runtime.enter();
            let legs = spawn_adopted_legs(tokio_listeners, &shared);
            drop(guard);
            control = {
                let _guard = runtime.enter();
                control_socket
                    .and_then(|listener| ControlLeg::spawn(app.clone(), listener, &shared.shutdown))
            };
            runtime.spawn(run_serve_loop(
                legs,
                shared,
                leg_commands,
                mode_requests,
                tailscale_loop,
            ))
        };
        // Kept for the SIGUSR1 reload task, which ends with the serve.
        let reload_handle = handle.clone();
        // The router holds its own clones; drop ours so only the serve tasks keep
        // the request side alive.
        drop(handle);

        let installed_signal_handlers =
            install_signal_policy(&runtime, signals, console, reload_handle, &shutdown);

        Ok(Self {
            runtime,
            shutdown,
            tailscale_mode: mode_control,
            supervisor: Some(supervisor),
            installed_signal_handlers,
            control,
            hand_over,
        })
    }

    /// Serve the control socket and nothing else: the plain terminal UI's core, with
    /// no web listener, Tailscale watcher, signal handlers or access log.
    pub(crate) fn start_control_only(
        handle: engine_actor::EngineHandle,
        control_socket: std::os::unix::net::UnixListener,
        config: &dux_core::config::Config,
    ) -> Result<Self> {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .build()?;
        // A mode handle no loop answers: nothing here serves the web, and it is
        // never handed to the router or the engine.
        let (mode_control, _no_loop) = TailscaleModeControl::new(
            runtime.handle().clone(),
            Arc::new(AtomicBool::new(false)),
            Arc::new(AtomicBool::new(false)),
        );
        let shutdown = ServeShutdown::new(mode_control.watched());
        let hand_over = Arc::new(tokio::sync::watch::Sender::new(false));
        let guard = runtime.enter();
        let app = server::build_app(
            handle,
            axum::Router::new(),
            router_params(
                config,
                Console::noop(),
                crate::server::AccessLog::Off,
                Vec::new(),
                BackgroundHooks::default(),
            )
            .with_hand_over(Arc::clone(&hand_over)),
        );
        let control = ControlLeg::spawn(app, control_socket, &shutdown);
        drop(guard);
        Ok(Self {
            runtime,
            shutdown,
            tailscale_mode: mode_control,
            supervisor: None,
            installed_signal_handlers: false,
            control,
            hand_over,
        })
    }

    /// Stop accepting on the control socket and hand over: accepted requests finish,
    /// new connections wait for the next core, and operation waits answer at once.
    pub(crate) fn stop_control_socket(&self) {
        self.hand_over.send_replace(true);
        if let Some(control) = &self.control {
            let _ = control.stop.send(true);
        }
    }

    /// Whether the control socket's serve task has finished, every request it
    /// accepted answered. True when this core never served the socket.
    pub(crate) fn control_socket_drained(&self) -> bool {
        self.control
            .as_ref()
            .is_none_or(|control| control.task.is_finished())
    }

    /// How many requests the control socket has begun handling, for a test that
    /// must know one is in flight before it hands the core over.
    #[cfg(any(test, feature = "test-support"))]
    pub(crate) fn control_requests_started(&self) -> usize {
        self.control.as_ref().map_or(0, |control| {
            control.started.load(std::sync::atomic::Ordering::Relaxed)
        })
    }

    /// Whether a required leg's accept loop died, so the caller can stop serving
    /// rather than limp on.
    pub(crate) fn is_failed(&self) -> bool {
        self.shutdown.is_failed()
    }

    /// The addresses this serve is reachable on right now, read from the live leg
    /// registry; `None` means it could not be read, never that nothing is served.
    /// The `MagicDNS` and `tailscale serve` URLs follow the listener addresses.
    pub(crate) fn live_urls(&self) -> Option<Vec<String>> {
        let legs = self.shutdown.leg_addrs()?;
        let extra = self.tailscale_mode.tailnet_urls(&legs).extra();
        Some(
            legs.into_iter()
                .map(|addr| format!("http://{addr}"))
                .chain(extra)
                .collect(),
        )
    }

    /// Whether this serve installed the process's SIGINT/SIGTERM handlers.
    pub(crate) fn installed_signal_handlers(&self) -> bool {
        self.installed_signal_handlers
    }

    /// This serve's live Tailscale-mode handle, for a surface that changes the
    /// mode from outside the router.
    pub(crate) fn tailscale_mode(&self) -> TailscaleModeControl {
        self.tailscale_mode.clone()
    }

    /// Stop the listeners and reap the supervisor, bounded, without tearing the
    /// runtime down yet. The shutdown flag is tripped first: PTY forwarders are
    /// parked on a blocking receive, and teardown would otherwise freeze the caller.
    pub(crate) fn wind_down(&mut self, shutdown_flag: &Arc<AtomicBool>) {
        shutdown_flag.store(true, Ordering::SeqCst);
        self.hand_over.send_replace(true);

        // Trigger graceful shutdown and wait (bounded) for the supervisor to reap
        // every leg, including a Tailscale leg the watcher added mid-serve.
        self.shutdown.trigger();
        let control = self.control.take().map(|control| control.task);
        let supervisor = self.supervisor.take();
        self.runtime.block_on(async {
            let _ = tokio::time::timeout(SERVER_JOIN_TIMEOUT, async {
                if let Some(control) = control {
                    let _ = control.await;
                }
                if let Some(supervisor) = supervisor {
                    let _ = supervisor.await;
                }
            })
            .await;
        });
    }

    /// Tear the runtime down and report the first listener failure, if any. Bounded,
    /// since an implicit drop would block forever on parked blocking tasks.
    pub(crate) fn finish(self) -> Option<anyhow::Error> {
        self.runtime.shutdown_timeout(RUNTIME_SHUTDOWN_TIMEOUT);
        self.shutdown.take_error()
    }

    /// Wind down and tear down in one step, for a caller with nothing to do in
    /// between.
    pub(crate) fn stop(mut self, shutdown_flag: &Arc<AtomicBool>) -> Option<anyhow::Error> {
        self.wind_down(shutdown_flag);
        self.finish()
    }
}

/// The turns the flip's caller takes on the serving thread, see
/// [`serve_with_engine`].
pub struct FlipTurns<Tick, Status, Wait> {
    /// Runs once per engine-loop iteration; its answer decides whether the
    /// serve goes on.
    pub on_tick: Tick,
    /// Handed each human-readable teardown message once the quit's wind-down
    /// starts.
    pub on_shutdown_status: Status,
    /// Runs on every pass of the quit's wait for the children, and answers true
    /// to stop waiting.
    pub on_shutdown_wait: Wait,
}

impl<Tick, Status, Wait> std::fmt::Debug for FlipTurns<Tick, Status, Wait> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("FlipTurns").finish_non_exhaustive()
    }
}

/// The local address of every listener that still has one.
fn bound_addresses(listeners: &[std::net::TcpListener]) -> Vec<SocketAddr> {
    listeners
        .iter()
        .filter_map(|l| l.local_addr().ok())
        .collect()
}

/// The flip's console, recording into its status screen's log ring and the browser
/// count its connection registry keeps.
fn flip_console(
    engine: &Engine,
    activity: dux_core::activity::ActivityRing,
    startup: &StartupNotes,
    listeners: &[std::net::TcpListener],
) -> (Console, Arc<std::sync::atomic::AtomicUsize>) {
    let browsers = activity.browsers_gauge();
    let mut console = Console::capture(activity);
    // The same lines go to `server.log`, so the flip leaves the log the other two
    // ways of serving leave.
    if let Some(log) = open_server_log(&engine.config, &engine.paths) {
        console = console.with_server_log(log);
    }
    // The QR codes reach the log viewer as lines, exactly as `dux server`
    // prints them.
    if engine.config.server.qr_codes {
        console.show_qr_codes();
    }
    for warning in &startup.warnings {
        console.warn(warning);
    }
    // Both in-app serves are LOCAL MODE: the loopback leg is the required one
    // and anything else is the best-effort Tailscale leg.
    let legs: Vec<(SocketAddr, bool)> = bound_addresses(listeners)
        .into_iter()
        .map(|addr| (addr, addr.ip().is_loopback()))
        .collect();
    console.banner(&serve_banner(
        dux_core::display_version(),
        &legs,
        &startup.bind_warnings,
        engine.config.server.tailscale_mode(),
        if startup.tailscale_detected {
            TailscaleDetection::Found
        } else {
            TailscaleDetection::NotFound
        },
        &engine.config.server.auth,
    ));
    (console, browsers)
}

/// Serve the web UI over an existing engine on the caller's thread, returning the
/// engine when serving stops: the in-process TUI↔server flip's entry point.
///
/// `on_tick` drives the exit; `on_shutdown_status` receives each teardown message;
/// `on_shutdown_wait` gets a turn on every pass of the quit's wait and answers true
/// to stop waiting; `hooks` carries the forced exit's terminal restore.
///
/// # Errors
///
/// When the serve cannot start, or a listener failed while serving and the flip was
/// not forced to quit.
pub fn serve_with_engine(
    mut engine: Engine,
    listeners: Vec<std::net::TcpListener>,
    activity: dux_core::activity::ActivityRing,
    startup: &StartupNotes,
    hooks: FlipHooks,
    turns: FlipTurns<impl FnMut() -> ServerTick, impl FnMut(&str), impl FnMut() -> bool>,
) -> Result<(Engine, ServerExit)> {
    let FlipTurns {
        mut on_tick,
        mut on_shutdown_status,
        mut on_shutdown_wait,
    } = turns;
    warn_if_ui_not_built();
    let (console, browsers) = flip_console(&engine, activity, startup, &listeners);
    let (handle, ends) = engine_actor::build_actor_channels(&engine);
    engine_actor::spawn_global_workers(&mut engine);

    // Grab the teardown flag before the handle moves into the router: `ServeCore`
    // trips it the instant serving ends, so parked PTY forwarders exit within one poll.
    let shutdown_flag = handle.shutdown_flag();

    // Set by the signal task and polled by the control closure: a signal means
    // QuitProcess, a listener failure means ReturnToTui-with-error.
    let signal_quit = Arc::new(AtomicBool::new(false));

    // The flip has taken the terminal over with its own status screen, so it OWNS
    // the process's stop signals for as long as it serves.
    let access_log = server::AccessLog::of(&engine.config.server);
    let FlipHooks { restore_terminal } = hooks;
    // Shared by the second-signal hatch and the quit's wait, so either way of
    // forcing the quit kills the children and logs the same lines.
    let quit = Arc::new(QuitForce::default());
    let mut core = ServeCore::start(
        handle,
        ServeListeners {
            web: listeners,
            control: control_socket::listener_of(&engine),
        },
        &engine.config,
        &console,
        // `[server] access_log` governs the flip exactly as it does `dux server`, so
        // the viewer carries the access log too.
        access_log,
        SignalPolicy::Adopt {
            flag: Arc::clone(&signal_quit),
            restore_terminal,
            quit: Arc::clone(&quit),
        },
        // The flip has no terminal UI beside it, so there is no second surface to
        // announce ownership changes for; its status screen shows the browser count.
        BackgroundHooks {
            ownership_publisher: None,
            connections_gauge: Some(browsers),
        },
    )?;

    // A serve failure or a tripped signal flag exits; otherwise the tick result maps through.
    // Once decided, the loop services on until the control socket's taken requests are answered.
    let mut exit = ServerExit::ReturnToTui;
    let mut draining_until: Option<std::time::Instant> = None;
    let mut engine = engine_actor::run_engine_loop(
        engine,
        ends,
        // Silent here because the flip runs the shutdown itself below, printing
        // through its own console and the status callback.
        engine_actor::ShutdownEcho::Silent,
        engine_actor::ServeSurface::Flip,
        || {
            if let Some(deadline) = draining_until {
                return if core.control_socket_drained() || std::time::Instant::now() >= deadline {
                    LoopControl::Exit
                } else {
                    LoopControl::Continue
                };
            }
            let decided = if core.is_failed() {
                // A listener died: exit the loop. We RETURN to the TUI rather than
                // quit the process (PTYs stay intact) and surface the captured error
                // below so the caller knows the server could not keep serving.
                Some(ServerExit::ReturnToTui)
            } else if signal_quit.load(Ordering::SeqCst) {
                Some(ServerExit::QuitProcess)
            } else {
                match on_tick() {
                    ServerTick::Continue => None,
                    ServerTick::ReturnToTui => Some(ServerExit::ReturnToTui),
                    ServerTick::QuitProcess => Some(ServerExit::QuitProcess),
                }
            };
            let Some(decided) = decided else {
                return LoopControl::Continue;
            };
            exit = decided;
            core.stop_control_socket();
            if core.control_socket_drained() {
                return LoopControl::Exit;
            }
            // Operation waits answered as the socket stopped; any other request
            // still open is cut past this bound.
            draining_until = Some(std::time::Instant::now() + SERVER_JOIN_TIMEOUT);
            LoopControl::Continue
        },
    );

    // Stop the listeners and reap the serve, bounded. The runtime stays alive
    // past this point on purpose; see the quit block below.
    core.wind_down(&shutdown_flag);

    if matches!(exit, ServerExit::QuitProcess) {
        // Quit teardown: SIGTERM the children so CLIs can save state, then mark the
        // sessions Detached. This runs BEFORE the runtime teardown, so the
        // second-signal watcher on this runtime still gives the operator an escape.
        let grace = dux_core::config::shutdown_grace(engine.config.server.shutdown_timeout_seconds);
        // The one wind-down `dux server` runs too, so the viewer carries the
        // lines `dux server` prints; the status callback gets them as well,
        // and the status screen gets a turn on every pass of the wait.
        wind_down_children(
            &mut engine,
            &console,
            grace,
            &quit,
            &mut on_shutdown_status,
            || {
                if on_shutdown_wait() {
                    quit.request(&console);
                }
            },
        );
        if quit.is_requested() {
            exit = ServerExit::ForceQuit(ForceQuitHandle(Arc::clone(&quit)));
        }
    }

    let serve_error = core.finish();

    // ReturnToTui leaves PTYs untouched. Deliberately no SIG_DFL reset: tokio and the
    // TUI share one process-global signal registry that installs its handler once, and
    // the resumed TUI re-registers its own, so a reset would make a later kill hard.

    // Surface a listener's captured error rather than a clean exit; the engine is
    // already wound down, so the caller drops it.
    let exit = flip_outcome(exit, serve_error)?;
    Ok((engine, exit))
}

/// How the flip ends: a serve failure is reported as an error, except under a
/// forced quit, where the quit wins and exits 130.
fn flip_outcome(exit: ServerExit, serve_error: Option<anyhow::Error>) -> Result<ServerExit> {
    match (exit, serve_error) {
        (ServerExit::ForceQuit(handle), Some(err)) => {
            dux_core::logger::error(&format!(
                "[server] the web server also failed while being forced to quit: {err:#}"
            ));
            Ok(ServerExit::ForceQuit(handle))
        }
        (_, Some(err)) => Err(err),
        (exit, None) => Ok(exit),
    }
}

/// SIGTERM the children, wait out the grace unless a forced quit cuts it short,
/// then kill what is left; log through `console` and `status`. `None` when there
/// was nothing to wind down. Either way the worktree removals a delete started
/// are finished before it returns, and the wait for them is said on `console`
/// and `status` as the wait for the children is.
pub(crate) fn wind_down_children(
    engine: &mut Engine,
    console: &Console,
    grace: Duration,
    quit: &QuitForce,
    mut status: impl FnMut(&str),
    mut on_wait: impl FnMut(),
) -> Option<dux_core::engine::ShutdownReport> {
    let agents = engine.providers.len();
    let terminals = engine.companion_terminals.len();
    let abort = Some(&quit.requested);
    let report = if agents + terminals == 0 {
        // Programs a person closed share the quit's wait, said so it is never
        // silent; they are not counted in a report.
        let closing = engine.closing_programs_left();
        if !closing.is_empty() {
            quit.start();
            let start = dux_core::engine::format_closing_wait_start(closing, grace);
            console.progress(&start);
            status(&start);
        }
        // No children to report on, but the removals of deleted agents still run.
        engine.shutdown_children_waiting(grace, abort, &mut on_wait);
        None
    } else {
        quit.start();
        let start = dux_core::engine::format_shutdown_start(agents, terminals, grace);
        console.progress(&start);
        status(&start);
        let report = engine.shutdown_children_waiting(grace, abort, &mut on_wait);
        let result = dux_core::engine::format_shutdown_result(&report);
        if report.timed_out {
            console.warn(&result);
        } else {
            console.progress(&result);
        }
        status(&result);
        Some(report)
    };
    engine.finish_pending_worktree_removals(
        abort,
        on_wait,
        say_removals(console, quit, &mut status),
    );
    report
}

/// Says each sentence of the wait for worktree removals on `console` and `status`.
/// The wait is a wind-down under way, which a forced exit waits for the owner of,
/// so it starts one as the wait for the children does.
fn say_removals<'a>(
    console: &'a Console,
    quit: &'a QuitForce,
    status: &'a mut impl FnMut(&str),
) -> impl FnMut(&dux_core::engine::RemovalsNote) + 'a {
    move |note| {
        quit.start();
        if note.is_warning() {
            console.warn(note.text());
        } else {
            console.progress(note.text());
        }
        status(note.text());
    }
}

/// A quit being forced: asked for by a second Ctrl-c (a signal anywhere, a key
/// in the flip), and ended by exactly one thread.
#[derive(Default)]
pub(crate) struct QuitForce {
    requested: AtomicBool,
    /// The wind-down is under way: only then is a forced exit worth a (bounded)
    /// wait for the children to be killed.
    started: AtomicBool,
    /// Taken by whichever thread ends the process for a forced quit, so exactly one
    /// calls exit.
    exit_claimed: AtomicBool,
}

impl QuitForce {
    /// Ask for the quit to be forced. The first ask logs the force line; answers
    /// whether this ask was the first.
    pub(crate) fn request(&self, console: &Console) -> bool {
        if self
            .requested
            .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
            .is_err()
        {
            return false;
        }
        dux_core::logger::error(&format!("[server] {FORCE_EXIT_MESSAGE}"));
        console.error(FORCE_EXIT_MESSAGE);
        true
    }

    pub(crate) fn is_requested(&self) -> bool {
        self.requested.load(Ordering::SeqCst)
    }

    pub(crate) fn start(&self) {
        self.started.store(true, Ordering::SeqCst);
    }

    pub(crate) fn is_started(&self) -> bool {
        self.started.load(Ordering::SeqCst)
    }

    /// Take the right to end the process. True for exactly one caller.
    pub(crate) fn claim_exit(&self) -> bool {
        self.exit_claimed
            .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
            .is_ok()
    }

    fn is_exit_claimed(&self) -> bool {
        self.exit_claimed.load(Ordering::SeqCst)
    }

    /// Wait, at most `bound`, for the engine's owner to take the exit.
    fn wait_for_owner(&self, bound: Duration) {
        let deadline = std::time::Instant::now() + bound;
        while !self.is_exit_claimed() && std::time::Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(20));
        }
    }
}

/// End the process after the flip's forced quit, dropping the engine first so
/// queued config writes land. `exit` is injected so a test can watch it.
pub fn finish_forced_quit(engine: Engine, handle: &ForceQuitHandle, exit: impl FnOnce(i32)) {
    drop(engine);
    if handle.0.claim_exit() {
        print_force_message_once();
        exit(130);
    }
}

/// Prints the force line to stderr once per process, whichever exit gets there
/// first.
pub fn print_force_message_once() {
    static PRINTED: AtomicBool = AtomicBool::new(false);
    if !PRINTED.swap(true, Ordering::SeqCst) {
        // On the way out of the process: a stderr nobody can write to has no
        // one left to tell.
        let _ = writeln!(std::io::stderr().lock(), "{FORCE_EXIT_MESSAGE}");
    }
}

/// How long a forced exit waits for the children to be killed and logged before
/// it exits anyway.
const FORCE_SETTLE_BOUND: Duration = Duration::from_secs(3);

/// Resolves on SIGINT or SIGTERM; the first triggers a graceful shutdown, and a
/// second forces an immediate exit.
async fn shutdown_signal(force_exit: ForceExit) {
    // Install both handlers once and reuse the streams for the first wait and the
    // second-signal watcher: re-subscribing would race a rapid second signal.
    let mut interrupt = install_signal(
        tokio::signal::unix::SignalKind::interrupt(),
        "SIGINT (Ctrl-C)",
        &force_exit.console,
    );
    let mut terminate = install_signal(
        tokio::signal::unix::SignalKind::terminate(),
        "SIGTERM",
        &force_exit.console,
    );

    if interrupt.is_none() && terminate.is_none() {
        // Neither handler installed, so we can observe no stop signal. Park so this
        // future never resolves spuriously; `install_signal` already logged loudly.
        std::future::pending::<()>().await;
    }

    next_terminate_signal(&mut interrupt, &mut terminate).await;

    // A second Ctrl-C/SIGTERM must not be swallowed if the graceful drain wedges, or
    // the operator is trapped behind kill -9. Reuse the armed streams and force-exit
    // with 130, the conventional interrupted-exit code.
    tokio::spawn(async move {
        next_terminate_signal(&mut interrupt, &mut terminate).await;
        fire_force_exit(force_exit, |code| {
            dux_core::kill_live_child_groups();
            std::process::exit(code)
        });
    });
}

/// Run a forced exit on its own thread: its wait sleeps, and on a runtime worker
/// that sleep would hold up the owner's way out.
pub(crate) fn fire_force_exit(force_exit: ForceExit, exit: impl FnOnce(i32) + Send + 'static) {
    let spawned = std::thread::Builder::new()
        .name("dux-force-exit".to_string())
        .spawn(move || force_exit.run(exit));
    if let Err(err) = spawned {
        // No thread to be had: exit straight away rather than not at all.
        dux_core::logger::error(&format!(
            "[server] could not start the forced-exit thread ({err}); exiting now"
        ));
        dux_core::kill_live_child_groups();
        std::process::exit(130);
    }
}

/// Hands the terminal back to the shell: the flip's status screen supplies it,
/// `dux server` has nothing to restore.
pub type RestoreTerminal = Arc<dyn Fn() + Send + Sync>;

/// The line a second stop signal leaves on its way out.
pub const FORCE_EXIT_MESSAGE: &str = "second interrupt received during shutdown: stopping \
     whatever is still running, then exiting.";

/// What a second stop signal does: force the quit, wait a bounded moment for the
/// wind-down, flush the log, give the terminal back when a status screen had it,
/// then exit 130. The order matters because `exit` runs no destructor.
#[derive(Clone)]
pub(crate) struct ForceExit {
    console: Console,
    restore_terminal: Option<RestoreTerminal>,
    quit: Arc<QuitForce>,
    settle_bound: Duration,
}

impl ForceExit {
    pub(crate) fn new(
        console: Console,
        restore_terminal: Option<RestoreTerminal>,
        quit: Arc<QuitForce>,
    ) -> Self {
        Self {
            console,
            restore_terminal,
            quit,
            settle_bound: FORCE_SETTLE_BOUND,
        }
    }

    #[cfg(test)]
    pub(crate) fn with_settle_bound(mut self, bound: Duration) -> Self {
        self.settle_bound = bound;
        self
    }

    /// Run the sequence, ending in `exit(130)`. `exit` is injected so a test can
    /// watch the order without ending the test process.
    pub(crate) fn run(&self, exit: impl FnOnce(i32)) {
        self.quit.request(&self.console);
        // While a wind-down runs, its owner drops the engine and exits itself; leave
        // the exit to it, waiting up to the bound. Before one starts there is nothing
        // to wait for, so the exit is immediate.
        if self.quit.is_started() {
            self.quit.wait_for_owner(self.settle_bound);
        }
        if !self.quit.claim_exit() {
            // The owner took it and is exiting: one exit, not two.
            return;
        }
        self.console.flush();
        if let Some(restore) = &self.restore_terminal {
            restore();
        }
        // The line is on stdout when this console prints there; a flip's console only
        // fed a viewer that is gone, so it is said on stderr instead.
        if !self.console.is_active() {
            print_force_message_once();
        }
        exit(130);
    }
}

/// Install a SIGINT/SIGTERM handler, returning `None` (logged loudly) if
/// registration fails so the caller can rely on the other signal.
fn install_signal(
    kind: tokio::signal::unix::SignalKind,
    label: &str,
    console: &Console,
) -> Option<tokio::signal::unix::Signal> {
    match tokio::signal::unix::signal(kind) {
        Ok(sig) => Some(sig),
        Err(e) => {
            // Registering failed: say so loudly. The other signal still gives a
            // graceful stop; if both fail, `shutdown_signal` parks rather than firing.
            let msg = format!(
                "[server] failed to install the {label} handler: {e}. {label} will not stop the \
                 server; rely on the other signal (Ctrl-C for SIGINT, systemctl/docker stop for \
                 SIGTERM)."
            );
            dux_core::logger::error(&msg);
            // On the console rather than raw stderr: in the flip, stderr is
            // the status screen's alternate screen.
            console.error(&msg);
            None
        }
    }
}

/// Await the next delivery of either signal stream. A stream that failed to
/// install (`None`) is treated as never-firing so the other still works.
async fn next_terminate_signal(
    interrupt: &mut Option<tokio::signal::unix::Signal>,
    terminate: &mut Option<tokio::signal::unix::Signal>,
) {
    async fn recv(sig: &mut Option<tokio::signal::unix::Signal>) {
        match sig {
            Some(s) => {
                // `recv()` yields `None` only when the stream closes (runtime
                // teardown), which is not a signal: park so the watcher cannot force-exit.
                if s.recv().await.is_none() {
                    std::future::pending::<()>().await;
                }
            }
            None => std::future::pending::<()>().await,
        }
    }
    tokio::select! {
        () = recv(interrupt) => {},
        () = recv(terminate) => {},
    }
}

#[cfg(test)]
mod tests {
    use super::{
        Reachability, bind_plan_addrs, plain_http_banner, reachability, safety_note,
        tailscale_bind_warning,
    };
    use dux_core::config::{PlanAddr, TailscaleMode};
    use dux_core::engine::Command;

    #[tokio::test]
    async fn a_panicking_serve_task_trips_the_lane_while_a_clean_end_does_not() {
        let ts: std::net::SocketAddr = "100.64.0.5:8080".parse().unwrap();
        let shutdown =
            crate::serve_legs::ServeShutdown::for_watched(crate::serve_legs::LegWatch::Watched);
        let _leg = shutdown.register_leg(ts);
        let cell = std::sync::Arc::new(std::sync::Mutex::new(Some(ts)));
        let mut streak = None;

        super::finish_leg_task(Ok(()), &shutdown, &cell, &mut streak);
        assert!(
            !shutdown.is_failed(),
            "a task ending cleanly is not a reason to shut the other listeners down"
        );

        let panicked = tokio::spawn(async { panic!("a serve task fell over") })
            .await
            .expect_err("the task panicked");
        super::finish_leg_task(Err(panicked), &shutdown, &cell, &mut streak);
        assert!(shutdown.is_failed(), "a panic trips the lane");
    }

    /// A best-effort leg ending with an error after its address was already
    /// given to a listener that replaced it says nothing: the replacement is
    /// the one serving, so "stopped serving" would be false. A leg nothing
    /// replaced still warns.
    #[test]
    fn a_replaced_best_effort_leg_death_is_not_reported() {
        let ts: std::net::SocketAddr = "100.64.0.5:8080".parse().unwrap();
        let shutdown =
            crate::serve_legs::ServeShutdown::for_watched(crate::serve_legs::LegWatch::Watched);
        let (console, sink) =
            crate::console::Console::test_capture(crate::console::Coloring::Plain);
        let status = crate::serve_legs::LegStatus::default();

        // A listener replaced the leg on that address, and then the older leg
        // ended with an error.
        let (_first_lane, first_own) = shutdown.register_leg(ts);
        let _replacement = shutdown.register_leg(ts);
        super::report_best_effort_death(
            &shutdown,
            &console,
            &status,
            ts,
            &anyhow::anyhow!("the interface went away mid-serve"),
            &first_own,
        );
        assert!(
            !sink.contents().contains("stopped serving"),
            "the replaced leg's death must not print that it stopped serving: {}",
            sink.contents()
        );
        assert!(
            status.pending_deadline().is_none(),
            "nor tell the surfaces the address went away"
        );
        assert!(
            shutdown.has_leg(ts),
            "the listener that replaced it is still serving"
        );

        // A leg nothing replaced still warns, and is forgotten.
        let alone: std::net::SocketAddr = "100.64.0.6:8080".parse().unwrap();
        let (_lane, own) = shutdown.register_leg(alone);
        super::report_best_effort_death(
            &shutdown,
            &console,
            &status,
            alone,
            &anyhow::anyhow!("the interface went away mid-serve"),
            &own,
        );
        assert!(
            sink.contents().contains("stopped serving"),
            "a leg nothing replaced must warn: {}",
            sink.contents()
        );
        assert!(status.pending_deadline().is_some(), "and tell the surfaces");
        assert!(!shutdown.has_leg(alone), "and be forgotten");
    }

    #[tokio::test]
    async fn a_leg_task_that_ends_clears_a_cell_the_registry_no_longer_backs() {
        let ts: std::net::SocketAddr = "100.64.0.5:8080".parse().unwrap();
        let shutdown =
            crate::serve_legs::ServeShutdown::for_watched(crate::serve_legs::LegWatch::Watched);
        let cell = std::sync::Arc::new(std::sync::Mutex::new(Some(ts)));
        let mut streak = Some(ts);
        super::finish_leg_task(Ok(()), &shutdown, &cell, &mut streak);
        assert_eq!(
            *cell.lock().unwrap(),
            None,
            "an address no leg is registered for stops looking bound"
        );
        assert_eq!(streak, None);
    }

    #[test]
    fn reconciling_leaves_a_cell_that_still_names_a_live_leg_alone() {
        // The other half of the reconcile: a leg that is still serving must not be
        // blanked, or every reaped sibling task would have the watcher rebind a
        // healthy listener.
        let ts: std::net::SocketAddr = "100.64.0.5:8080".parse().unwrap();
        let shutdown =
            crate::serve_legs::ServeShutdown::for_watched(crate::serve_legs::LegWatch::Watched);
        let _leg = shutdown.register_leg(ts);
        let cell = std::sync::Arc::new(std::sync::Mutex::new(Some(ts)));
        let mut streak = Some(ts);
        super::reconcile_bound_tailscale(&shutdown, &cell, &mut streak);
        assert_eq!(*cell.lock().unwrap(), Some(ts), "the leg is still serving");
        assert_eq!(streak, Some(ts), "and its failure streak is untouched");
    }

    /// The first stop signal must end the serve in bounded time even when a
    /// request in flight is parked in blocking work that never returns: the
    /// runtime teardown at the end of `dux server`'s stop path gives up on it,
    /// so the process exits instead of staying up with nothing printed.
    #[test]
    fn the_stop_does_not_wait_forever_for_a_request_that_never_returns() {
        // `hold` is held until the stop came back, so the blocking task parks
        // for as long as the teardown would wait for it.
        let (hold, parked) = std::sync::mpsc::channel::<()>();
        let (came_back, wait) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let served = super::serve_on_own_runtime(
                async {
                    let (is_parked, parked_now) = tokio::sync::oneshot::channel();
                    tokio::task::spawn_blocking(move || {
                        let _ = is_parked.send(());
                        let _ = parked.recv();
                    });
                    parked_now.await.expect("the blocking work parks");
                    Ok(())
                },
                || {},
            );
            let _ = came_back.send(served.is_ok());
        });
        let reaped = wait.recv_timeout(super::SERVER_JOIN_TIMEOUT * 3);
        drop(hold);
        assert_eq!(
            reaped,
            Ok(true),
            "the stop must not wait for a request whose blocking work never returns"
        );
    }

    /// Once the lane is tripped, the serve loop's wait for its listener tasks
    /// is bounded: a leg still holding a request that never returns must not
    /// keep the loop, and so `dux server`, alive.
    #[tokio::test(start_paused = true)]
    async fn the_serve_loop_ends_though_a_leg_holds_a_request_that_never_returns() {
        let shutdown =
            crate::serve_legs::ServeShutdown::for_watched(crate::serve_legs::LegWatch::Watched);
        // A watch sender with no receiver drops what it sends, so the trip is
        // held for the loop, which subscribes only once it runs.
        let _lane = shutdown.subscribe();
        let mut legs = tokio::task::JoinSet::new();
        legs.spawn(std::future::pending::<()>());
        let (control, mode_rx) = crate::serve_legs::TailscaleModeControl::new(
            tokio::runtime::Handle::current(),
            std::sync::Arc::new(std::sync::atomic::AtomicBool::new(true)),
            std::sync::Arc::new(std::sync::atomic::AtomicBool::new(true)),
        );
        let mut tailscale_loop = super::TailscaleLoop::new(
            TailscaleMode::No,
            crate::serve_legs::NoTailscaleFlag::Absent,
            Some("127.0.0.1:8080".parse().unwrap()),
            None,
            &control,
            std::sync::Arc::new(|| Err(dux_core::tailscale::TailscaleUnavailable::NoAddress)),
        );
        let commands_rx = tailscale_loop.take_leg_receiver();
        let loop_task = tokio::spawn(super::run_serve_loop(
            legs,
            crate::LegShared {
                app: axum::Router::new(),
                shutdown: shutdown.clone(),
                console: crate::console::Console::capture(
                    dux_core::activity::ActivityRing::default(),
                ),
                status: crate::serve_legs::LegStatus::default(),
            },
            commands_rx,
            mode_rx,
            tailscale_loop,
        ));
        shutdown.trigger();
        let ended = tokio::time::timeout(super::SERVER_JOIN_TIMEOUT * 2, loop_task).await;
        assert!(
            ended.is_ok(),
            "the serve loop must not wait for a leg whose request never returns"
        );
    }

    /// The Tailscale leg leaving is news for whoever is looking at dux, not just
    /// for `dux server`'s own terminal: a browser on the tailnet is exactly the
    /// client that loses the address, and a terminal UI serving in the background
    /// writes its console nowhere at all.
    #[tokio::test]
    async fn a_leg_that_goes_away_reaches_the_surfaces_as_well_as_the_console() {
        let tmp = dux_core::test_scratch::ScratchDir::new();
        let root = tmp.path().to_path_buf();
        let paths = crate::test_support::test_paths(&root);
        std::fs::create_dir_all(&paths.worktrees_root).expect("worktrees dir");
        let mut engine = crate::test_support::bootstrap_test_engine(&paths).expect("engine");
        let (handle, ends) = crate::engine_actor::build_actor_channels(&engine);
        let mut svc = crate::engine_actor::EngineService::new(
            &engine,
            ends,
            crate::engine_actor::ShutdownEcho::Silent,
        );

        let ts: std::net::SocketAddr = "100.64.0.5:8080".parse().unwrap();
        let shutdown =
            crate::serve_legs::ServeShutdown::for_watched(crate::serve_legs::LegWatch::Watched);
        let _leg = shutdown.register_leg(ts);
        let cell = std::sync::Arc::new(std::sync::Mutex::new(Some(ts)));
        let mut streak = None;
        let mut tasks = tokio::task::JoinSet::new();

        let status_lane = crate::serve_legs::LegStatus::new(handle);
        super::apply_leg_command(
            crate::serve_legs::LegCommand::Unbind(ts),
            &mut tasks,
            &crate::LegShared {
                app: axum::Router::new(),
                shutdown: shutdown.clone(),
                console: crate::console::Console::noop(),
                status: status_lane.clone(),
            },
            &cell,
            &mut streak,
        )
        .await;
        // The sentence is held for its dwell, so the serve loop's own clock is
        // what lets it out; here that clock is this line.
        status_lane.flush_due(std::time::Instant::now() + crate::serve_legs::LEG_SETTLE_DWELL);

        svc.drain_requests(&mut engine);
        let posted = engine.worker_rx.try_recv().expect("a status on the lane");
        let dux_core::worker::WorkerEvent::PollerStatus(status) = posted else {
            panic!("the leg's news rides the poller-status lane");
        };
        assert_eq!(
            status.key.as_deref(),
            Some(crate::serve_legs::TAILSCALE_LEG_KEY)
        );
        assert_eq!(status.tone, dux_core::statusline::StatusTone::Info);
        assert!(status.message.contains("went away"), "{}", status.message);
        assert_eq!(
            leg_status_names(&status),
            [("100.64.0.5:8080", false)],
            "the address reaches the web as a bare name chip"
        );
    }

    /// An interface that comes and goes inside one dwell is one story, not four.
    ///
    /// Every transition lands on the same key, and a toast re-raised on a fixed
    /// id restarts its window rather than expiring, so a sentence per bind
    /// pinned the flap's news open for as long as the flapping lasted.
    #[tokio::test]
    async fn a_flapping_leg_is_one_sentence_and_one_answer_when_it_settles() {
        let tmp = dux_core::test_scratch::ScratchDir::new();
        let root = tmp.path().to_path_buf();
        let paths = crate::test_support::test_paths(&root);
        std::fs::create_dir_all(&paths.worktrees_root).expect("worktrees dir");
        let mut engine = crate::test_support::bootstrap_test_engine(&paths).expect("engine");
        let (handle, ends) = crate::engine_actor::build_actor_channels(&engine);
        let mut svc = crate::engine_actor::EngineService::new(
            &engine,
            ends,
            crate::engine_actor::ShutdownEcho::Silent,
        );

        // A real loopback address, so the bind half of the flap genuinely binds
        // and the unbind half genuinely stops a registered leg.
        let addr: std::net::SocketAddr = "127.0.0.1:0".parse().unwrap();
        let shutdown =
            crate::serve_legs::ServeShutdown::for_watched(crate::serve_legs::LegWatch::Watched);
        let cell = std::sync::Arc::new(std::sync::Mutex::new(None));
        let mut streak = None;
        let mut tasks = tokio::task::JoinSet::new();
        let status_lane = crate::serve_legs::LegStatus::new(handle);

        for command in [
            crate::serve_legs::LegCommand::Bind(addr),
            crate::serve_legs::LegCommand::Unbind(addr),
            crate::serve_legs::LegCommand::Bind(addr),
            crate::serve_legs::LegCommand::Unbind(addr),
        ] {
            super::apply_leg_command(
                command,
                &mut tasks,
                &crate::LegShared {
                    app: axum::Router::new(),
                    shutdown: shutdown.clone(),
                    console: crate::console::Console::noop(),
                    status: status_lane.clone(),
                },
                &cell,
                &mut streak,
            )
            .await;
        }

        svc.drain_requests(&mut engine);
        let first = drain_one_leg_status(&engine);
        assert_eq!(first.tone, dux_core::statusline::StatusTone::Warning);
        assert!(
            first.message.contains("going up and down"),
            "{}",
            first.message
        );
        assert!(
            engine.worker_rx.try_recv().is_err(),
            "four transitions inside one dwell are one sentence"
        );

        status_lane.flush_due(std::time::Instant::now() + crate::serve_legs::LEG_SETTLE_DWELL);
        svc.drain_requests(&mut engine);
        let settled = drain_one_leg_status(&engine);
        assert!(
            settled.message.contains("has settled"),
            "{}",
            settled.message
        );
        assert_eq!(
            leg_status_names(&settled),
            [(addr.to_string().as_str(), false)],
            "the settled sentence keeps the address it wraps as a bare name chip"
        );
        assert!(
            engine.worker_rx.try_recv().is_err(),
            "and the settling is one answer, on the same key"
        );
        assert_eq!(first.key, settled.key);
    }

    /// A bind that fails is the other half of the leg's news, and it is the half
    /// a watcher retries: the address is there, the listener will not start, and
    /// only a warning on the surfaces says why the tailnet cannot reach dux.
    #[tokio::test]
    async fn a_bind_that_fails_warns_the_surfaces_and_not_only_the_console() {
        let tmp = dux_core::test_scratch::ScratchDir::new();
        let root = tmp.path().to_path_buf();
        let paths = crate::test_support::test_paths(&root);
        std::fs::create_dir_all(&paths.worktrees_root).expect("worktrees dir");
        let mut engine = crate::test_support::bootstrap_test_engine(&paths).expect("engine");
        let (handle, ends) = crate::engine_actor::build_actor_channels(&engine);
        let mut svc = crate::engine_actor::EngineService::new(
            &engine,
            ends,
            crate::engine_actor::ShutdownEcho::Silent,
        );

        // Somebody else holds the port, which is the failure the once-per-streak
        // suppression exists for.
        let occupied = std::net::TcpListener::bind("127.0.0.1:0").expect("occupy a port");
        let addr = occupied.local_addr().expect("the occupied address");
        let shutdown =
            crate::serve_legs::ServeShutdown::for_watched(crate::serve_legs::LegWatch::Watched);
        let cell = std::sync::Arc::new(std::sync::Mutex::new(None));
        let mut streak = None;
        let mut tasks = tokio::task::JoinSet::new();
        let status_lane = crate::serve_legs::LegStatus::new(handle);

        super::apply_leg_command(
            crate::serve_legs::LegCommand::Bind(addr),
            &mut tasks,
            &crate::LegShared {
                app: axum::Router::new(),
                shutdown: shutdown.clone(),
                console: crate::console::Console::noop(),
                status: status_lane.clone(),
            },
            &cell,
            &mut streak,
        )
        .await;
        assert_eq!(streak, Some(addr), "the bind really did fail");
        status_lane.flush_due(std::time::Instant::now() + crate::serve_legs::LEG_SETTLE_DWELL);

        svc.drain_requests(&mut engine);
        let status = drain_one_leg_status(&engine);
        assert_eq!(status.tone, dux_core::statusline::StatusTone::Warning);
        assert!(
            status.message.contains(&addr.to_string()),
            "the warning names the address that would not bind: {}",
            status.message
        );
    }

    /// The names a leg status marks for the web to draw as chips, each with
    /// whether its plain spelling quotes it.
    fn leg_status_names(status: &dux_core::engine::StatusUpdate) -> Vec<(&str, bool)> {
        status
            .segments
            .as_deref()
            .expect("the leg's sentence is built from parts")
            .iter()
            .filter_map(|segment| match segment {
                dux_core::prose::ProseSegment::Name { name, quoted } => {
                    Some((name.as_str(), *quoted))
                }
                dux_core::prose::ProseSegment::Text(_) => None,
            })
            .collect()
    }

    /// The one leg status on the lane, or a panic naming what came instead.
    fn drain_one_leg_status(engine: &dux_core::engine::Engine) -> dux_core::engine::StatusUpdate {
        let posted = engine.worker_rx.try_recv().expect("a status on the lane");
        let dux_core::worker::WorkerEvent::PollerStatus(status) = posted else {
            panic!("the leg's news rides the poller-status lane");
        };
        assert_eq!(
            status.key.as_deref(),
            Some(crate::serve_legs::TAILSCALE_LEG_KEY)
        );
        status
    }

    #[tokio::test]
    async fn an_unbind_ends_the_bind_failure_streak_so_a_flap_warns_again() {
        // The once-per-streak suppression exists for a port somebody else holds
        // forever. An interface that went away and came back is a new situation,
        // and its bind failure must be said out loud rather than swallowed by a
        // streak that predates the flap.
        let ts: std::net::SocketAddr = "100.64.0.5:8080".parse().unwrap();
        let shutdown =
            crate::serve_legs::ServeShutdown::for_watched(crate::serve_legs::LegWatch::Watched);
        let _leg = shutdown.register_leg(ts);
        let console = crate::console::Console::capture(dux_core::activity::ActivityRing::default());
        let cell = std::sync::Arc::new(std::sync::Mutex::new(Some(ts)));
        let mut streak = Some(ts);
        let mut tasks = tokio::task::JoinSet::new();

        super::apply_leg_command(
            crate::serve_legs::LegCommand::Unbind(ts),
            &mut tasks,
            &crate::LegShared {
                app: axum::Router::new(),
                shutdown: shutdown.clone(),
                console: console.clone(),
                status: crate::serve_legs::LegStatus::default(),
            },
            &cell,
            &mut streak,
        )
        .await;

        assert_eq!(*cell.lock().unwrap(), None, "nothing is bound there now");
        assert_eq!(
            streak, None,
            "the streak ends with the interface, so the next failure warns again"
        );
    }

    #[tokio::test]
    async fn a_best_effort_leg_that_died_on_its_own_is_bound_again_on_the_next_period() {
        // The uncovered twin of serve_legs' `a_failed_bind_is_retried_on_the_next_period`.
        // There the BIND failed; here the bind succeeded and the accept loop died
        // later, which is the routine case (the laptop suspended, tailscaled
        // stopped). The watcher compares against the "what is bound" cell, so a
        // death that leaves the cell naming the dead address makes every period
        // plan Nothing and the leg stays down until the interface itself flaps.
        let ts: std::net::SocketAddr = "100.64.0.5:8080".parse().unwrap();
        let shutdown =
            crate::serve_legs::ServeShutdown::for_watched(crate::serve_legs::LegWatch::Watched);
        let (leg_lane, own_lane) = shutdown.register_leg(ts);
        let console = crate::console::Console::capture(dux_core::activity::ActivityRing::default());

        // The leg's accept loop dies mid-run: exactly what `spawn_leg`'s
        // best-effort arm does, without the flakiness of forcing a real axum
        // accept loop to error.
        let mut legs = tokio::task::JoinSet::new();
        {
            let shutdown = shutdown.clone();
            let own_lane = own_lane.clone();
            legs.spawn(async move {
                let _ = shutdown.record_best_effort_failure(
                    ts,
                    &anyhow::anyhow!("the interface went away mid-serve"),
                    &own_lane,
                );
            });
        }

        let (control, mode_rx) = crate::serve_legs::TailscaleModeControl::new(
            tokio::runtime::Handle::current(),
            std::sync::Arc::new(std::sync::atomic::AtomicBool::new(true)),
            std::sync::Arc::new(std::sync::atomic::AtomicBool::new(true)),
        );
        let mut tailscale_loop = super::TailscaleLoop::new(
            TailscaleMode::Auto,
            crate::serve_legs::NoTailscaleFlag::Absent,
            Some("127.0.0.1:8080".parse().unwrap()),
            Some(ts),
            &control,
            std::sync::Arc::new(|| Err(dux_core::tailscale::TailscaleUnavailable::NoAddress)),
        );
        let commands_rx = tailscale_loop.take_leg_receiver();
        let bound_tailscale = tailscale_loop.bound_cell();
        let loop_task = tokio::spawn(super::run_serve_loop(
            legs,
            crate::LegShared {
                app: axum::Router::new(),
                shutdown: shutdown.clone(),
                console,
                status: crate::serve_legs::LegStatus::default(),
            },
            commands_rx,
            mode_rx,
            tailscale_loop,
        ));

        let cleared = tokio::time::timeout(std::time::Duration::from_secs(2), async {
            loop {
                if bound_tailscale
                    .lock()
                    .expect("the cell is not poisoned")
                    .is_none()
                {
                    return;
                }
                tokio::time::sleep(std::time::Duration::from_millis(5)).await;
            }
        })
        .await;
        assert!(
            cleared.is_ok(),
            "a leg that died must stop looking bound, or the watcher never asks for it again"
        );

        // Which is the whole point: the very next watch period, with the interface
        // still there, plans a fresh Bind rather than Nothing.
        let bound_now = *bound_tailscale.lock().expect("the cell is not poisoned");
        assert_eq!(
            crate::serve_legs::plan_leg_step(bound_now, Some(ts)),
            crate::serve_legs::LegStep::Bind(ts),
            "the next period must plan a re-bind"
        );

        drop(leg_lane);
        shutdown.trigger();
        tokio::time::timeout(std::time::Duration::from_secs(2), loop_task)
            .await
            .expect("a tripped lane must end the serve loop")
            .expect("the serve loop task joins");
    }

    #[test]
    fn flip_console_captures_into_the_shared_ring() {
        // The flip path builds its console from the shared ring; a client-connect
        // event on that console must land in the ring the status screen reads.
        let ring = dux_core::activity::ActivityRing::new(10);
        let console = crate::console::Console::capture(ring.clone());
        console.client_connected("10.0.0.7".parse().unwrap());
        assert_eq!(ring.snapshot().lines.len(), 1);
    }

    #[test]
    fn tailscale_bind_warning_names_addr_cause_and_both_remedies() {
        // The warning must name the busy address, the cause, and BOTH remedies
        // (stop the other process, or change the port) so an operator can act.
        let addr = "100.64.0.1:8080".parse().unwrap();
        let err = std::io::Error::new(std::io::ErrorKind::AddrInUse, "address already in use");
        let w = tailscale_bind_warning(addr, &err);
        assert!(w.contains("100.64.0.1:8080"), "must name the address: {w}");
        assert!(
            w.contains("address already in use"),
            "must name the cause: {w}"
        );
        assert!(
            w.contains("Stop that process"),
            "must offer the stop-the-process remedy: {w}"
        );
        assert!(
            w.contains("[server].port"),
            "must offer the change-the-port remedy: {w}"
        );
    }

    #[tokio::test]
    async fn bind_plan_addrs_drops_best_effort_failure_and_keeps_required() {
        // The real-world bug: a third-party process holds the best-effort
        // (Tailscale) address while the required (loopback) address is free. The
        // bind must SUCCEED on the required leg, DROP the failed best-effort leg,
        // and return a warning naming it. host-only-from-bound is the caller's
        // concern; here we prove the bound set excludes the failed address.
        //
        // A second loopback address stands in for the Tailscale IP: 127.0.0.2
        // on Linux (all of 127.0.0.0/8 is loopback there), IPv6 loopback on
        // macOS (which configures only 127.0.0.1 of that range). It is held on
        // an ephemeral port for the whole test so the leg is genuinely busy.
        // The bind-failure path doesn't care that it's not a real Tailscale
        // address, only that the entry is best-effort.
        let second_loopback = if cfg!(target_os = "macos") {
            "[::1]:0"
        } else {
            "127.0.0.2:0"
        };
        let held = std::net::TcpListener::bind(second_loopback).expect("hold a best-effort addr");
        let held_addr = held.local_addr().expect("held addr");

        // The required leg asks for port 0 and lets the KERNEL pick a free port
        // at bind time. Probe-binding, reading the port back and dropping the
        // listener would hand the port to the whole machine for the length of
        // the gap and race anything else wanting an ephemeral port
        // (`dead_base_url()` in `crates/dux-core/tests/release_notes_fetch.rs`
        // avoids the same race). Port 0 closes the window entirely: there is no
        // moment where the port is free and unclaimed.
        let required_addr: std::net::SocketAddr =
            "127.0.0.1:0".parse().expect("a literal loopback addr");

        let plan = vec![
            PlanAddr::required(required_addr),
            PlanAddr::best_effort(held_addr),
        ];
        let (bound, warnings) = bind_plan_addrs(&plan)
            .await
            .expect("a busy best-effort leg must not fail the serve");

        assert_eq!(bound.len(), 1, "only the required leg binds");
        assert_eq!(
            bound[0].addr, required_addr,
            "the bound leg is the required one"
        );
        // `BoundListener::addr` echoes what was ASKED for, so with port 0 the
        // assertion above cannot tell a real listener from a recorded intention.
        // The listener's own address is the proof that a port was actually taken.
        let listening_on = bound[0].listener.local_addr().expect("a bound listener");
        assert_eq!(listening_on.ip(), required_addr.ip());
        assert_ne!(
            listening_on.port(),
            0,
            "the kernel assigned a real port to the required leg"
        );
        assert!(
            bound.iter().all(|b| b.addr.ip().is_loopback()),
            "every bound addr is loopback → host-only"
        );
        assert_eq!(
            warnings.len(),
            1,
            "exactly one best-effort warning: {warnings:?}"
        );
        assert!(
            warnings[0].contains(&held_addr.to_string()),
            "the warning names the busy best-effort address: {}",
            warnings[0]
        );
    }

    #[tokio::test]
    async fn bind_plan_addrs_required_failure_is_fatal_and_names_the_addr() {
        // A REQUIRED address that is already held must FAIL the whole bind with the
        // address in the error message (the operator named this address).
        // dux.log also gets a logger::error (not asserted here
        // because the test logger is process-global; the message text is the
        // contract we pin).
        let held = std::net::TcpListener::bind("127.0.0.1:0").expect("hold a required addr");
        let held_addr = held.local_addr().expect("held addr");

        let plan = vec![PlanAddr::required(held_addr)];
        let err = bind_plan_addrs(&plan)
            .await
            .expect_err("a busy required address must be fatal");
        let text = format!("{err:#}");
        assert!(
            text.contains("could not bind the listen address")
                && text.contains(&held_addr.to_string()),
            "the fatal error must name the busy required address: {text}"
        );
    }

    #[tokio::test]
    async fn bind_plan_addrs_a_taken_ipv6_loopback_is_fatal_and_names_it() {
        let held = match std::net::TcpListener::bind("[::1]:0") {
            Ok(held) => held,
            Err(err) if dux_core::config::ipv6_unavailable(&err) => return,
            Err(err) => panic!("hold [::1]: {err}"),
        };
        let port = held.local_addr().expect("held addr").port();

        let err = bind_plan_addrs(&[PlanAddr::ipv6_loopback(port)])
            .await
            .expect_err("a program on [::1] must stop the serve");
        let text = format!("{err:#}");
        assert!(text.contains(&format!("[::1]:{port}")), "{text}");
    }

    // ── One log, two surfaces ──────────────────────────────────────────────

    /// Everything a serve says over its life, in the order a run says it: the
    /// warnings raised before binding, the banner, a client, its requests, a
    /// Tailscale leg arriving and failing, and the shutdown. Driven through the
    /// same calls `run_plain_http` and `serve_with_engine` make.
    fn a_whole_run(console: &crate::console::Console) {
        let notes = [
            "Tailscale not detected (the tailscale CLI is not installed), so dux is serving on \
             loopback only for now."
                .to_string(),
        ];
        for warning in &notes {
            console.warn(warning);
        }
        let bind_warning = tailscale_bind_warning(
            addr("100.64.0.1:3890"),
            &std::io::Error::new(std::io::ErrorKind::AddrInUse, "address already in use"),
        );
        console.banner(&super::serve_banner(
            "v1.2.3",
            &[(addr("127.0.0.1:3890"), true)],
            &[bind_warning],
            TailscaleMode::Auto,
            crate::TailscaleDetection::Found,
            &dux_core::config::ServerAuthConfig::default(),
        ));
        let ip: std::net::IpAddr = "127.0.0.1".parse().unwrap();
        console.client_connected(ip);
        console.access("GET", "/api/v1/build", 200, 3);
        console.access("GET", "/nope", 404, 1);
        console.leg_changed("Tailscale address 100.64.0.1:3890 is serving again.");
        console.bind_degraded("the Tailscale listener on 100.64.0.1:3890 stopped serving: gone");
        console.client_disconnected(ip);
        console.info(&dux_core::engine::format_shutdown_start(
            1,
            0,
            std::time::Duration::from_secs(30),
        ));
        console.error(super::FORCE_EXIT_MESSAGE);
    }

    /// The user asked for the two logs to match completely: `dux server`'s stdout
    /// (colors stripped) and the flip's viewer must hold the same lines, word for
    /// word, for the same run.
    #[test]
    fn dux_server_and_the_flip_log_the_same_lines_for_the_same_run() {
        let (stdout, sink) =
            crate::console::Console::test_capture(crate::console::Coloring::Colored);
        let ring = dux_core::activity::ActivityRing::new(1000);
        let flip = crate::console::Console::test_ring_capture(ring.clone());
        a_whole_run(&stdout);
        a_whole_run(&flip);

        let printed: Vec<String> = sink
            .contents()
            .lines()
            .map(crate::console::strip_ansi)
            .collect();
        let viewed: Vec<String> = ring
            .snapshot()
            .lines
            .iter()
            .map(dux_core::serve_log::LogLine::text)
            .collect();
        assert_eq!(printed, viewed);

        // And the run really said everything it should: the startup warning,
        // the banner with its bind-failure and waiting rows, the access log.
        let joined = viewed.join("\n");
        for expected in [
            "12:00:00 \u{26a0} Tailscale not detected",
            "dux v1.2.3  plain HTTP",
            "  \u{279c} Local (loopback): http://127.0.0.1:3890",
            "  \u{26a0} could not bind the Tailscale address 100.64.0.1:3890",
            "  \u{26a0} Tailscale: the interface is here, but its address would not bind",
            "12:00:00 GET /api/v1/build 200 3ms",
            "12:00:00 \u{279c} client connected from 127.0.0.1",
            "12:00:00 \u{279c} Requesting 1 agent and 0 terminals to gracefully shut down",
            "12:00:00 \u{2717} second interrupt received during shutdown",
        ] {
            assert!(
                joined.contains(expected),
                "missing {expected:?} in:\n{joined}"
            );
        }
    }

    #[test]
    fn the_banner_waits_for_the_interface_when_no_address_was_detected() {
        let banner = super::serve_banner(
            "v1",
            &[(addr("127.0.0.1:3890"), true)],
            &[],
            TailscaleMode::Auto,
            crate::TailscaleDetection::NotFound,
            &dux_core::config::ServerAuthConfig::default(),
        );
        assert!(
            banner
                .warnings
                .iter()
                .any(|w| w.starts_with("Tailscale: waiting for the interface")),
            "{banner:?}"
        );
        assert_eq!(
            banner.security_note,
            Some(super::safety_note_tailnet_watched(
                &dux_core::config::ServerAuthConfig::default()
            ))
        );
    }

    #[test]
    fn the_banner_labels_a_bound_tailscale_leg_and_waits_for_nothing() {
        let banner = super::serve_banner(
            "v1",
            &[
                (addr("127.0.0.1:3890"), true),
                (addr("100.64.0.1:3890"), false),
            ],
            &[],
            TailscaleMode::Yes,
            crate::TailscaleDetection::Found,
            &dux_core::config::ServerAuthConfig::default(),
        );
        let labels: Vec<&str> = banner.listeners.iter().map(|l| l.label.as_str()).collect();
        assert_eq!(labels, vec!["Local (loopback)", "Tailscale"]);
        assert!(!banner.warnings.iter().any(|w| w.contains("waiting")));
        assert_eq!(
            banner.security_note,
            Some(super::safety_note_tailnet(
                &dux_core::config::ServerAuthConfig::default()
            ))
        );
    }

    // ── A second stop signal ──────────────────────────────────────────────

    /// In the flip, a second Ctrl-C mid-shutdown gives the terminal back BEFORE
    /// the process exits (an exit runs no destructor, so nothing else would),
    /// and logs the same line `dux server` prints.
    #[test]
    fn a_forced_exit_restores_the_terminal_before_exiting() {
        let ring = dux_core::activity::ActivityRing::new(10);
        let console = crate::console::Console::test_ring_capture(ring.clone());
        let events = std::sync::Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
        let restore: super::RestoreTerminal = {
            let events = std::sync::Arc::clone(&events);
            std::sync::Arc::new(move || events.lock().unwrap().push("restore".to_string()))
        };
        let quit = settled_quit();
        let force = super::ForceExit::new(console, Some(restore), quit);
        force.run(|code| events.lock().unwrap().push(format!("exit {code}")));
        assert_eq!(
            *events.lock().unwrap(),
            vec!["restore".to_string(), "exit 130".to_string()]
        );
        let lines: Vec<String> = ring
            .snapshot()
            .lines
            .iter()
            .map(dux_core::serve_log::LogLine::text)
            .collect();
        assert_eq!(
            lines,
            vec![format!("12:00:00 \u{2717} {}", super::FORCE_EXIT_MESSAGE)]
        );
    }

    /// In `dux server`, the line is on stdout before the exit: the console is
    /// flushed first, so the writer thread cannot lose it.
    /// The hatch has to exit even when stdout has stopped draining (`dux server
    /// | less` that nobody is reading): its flush is bounded.
    #[test]
    fn a_forced_exit_exits_even_when_stdout_is_stuck() {
        let console = crate::console::Console::test_stuck_writer();
        let force = super::ForceExit::new(console, None, settled_quit());
        let (exited_tx, exited_rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            force.run(|code| {
                let _ = exited_tx.send(code);
            });
        });
        assert_eq!(
            exited_rx.recv_timeout(std::time::Duration::from_secs(10)),
            Ok(130)
        );
    }

    /// A start that fails while loading still shows what it had to warn about
    /// (the non-loopback alarm among them), on stderr.
    #[test]
    fn a_failed_bootstrap_still_prints_the_startup_warnings() {
        let tmp = dux_core::test_scratch::ScratchDir::new();
        let file_root = tmp.path().join("not-a-dir");
        std::fs::write(&file_root, "x").unwrap();
        let paths = crate::test_support::test_paths(&file_root);
        let mut err = Vec::new();
        let result = super::bootstrap_or_report(
            &paths,
            &[
                // Printed to stderr before anything loaded: not again.
                super::StartupWarning {
                    text: "dux is binding 0.0.0.0:3890, a non-loopback address".to_string(),
                    already_on_stderr: true,
                },
                super::StartupWarning {
                    text: "Tailscale not detected.".to_string(),
                    already_on_stderr: false,
                },
            ],
            &mut err,
        );
        assert!(result.is_err());
        assert_eq!(
            String::from_utf8(err).unwrap(),
            "WARNING: Tailscale not detected.\n",
            "the alarm is on stderr once, from before the load"
        );
    }

    /// A quit force with no wind-down under way, so a forced exit does not wait.
    fn settled_quit() -> std::sync::Arc<super::QuitForce> {
        std::sync::Arc::new(super::QuitForce::default())
    }

    /// Both modes wind their children down through one function, so a forced
    /// quit logs the same lines in both: the start, the force line at the
    /// moment it was asked for, then the result saying what was force-closed
    /// (a warning, since something did not stop in time).
    #[test]
    fn a_forced_quit_logs_the_same_lines_in_either_mode() {
        let tmp = dux_core::test_scratch::ScratchDir::new();
        let root = tmp.path().to_path_buf();
        let paths = crate::test_support::test_paths(&root);
        std::fs::create_dir_all(&paths.worktrees_root).unwrap();
        let mut engine = crate::test_support::bootstrap_test_engine(&paths).expect("engine");
        engine.config.terminal.command = "sh".to_string();
        engine.config.terminal.args = vec![
            "-c".to_string(),
            "trap '' TERM HUP; exec sleep 120".to_string(),
        ];
        engine
            .create_standalone_terminal(24, 80)
            .expect("a terminal to wind down");
        // Let the shell install its trap before the SIGTERM arrives.
        std::thread::sleep(std::time::Duration::from_millis(500));
        let ring = dux_core::activity::ActivityRing::new(100);
        let console = crate::console::Console::test_ring_capture(ring.clone());
        let quit = std::sync::Arc::new(super::QuitForce::default());
        {
            let quit = std::sync::Arc::clone(&quit);
            let console = console.clone();
            std::thread::spawn(move || {
                std::thread::sleep(std::time::Duration::from_millis(300));
                assert!(quit.request(&console), "the first ask logs the line");
                assert!(!quit.request(&console), "a second ask logs nothing");
            });
        }
        let started = std::time::Instant::now();
        let report = super::wind_down_children(
            &mut engine,
            &console,
            std::time::Duration::from_secs(60),
            &quit,
            |_| {},
            || {},
        )
        .expect("there was a child to wind down");
        assert!(started.elapsed() < std::time::Duration::from_secs(20));
        assert!(report.timed_out, "{report:?}");
        let lines: Vec<String> = ring
            .snapshot()
            .lines
            .iter()
            .map(dux_core::serve_log::LogLine::text)
            .collect();
        assert_eq!(lines.len(), 3, "{lines:?}");
        assert!(lines[0].starts_with("12:00:00 \u{279c} Requesting 0 agents and 1 terminal"));
        assert_eq!(
            lines[1],
            format!("12:00:00 \u{2717} {}", super::FORCE_EXIT_MESSAGE)
        );
        assert!(
            lines[2].starts_with("12:00:00 \u{26a0} 0 agents and 0 terminals exited"),
            "{}",
            lines[2]
        );
    }

    /// A quit with nothing open but a terminal a person closed says on the
    /// console that it waits for it, and waits.
    #[test]
    fn a_wind_down_with_only_a_closing_terminal_says_it_waits_for_it() {
        let tmp = dux_core::test_scratch::ScratchDir::new();
        let paths = crate::test_support::test_paths(tmp.path());
        std::fs::create_dir_all(&paths.worktrees_root).unwrap();
        let mut engine = crate::test_support::bootstrap_test_engine(&paths).expect("engine");
        engine.config.terminal.command = "sh".to_string();
        engine.config.terminal.args = vec![
            "-c".to_string(),
            "trap '' TERM HUP INT; echo ready; while :; do sleep 1; done".to_string(),
        ];
        let (id, _) = engine
            .create_standalone_terminal(24, 80)
            .expect("a terminal to close");
        let ready_by = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while !engine.companion_terminals[&id].client.has_output() {
            assert!(
                std::time::Instant::now() < ready_by,
                "the shell never printed"
            );
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        engine
            .apply(dux_core::engine::Command::DeleteTerminal {
                terminal_id: id,
                force: false,
            })
            .expect("closed");
        let ring = dux_core::activity::ActivityRing::new(100);
        let console = crate::console::Console::test_ring_capture(ring.clone());
        let quit = std::sync::Arc::new(super::QuitForce::default());
        let grace = std::time::Duration::from_millis(400);

        let started = std::time::Instant::now();
        let report = super::wind_down_children(&mut engine, &console, grace, &quit, |_| {}, || {});

        assert!(started.elapsed() >= grace, "the quit did not wait");
        assert!(report.is_none(), "a closing terminal is counted nowhere");
        console.flush();
        let lines: Vec<String> = ring
            .snapshot()
            .lines
            .iter()
            .map(dux_core::serve_log::LogLine::text)
            .collect();
        let said = dux_core::engine::format_closing_wait_start(
            dux_core::engine::ClosingLeft {
                terminals: 1,
                tabs: 0,
            },
            grace,
        );
        assert!(lines.iter().any(|line| line.ends_with(&said)), "{lines:?}");
    }

    /// A quit with no agent or terminal running still finishes the worktree
    /// removals a delete started, as it does when something is running.
    #[test]
    fn a_wind_down_with_nothing_running_finishes_the_removals_in_flight() {
        let tmp = dux_core::test_scratch::ScratchDir::new();
        let paths = crate::test_support::test_paths(tmp.path());
        std::fs::create_dir_all(&paths.worktrees_root).unwrap();
        let mut engine = crate::test_support::bootstrap_test_engine(&paths).expect("engine");
        let finished = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let worker_finished = std::sync::Arc::clone(&finished);
        engine.removal_workers.push(std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(400));
            worker_finished.store(true, std::sync::atomic::Ordering::SeqCst);
        }));
        let (console, _sink) =
            crate::console::Console::test_capture(crate::console::Coloring::Plain);
        let quit = std::sync::Arc::new(super::QuitForce::default());

        let report = super::wind_down_children(
            &mut engine,
            &console,
            std::time::Duration::from_secs(5),
            &quit,
            |_| {},
            || {},
        );

        assert!(report.is_none(), "nothing was running to report on");
        assert!(
            finished.load(std::sync::atomic::Ordering::SeqCst),
            "the wind-down returned while a worktree removal was still running"
        );
    }

    /// What a wind-down said and did while a worktree removal was still running.
    struct RemovalWaitRun {
        console_lines: Vec<String>,
        status_lines: Vec<String>,
        waits: usize,
        quit_started: bool,
        elapsed: std::time::Duration,
    }

    /// Winds `engine` down with a removal worker that runs for `removal`,
    /// recording the console, the status and the turns the wait gave its caller.
    /// A second interrupt arrives after `interrupt_after` when that is given.
    fn wind_down_over_a_removal(
        engine: &mut dux_core::engine::Engine,
        removal: std::time::Duration,
        interrupt_after: Option<std::time::Duration>,
    ) -> RemovalWaitRun {
        engine
            .removal_workers
            .push(std::thread::spawn(move || std::thread::sleep(removal)));
        let ring = dux_core::activity::ActivityRing::new(100);
        let console = crate::console::Console::test_ring_capture(ring.clone());
        let quit = std::sync::Arc::new(super::QuitForce::default());
        if let Some(after) = interrupt_after {
            let (console, quit) = (console.clone(), std::sync::Arc::clone(&quit));
            std::thread::spawn(move || {
                std::thread::sleep(after);
                quit.request(&console);
            });
        }
        let mut status_lines = Vec::new();
        let mut waits = 0;
        let started = std::time::Instant::now();
        super::wind_down_children(
            engine,
            &console,
            std::time::Duration::from_secs(10),
            &quit,
            |line| status_lines.push(line.to_string()),
            || waits += 1,
        );
        let elapsed = started.elapsed();
        console.flush();
        RemovalWaitRun {
            console_lines: ring
                .snapshot()
                .lines
                .iter()
                .map(dux_core::serve_log::LogLine::text)
                .collect(),
            status_lines,
            waits,
            quit_started: quit.is_started(),
            elapsed,
        }
    }

    /// A removal that outlasts the children's stop.
    fn wind_down_over_a_slow_removal(engine: &mut dux_core::engine::Engine) -> RemovalWaitRun {
        wind_down_over_a_removal(engine, std::time::Duration::from_millis(800), None)
    }

    fn says_it_waits_for_removals(lines: &[String]) -> bool {
        lines
            .iter()
            .any(|line| line.contains("worktree removal") && line.contains("before quitting"))
    }

    /// A quit with nothing running that waits for a worktree removal says so on
    /// the console and the status, gives the status screen a turn on every pass
    /// of the wait, and counts as a wind-down under way for a second interrupt.
    #[test]
    fn a_wait_for_removals_with_nothing_running_is_announced_and_pumped() {
        let tmp = dux_core::test_scratch::ScratchDir::new();
        let paths = crate::test_support::test_paths(tmp.path());
        std::fs::create_dir_all(&paths.worktrees_root).unwrap();
        let mut engine = crate::test_support::bootstrap_test_engine(&paths).expect("engine");

        let run = wind_down_over_a_slow_removal(&mut engine);

        assert!(
            says_it_waits_for_removals(&run.console_lines),
            "{:?}",
            run.console_lines
        );
        assert!(
            says_it_waits_for_removals(&run.status_lines),
            "{:?}",
            run.status_lines
        );
        assert!(
            run.waits >= 5,
            "the wait for the removals gave its caller {} turns in 800 ms",
            run.waits
        );
        assert!(run.quit_started, "a second interrupt would exit at once");
    }

    /// The same after the children have stopped: the wait for the removals comes
    /// after the result line of the children, and says what it is waiting for.
    #[test]
    fn a_wait_for_removals_after_the_children_stopped_is_announced_and_pumped() {
        let tmp = dux_core::test_scratch::ScratchDir::new();
        let paths = crate::test_support::test_paths(tmp.path());
        std::fs::create_dir_all(&paths.worktrees_root).unwrap();
        let mut engine = crate::test_support::bootstrap_test_engine(&paths).expect("engine");
        engine.config.terminal.command = "sh".to_string();
        engine.config.terminal.args = vec!["-c".to_string(), "exec sleep 120".to_string()];
        engine
            .create_standalone_terminal(24, 80)
            .expect("a terminal to wind down");

        let run = wind_down_over_a_slow_removal(&mut engine);

        let wait_at = run
            .console_lines
            .iter()
            .position(|line| line.contains("before quitting"))
            .unwrap_or_else(|| panic!("no wait sentence in {:?}", run.console_lines));
        let result_at = run
            .console_lines
            .iter()
            .position(|line| line.contains("exited"))
            .unwrap_or_else(|| panic!("no result line in {:?}", run.console_lines));
        assert!(result_at < wait_at, "{:?}", run.console_lines);
        assert!(
            says_it_waits_for_removals(&run.status_lines),
            "{:?}",
            run.status_lines
        );
        assert!(
            run.waits >= 5,
            "the wait for the removals gave its caller {} turns in 800 ms",
            run.waits
        );
        assert!(run.quit_started);
    }

    /// A second interrupt during the wait for the removals cuts it short, and the
    /// wind-down ends with the sentence that says removals are left for the next
    /// start.
    #[test]
    fn a_second_interrupt_cuts_the_removal_wait_short() {
        let tmp = dux_core::test_scratch::ScratchDir::new();
        let paths = crate::test_support::test_paths(tmp.path());
        std::fs::create_dir_all(&paths.worktrees_root).unwrap();
        let mut engine = crate::test_support::bootstrap_test_engine(&paths).expect("engine");

        let run = wind_down_over_a_removal(
            &mut engine,
            std::time::Duration::from_secs(8),
            Some(std::time::Duration::from_millis(300)),
        );

        assert!(
            says_it_waits_for_removals(&run.status_lines),
            "{:?}",
            run.status_lines
        );
        assert!(
            run.elapsed < std::time::Duration::from_secs(4),
            "the interrupt did not cut the wait short: {:?}",
            run.elapsed
        );
        assert!(
            run.status_lines
                .last()
                .is_some_and(|line| line.contains("unfinished")),
            "the status does not end with the unfinished sentence: {:?}",
            run.status_lines
        );
        assert!(
            run.console_lines
                .last()
                .is_some_and(|line| line.contains("unfinished")),
            "the console does not end with the unfinished sentence: {:?}",
            run.console_lines
        );
    }

    /// In the flip a forced quit wins over a serve that also failed: the process
    /// still exits 130 with the force line, and the failure goes to `dux.log`.
    #[test]
    fn a_forced_quit_wins_over_a_serve_error() {
        assert!(matches!(
            super::flip_outcome(
                super::ServerExit::ForceQuit(super::ForceQuitHandle::default()),
                Some(anyhow::anyhow!("boom"))
            ),
            Ok(super::ServerExit::ForceQuit(_))
        ));
        assert!(
            super::flip_outcome(
                super::ServerExit::QuitProcess,
                Some(anyhow::anyhow!("boom"))
            )
            .is_err()
        );
        assert!(matches!(
            super::flip_outcome(super::ServerExit::ReturnToTui, None),
            Ok(super::ServerExit::ReturnToTui)
        ));
    }

    /// A forced exit waits for the children to be killed, but never for long:
    /// when nothing settles (the shutdown never started), it exits anyway.
    #[test]
    fn a_forced_exit_does_not_wait_forever_for_the_children() {
        let (console, _sink) =
            crate::console::Console::test_capture(crate::console::Coloring::Plain);
        let quit = std::sync::Arc::new(super::QuitForce::default());
        // The wind-down started and never finished.
        quit.start();
        let force = super::ForceExit::new(console, None, quit)
            .with_settle_bound(std::time::Duration::from_millis(200));
        let started = std::time::Instant::now();
        let mut code = None;
        force.run(|c| code = Some(c));
        assert_eq!(code, Some(130));
        assert!(started.elapsed() < std::time::Duration::from_secs(5));
    }

    /// A second Ctrl-c before anything is
    /// being wound down does not sit out the settle bound.
    #[test]
    fn a_second_ctrl_c_before_the_wind_down_exits_at_once() {
        let (console, _sink) =
            crate::console::Console::test_capture(crate::console::Coloring::Plain);
        let quit = std::sync::Arc::new(super::QuitForce::default());
        let force = super::ForceExit::new(console, None, quit)
            .with_settle_bound(std::time::Duration::from_secs(10));
        let started = std::time::Instant::now();
        let mut code = None;
        force.run(|c| code = Some(c));
        assert_eq!(code, Some(130));
        assert!(
            started.elapsed() < std::time::Duration::from_secs(3),
            "took {:?}",
            started.elapsed()
        );
    }

    /// Exiting after a forced quit drops the engine first, so a config write
    /// still queued (a lazy save) lands on disk rather than dying with the
    /// process.
    #[test]
    fn a_forced_quit_lets_pending_config_writes_land() {
        let tmp = dux_core::test_scratch::ScratchDir::new();
        let root = tmp.path().to_path_buf();
        let paths = crate::test_support::test_paths(&root);
        std::fs::create_dir_all(&paths.worktrees_root).unwrap();
        let engine = crate::test_support::bootstrap_test_engine(&paths).expect("engine");
        let mut config = engine.config.clone();
        config.server.port = 4567;
        engine.config_writer.save_lazy(config);
        let mut code = None;
        let handle = super::ForceQuitHandle::default();
        super::finish_forced_quit(engine, &handle, |c| code = Some(c));
        assert_eq!(code, Some(130));
        let saved = std::fs::read_to_string(&paths.config_path).expect("config written");
        assert!(saved.contains("port = 4567"), "{saved}");
    }

    /// When the signal hatch already took the exit (the owner was too slow),
    /// the owner still drops the engine but never calls exit a second time.
    #[test]
    fn the_flip_owner_leaves_the_exit_to_a_hatch_that_took_it() {
        let tmp = dux_core::test_scratch::ScratchDir::new();
        let root = tmp.path().to_path_buf();
        let paths = crate::test_support::test_paths(&root);
        std::fs::create_dir_all(&paths.worktrees_root).unwrap();
        let engine = crate::test_support::bootstrap_test_engine(&paths).expect("engine");
        let handle = super::ForceQuitHandle::default();
        assert!(handle.0.claim_exit(), "the hatch claims first");
        let mut code = None;
        super::finish_forced_quit(engine, &handle, |c| code = Some(c));
        assert_eq!(code, None, "only one thread exits");
    }

    /// A second stop signal while the wind-down runs hands the exit to the
    /// engine's owner, which drops the engine (flushing config writes) and
    /// exits 130; the hatch exits only if the owner does not get there in time.
    #[test]
    fn a_second_signal_during_the_wind_down_hands_the_exit_to_the_owner() {
        let (console, _sink) =
            crate::console::Console::test_capture(crate::console::Coloring::Plain);
        let quit = std::sync::Arc::new(super::QuitForce::default());
        quit.start();
        let events = std::sync::Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
        let owner = {
            let quit = std::sync::Arc::clone(&quit);
            let events = std::sync::Arc::clone(&events);
            std::thread::spawn(move || {
                std::thread::sleep(std::time::Duration::from_millis(100));
                if quit.claim_exit() {
                    events.lock().unwrap().push("owner exits 130".to_string());
                }
            })
        };
        let force = super::ForceExit::new(console, None, quit)
            .with_settle_bound(std::time::Duration::from_secs(5));
        force.run(|c| events.lock().unwrap().push(format!("hatch exits {c}")));
        owner.join().unwrap();
        assert_eq!(*events.lock().unwrap(), vec!["owner exits 130".to_string()]);
    }

    /// The hatch waits for the owner on a thread of its own, never on a runtime
    /// worker: in the flip the owner's way out tears that runtime down (bounded
    /// at 2 s), and a worker parked in the hatch's wait would eat that budget
    /// and leave the owner late.
    #[test]
    fn the_hatch_does_not_hold_the_runtime_while_it_waits() {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .enable_all()
            .build()
            .unwrap();
        let (console, _sink) =
            crate::console::Console::test_capture(crate::console::Coloring::Plain);
        let quit = std::sync::Arc::new(super::QuitForce::default());
        quit.start();
        let force = super::ForceExit::new(console, None, std::sync::Arc::clone(&quit))
            .with_settle_bound(std::time::Duration::from_secs(5));
        let (exited_tx, exited_rx) = std::sync::mpsc::channel();
        runtime.spawn(async move {
            super::fire_force_exit(force, move |code| {
                let _ = exited_tx.send(code);
            });
        });
        // Let the hatch get into its wait.
        std::thread::sleep(std::time::Duration::from_millis(200));
        let started = std::time::Instant::now();
        runtime.shutdown_timeout(std::time::Duration::from_secs(2));
        assert!(
            started.elapsed() < std::time::Duration::from_millis(500),
            "the runtime tore down in {:?}",
            started.elapsed()
        );
        // The owner gets there well inside the bound and takes the exit.
        assert!(quit.claim_exit());
        assert!(
            exited_rx
                .recv_timeout(std::time::Duration::from_secs(10))
                .is_err(),
            "the hatch saw the owner take the exit and did not exit too"
        );
    }

    /// `dux server`'s owner side of that hand-over: after the engine thread
    /// has run the forced wind-down it is joined (so the engine is dropped and
    /// its queued config writes land) before the process exits 130.
    #[tokio::test(flavor = "multi_thread")]
    async fn dux_server_drops_its_engine_before_a_forced_exit() {
        let tmp = dux_core::test_scratch::ScratchDir::new();
        let root = tmp.path().to_path_buf();
        let paths = crate::test_support::test_paths(&root);
        std::fs::create_dir_all(&paths.worktrees_root).unwrap();
        let engine = crate::test_support::bootstrap_test_engine(&paths).expect("engine");
        let mut config = engine.config.clone();
        config.server.port = 4568;
        engine.config_writer.save_lazy(config);
        let (console, _sink) =
            crate::console::Console::test_capture(crate::console::Coloring::Plain);
        let quit = std::sync::Arc::new(super::QuitForce::default());
        let (handle, join) = crate::engine_actor::spawn_engine_thread_with_console(
            engine,
            console.clone(),
            std::sync::Arc::clone(&quit),
        );
        quit.request(&console);
        handle.shutdown().await;
        drop(handle);
        let outcome = tokio::task::spawn_blocking({
            let quit = std::sync::Arc::clone(&quit);
            move || {
                super::finish_engine_thread(
                    join,
                    &quit,
                    &console,
                    std::time::Duration::from_secs(5),
                )
            }
        })
        .await
        .unwrap();
        assert_eq!(outcome, super::OwnerExit::Forced);
        let saved = std::fs::read_to_string(&paths.config_path).expect("config written");
        assert!(saved.contains("port = 4568"), "{saved}");
    }

    /// An engine thread that panicked is named in `dux.log` instead of being
    /// dropped with its handle and its cause.
    #[test]
    fn a_panicking_engine_thread_is_logged() {
        let (console, _sink) =
            crate::console::Console::test_capture(crate::console::Coloring::Plain);
        let quit = std::sync::Arc::new(super::QuitForce::default());
        let join = std::thread::spawn(|| panic!("the engine blew up"));
        let (outcome, lines) = dux_core::logger::capture_for_test(|| {
            super::finish_engine_thread(join, &quit, &console, std::time::Duration::from_secs(5))
        });
        assert_eq!(outcome, super::OwnerExit::Normal);
        assert!(
            lines
                .iter()
                .any(|line| line.contains("engine thread panicked")
                    && line.contains("the engine blew up")),
            "{lines:?}"
        );
    }

    /// An engine thread that outlives its bound is named in `dux.log`, with
    /// what may not have landed because of it.
    #[test]
    fn an_engine_thread_that_misses_its_bound_is_logged() {
        let (console, _sink) =
            crate::console::Console::test_capture(crate::console::Coloring::Plain);
        let quit = std::sync::Arc::new(super::QuitForce::default());
        let (release, held) = std::sync::mpsc::channel::<()>();
        let join = std::thread::spawn(move || {
            let _ = held.recv();
        });
        let (outcome, lines) = dux_core::logger::capture_for_test(|| {
            super::finish_engine_thread(join, &quit, &console, std::time::Duration::from_millis(50))
        });
        drop(release);
        assert_eq!(outcome, super::OwnerExit::Normal);
        assert!(
            lines.iter().any(|line| line.contains("did not finish")),
            "{lines:?}"
        );
    }

    /// Lines logged before an early failure (the runtime refusing to build)
    /// still reach stdout: the flush covers every way out.
    #[test]
    fn an_early_failure_still_flushes_what_was_logged() {
        let (console, sink) =
            crate::console::Console::test_capture(crate::console::Coloring::Plain);
        let result: anyhow::Result<()> = super::flushing(&console, || {
            console.warn("a startup warning");
            Err(anyhow::anyhow!("the runtime would not build"))
        });
        assert!(result.is_err());
        assert!(sink.raw_contents().contains("a startup warning"));
    }

    #[test]
    fn a_forced_exit_flushes_the_console_before_exiting() {
        let (console, sink) =
            crate::console::Console::test_capture(crate::console::Coloring::Plain);
        let force = super::ForceExit::new(console, None, settled_quit());
        let printed_at_exit = std::sync::Arc::new(std::sync::Mutex::new(String::new()));
        force.run(|_| {
            // Read straight from the buffer, without the test's own barrier,
            // so only the run's own flush can have put the line there.
            *printed_at_exit.lock().unwrap() = sink.raw_contents();
        });
        assert_eq!(
            *printed_at_exit.lock().unwrap(),
            format!("12:00:00 error {}\n", super::FORCE_EXIT_MESSAGE)
        );
    }

    /// `dux server`'s console keeps `server.log` beside printing, at the path
    /// `[server] log_path` names.
    #[test]
    fn dux_servers_console_also_writes_the_server_log() {
        let dir = dux_core::test_scratch::ScratchDir::new();
        let mut config = dux_core::config::Config::default();
        config.server.log_path = "logs/web.log".to_string();
        let (console, access_log) =
            super::build_console(&config, &crate::test_support::test_paths(dir.path()));
        assert_eq!(access_log, crate::server::AccessLog::On);
        console.error("listener lost");
        console.flush();
        let written = std::fs::read_to_string(dir.path().join("logs/web.log")).unwrap();
        let line = written.lines().next().expect("one line");
        let (stamp, rest) = line.split_once(' ').expect("a dated line");
        chrono::DateTime::parse_from_rfc3339(stamp).expect("an RFC 3339 date");
        assert_eq!(&rest[9..], "error listener lost", "{written}");
    }

    /// A log dux cannot open costs the file, not the serve.
    #[test]
    fn a_server_log_that_cannot_be_opened_does_not_stop_the_serve() {
        let dir = dux_core::test_scratch::ScratchDir::new();
        let blocker = dir.path().join("blocker");
        std::fs::write(&blocker, "a file where the log's folder should be").unwrap();
        let mut config = dux_core::config::Config::default();
        config.server.log_path = blocker.join("server.log").to_string_lossy().into_owned();
        assert!(
            super::open_server_log(&config, &crate::test_support::test_paths(dir.path())).is_none()
        );
        let (console, _) =
            super::build_console(&config, &crate::test_support::test_paths(dir.path()));
        console.info("still printing");
        console.flush();
    }

    // ── Startup banner builders ────────────────────────────────────────────

    fn addr(s: &str) -> std::net::SocketAddr {
        s.parse().unwrap()
    }

    #[test]
    fn reachability_worst_wins_across_legs() {
        // Loopback-only.
        assert_eq!(
            reachability(&[(addr("127.0.0.1:8080"), true)]),
            Reachability::LoopbackOnly
        );
        // A best-effort non-loopback leg → Tailscale.
        assert_eq!(
            reachability(&[
                (addr("127.0.0.1:8080"), true),
                (addr("100.64.0.5:8080"), false)
            ]),
            Reachability::Tailscale
        );
        // A required non-loopback leg wins over a Tailscale one (worst-wins).
        assert_eq!(
            reachability(&[
                (addr("100.64.0.5:8080"), false),
                (addr("0.0.0.0:8080"), true)
            ]),
            Reachability::Public
        );
        // Empty (vacuously loopback-only).
        assert_eq!(reachability(&[]), Reachability::LoopbackOnly);
    }

    // ── safety_note ───────────────────────────────────────────────────────────

    fn required_addr(s: &str) -> PlanAddr {
        PlanAddr::required(s.parse().unwrap())
    }

    fn best_effort_addr(s: &str) -> PlanAddr {
        PlanAddr::best_effort(s.parse().unwrap())
    }

    fn no_password() -> dux_core::config::ServerAuthConfig {
        dux_core::config::ServerAuthConfig::default()
    }

    fn with_password(require: dux_core::config::AuthRequire) -> dux_core::config::ServerAuthConfig {
        dux_core::config::ServerAuthConfig {
            password_hash: dux_core::auth::hash_password(&dux_core::auth::Password::new(
                "orbit velvet quarry lantern cobalt".to_string(),
            ))
            .unwrap(),
            require,
            ..Default::default()
        }
    }

    #[test]
    fn safety_notes_say_who_is_asked_for_the_password_once_one_is_set() {
        use dux_core::config::AuthRequire;
        let tailnet = vec![
            required_addr("127.0.0.1:8080"),
            best_effort_addr("100.64.0.5:8080"),
        ];
        let open = safety_note(&tailnet, TailscaleMode::Yes, &no_password()).unwrap();
        assert!(open.contains("no password set"), "{open}");
        assert!(
            open.contains("dux config set server.auth.password"),
            "{open}"
        );
        let network = safety_note(
            &tailnet,
            TailscaleMode::Yes,
            &with_password(AuthRequire::Network),
        )
        .unwrap();
        assert!(network.contains("need no password"), "{network}");
        assert!(!network.contains("no password set"), "{network}");
        let asked = safety_note(
            &tailnet,
            TailscaleMode::Yes,
            &with_password(AuthRequire::Tailnet),
        )
        .unwrap();
        assert!(asked.contains("must sign in"), "{asked}");

        let public = vec![required_addr("0.0.0.0:8080")];
        let guarded = safety_note(
            &public,
            TailscaleMode::Auto,
            &with_password(AuthRequire::Network),
        )
        .unwrap();
        assert!(guarded.contains("must sign in"), "{guarded}");
        assert!(!guarded.contains("NO password"), "{guarded}");
        assert!(guarded.contains("HTTPS"), "{guarded}");
    }

    #[test]
    fn safety_note_loopback_only_is_none_when_tailscale_is_off() {
        let addrs = vec![required_addr("127.0.0.1:8080")];
        assert_eq!(safety_note(&addrs, TailscaleMode::No, &no_password()), None);
        // `yes` looked once and found nothing, so this run stays loopback-only and
        // there is genuinely nothing to warn about either.
        assert_eq!(
            safety_note(&addrs, TailscaleMode::Yes, &no_password()),
            None
        );
    }

    #[test]
    fn safety_note_loopback_only_on_auto_still_says_the_tailnet_can_arrive() {
        // The note is printed ONCE and the leg comes and goes behind it. A serve
        // that is watching the interface will be reachable on the tailnet the
        // moment the laptop reconnects, and saying nothing is the wrong half of
        // the truth.
        let addrs = vec![required_addr("127.0.0.1:8080")];
        let note = safety_note(&addrs, TailscaleMode::Auto, &no_password())
            .expect("a watching serve must still warn about the tailnet");
        assert!(note.contains("tailnet"), "must mention tailnet: {note}");
        assert!(
            note.contains("when the interface appears"),
            "must say the leg can arrive later: {note}"
        );
    }

    #[test]
    fn safety_note_loopback_plus_tailscale_mentions_tailnet() {
        let addrs = vec![
            required_addr("127.0.0.1:8080"),
            best_effort_addr("100.64.0.5:8080"),
        ];
        let note = safety_note(&addrs, TailscaleMode::Yes, &no_password())
            .expect("must have a note for tailscale leg");
        assert!(note.contains("tailnet"), "must mention tailnet: {note}");
        assert!(
            note.contains("connected"),
            "must scope it to being connected to the tailnet: {note}"
        );
        assert!(
            !note.contains("NO password"),
            "tailscale note must NOT shout like the public one: {note}"
        );
    }

    #[test]
    fn safety_note_wildcard_primary_with_no_password_says_so() {
        let addrs = vec![required_addr("0.0.0.0:8080")];
        let note = safety_note(&addrs, TailscaleMode::Auto, &no_password())
            .expect("must warn for 0.0.0.0");
        assert!(
            note.contains("NO password"),
            "must contain 'NO password': {note}"
        );
    }

    #[test]
    fn safety_note_lan_primary_with_tailscale_leg_mentions_both() {
        // Overlap case: non-loopback required primary AND a Tailscale best-effort leg.
        // LAN warning wins (severity), and appends the Tailscale parenthetical.
        let addrs = vec![
            required_addr("192.168.1.5:8080"),
            best_effort_addr("100.64.0.5:8080"),
        ];
        let note = safety_note(&addrs, TailscaleMode::Auto, &no_password())
            .expect("must warn for LAN primary");
        assert!(
            note.contains("NO password"),
            "must contain 'NO password': {note}"
        );
        assert!(
            note.contains("Tailscale address is bound too"),
            "must note the tailscale leg: {note}"
        );
    }

    #[test]
    fn plain_http_banner_labels_loopback_tailscale_and_public_legs() {
        let legs = vec![
            (addr("127.0.0.1:8080"), true),   // loopback (required)
            (addr("100.64.0.5:8080"), false), // best-effort → Tailscale
            (addr("203.0.113.7:8080"), true), // required non-loopback → Listen
        ];
        let banner = plain_http_banner("0.1.0", &legs, &[], None, None);
        assert_eq!(banner.mode, "plain HTTP");
        assert_eq!(banner.listeners.len(), 3);
        assert_eq!(banner.listeners[0].label, "Local (loopback)");
        assert_eq!(banner.listeners[0].url, "http://127.0.0.1:8080");
        assert_eq!(banner.listeners[1].label, "Tailscale");
        assert_eq!(banner.listeners[2].label, "Listen");
    }

    #[test]
    fn plain_http_banner_carries_degradation_warnings() {
        let legs = vec![(addr("127.0.0.1:8080"), true)];
        let warnings = vec!["Tailscale: 100.64.0.1:8080 busy, serving without it".to_string()];
        let banner = plain_http_banner("0.1.0", &legs, &warnings, None, None);
        assert_eq!(banner.warnings, warnings);
    }

    #[test]
    fn plain_http_banner_warns_when_the_web_ui_was_not_built_in() {
        // A binary built with DUX_DISABLE_UI_BUILD serves a notice page instead of
        // the app. The operator who launched the server may never open a browser,
        // so the banner has to say it, and say it FIRST.
        let legs = vec![(addr("127.0.0.1:8080"), true)];
        let bind_warnings = vec!["Tailscale leg busy".to_string()];
        let banner = plain_http_banner(
            "0.1.0",
            &legs,
            &bind_warnings,
            None,
            Some(crate::web_assets::UI_NOT_BUILT_WARNING),
        );
        assert_eq!(banner.warnings.len(), 2, "both warnings must survive");
        assert_eq!(banner.warnings[0], crate::web_assets::UI_NOT_BUILT_WARNING);
        assert_eq!(banner.warnings[1], bind_warnings[0]);
        assert!(
            banner.warnings[0].contains("DUX_DISABLE_UI_BUILD"),
            "the warning must name the variable that caused it: {}",
            banner.warnings[0]
        );
    }

    #[test]
    fn plain_http_banner_warns_when_an_existing_dist_was_reused() {
        // The invisible case, and the reason the banner takes a message rather
        // than a bool. This binary serves a REAL single-page app with real hashed
        // assets, built at some unknown earlier time, so nothing about using it
        // reveals the problem. The banner is one of the only two places it is
        // said (dux.log is the other).
        let legs = vec![(addr("127.0.0.1:8080"), true)];
        let banner = plain_http_banner(
            "0.1.0",
            &legs,
            &[],
            None,
            crate::web_assets::ui_build_warning(crate::web_assets::UiBuildState::StaleReuse),
        );
        assert_eq!(banner.warnings.len(), 1, "the reuse must produce a row");
        assert_eq!(banner.warnings[0], crate::web_assets::UI_STALE_WARNING);
        assert!(
            !banner.warnings[0].contains("NO web UI"),
            "this binary HAS a web UI; the row must not say otherwise: {}",
            banner.warnings[0]
        );
    }

    #[test]
    fn plain_http_banner_omits_the_ui_warning_for_a_normal_build() {
        let legs = vec![(addr("127.0.0.1:8080"), true)];
        let banner = plain_http_banner("0.1.0", &legs, &[], None, None);
        assert!(
            banner.warnings.is_empty(),
            "a normal build must produce no warning rows: {:?}",
            banner.warnings
        );
    }

    #[test]
    fn dux_core_command_is_constructible() {
        let cmd = Command::OpenPath {
            path: std::path::PathBuf::from("/tmp/dux-web-smoke"),
            target: "session worktree".to_string(),
        };
        // Exercise pattern-matching so the variant fields are actually
        // referenced: a dead-code construction wouldn't catch API drift.
        match cmd {
            Command::OpenPath { path, target } => {
                assert_eq!(target, "session worktree");
                assert_eq!(path.display().to_string(), "/tmp/dux-web-smoke");
            }
            _ => unreachable!("constructed an OpenPath variant"),
        }
    }
}

/// The live `[server] tailscale` mode, driven through the real serve loop with
/// the detector injected and no Tailscale binary anywhere.
///
/// The Tailscale leg is stood in for by a second loopback address: `desired_leg`
/// only refuses an address the primary already covers, so [`leg_ip`] is a leg
/// like any other and binds for real, which is what makes "did the listener
/// actually move" a fact rather than a claim about a cell.
#[cfg(test)]
mod live_tailscale_mode_tests {
    use super::*;
    use dux_core::tailscale::TailscaleUnavailable;
    use std::sync::atomic::AtomicBool;
    use std::time::Duration;

    /// Bounds every wait in this module. Long enough that a loaded machine never
    /// trips it, short enough that a regression fails instead of hanging.
    const WAIT: Duration = Duration::from_secs(5);

    /// The stand-in Tailscale address: `127.0.0.2` on Linux, where all of
    /// `127.0.0.0/8` answers, and IPv6 loopback on macOS, which configures
    /// only `127.0.0.1` of that range.
    fn leg_ip() -> IpAddr {
        if cfg!(target_os = "macos") {
            "::1".parse().unwrap()
        } else {
            "127.0.0.2".parse().unwrap()
        }
    }

    /// A primary listener held open for the whole test, so its port stays
    /// reserved on `127.0.0.1` while the leg binds the same port on [`leg_ip`].
    fn primary_listener() -> (std::net::TcpListener, SocketAddr) {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("a free loopback port");
        let addr = listener.local_addr().expect("its address");
        (listener, addr)
    }

    /// How a harness's loop looks at Tailscale: its name probe, how often, and
    /// whether it believes it runs in a container.
    struct Looks {
        identify: Option<crate::IdentityProbe>,
        period: Duration,
        container: Container,
    }

    struct Harness {
        shutdown: ServeShutdown,
        control: TailscaleModeControl,
        bound: Arc<std::sync::Mutex<Option<SocketAddr>>>,
        legs: tokio::sync::mpsc::Sender<(u64, WatchEvent)>,
        task: tokio::task::JoinHandle<()>,
    }

    impl Harness {
        fn start(
            mode: TailscaleMode,
            no_tailscale: NoTailscaleFlag,
            primary: Option<SocketAddr>,
            initial_leg: Option<SocketAddr>,
            detect: Arc<dyn Fn() -> Result<IpAddr, TailscaleUnavailable> + Send + Sync>,
        ) -> Self {
            Self::start_inner(
                mode,
                no_tailscale,
                primary,
                initial_leg,
                detect,
                None,
                Console::noop(),
            )
        }

        fn start_inner(
            mode: TailscaleMode,
            no_tailscale: NoTailscaleFlag,
            primary: Option<SocketAddr>,
            initial_leg: Option<SocketAddr>,
            detect: Arc<dyn Fn() -> Result<IpAddr, TailscaleUnavailable> + Send + Sync>,
            identify: Option<crate::IdentityProbe>,
            console: Console,
        ) -> Self {
            Self::start_inner_every(
                mode,
                no_tailscale,
                primary,
                initial_leg,
                detect,
                console,
                Looks {
                    identify,
                    period: FAST_LOOK,
                    container: Container::Outside,
                },
            )
        }

        /// A harness whose loop reads names through `identify`, prints to
        /// `console`, and believes dux runs in a container or not.
        fn start_in_container(
            identify: crate::IdentityProbe,
            console: Console,
            container: Container,
        ) -> Self {
            Self::start_inner_every(
                TailscaleMode::Auto,
                NoTailscaleFlag::Absent,
                None,
                None,
                Arc::new(|| Err(TailscaleUnavailable::NoAddress)),
                console,
                Looks {
                    identify: Some(identify),
                    period: FAST_LOOK,
                    container,
                },
            )
        }

        fn start_inner_every(
            mode: TailscaleMode,
            no_tailscale: NoTailscaleFlag,
            primary: Option<SocketAddr>,
            initial_leg: Option<SocketAddr>,
            detect: Arc<dyn Fn() -> Result<IpAddr, TailscaleUnavailable> + Send + Sync>,
            console: Console,
            looks: Looks,
        ) -> Self {
            let Looks {
                identify,
                period,
                container,
            } = looks;
            let (control, mode_rx) = TailscaleModeControl::new(
                tokio::runtime::Handle::current(),
                Arc::new(AtomicBool::new(mode.watches_interface())),
                Arc::new(AtomicBool::new(mode.wants_tailscale())),
            );
            let shutdown = ServeShutdown::new(control.watched());
            if let Some(addr) = initial_leg {
                // A live leg the loop can genuinely stop, so "it unbound" is the
                // registry answering rather than a cell being blanked.
                let _ = shutdown.register_leg(addr);
            }
            let mut ts =
                TailscaleLoop::new(mode, no_tailscale, primary, initial_leg, &control, detect)
                    .in_container(container);
            if let Some(identify) = identify {
                ts = ts.with_identity(identify, None).with_watch_period(period);
            }
            let leg_rx = ts.take_leg_receiver();
            let bound = ts.bound_cell();
            let legs = ts.leg_sender();
            ts.start_watcher_if_wanted();
            let task = tokio::spawn(run_serve_loop(
                tokio::task::JoinSet::new(),
                crate::LegShared {
                    app: axum::Router::new(),
                    shutdown: shutdown.clone(),
                    console,
                    status: LegStatus::default(),
                },
                leg_rx,
                mode_rx,
                ts,
            ));
            Self {
                shutdown,
                control,
                bound,
                legs,
                task,
            }
        }

        /// A harness whose loop reads names through `identify`, the way both
        /// serve paths wire it, with no initial identity (the background and
        /// flip serves, which may not wait on the CLI as they start).
        fn start_with_identity(
            mode: TailscaleMode,
            primary: Option<SocketAddr>,
            detect: Arc<dyn Fn() -> Result<IpAddr, TailscaleUnavailable> + Send + Sync>,
            identify: crate::IdentityProbe,
        ) -> Self {
            Self::start_inner(
                mode,
                NoTailscaleFlag::Absent,
                primary,
                None,
                detect,
                Some(identify),
                Console::noop(),
            )
        }

        /// As [`Self::start_with_identity`], looking every `period`.
        fn start_with_identity_every(
            mode: TailscaleMode,
            primary: Option<SocketAddr>,
            identify: crate::IdentityProbe,
            period: Duration,
        ) -> Self {
            Self::start_inner_every(
                mode,
                NoTailscaleFlag::Absent,
                primary,
                None,
                Arc::new(|| Err(TailscaleUnavailable::NoAddress)),
                Console::noop(),
                Looks {
                    identify: Some(identify),
                    period,
                    container: Container::Outside,
                },
            )
        }

        /// As [`Self::start_with_identity`], printing to `console`, which is
        /// how a test watches the QR codes the loop shows.
        fn start_with_console(
            mode: TailscaleMode,
            primary: Option<SocketAddr>,
            identify: crate::IdentityProbe,
            console: Console,
        ) -> Self {
            Self::start_inner(
                mode,
                NoTailscaleFlag::Absent,
                primary,
                None,
                Arc::new(|| Err(TailscaleUnavailable::NoAddress)),
                Some(identify),
                console,
            )
        }

        fn bound(&self) -> Option<SocketAddr> {
            *self.bound.lock().expect("the cell is not poisoned")
        }

        async fn finish(self) {
            self.shutdown.trigger();
            tokio::time::timeout(WAIT, self.task)
                .await
                .expect("a tripped lane must end the serve loop")
                .expect("the serve loop task joins");
        }
    }

    // ── This machine's tailnet name, through the real router ──────────────

    fn named(name: &str, serve: &[(&str, bool)]) -> TailscaleIdentity {
        TailscaleIdentity {
            status: dux_core::tailscale::SelfStatus {
                dns_name: Some(name.to_string()),
                magic_dns_enabled: true,
                magic_dns_suffix: name.split_once('.').map(|(_, suffix)| suffix.to_string()),
                cert_domains: vec![name.to_string()],
                tailscale_ips: Vec::new(),
            },
            serve: serve
                .iter()
                .map(|(url, funnel)| dux_core::tailscale::ServeRoute {
                    url: url.to_string(),
                    funnel: *funnel,
                })
                .collect(),
            funnel: serve.iter().any(|(_, funnel)| *funnel),
            funnel_to_dux: false,
            node_down: false,
            forward_to_dux: false,
        }
    }

    /// A raw TCP Funnel forwarding to dux's port.
    fn tcp_funnelled(name: &str) -> TailscaleIdentity {
        TailscaleIdentity {
            funnel: true,
            funnel_to_dux: true,
            ..named(name, &[])
        }
    }

    /// A Funnel this machine has to ANOTHER port may be the operator's own
    /// relay to dux, and that deliberate setup is theirs: dux keeps serving,
    /// withdraws its `MagicDNS` name and warns, but does not lock.
    #[tokio::test]
    async fn a_funnel_to_another_port_withdraws_the_name_but_never_locks() {
        use axum::http::StatusCode;
        let tmp = dux_core::test_scratch::ScratchDir::new();
        let (_primary, primary_addr) = primary_listener();
        let elsewhere = TailscaleIdentity {
            funnel: true,
            funnel_to_dux: false,
            ..named("box.tail.ts.net", &[])
        };
        let (identify, _slot) = scripted_identity(elsewhere);
        let h = Harness::start_with_identity(
            TailscaleMode::Auto,
            Some(primary_addr),
            Arc::new(|| Err(TailscaleUnavailable::NoAddress)),
            identify,
        );
        let app = router_over(&h, &tmp);
        until_status(&app, "localhost", StatusCode::OK).await;
        tokio::time::sleep(FAST_LOOK * 10).await;
        assert_eq!(
            h.control.exposure().funnel(),
            crate::exposure::FunnelState::Open
        );
        assert_eq!(status_for(&app, "localhost").await, StatusCode::OK);
        assert_eq!(
            status_for(&app, "box.tail.ts.net").await,
            StatusCode::FORBIDDEN,
            "with no password the name stays withdrawn while any Funnel is on"
        );
        let guarded_tmp = dux_core::test_scratch::ScratchDir::new();
        let guarded = router_with_password(&h, &guarded_tmp);
        assert_eq!(
            status_for(&guarded, "box.tail.ts.net").await,
            StatusCode::OK,
            "with a password the name stays, so the Funnel's visitors reach the login"
        );
        h.finish().await;
    }

    /// A raw TCP Funnel to dux's port hands dux bare loopback streams from the
    /// internet, so while one stands loopback is not this machine: with a
    /// password set, this machine signs in like everyone else; with none, dux
    /// serves and nothing is refused.
    #[tokio::test]
    async fn a_tcp_funnel_to_dux_makes_this_machine_sign_in_until_it_goes() {
        use axum::http::StatusCode;
        let tmp = dux_core::test_scratch::ScratchDir::new();
        let open_tmp = dux_core::test_scratch::ScratchDir::new();
        let (_primary, primary_addr) = primary_listener();
        let (identify, slot) = scripted_identity(tcp_funnelled("box.tail.ts.net"));
        let h = Harness::start_with_identity(
            TailscaleMode::Auto,
            Some(primary_addr),
            Arc::new(|| Err(TailscaleUnavailable::NoAddress)),
            identify,
        );
        let guarded = router_with_password(&h, &tmp);
        let open = router_over(&h, &open_tmp);
        until_this_machine(&guarded, StatusCode::UNAUTHORIZED).await;
        assert_eq!(
            from_this_machine(&open).await,
            StatusCode::OK,
            "no password: served, with warnings"
        );
        assert_eq!(
            status_for(&guarded, "localhost").await,
            StatusCode::OK,
            "the public routes still answer"
        );

        // A look that fails does not lift it: fail closed.
        *slot.lock().unwrap() = Err(TailscaleUnavailable::CommandFailed);
        tokio::time::sleep(FAST_LOOK * 10).await;
        assert_eq!(from_this_machine(&guarded).await, StatusCode::UNAUTHORIZED);

        // The Funnel goes away and this machine is trusted again by itself.
        *slot.lock().unwrap() = Ok(named("box.tail.ts.net", &[]));
        until_this_machine(&guarded, StatusCode::OK).await;
        h.finish().await;
    }

    /// A tailnet-only raw TCP forward is headerless too, so it distrusts
    /// loopback the same way.
    #[tokio::test]
    async fn a_tailnet_tcp_forward_to_dux_makes_this_machine_sign_in() {
        use axum::http::StatusCode;
        let tmp = dux_core::test_scratch::ScratchDir::new();
        let (_primary, primary_addr) = primary_listener();
        let forwarded = TailscaleIdentity {
            forward_to_dux: true,
            ..named("box.tail.ts.net", &[])
        };
        let (identify, slot) = scripted_identity(forwarded);
        let h = Harness::start_with_identity(
            TailscaleMode::Auto,
            Some(primary_addr),
            Arc::new(|| Err(TailscaleUnavailable::NoAddress)),
            identify,
        );
        let guarded = router_with_password(&h, &tmp);
        until_this_machine(&guarded, StatusCode::UNAUTHORIZED).await;
        *slot.lock().unwrap() = Ok(named("box.tail.ts.net", &[]));
        until_this_machine(&guarded, StatusCode::OK).await;
        h.finish().await;
    }

    /// The Tailscale CLI as a test holds it: the first look waits until the
    /// test releases it with an answer.
    fn parked_identity() -> (
        crate::IdentityProbe,
        std::sync::mpsc::Sender<Result<TailscaleIdentity, TailscaleUnavailable>>,
    ) {
        let (tx, rx) = std::sync::mpsc::channel();
        let rx = std::sync::Mutex::new(rx);
        let last = std::sync::Mutex::new(None);
        let probe: crate::IdentityProbe = Arc::new(move || {
            let mut last = last.lock().unwrap();
            if let Ok(answer) = rx.lock().unwrap().try_recv() {
                *last = Some(answer);
            }
            while last.is_none() {
                match rx.lock().unwrap().recv_timeout(Duration::from_millis(20)) {
                    Ok(answer) => *last = Some(answer),
                    Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
                    Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => {
                        return Err(TailscaleUnavailable::CommandFailed);
                    }
                }
            }
            last.clone().expect("set above")
        });
        (probe, tx)
    }

    #[tokio::test]
    async fn this_machine_signs_in_until_the_first_funnel_check_lands() {
        use axum::http::StatusCode;
        let tmp = dux_core::test_scratch::ScratchDir::new();
        let (_primary, primary_addr) = primary_listener();
        let (identify, answer) = parked_identity();
        let h = Harness::start_with_identity(
            TailscaleMode::Auto,
            Some(primary_addr),
            Arc::new(|| Err(TailscaleUnavailable::NoAddress)),
            identify,
        );
        let app = router_with_password(&h, &tmp);
        assert_eq!(from_this_machine(&app).await, StatusCode::UNAUTHORIZED);
        assert_eq!(status_for(&app, "localhost").await, StatusCode::OK);
        answer.send(Ok(named("box.tail.ts.net", &[]))).unwrap();
        until_this_machine(&app, StatusCode::OK).await;
        h.finish().await;
    }

    #[tokio::test]
    async fn no_tailscale_cli_or_no_daemon_means_no_funnel_and_this_machine_is_trusted() {
        use axum::http::StatusCode;
        // The two answers: no Tailscale here at all, and a daemon the CLI says
        // is not running. A daemon it merely cannot reach is not one of them.
        for reason in [
            TailscaleUnavailable::CommandMissing,
            TailscaleUnavailable::DaemonStopped,
        ] {
            let tmp = dux_core::test_scratch::ScratchDir::new();
            let (_primary, primary_addr) = primary_listener();
            let (identify, _slot) = scripted_identity(named("box.tail.ts.net", &[]));
            let identify: crate::IdentityProbe = {
                let reason = reason.clone();
                let _ = identify;
                Arc::new(move || Err(reason.clone()))
            };
            let h = Harness::start_with_identity(
                TailscaleMode::Auto,
                Some(primary_addr),
                Arc::new(|| Err(TailscaleUnavailable::NoAddress)),
                identify,
            );
            let app = router_with_password(&h, &tmp);
            until_this_machine(&app, StatusCode::OK).await;
            h.finish().await;
        }
    }

    #[tokio::test]
    async fn a_cli_that_keeps_failing_distrusts_loopback_until_a_look_succeeds() {
        use axum::http::StatusCode;
        let tmp = dux_core::test_scratch::ScratchDir::new();
        let (_primary, primary_addr) = primary_listener();
        let (identify, slot) = scripted_identity(named("box.tail.ts.net", &[]));
        *slot.lock().unwrap() = Err(TailscaleUnavailable::CommandFailed);
        let h = Harness::start_with_identity(
            TailscaleMode::Yes,
            Some(primary_addr),
            Arc::new(|| Err(TailscaleUnavailable::NoAddress)),
            identify,
        );
        let app = router_with_password(&h, &tmp);
        tokio::time::sleep(FAST_LOOK * 10).await;
        assert_eq!(from_this_machine(&app).await, StatusCode::UNAUTHORIZED);
        *slot.lock().unwrap() = Ok(named("box.tail.ts.net", &[]));
        until_this_machine(&app, StatusCode::OK).await;
        h.finish().await;
    }

    #[tokio::test]
    async fn a_web_funnel_to_dux_distrusts_loopback_and_keeps_the_name_for_the_login() {
        use axum::http::StatusCode;
        let tmp = dux_core::test_scratch::ScratchDir::new();
        let (_primary, primary_addr) = primary_listener();
        let web_funnel = TailscaleIdentity {
            funnel_to_dux: true,
            ..named("box.tail.ts.net", &[("https://box.tail.ts.net", true)])
        };
        let (identify, _slot) = scripted_identity(web_funnel);
        let h = Harness::start_with_identity(
            TailscaleMode::Auto,
            Some(primary_addr),
            Arc::new(|| Err(TailscaleUnavailable::NoAddress)),
            identify,
        );
        let app = router_with_password(&h, &tmp);
        // The name is held once the first look lands.
        until_status(&app, "box.tail.ts.net", StatusCode::OK).await;
        assert_eq!(from_this_machine(&app).await, StatusCode::UNAUTHORIZED);
        for host in ["localhost", "100.101.102.103:3890"] {
            assert_eq!(status_for(&app, host).await, StatusCode::OK, "{host}");
        }
        h.finish().await;
    }

    #[tokio::test]
    async fn a_serve_with_no_primary_address_still_checks_for_funnel() {
        use axum::http::StatusCode;
        let tmp = dux_core::test_scratch::ScratchDir::new();
        let (identify, _slot) = scripted_identity(named("box.tail.ts.net", &[]));
        let h = Harness::start_with_identity(
            TailscaleMode::Auto,
            None,
            Arc::new(|| Err(TailscaleUnavailable::NoAddress)),
            identify,
        );
        let app = router_with_password(&h, &tmp);
        // Checking until the first look lands, then known clear.
        until_this_machine(&app, StatusCode::OK).await;
        assert_eq!(
            h.control.exposure().funnel(),
            crate::exposure::FunnelState::Open
        );
        h.finish().await;
    }

    #[tokio::test]
    async fn switching_to_no_keeps_distrusting_this_machine_and_says_so() {
        use axum::http::StatusCode;
        let tmp = dux_core::test_scratch::ScratchDir::new();
        let (_primary, primary_addr) = primary_listener();
        let ring = dux_core::activity::ActivityRing::new(2000);
        let (identify, _slot) = scripted_identity(tcp_funnelled("box.tail.ts.net"));
        let h = Harness::start_with_console(
            TailscaleMode::Auto,
            Some(primary_addr),
            identify,
            Console::capture(ring.clone()),
        );
        let app = router_with_password(&h, &tmp);
        // Wait for the Funnel verdict itself, not just a refusal (a refusal is
        // also what the checking state answers before the first look lands).
        let deadline = tokio::time::Instant::now() + WAIT;
        while h.control.exposure().funnel() != crate::exposure::FunnelState::Funnel {
            assert!(
                tokio::time::Instant::now() < deadline,
                "the Funnel was never seen"
            );
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert_eq!(from_this_machine(&app).await, StatusCode::UNAUTHORIZED);
        h.control.set_mode(TailscaleMode::No).await;
        // dux can no longer check, so it keeps distrusting: never lifted by
        // looking away.
        assert_eq!(
            h.control.exposure().funnel(),
            crate::exposure::FunnelState::Unchecked
        );
        tokio::time::sleep(FAST_LOOK * 10).await;
        assert_eq!(from_this_machine(&app).await, StatusCode::UNAUTHORIZED);
        let said = ring_texts(&ring);
        assert!(
            said.iter()
                .any(|m| m.contains("no longer checks") && m.contains("signs in too")),
            "{said:?}"
        );
        // And choosing to check again trusts this machine once a look finds
        // nothing.
        h.control.set_mode(TailscaleMode::Auto).await;
        h.finish().await;
    }

    /// Once a Funnel to dux has been seen, only a look that SEES it gone lifts
    /// the refusal: a daemon that stops (so nothing can be checked) keeps it.
    #[tokio::test]
    async fn a_funnel_outlives_a_daemon_outage_until_a_look_sees_it_gone() {
        use axum::http::StatusCode;
        let tmp = dux_core::test_scratch::ScratchDir::new();
        let (_primary, primary_addr) = primary_listener();
        let (identify, slot) = scripted_identity(tcp_funnelled("box.tail.ts.net"));
        let h = Harness::start_with_identity(
            TailscaleMode::Auto,
            Some(primary_addr),
            Arc::new(|| Err(TailscaleUnavailable::NoAddress)),
            identify,
        );
        let app = router_with_password(&h, &tmp);
        let deadline = tokio::time::Instant::now() + WAIT;
        while h.control.exposure().funnel() != crate::exposure::FunnelState::Funnel {
            assert!(
                tokio::time::Instant::now() < deadline,
                "the Funnel was never seen"
            );
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        *slot.lock().unwrap() = Err(TailscaleUnavailable::DaemonStopped);
        tokio::time::sleep(FAST_LOOK * 10).await;
        assert_eq!(
            from_this_machine(&app).await,
            StatusCode::UNAUTHORIZED,
            "the daemon stopped, but nothing has seen the Funnel go"
        );
        *slot.lock().unwrap() = Ok(named("box.tail.ts.net", &[]));
        until_this_machine(&app, StatusCode::OK).await;
        h.finish().await;
    }

    #[tokio::test]
    async fn a_failed_look_on_choosing_yes_again_withdraws_the_name() {
        use axum::http::StatusCode;
        let tmp = dux_core::test_scratch::ScratchDir::new();
        let (_primary, primary_addr) = primary_listener();
        let (identify, slot) = scripted_identity(named("box.tail.ts.net", &[]));
        // A watcher that never gets to its second look, so only the one-shot
        // look that choosing `yes` runs can withdraw the name.
        let h = Harness::start_with_identity_every(
            TailscaleMode::Yes,
            Some(primary_addr),
            identify,
            Duration::from_secs(3600),
        );
        let app = router_over(&h, &tmp);
        until_status(&app, "box.tail.ts.net", StatusCode::OK).await;
        *slot.lock().unwrap() = Err(TailscaleUnavailable::CommandFailed);
        h.control.set_mode(TailscaleMode::Yes).await;
        // The name is withdrawn until a look succeeds.
        assert_eq!(
            h.control.own_magicdns_name().snapshot(),
            Vec::<String>::new()
        );
        assert_eq!(
            status_for(&app, "box.tail.ts.net").await,
            StatusCode::FORBIDDEN
        );
        h.finish().await;
    }

    #[tokio::test]
    async fn a_watcher_that_will_not_start_takes_the_startup_name_with_it() {
        // Nothing would watch the name's Funnel state, so nothing may admit it.
        let (_primary, primary_addr) = primary_listener();
        let (control, _mode_rx) = TailscaleModeControl::new(
            tokio::runtime::Handle::current(),
            Arc::new(AtomicBool::new(true)),
            Arc::new(AtomicBool::new(true)),
        );
        let (identify, _slot) = scripted_identity(named("box.tail.ts.net", &[]));
        let mut ts = TailscaleLoop::new(
            TailscaleMode::Auto,
            NoTailscaleFlag::Absent,
            Some(primary_addr),
            None,
            &control,
            Arc::new(|| Err(TailscaleUnavailable::NoAddress)),
        )
        .with_identity(identify, Some(named("box.tail.ts.net", &[])))
        .refusing_watcher_threads();
        assert_eq!(
            control.own_magicdns_name().snapshot(),
            vec!["box.tail.ts.net".to_string()],
            "precondition: the startup look admitted it"
        );
        ts.start_watcher_if_wanted();
        assert_eq!(control.own_magicdns_name().snapshot(), Vec::<String>::new());
    }

    /// Funnel on for something dux does not show (a TCP forward, another port).
    fn funnelled_elsewhere(name: &str) -> TailscaleIdentity {
        TailscaleIdentity {
            funnel: true,
            ..named(name, &[])
        }
    }

    /// The period an identity harness's watcher looks at, so a test of what a
    /// LATER look finds takes milliseconds.
    const FAST_LOOK: Duration = Duration::from_millis(20);

    #[tokio::test]
    async fn on_yes_a_funnel_switched_on_later_withdraws_the_name() {
        use axum::http::StatusCode;
        let tmp = dux_core::test_scratch::ScratchDir::new();
        let (_primary, primary_addr) = primary_listener();
        let (identify, slot) = scripted_identity(named("box.tail.ts.net", &[]));
        let h = Harness::start_with_identity(
            TailscaleMode::Yes,
            Some(primary_addr),
            Arc::new(|| Err(TailscaleUnavailable::NoAddress)),
            identify,
        );
        let app = router_over(&h, &tmp);
        until_status(&app, "box.tail.ts.net", StatusCode::OK).await;

        // `yes` looks for the ADDRESS once, but the name's Funnel state is
        // watched for as long as the guard may admit it.
        *slot.lock().unwrap() = Ok(funnelled_elsewhere("box.tail.ts.net"));
        until_status(&app, "box.tail.ts.net", StatusCode::FORBIDDEN).await;

        *slot.lock().unwrap() = Ok(named("box.tail.ts.net", &[]));
        until_status(&app, "box.tail.ts.net", StatusCode::OK).await;
        h.finish().await;
    }

    #[tokio::test]
    async fn a_funnel_to_anything_withdraws_the_name_on_auto() {
        use axum::http::StatusCode;
        let tmp = dux_core::test_scratch::ScratchDir::new();
        let (_primary, primary_addr) = primary_listener();
        let (identify, slot) = scripted_identity(named("box.tail.ts.net", &[]));
        let h = Harness::start_with_identity(
            TailscaleMode::Auto,
            Some(primary_addr),
            Arc::new(|| Err(TailscaleUnavailable::NoAddress)),
            identify,
        );
        let app = router_over(&h, &tmp);
        until_status(&app, "box.tail.ts.net", StatusCode::OK).await;
        *slot.lock().unwrap() = Ok(funnelled_elsewhere("box.tail.ts.net"));
        until_status(&app, "box.tail.ts.net", StatusCode::FORBIDDEN).await;
        h.finish().await;
    }

    #[tokio::test]
    async fn a_failed_lookup_withdraws_the_name_until_one_succeeds() {
        use axum::http::StatusCode;
        let tmp = dux_core::test_scratch::ScratchDir::new();
        let (_primary, primary_addr) = primary_listener();
        let (identify, slot) = scripted_identity(named("box.tail.ts.net", &[]));
        let h = Harness::start_with_identity(
            TailscaleMode::Auto,
            Some(primary_addr),
            Arc::new(|| Err(TailscaleUnavailable::NoAddress)),
            identify,
        );
        let app = router_over(&h, &tmp);
        until_status(&app, "box.tail.ts.net", StatusCode::OK).await;

        let guarded_tmp = dux_core::test_scratch::ScratchDir::new();
        let guarded = router_with_password(&h, &guarded_tmp);
        until_this_machine(&guarded, StatusCode::OK).await;

        // A look that fails after one succeeded leaves the Funnel state unknown:
        // the name is withdrawn, and loopback is not trusted, until a look
        // succeeds.
        *slot.lock().unwrap() = Err(TailscaleUnavailable::CommandFailed);
        until_status(&app, "box.tail.ts.net", StatusCode::FORBIDDEN).await;
        assert_eq!(from_this_machine(&guarded).await, StatusCode::UNAUTHORIZED);

        // The same answer as before comes back, and is admitted again: an
        // unconfirmed identity is not "unchanged".
        *slot.lock().unwrap() = Ok(named("box.tail.ts.net", &[]));
        until_status(&app, "box.tail.ts.net", StatusCode::OK).await;
        h.finish().await;
    }

    #[tokio::test]
    async fn a_name_tailscale_did_not_assign_is_never_served_by_itself() {
        use axum::http::StatusCode;
        let tmp = dux_core::test_scratch::ScratchDir::new();
        let (_primary, primary_addr) = primary_listener();
        let mut headscale = named("box.vpn.example.com", &[]);
        headscale.status.magic_dns_suffix = Some("vpn.example.com".to_string());
        let (identify, _slot) = scripted_identity(headscale);
        let h = Harness::start_with_identity(
            TailscaleMode::Auto,
            Some(primary_addr),
            Arc::new(|| Err(TailscaleUnavailable::NoAddress)),
            identify,
        );
        let app = router_over(&h, &tmp);
        // Give the watcher a few looks before asserting the refusal holds.
        tokio::time::sleep(FAST_LOOK * 10).await;
        assert_eq!(
            status_for(&app, "box.vpn.example.com").await,
            StatusCode::FORBIDDEN
        );
        h.finish().await;
    }

    /// The Tailscale CLI as the tests script it: whatever identity the test
    /// last put in the slot. Nothing else about the serve is faked.
    fn scripted_identity(
        first: TailscaleIdentity,
    ) -> (
        crate::IdentityProbe,
        Arc<std::sync::Mutex<Result<TailscaleIdentity, TailscaleUnavailable>>>,
    ) {
        let slot = Arc::new(std::sync::Mutex::new(Ok(first)));
        let reader = Arc::clone(&slot);
        let probe: crate::IdentityProbe = Arc::new(move || reader.lock().unwrap().clone());
        (probe, slot)
    }

    /// The real router, built the way both serve paths build it, wired to the
    /// harness's live cells.
    fn router_over(h: &Harness, tmp: &dux_core::test_scratch::ScratchDir) -> axum::Router {
        crate::server::build_app(
            crate::test_support::test_engine_handle(tmp),
            axum::Router::new(),
            crate::server::RouterParams::plain_http()
                .with_host_allowlist(
                    vec!["127.0.0.1".parse().unwrap()],
                    vec![],
                    crate::host_guard::TailscaleLiteralRule::Refuse,
                )
                .with_live_tailscale_host_literals(h.control.host_literals())
                .with_live_own_magicdns_name(h.control.own_magicdns_name())
                .with_live_exposure(h.control.exposure()),
        )
    }

    /// A strong password's hash, made once for the whole module (each costs
    /// tens of milliseconds on purpose).
    fn password_hash() -> &'static str {
        static HASH: std::sync::OnceLock<String> = std::sync::OnceLock::new();
        HASH.get_or_init(|| {
            dux_core::auth::hash_password(&dux_core::auth::Password::new(
                "orbit velvet quarry lantern cobalt".to_string(),
            ))
            .expect("hash")
        })
    }

    /// [`router_over`], with a password set.
    fn router_with_password(h: &Harness, tmp: &dux_core::test_scratch::ScratchDir) -> axum::Router {
        let handle = crate::test_support::test_engine_handle(tmp);
        handle.live_limits().auth().store(
            &dux_core::config::ServerAuthConfig {
                password_hash: password_hash().to_string(),
                ..Default::default()
            },
            None,
        );
        crate::server::build_app(
            handle,
            axum::Router::new(),
            crate::server::RouterParams::plain_http()
                .with_host_allowlist(
                    vec!["127.0.0.1".parse().unwrap()],
                    vec![],
                    crate::host_guard::TailscaleLiteralRule::Refuse,
                )
                .with_live_tailscale_host_literals(h.control.host_literals())
                .with_live_own_magicdns_name(h.control.own_magicdns_name())
                .with_live_exposure(h.control.exposure()),
        )
    }

    /// A protected route, asked by a browser on this machine over loopback
    /// with no session and no forwarding header.
    async fn from_this_machine(app: &axum::Router) -> axum::http::StatusCode {
        use tower::ServiceExt;
        let mut request = axum::http::Request::builder()
            .uri("/api/v1/projects")
            .header("Host", "localhost")
            .body(axum::body::Body::empty())
            .unwrap();
        request
            .extensions_mut()
            .insert(axum::extract::ConnectInfo(crate::auth::Arrival::Tcp {
                peer: "127.0.0.1:40000".parse().unwrap(),
                local: "127.0.0.1:3890".parse().unwrap(),
            }));
        app.clone().oneshot(request).await.unwrap().status()
    }

    /// Poll [`from_this_machine`] until it answers `want`, bounded by [`WAIT`].
    async fn until_this_machine(app: &axum::Router, want: axum::http::StatusCode) {
        let deadline = tokio::time::Instant::now() + WAIT;
        loop {
            let got = from_this_machine(app).await;
            if got == want {
                return;
            }
            assert!(
                tokio::time::Instant::now() < deadline,
                "this machine still answers {got}, wanted {want}"
            );
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }

    async fn status_for(app: &axum::Router, host: &str) -> axum::http::StatusCode {
        use tower::ServiceExt;
        app.clone()
            .oneshot(
                axum::http::Request::builder()
                    .uri("/healthz")
                    .header("Host", host)
                    .body(axum::body::Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap()
            .status()
    }

    /// Poll the router until `host` answers `want`, bounded by [`WAIT`].
    async fn until_status(app: &axum::Router, host: &str, want: axum::http::StatusCode) {
        let deadline = tokio::time::Instant::now() + WAIT;
        loop {
            let got = status_for(app, host).await;
            if got == want {
                return;
            }
            assert!(
                tokio::time::Instant::now() < deadline,
                "{host} still answers {got}, wanted {want}"
            );
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }

    #[tokio::test]
    async fn on_auto_the_watcher_reads_the_name_and_the_router_serves_it_then_follows_a_rename() {
        use axum::http::StatusCode;
        let tmp = dux_core::test_scratch::ScratchDir::new();
        let (_primary, primary_addr) = primary_listener();
        let (identify, slot) = scripted_identity(named("demo-box.old-tailnet.ts.net", &[]));
        let h = Harness::start_with_identity(
            TailscaleMode::Auto,
            Some(primary_addr),
            Arc::new(|| Err(TailscaleUnavailable::NoAddress)),
            identify,
        );
        let app = router_over(&h, &tmp);

        // The watcher parks before its first ADDRESS look, but an unknown name
        // is looked up at once, so this needs no five-second wait.
        until_status(&app, "demo-box.old-tailnet.ts.net:3890", StatusCode::OK).await;
        assert_eq!(
            status_for(&app, "laptop.old-tailnet.ts.net").await,
            StatusCode::FORBIDDEN,
            "another machine on the same tailnet is still refused"
        );

        // The tailnet is renamed. Choosing auto again restarts the watcher with
        // an immediate look, which is the live mode seam doing its job.
        *slot.lock().unwrap() = Ok(named("demo-box.example-tailnet.ts.net", &[]));
        assert_eq!(
            h.control.set_mode(TailscaleMode::Auto).await,
            TailscaleModeOutcome::Applied { bound: None }
        );
        until_status(&app, "demo-box.example-tailnet.ts.net", StatusCode::OK).await;
        until_status(&app, "demo-box.old-tailnet.ts.net", StatusCode::FORBIDDEN).await;
        h.finish().await;
    }

    /// Every line text the flip's ring holds right now.
    fn ring_texts(ring: &dux_core::activity::ActivityRing) -> Vec<String> {
        ring.snapshot()
            .lines
            .iter()
            .map(dux_core::serve_log::LogLine::text)
            .collect()
    }

    /// Wait until some line the ring holds contains every one of `needles`.
    async fn until_ring_says(ring: &dux_core::activity::ActivityRing, needles: &[&str]) {
        let deadline = tokio::time::Instant::now() + WAIT;
        loop {
            let texts = ring_texts(ring);
            if needles.iter().all(|n| texts.iter().any(|t| t.contains(n))) {
                return;
            }
            assert!(
                tokio::time::Instant::now() < deadline,
                "the log never said {needles:?}: {texts:#?}"
            );
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }

    /// The start-web-server flip's path end to end: as soon as the name is read
    /// the loop logs the tailnet rows and the QR codes, the same lines
    /// `dux server` prints, and again when a rename changes them.
    #[tokio::test]
    async fn the_tailnet_rows_and_qr_codes_follow_the_name_into_the_flips_log() {
        let (_primary, primary_addr) = primary_listener();
        let ring = dux_core::activity::ActivityRing::new(2000);
        let console = Console::capture(ring.clone());
        console.show_qr_codes();
        let (identify, slot) = scripted_identity(named(
            "demo-box.old-tailnet.ts.net",
            &[("https://demo-box.old-tailnet.ts.net", false)],
        ));
        let h =
            Harness::start_with_console(TailscaleMode::Auto, Some(primary_addr), identify, console);
        until_ring_says(
            &ring,
            &[
                "Tailscale (HTTPS, tailscale serve): https://demo-box.old-tailnet.ts.net",
                "Scan to open dux from your phone:",
            ],
        )
        .await;

        *slot.lock().unwrap() = Ok(named(
            "demo-box.example-tailnet.ts.net",
            &[("https://demo-box.example-tailnet.ts.net", false)],
        ));
        h.control.set_mode(TailscaleMode::Auto).await;
        until_ring_says(
            &ring,
            &["Tailscale (HTTPS, tailscale serve): https://demo-box.example-tailnet.ts.net"],
        )
        .await;
        let captions = ring_texts(&ring)
            .iter()
            .filter(|t| t.contains("Scan to open dux"))
            .count();
        assert_eq!(captions, 2, "a fresh pair of codes for the new name");
        h.finish().await;
    }

    /// The flip cannot wait for its first look before serving, so the loop
    /// turns while that look is still out. No QR code is printed until it lands:
    /// a code for the Tailscale IP alone, superseded a moment later by the
    /// pair, is a second set of codes for one serve, and every request answers
    /// "checking" until then anyway.
    #[tokio::test]
    async fn no_qr_code_is_printed_until_the_first_look_lands() {
        let (_primary, primary_addr) = primary_listener();
        let ring = dux_core::activity::ActivityRing::new(2000);
        let console = Console::capture(ring.clone());
        console.show_qr_codes();
        let opened = Arc::new(AtomicBool::new(false));
        let gate = Arc::clone(&opened);
        let identify: crate::IdentityProbe = Arc::new(move || {
            while !gate.load(Ordering::SeqCst) {
                std::thread::sleep(Duration::from_millis(5));
            }
            Ok(named(
                "demo-box.example-tailnet.ts.net",
                &[("https://demo-box.example-tailnet.ts.net", false)],
            ))
        });
        let leg: SocketAddr = format!("100.101.102.103:{}", primary_addr.port())
            .parse()
            .unwrap();
        let h = Harness::start_inner(
            TailscaleMode::Auto,
            NoTailscaleFlag::Absent,
            Some(primary_addr),
            Some(leg),
            Arc::new(move || Ok(leg.ip())),
            Some(identify),
            console,
        );
        tokio::time::sleep(FAST_LOOK * 10).await;
        let early: Vec<String> = ring_texts(&ring)
            .into_iter()
            .filter(|t| t.contains("Scan to open dux"))
            .collect();
        assert!(early.is_empty(), "codes before the first look: {early:?}");

        opened.store(true, Ordering::SeqCst);
        until_ring_says(&ring, &["Scan to open dux from your phone:"]).await;
        tokio::time::sleep(FAST_LOOK * 5).await;
        let captions = ring_texts(&ring)
            .iter()
            .filter(|t| t.contains("Scan to open dux"))
            .count();
        assert_eq!(captions, 1, "one set of codes, the pair");
        h.finish().await;
    }

    fn container_warnings(ring: &dux_core::activity::ActivityRing) -> usize {
        ring_texts(ring)
            .iter()
            .filter(|t| t.contains("inside a container"))
            .count()
    }

    /// Inside a container dux cannot see a Tailscale outside it, so when its
    /// checks find none it serves (that setup is the operator's own) and says
    /// once, at start, what that means. The flip and the background serve take
    /// their first look on the watcher.
    #[tokio::test]
    async fn a_container_with_no_tailscale_in_sight_serves_and_warns_once_at_start() {
        for (reason, in_container, warned) in [
            (TailscaleUnavailable::CommandMissing, true, 1),
            (TailscaleUnavailable::DaemonStopped, true, 1),
            (TailscaleUnavailable::CommandMissing, false, 0),
        ] {
            let ring = dux_core::activity::ActivityRing::new(2000);
            let console = Console::capture(ring.clone());
            let answer = reason.clone();
            let probe: crate::IdentityProbe = Arc::new(move || Err(answer.clone()));
            let h = Harness::start_in_container(
                probe,
                console,
                if in_container {
                    Container::Inside
                } else {
                    Container::Outside
                },
            );
            let deadline = tokio::time::Instant::now() + WAIT;
            while h.control.exposure().funnel() != crate::exposure::FunnelState::Open {
                assert!(
                    tokio::time::Instant::now() < deadline,
                    "{reason:?} never served"
                );
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
            // Several more looks, all saying the same: still said once.
            tokio::time::sleep(FAST_LOOK * 10).await;
            assert_eq!(
                container_warnings(&ring),
                warned,
                "{reason:?} in_container={in_container}: {:#?}",
                ring_texts(&ring)
            );
            h.finish().await;
        }
    }

    /// A container where Tailscale IS in sight is checked like anywhere else
    /// and says nothing about being in a container.
    #[tokio::test]
    async fn a_container_that_sees_tailscale_says_nothing_about_it() {
        let ring = dux_core::activity::ActivityRing::new(2000);
        let console = Console::capture(ring.clone());
        let (identify, _slot) = scripted_identity(named("box.tail.ts.net", &[]));
        let h = Harness::start_in_container(identify, console, Container::Inside);
        let deadline = tokio::time::Instant::now() + WAIT;
        while h.control.exposure().funnel() != crate::exposure::FunnelState::Open {
            assert!(tokio::time::Instant::now() < deadline);
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        tokio::time::sleep(FAST_LOOK * 5).await;
        assert_eq!(container_warnings(&ring), 0);
        h.finish().await;
    }

    /// `dux server` takes its first look itself, before the watcher: the same
    /// warning, through the same console line.
    #[tokio::test]
    async fn dux_servers_startup_look_warns_about_the_container_the_same_way() {
        let ring = dux_core::activity::ActivityRing::new(2000);
        let console = Console::capture(ring.clone());
        let (control, _mode_rx) = TailscaleModeControl::new(
            tokio::runtime::Handle::current(),
            Arc::new(AtomicBool::new(true)),
            Arc::new(AtomicBool::new(true)),
        );
        let mut ts = TailscaleLoop::new(
            TailscaleMode::Auto,
            NoTailscaleFlag::Absent,
            None,
            None,
            &control,
            Arc::new(|| Err(TailscaleUnavailable::NoAddress)),
        )
        .in_container(Container::Inside);
        ts.apply_look(
            Err(TailscaleUnavailable::CommandMissing),
            &console,
            &LegStatus::default(),
        );
        assert_eq!(container_warnings(&ring), 1, "{:#?}", ring_texts(&ring));
        let text = ring_texts(&ring)
            .into_iter()
            .find(|t| t.contains("inside a container"))
            .unwrap();
        for needle in [
            "no password is set",
            "outside this container",
            "terminals",
            "private",
        ] {
            assert!(text.contains(needle), "{needle}: {text}");
        }
        assert_eq!(
            control.exposure().funnel(),
            crate::exposure::FunnelState::Open,
            "a warning, never a refusal"
        );
    }

    /// With Tailscale checks off, the start says once what that costs: no
    /// Funnel is noticed, and a request through one would look like this
    /// machine. Both serves call this right
    /// after building their loop.
    #[tokio::test]
    async fn a_serve_that_does_not_check_tailscale_says_so_at_start() {
        let (control, _mode_rx) = TailscaleModeControl::new(
            tokio::runtime::Handle::current(),
            Arc::new(AtomicBool::new(false)),
            Arc::new(AtomicBool::new(false)),
        );
        for (mode, forced_no, says) in [
            (TailscaleMode::No, false, Some("tailscale = \"no\"")),
            (TailscaleMode::Auto, true, Some("--no-tailscale")),
            (TailscaleMode::Yes, true, Some("--no-tailscale")),
            (TailscaleMode::Auto, false, None),
            (TailscaleMode::Yes, false, None),
        ] {
            let ring = dux_core::activity::ActivityRing::new(100);
            let console = Console::capture(ring.clone());
            let ts = TailscaleLoop::new(
                mode,
                if forced_no {
                    NoTailscaleFlag::Given
                } else {
                    NoTailscaleFlag::Absent
                },
                None,
                None,
                &control,
                Arc::new(|| Err(TailscaleUnavailable::NoAddress)),
            );
            ts.say_not_checking(&console);
            let texts = ring_texts(&ring);
            match says {
                Some(why) => {
                    assert_eq!(texts.len(), 1, "{mode:?} {forced_no}: {texts:#?}");
                    for needle in ["not checking Tailscale", why, "Funnel", "signs in too"] {
                        assert!(texts[0].contains(needle), "{needle}: {}", texts[0]);
                    }
                }
                None => assert!(texts.is_empty(), "{mode:?}: {texts:#?}"),
            }
        }
    }

    /// The flip's header URL list follows the serve live: the `MagicDNS` URL (the
    /// https serve URL when a route points at dux) arrives when the name is
    /// read, moves with a rename, and goes when the mode says `no`.
    #[tokio::test]
    async fn the_flips_url_list_follows_the_name_live() {
        let (_primary, primary_addr) = primary_listener();
        let ring = dux_core::activity::ActivityRing::new(2000);
        let console = Console::capture(ring.clone());
        let (identify, slot) = scripted_identity(named(
            "demo-box.old-tailnet.ts.net",
            &[("https://demo-box.old-tailnet.ts.net", false)],
        ));
        let h =
            Harness::start_with_console(TailscaleMode::Auto, Some(primary_addr), identify, console);
        // The harness registers no legs, so the list is the tailnet extras alone.
        let wait_for = |want: Vec<String>| {
            let ring = ring.clone();
            async move {
                let deadline = tokio::time::Instant::now() + WAIT;
                loop {
                    let got = ring.serve_urls();
                    if got == want {
                        return;
                    }
                    assert!(
                        tokio::time::Instant::now() < deadline,
                        "serve URLs are {got:?}, wanted {want:?}"
                    );
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
            }
        };
        wait_for(vec!["https://demo-box.old-tailnet.ts.net".to_string()]).await;
        *slot.lock().unwrap() = Ok(named(
            "demo-box.example-tailnet.ts.net",
            &[("https://demo-box.example-tailnet.ts.net", false)],
        ));
        wait_for(vec!["https://demo-box.example-tailnet.ts.net".to_string()]).await;
        h.control.set_mode(TailscaleMode::No).await;
        wait_for(Vec::new()).await;
        h.finish().await;
    }

    #[tokio::test]
    async fn switching_to_no_forgets_the_name_and_yes_reads_it_again() {
        use axum::http::StatusCode;
        let tmp = dux_core::test_scratch::ScratchDir::new();
        let (_primary, primary_addr) = primary_listener();
        let (identify, _slot) = scripted_identity(named("box.tail.ts.net", &[]));
        let h = Harness::start_with_identity(
            TailscaleMode::Auto,
            Some(primary_addr),
            Arc::new(|| Err(TailscaleUnavailable::NoAddress)),
            identify,
        );
        let app = router_over(&h, &tmp);
        until_status(&app, "box.tail.ts.net", StatusCode::OK).await;

        h.control.set_mode(TailscaleMode::No).await;
        assert_eq!(
            status_for(&app, "box.tail.ts.net").await,
            StatusCode::FORBIDDEN
        );
        assert!(
            h.control.own_magicdns_name().snapshot().is_empty(),
            "no is a promise to stay off the tailnet, name included"
        );

        // `yes` looks once, the name included.
        assert_eq!(
            h.control.set_mode(TailscaleMode::Yes).await,
            TailscaleModeOutcome::NothingDetected,
            "no address in this test, which is not what this test is about"
        );
        assert_eq!(status_for(&app, "box.tail.ts.net").await, StatusCode::OK);
        h.finish().await;
    }

    #[tokio::test]
    async fn a_serve_route_shows_up_in_the_urls_and_funnel_withdraws_the_name() {
        use axum::http::StatusCode;
        let tmp = dux_core::test_scratch::ScratchDir::new();
        let (_primary, primary_addr) = primary_listener();
        let (identify, slot) = scripted_identity(named(
            "box.tail.ts.net",
            &[("https://box.tail.ts.net", false)],
        ));
        let h = Harness::start_with_identity(
            TailscaleMode::Auto,
            Some(primary_addr),
            Arc::new(|| Err(TailscaleUnavailable::NoAddress)),
            identify,
        );
        let app = router_over(&h, &tmp);
        until_status(&app, "box.tail.ts.net:443", StatusCode::OK).await;
        let urls = h.control.tailnet_urls(&[primary_addr]);
        assert_eq!(urls.serve, vec!["https://box.tail.ts.net".to_string()]);

        // The same route, now published to the internet.
        *slot.lock().unwrap() = Ok(named(
            "box.tail.ts.net",
            &[("https://box.tail.ts.net", true)],
        ));
        h.control.set_mode(TailscaleMode::Auto).await;
        until_status(&app, "box.tail.ts.net:443", StatusCode::FORBIDDEN).await;
        assert_eq!(
            h.control.tailnet_urls(&[primary_addr]),
            crate::serve_legs::TailnetUrls::default(),
            "no URL is offered on a name the guard refuses"
        );
        h.finish().await;
    }

    #[tokio::test]
    async fn switching_to_no_drops_the_leg_stops_the_watcher_and_closes_the_host_rule() {
        let (_primary, primary_addr) = primary_listener();
        let leg = SocketAddr::new(leg_ip(), primary_addr.port());
        let h = Harness::start(
            TailscaleMode::Auto,
            NoTailscaleFlag::Absent,
            Some(primary_addr),
            Some(leg),
            Arc::new(|| Ok(leg_ip())),
        );
        assert!(
            h.control.watched().load(Ordering::SeqCst),
            "auto starts a watcher"
        );

        let outcome = h.control.set_mode(TailscaleMode::No).await;
        assert_eq!(outcome, TailscaleModeOutcome::Detached);
        assert_eq!(h.bound(), None, "the leg is gone");
        assert!(
            !h.control.watched().load(Ordering::SeqCst),
            "and nothing is watching for it any more"
        );
        assert!(
            !h.control.host_literals().load(Ordering::SeqCst),
            "the Host guard must stop admitting tailnet literals with the leg"
        );
        h.finish().await;
    }

    #[tokio::test]
    async fn switching_to_yes_binds_what_the_detection_found() {
        let (_primary, primary_addr) = primary_listener();
        let h = Harness::start(
            TailscaleMode::No,
            NoTailscaleFlag::Absent,
            Some(primary_addr),
            None,
            Arc::new(|| Ok(leg_ip())),
        );

        let outcome = h.control.set_mode(TailscaleMode::Yes).await;
        let expected = SocketAddr::new(leg_ip(), primary_addr.port());
        assert_eq!(
            outcome,
            TailscaleModeOutcome::Applied {
                bound: Some(expected)
            }
        );
        assert_eq!(h.bound(), Some(expected));
        assert!(
            h.shutdown.has_leg(expected),
            "a real listener must be serving there"
        );
        assert!(
            h.control.host_literals().load(Ordering::SeqCst),
            "and the Host guard must admit tailnet literals again"
        );
        assert!(
            !h.control.watched().load(Ordering::SeqCst),
            "yes looks once; nothing keeps watching"
        );
        h.finish().await;
    }

    #[tokio::test]
    async fn switching_to_yes_with_no_address_warns_and_binds_nothing() {
        let (_primary, primary_addr) = primary_listener();
        let h = Harness::start(
            TailscaleMode::No,
            NoTailscaleFlag::Absent,
            Some(primary_addr),
            None,
            Arc::new(|| Err(TailscaleUnavailable::NoAddress)),
        );

        assert_eq!(
            h.control.set_mode(TailscaleMode::Yes).await,
            TailscaleModeOutcome::NothingDetected
        );
        assert_eq!(h.bound(), None);
        h.finish().await;
    }

    #[tokio::test]
    async fn switching_to_auto_starts_a_watcher_that_probes_at_once() {
        let (_primary, primary_addr) = primary_listener();
        let (probed_tx, probed_rx) = std::sync::mpsc::channel();
        let h = Harness::start(
            TailscaleMode::No,
            NoTailscaleFlag::Absent,
            Some(primary_addr),
            None,
            Arc::new(move || {
                let _ = probed_tx.send(());
                Err(TailscaleUnavailable::NoAddress)
            }),
        );

        assert_eq!(
            h.control.set_mode(TailscaleMode::Auto).await,
            TailscaleModeOutcome::Applied { bound: None },
            "nothing is bound yet, and dux is watching for it"
        );
        assert!(h.control.watched().load(Ordering::SeqCst));
        probed_rx
            .recv_timeout(WAIT)
            .expect("the watcher must probe before its first park, not a period later");
        h.finish().await;
    }

    #[tokio::test]
    async fn switching_from_yes_to_auto_keeps_the_leg_that_is_already_serving() {
        let (_primary, primary_addr) = primary_listener();
        let leg = SocketAddr::new(leg_ip(), primary_addr.port());
        let h = Harness::start(
            TailscaleMode::Yes,
            NoTailscaleFlag::Absent,
            Some(primary_addr),
            Some(leg),
            // The interface is still there, so the watcher's first probe plans
            // nothing and the listener is left exactly where it was.
            Arc::new(move || Ok(leg_ip())),
        );

        assert_eq!(
            h.control.set_mode(TailscaleMode::Auto).await,
            TailscaleModeOutcome::Applied { bound: Some(leg) }
        );
        assert_eq!(h.bound(), Some(leg), "the leg is untouched");
        h.finish().await;
    }

    #[tokio::test]
    async fn a_run_started_with_no_tailscale_refuses_and_changes_nothing() {
        let (_primary, primary_addr) = primary_listener();
        let h = Harness::start(
            TailscaleMode::No,
            NoTailscaleFlag::Given,
            Some(primary_addr),
            None,
            Arc::new(|| Ok(leg_ip())),
        );

        for mode in [TailscaleMode::Auto, TailscaleMode::Yes] {
            assert_eq!(
                h.control.set_mode(mode).await,
                TailscaleModeOutcome::RefusedForcedNo
            );
        }
        assert_eq!(h.bound(), None, "nothing was bound behind the refusal");
        assert!(!h.control.watched().load(Ordering::SeqCst));
        assert!(
            !h.control.host_literals().load(Ordering::SeqCst),
            "and the Host guard stayed closed"
        );
        h.finish().await;
    }

    #[tokio::test]
    async fn the_leg_command_lane_stays_open_in_the_static_modes() {
        // The loop holds a sender for its whole life, so a mode with no watcher
        // behind it is not a closed channel: switching back to `auto` later must
        // find the arm still listening.
        let (_primary, primary_addr) = primary_listener();
        let leg = SocketAddr::new(leg_ip(), primary_addr.port());
        let h = Harness::start(
            TailscaleMode::Yes,
            NoTailscaleFlag::Absent,
            Some(primary_addr),
            None,
            Arc::new(|| Err(TailscaleUnavailable::NoAddress)),
        );
        assert!(
            !h.control.watched().load(Ordering::SeqCst),
            "yes starts no ADDRESS watcher, only one for the name"
        );

        // Generation 1: the one the name watcher `yes` starts with is on.
        h.legs
            .send((1, WatchEvent::Leg(LegCommand::Bind(leg))))
            .await
            .expect("the lane must still be open");
        let bound = tokio::time::timeout(WAIT, async {
            loop {
                if h.bound() == Some(leg) {
                    return;
                }
                tokio::task::yield_now().await;
            }
        })
        .await;
        assert!(bound.is_ok(), "the loop must still act on leg commands");
        h.finish().await;
    }

    #[tokio::test]
    async fn a_command_from_a_replaced_watcher_generation_is_dropped() {
        // A watcher parked in a probe when the mode changed comes back with a
        // command for the mode dux already left. Acting on it would re-bind the
        // leg the change just let go.
        let (_primary, primary_addr) = primary_listener();
        let stale = SocketAddr::new("127.0.0.3".parse::<IpAddr>().unwrap(), primary_addr.port());
        let current = SocketAddr::new(leg_ip(), primary_addr.port());
        // A detection that never answers, so neither watcher thread emits
        // anything of its own and the only commands the loop sees are this
        // test's.
        let (release, parked) = std::sync::mpsc::channel::<()>();
        let parked = std::sync::Mutex::new(parked);
        let h = Harness::start(
            TailscaleMode::Auto,
            NoTailscaleFlag::Absent,
            Some(primary_addr),
            None,
            Arc::new(move || {
                let _ = parked.lock().expect("not poisoned").recv();
                Err(TailscaleUnavailable::NoAddress)
            }),
        );

        // The startup watcher is generation 1; this change replaces it with 2.
        assert_eq!(
            h.control.set_mode(TailscaleMode::Auto).await,
            TailscaleModeOutcome::Applied { bound: None }
        );

        // One lane, so these arrive in order: once the current-generation command
        // has been acted on, the stale one has already been decided.
        h.legs
            .send((1, WatchEvent::Leg(LegCommand::Bind(stale))))
            .await
            .unwrap();
        h.legs
            .send((2, WatchEvent::Leg(LegCommand::Bind(current))))
            .await
            .unwrap();
        let landed = tokio::time::timeout(WAIT, async {
            loop {
                if h.bound() == Some(current) {
                    return;
                }
                tokio::task::yield_now().await;
            }
        })
        .await;
        assert!(landed.is_ok(), "the current generation's command must land");
        assert!(
            !h.shutdown.has_leg(stale),
            "a stale generation's bind must never have been served"
        );
        drop(release);
        h.finish().await;
    }

    #[tokio::test]
    async fn a_watcher_command_from_before_the_switch_to_no_is_dropped() {
        // A watcher whose probe returned in the window between the switch to
        // `no` storing its stop flag and the loop reading the next command is
        // still allowed to emit. Its bind must not put the leg back.
        let (_primary, primary_addr) = primary_listener();
        let leg = SocketAddr::new(leg_ip(), primary_addr.port());
        let stale = SocketAddr::new("127.0.0.3".parse::<IpAddr>().unwrap(), primary_addr.port());
        // A detection that never answers, so the only commands the loop sees are
        // this test's.
        let (release, parked) = std::sync::mpsc::channel::<()>();
        let parked = std::sync::Mutex::new(parked);
        let h = Harness::start(
            TailscaleMode::Auto,
            NoTailscaleFlag::Absent,
            Some(primary_addr),
            Some(leg),
            Arc::new(move || {
                let _ = parked.lock().expect("not poisoned").recv();
                Err(TailscaleUnavailable::NoAddress)
            }),
        );

        assert_eq!(
            h.control.set_mode(TailscaleMode::No).await,
            TailscaleModeOutcome::Detached
        );

        // Generation 1 is the startup watcher's, which `no` stopped.
        h.legs
            .send((1, WatchEvent::Leg(LegCommand::Bind(stale))))
            .await
            .unwrap();
        // One lane, so once this has been acted on the stale one has already
        // been decided.
        h.legs
            .send((2, WatchEvent::Leg(LegCommand::Bind(leg))))
            .await
            .unwrap();
        let landed = tokio::time::timeout(WAIT, async {
            loop {
                if h.bound() == Some(leg) {
                    return;
                }
                tokio::task::yield_now().await;
            }
        })
        .await;
        assert!(
            landed.is_ok(),
            "stopping a watcher must move the generation on, so the next one is current"
        );
        assert!(
            !h.shutdown.has_leg(stale),
            "a watcher stopped by the switch to no must not re-bind the leg"
        );
        drop(release);
        h.finish().await;
    }

    #[tokio::test]
    async fn a_mode_that_wants_a_leg_changes_nothing_when_there_is_no_primary() {
        // No primary means no port to hang a leg on, so there is nothing for a
        // watcher to do. Opening the Host guard's tailnet-literal rule anyway
        // would admit tailnet Host headers with nothing watching behind them.
        for mode in [TailscaleMode::Auto, TailscaleMode::Yes] {
            let h = Harness::start(
                TailscaleMode::No,
                NoTailscaleFlag::Absent,
                None,
                None,
                Arc::new(|| Ok(leg_ip())),
            );
            assert_eq!(
                h.control.set_mode(mode).await,
                TailscaleModeOutcome::NoPrimary
            );
            assert!(
                !h.control.host_literals().load(Ordering::SeqCst),
                "{mode:?} must leave the Host guard where it found it"
            );
            assert!(
                !h.control.watched().load(Ordering::SeqCst),
                "{mode:?} must leave nothing claiming to watch"
            );
            h.finish().await;
        }
    }

    #[tokio::test]
    async fn choosing_yes_again_leaves_a_leg_that_is_already_bound_alone() {
        // Re-binding dux's own port fails with EADDRINUSE and warns about a
        // conflict that is dux itself, so the idempotence guard has to hold on
        // the mode the serve is already in.
        let (_primary, primary_addr) = primary_listener();
        let leg = SocketAddr::new(leg_ip(), primary_addr.port());
        // The leg's address genuinely occupied, so a re-bind cannot succeed
        // quietly: it would drop the leg from the registry on the way through.
        let _occupied = std::net::TcpListener::bind(leg).expect("the leg address is free");
        let h = Harness::start(
            TailscaleMode::Yes,
            NoTailscaleFlag::Absent,
            Some(primary_addr),
            Some(leg),
            Arc::new(|| Ok(leg_ip())),
        );

        assert_eq!(
            h.control.set_mode(TailscaleMode::Yes).await,
            TailscaleModeOutcome::Applied { bound: Some(leg) }
        );
        assert!(
            h.shutdown.has_leg(leg),
            "the leg that was serving must still be serving"
        );
        assert_eq!(h.bound(), Some(leg));
        h.finish().await;
    }

    /// The probe the loop calls, boxed so a test can script it.
    type Detector = Arc<dyn Fn() -> Result<IpAddr, TailscaleUnavailable> + Send + Sync>;

    /// A detector the test can hold parked, plus the signal that it started.
    fn parked_detector() -> (
        Detector,
        tokio::sync::mpsc::UnboundedReceiver<()>,
        std::sync::mpsc::Sender<()>,
    ) {
        // The "it started" signal is a tokio channel and the park is a std one:
        // the test AWAITS the first (blocking on it would stop the runtime the
        // serve loop is on) and the detector BLOCKS on the second, which is the
        // whole point of running it off the loop.
        let (started_tx, started_rx) = tokio::sync::mpsc::unbounded_channel();
        let (release_tx, release_rx) = std::sync::mpsc::channel::<()>();
        let release_rx = std::sync::Mutex::new(release_rx);
        let detect: Detector = Arc::new(move || {
            let _ = started_tx.send(());
            let _ = release_rx.lock().expect("not poisoned").recv();
            Err(TailscaleUnavailable::NoAddress)
        });
        (detect, started_rx, release_tx)
    }

    #[tokio::test]
    async fn a_superseded_request_is_answered_rather_than_left_hanging() {
        let (_primary, primary_addr) = primary_listener();
        let (detect, mut started, release) = parked_detector();
        let h = Harness::start(
            TailscaleMode::No,
            NoTailscaleFlag::Absent,
            Some(primary_addr),
            None,
            detect,
        );

        let control = h.control.clone();
        let first = tokio::spawn(async move { control.set_mode(TailscaleMode::Yes).await });
        tokio::time::timeout(WAIT, started.recv())
            .await
            .expect("the detection must have started");

        assert_eq!(
            h.control.set_mode(TailscaleMode::No).await,
            TailscaleModeOutcome::Applied { bound: None },
            "the newer request is carried out"
        );
        let superseded = tokio::time::timeout(WAIT, first)
            .await
            .expect("the older request must be answered, not dropped")
            .expect("the request task joins");
        assert_eq!(superseded, TailscaleModeOutcome::Superseded);
        drop(release);
        h.finish().await;
    }

    #[tokio::test]
    async fn a_parked_detection_does_not_stop_the_parent_lane_from_ending_the_loop() {
        // The detection is its own select arm precisely so a five-second probe
        // cannot hold a teardown, a leg death or a watcher command behind it.
        let (_primary, primary_addr) = primary_listener();
        let (detect, mut started, release) = parked_detector();
        let h = Harness::start(
            TailscaleMode::No,
            NoTailscaleFlag::Absent,
            Some(primary_addr),
            None,
            detect,
        );

        let control = h.control.clone();
        let pending = tokio::spawn(async move { control.set_mode(TailscaleMode::Yes).await });
        tokio::time::timeout(WAIT, started.recv())
            .await
            .expect("the detection must have started");

        h.shutdown.trigger();
        tokio::time::timeout(WAIT, h.task)
            .await
            .expect("a parked detection must not hold the teardown")
            .expect("the serve loop task joins");
        let answered = tokio::time::timeout(WAIT, pending)
            .await
            .expect("the pending request must be answered as the loop ends")
            .expect("the request task joins");
        assert_eq!(answered, TailscaleModeOutcome::NotServing);
        drop(release);
    }

    #[tokio::test]
    async fn a_closed_mode_lane_leaves_the_rest_of_the_loop_working() {
        // Every control handle is gone, so no mode change can arrive again. The
        // loop keeps serving: the legs, the parent lane and the teardown all
        // still work, and the mode arm is simply disabled rather than left
        // resolving instantly over a closed receiver.
        let (_primary, primary_addr) = primary_listener();
        let h = Harness::start(
            TailscaleMode::No,
            NoTailscaleFlag::Absent,
            Some(primary_addr),
            None,
            Arc::new(|| Err(TailscaleUnavailable::NoAddress)),
        );
        let Harness {
            shutdown,
            control,
            legs,
            task,
            ..
        } = h;
        drop(control);

        // Ordinary work, on the same runtime, after the lane closed.
        let leg = SocketAddr::new(leg_ip(), primary_addr.port());
        legs.send((0, WatchEvent::Leg(LegCommand::Bind(leg))))
            .await
            .expect("the leg lane is still open");
        tokio::time::timeout(WAIT, async {
            loop {
                if shutdown.has_leg(leg) {
                    return;
                }
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("a closed mode lane must not starve the rest of the loop");

        shutdown.trigger();
        tokio::time::timeout(WAIT, task)
            .await
            .expect("a tripped lane must end the serve loop")
            .expect("the serve loop task joins");
    }

    #[tokio::test]
    async fn a_control_whose_loop_is_gone_reports_that_nothing_is_serving() {
        let (control, mode_rx) = TailscaleModeControl::new(
            tokio::runtime::Handle::current(),
            Arc::new(AtomicBool::new(false)),
            Arc::new(AtomicBool::new(false)),
        );
        drop(mode_rx);
        assert_eq!(
            control.set_mode(TailscaleMode::Auto).await,
            TailscaleModeOutcome::NotServing
        );
    }
}

#[cfg(test)]
mod config_surface_tests {
    use dux_core::config::{Config, DuxPaths};
    use dux_core::engine::{ConfigSurface, ReloadCompletionGuard};
    use dux_core::worker::WorkerEvent;
    use std::sync::mpsc::{self, Sender};

    /// Minimal web-layer `ConfigSurface`: reload re-reads config (here a default)
    /// and posts `ConfigReloadReady`; `recover_render` produces a plain config text.
    struct WebConfigSurface;

    impl ConfigSurface for WebConfigSurface {
        fn start_surface(&self) -> dux_core::config::Surface {
            dux_core::config::Surface::DuxServer
        }

        fn reload(&self, _paths: DuxPaths, worker_tx: Sender<WorkerEvent>) {
            // Drive completion through the guard, matching the production surfaces
            // so the test exercises the guarded completion path rather than a bare send.
            ReloadCompletionGuard::new(worker_tx).complete(Ok(Config::default()));
        }

        fn recover_render(&self, config: &Config) -> String {
            dux_core::config_write::render_config_plain(config)
        }
    }

    /// Proves the web layer can implement `ConfigSurface` against `dux-core`
    /// alone (no TUI deps).
    #[test]
    fn web_can_implement_config_surface() {
        let (tx, rx) = mpsc::channel();
        let surface: Box<dyn ConfigSurface> = Box::new(WebConfigSurface);
        surface.reload(
            DuxPaths {
                root: std::path::PathBuf::from("/tmp/dux-web-test"),
                config_path: std::path::PathBuf::from("/tmp/dux-web-test/config.toml"),
                sessions_db_path: std::path::PathBuf::from("/tmp/dux-web-test/sessions.sqlite3"),
                worktrees_root: std::path::PathBuf::from("/tmp/dux-web-test/worktrees"),
                lock_path: std::path::PathBuf::from("/tmp/dux-web-test/dux.lock"),
                socket_path: std::path::PathBuf::from("/tmp/dux-web-test/dux.sock"),
            },
            tx,
        );
        let event = rx
            .recv_timeout(std::time::Duration::from_secs(1))
            .expect("event");
        assert!(matches!(event, WorkerEvent::ConfigReloadReady(_)));

        // recover_render produces structured plain config text.
        let body = surface.recover_render(&Config::default());
        assert!(
            body.contains("[defaults]"),
            "render missing defaults: {body}"
        );
    }
}

/// The no-password alarm in each of the three serving modes. Every mode builds
/// its router through `server::build_app`, so the alarm is worded once; these
/// prove each mode's own start path wires it to that mode's surface: the
/// console `dux server` prints, the log the start-web-server flip shows, and the
/// status lane the terminal UI reads beside its background serve.
#[cfg(test)]
mod auth_warning_mode_tests {
    use super::*;
    use std::time::{Duration, Instant};

    const WAIT: Duration = Duration::from_secs(10);
    const ALARM: &str = "No password is set and dux is reachable beyond this machine";

    fn engine_in(tmp: &std::path::Path) -> dux_core::engine::Engine {
        let paths = crate::test_support::test_paths(tmp);
        std::fs::create_dir_all(&paths.worktrees_root).unwrap();
        crate::test_support::bootstrap_test_engine(&paths).unwrap()
    }

    fn until(what: &str, mut done: impl FnMut() -> bool) {
        let deadline = Instant::now() + WAIT;
        while !done() {
            assert!(Instant::now() < deadline, "{what}");
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    /// `dux server` builds its router with `router_params` and its own stdout
    /// console; bound on every address with no password, the console prints
    /// the alarm in its error tone.
    #[test]
    fn dux_server_prints_the_alarm_on_its_console_in_red() {
        let tmp = dux_core::test_scratch::ScratchDir::new();
        let engine = engine_in(tmp.path());
        let config = engine.config.clone();
        let handle = crate::test_support::spawn_test_engine(engine, &tmp);
        let (console, sink) =
            crate::console::Console::test_capture(crate::console::Coloring::Colored);
        let runtime = tokio::runtime::Runtime::new().unwrap();
        let _app = {
            let _guard = runtime.enter();
            server::build_app(
                handle,
                axum::Router::new(),
                router_params(
                    &config,
                    console,
                    crate::server::AccessLog::Off,
                    vec!["0.0.0.0".parse().unwrap()],
                    BackgroundHooks::default(),
                ),
            )
        };
        until("dux server's console never printed the alarm", || {
            sink.contents().contains(ALARM)
        });
        let line = sink
            .contents()
            .lines()
            .find(|l| l.contains(ALARM))
            .unwrap()
            .to_string();
        assert!(line.contains("\x1b[31m"), "red: {line:?}");
        assert!(
            line.contains("dux config set server.auth.password"),
            "{line}"
        );
    }

    /// `dux server` has no status line, so a reload that moves the control
    /// socket says on its console that the new path waits for the next start.
    #[test]
    fn dux_server_says_on_its_console_that_a_new_control_socket_waits_for_a_restart() {
        let tmp = dux_core::test_scratch::ScratchDir::new();
        let engine = engine_in(tmp.path());
        let (console, sink) =
            crate::console::Console::test_capture(crate::console::Coloring::Plain);
        let grace = crate::test_support::shutdown_grace_of(&engine);
        let (handle, join) = engine_actor::spawn_engine_thread_with_console(
            engine,
            console,
            Arc::new(QuitForce::default()),
        );
        crate::test_support::tie_engine_to(&tmp, &handle, join, grace);
        std::fs::write(
            tmp.path().join("config.toml"),
            "[server]\ncontrol_socket = \"/run/user/1000/dux.sock\"\n",
        )
        .unwrap();
        let runtime = tokio::runtime::Runtime::new().unwrap();
        runtime
            .block_on(handle.apply_wire(dux_core::wire::WireCommand::ReloadConfig {}))
            .expect("the reload runs");
        until(
            "dux server's console never said the socket moves at the next start",
            || sink.contents().contains("control_socket"),
        );
        assert!(
            sink.contents().contains("next time dux starts"),
            "{}",
            sink.contents()
        );
    }

    /// The flip serves through `ServeCore` with a capturing console; its log
    /// shows the alarm once the Tailscale leg puts dux on the tailnet.
    #[test]
    fn the_flip_shows_the_alarm_in_its_log_when_the_tailnet_leg_binds() {
        let tmp = dux_core::test_scratch::ScratchDir::new();
        let engine = engine_in(tmp.path());
        let config = engine.config.clone();
        let (handle, _ends) = engine_actor::build_actor_channels(&engine);
        let ring = dux_core::activity::ActivityRing::new(500);
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let core = ServeCore::start(
            handle,
            ServeListeners {
                web: vec![listener],
                control: None,
            },
            &config,
            &Console::capture(ring.clone()),
            crate::server::AccessLog::Off,
            SignalPolicy::Inherited,
            BackgroundHooks::default(),
        )
        .unwrap();
        let texts = || -> Vec<String> {
            ring.snapshot()
                .lines
                .iter()
                .map(dux_core::serve_log::LogLine::text)
                .collect()
        };
        std::thread::sleep(Duration::from_millis(300));
        assert!(
            !texts().iter().any(|t| t.contains(ALARM)),
            "loopback alone is not beyond this machine"
        );
        *core.tailscale_mode().bound_leg().lock().unwrap() =
            Some("100.64.0.5:3890".parse().unwrap());
        until("the flip's log never showed the alarm", || {
            texts().iter().any(|t| t.contains(ALARM))
        });
        let line = texts().into_iter().find(|t| t.contains(ALARM)).unwrap();
        assert!(line.contains("100.64.0.5"), "names where: {line}");
        let _ = core.stop(&Arc::new(AtomicBool::new(false)));
    }

    /// The background serve has no console; the alarm reaches the terminal UI
    /// beside it through the engine's status lane, which its status line reads.
    #[test]
    fn the_background_serve_hands_the_alarm_to_the_terminal_ui() {
        let tmp = dux_core::test_scratch::ScratchDir::new();
        let mut engine = engine_in(tmp.path());
        engine
            .changed_files_poller_started
            .store(true, Ordering::Relaxed);
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let mut server = crate::background::BackgroundServer::start(
            &mut engine,
            vec![listener],
            Vec::new(),
            dux_core::background_serve::ServeClaims::Nothing,
            &dux_core::serve_log::StartupNotes::default(),
        )
        .unwrap();
        *server.tailscale_mode_control().bound_leg().lock().unwrap() =
            Some("100.64.0.5:3890".parse().unwrap());
        let mut said = None;
        until("the terminal UI was never told", || {
            server.service(&mut engine);
            while let Ok(event) = engine.worker_rx.try_recv() {
                if let dux_core::worker::WorkerEvent::PollerStatus(status) = event
                    && status.message.contains(ALARM)
                {
                    said = Some(status);
                }
            }
            said.is_some()
        });
        let status = said.unwrap();
        assert_eq!(status.tone, dux_core::statusline::StatusTone::Warning);
        assert!(status.quiet_on.web, "the web shows its own banner instead");
        assert!(!status.quiet_on.tui, "the terminal UI shows it");
        let _ = server.stop();
    }
}
