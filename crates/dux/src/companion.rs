//! Where the two surfaces meet.
//!
//! `dux-tui` sees only `dux-core`; `dux-web` never sees `dux-tui`. This binary is
//! the one crate that depends on both, so it is the only place a terminal UI can
//! be handed something that serves HTTP. The seam is a `dux-core` trait
//! ([`BackgroundServeCompanion`]) that the TUI calls and this module implements
//! over `dux-web`'s [`BackgroundServer`].
//!
//! The whole implementation is bookkeeping around an `Option`. The TUI decides
//! WHEN to serve (its palette commands, its config, its quit path) and binds the
//! listeners; this decides nothing and only relays.
//!
//! The one core it holds is either a web serve or, while nothing serves the
//! web, a core that serves only the control socket. Moving between the two
//! hands the socket over: the old core finishes what it accepted, and anything
//! that arrives meanwhile waits in the socket's backlog for the new one.

use dux_core::background_serve::{
    BackgroundServeCompanion, DrainedMaintenance, PtyOwnershipEvent, ServiceOutcome, TuiOwnership,
};
use dux_core::engine::{Engine, EventReaction};
use dux_web::background::BackgroundServer;

/// Holds the background web server, or the control socket's own core, when
/// either is running.
#[derive(Default)]
pub(crate) struct WebCompanion {
    server: Option<BackgroundServer>,
    /// What the last hand-over's drain did, reported with the next service turn.
    carried: ServiceOutcome,
    /// Unwatched warnings/errors carried across core hand-overs for the first browser.
    held_unwatched: Vec<dux_core::statusline::KeyedWireStatus>,
}

impl WebCompanion {
    pub(crate) fn new() -> Self {
        Self::default()
    }

    /// The core, when it serves the web.
    fn serving(&self) -> Option<&BackgroundServer> {
        self.server.as_ref().filter(|server| server.serves_web())
    }

    /// The core, when it serves the web.
    fn serving_mut(&mut self) -> Option<&mut BackgroundServer> {
        self.server.as_mut().filter(|server| server.serves_web())
    }

    /// Stop the core there is, letting the control socket finish what it
    /// already accepted.
    fn hand_over(&mut self, engine: &mut Engine) {
        let Some(server) = self.server.take() else {
            return;
        };
        let handed = server.hand_over(engine);
        self.carried.absorb(handed.drained);
        self.held_unwatched.extend(handed.held_unwatched);
        if let Some(err) = handed.error {
            dux_core::logger::warn(&format!(
                "[server] the background web server had already stopped serving before it was \
                 turned off: {err:#}"
            ));
        }
    }

    /// Drop a serve whose required listener died, so the TUI stops servicing a server
    /// that has stopped answering and says so once rather than every iteration.
    /// Returns the sentence for the user when it retired something: the status line
    /// last said "serving on ...", and nobody reads `dux.log` to learn that stopped
    /// being true.
    fn retire_if_failed(&mut self, engine: &mut Engine) -> Option<String> {
        let failed = self
            .serving()
            .is_some_and(dux_web::background::BackgroundServer::is_failed);
        if !failed {
            return None;
        }
        let mut server = self.server.take()?;
        self.held_unwatched.extend(server.drain_held_unwatched());
        let error = server.stop();
        // The control socket outlives the web serve that failed.
        self.start_control_socket(engine);
        let detail = error.map_or_else(
            || "the listener stopped accepting connections".to_string(),
            |e| format!("{e:#}"),
        );
        dux_core::logger::error(&format!(
            "[server] the background web server stopped serving: {detail}. The terminal UI and \
             every agent are unaffected; use start-background-server to serve again."
        ));
        Some(format!(
            "The web UI stopped serving in the background: {detail}. Your agents and terminals \
             are untouched and still running here. Use start-background-server to serve again."
        ))
    }

    /// One service turn of the core there is, retiring it when it stopped.
    fn service_core(&mut self, engine: &mut Engine) -> ServiceOutcome {
        let mut outcome = match self.server.as_mut() {
            Some(server) => server.service(engine),
            None => ServiceOutcome::default(),
        };
        if outcome.stopped && self.server.as_ref().is_some_and(|s| !s.serves_web()) {
            // Restarting a socket core whose loop was asked to stop could ask
            // again forever, so it stays down and says so once.
            dux_core::logger::error(
                "[server] the control socket's core stopped serving: its request channel \
                 closed. Command-line clients cannot reach this dux until it restarts.",
            );
            if let Some(server) = self.server.take() {
                server.stop();
            }
            return outcome;
        }
        if outcome.stopped && self.server.is_some() {
            // The serve's request channel closed, or something asked its loop to
            // stop. Nothing routine does that while a serve is up, so retiring it
            // is both the safe answer and the informative one: servicing a stopped
            // server every iteration forever would be a silent lie about what the
            // status line said.
            dux_core::logger::warn(
                "[server] the background web server's request channel closed, so it has stopped \
                 serving. The terminal UI and every agent are unaffected; use \
                 start-background-server to serve again.",
            );
            self.stop(engine);
            outcome.retirement = Some(
                "The web UI stopped serving in the background: its request channel closed. Your \
                 agents and terminals are untouched and still running here. Use \
                 start-background-server to serve again."
                    .to_string(),
            );
            return outcome;
        }
        // Checked after servicing rather than before, so the iteration that
        // noticed the death still drained whatever was queued.
        outcome.retirement = self.retire_if_failed(engine);
        outcome
    }
}

impl BackgroundServeCompanion for WebCompanion {
    fn on_reaction(&mut self, engine: &mut Engine, reaction: &EventReaction) {
        if let Some(server) = self.server.as_mut() {
            server.on_reaction(engine, reaction);
        }
    }

    fn note_maintenance(&mut self, maintenance: &DrainedMaintenance) {
        if maintenance.is_empty() {
            return;
        }
        if let Some(server) = self.server.as_mut() {
            server.note_maintenance(maintenance);
        }
    }

    fn service(&mut self, engine: &mut Engine) -> ServiceOutcome {
        // A hand-over before this turn (a start or a stop) owes its drain first;
        // one this turn runs (a retirement) owes it after.
        let mut reported = self.take_handed_over();
        reported.absorb(self.service_core(engine));
        reported.absorb(self.take_handed_over());
        reported
    }

    fn take_handed_over(&mut self) -> ServiceOutcome {
        std::mem::take(&mut self.carried)
    }

    fn note_config_applied(&mut self, config: &dux_core::config::Config) {
        if let Some(server_handle) = self.server.as_mut() {
            server_handle.note_config_applied(config);
        }
    }

    fn note_engine_activity(&mut self, command_applies: u64) {
        if let Some(server) = self.server.as_mut() {
            server.note_engine_activity(command_applies);
        }
    }

    fn set_tailscale_mode(&mut self, engine: &Engine, mode: dux_core::config::TailscaleMode) {
        if let Some(server) = self.serving() {
            server.set_tailscale_mode(mode, engine.worker_tx.clone());
        }
    }

    fn is_serving(&self) -> bool {
        self.serving().is_some()
    }

    fn has_core(&self) -> bool {
        self.server.is_some()
    }

    fn start_control_socket(&mut self, engine: &mut Engine) {
        if self.server.is_some() {
            return;
        }
        match BackgroundServer::start_control_only(engine) {
            Ok(Some(mut core)) => {
                core.restore_held_unwatched(std::mem::take(&mut self.held_unwatched));
                self.server = Some(core);
            }
            Ok(None) => self.server = None,
            Err(err) => dux_core::logger::error(&format!(
                "[server] could not serve the control socket: {err:#}. Command-line clients \
                 cannot reach this dux until it restarts."
            )),
        }
    }

    fn release(&mut self, engine: &mut Engine) {
        self.hand_over(engine);
    }

    fn urls(&self) -> Vec<String> {
        self.serving()
            .map_or_default(dux_web::background::BackgroundServer::urls)
    }

    fn browsers(&self) -> usize {
        // No serve, no browsers: the count is structurally zero rather than
        // remembered from last time.
        self.serving()
            .map_or(0, dux_web::background::BackgroundServer::browsers)
    }

    fn start(
        &mut self,
        engine: &mut Engine,
        listeners: Vec<std::net::TcpListener>,
        urls: Vec<String>,
        claims: dux_core::background_serve::ServeClaims,
        startup: dux_core::serve_log::StartupNotes,
    ) -> Result<Vec<String>, String> {
        if self.is_serving() {
            return Err("The web UI is already serving in the background.".to_string());
        }
        // The control socket moves to the new serve.
        self.hand_over(engine);
        // The listeners are already bound, so a failure here is a runtime or
        // adoption problem rather than a busy port; either way nothing has been
        // taken away from the terminal UI, and dropping `listeners` with the error
        // releases the addresses again.
        match BackgroundServer::start(engine, listeners, urls, claims, &startup) {
            Ok(mut server) => {
                server.restore_held_unwatched(std::mem::take(&mut self.held_unwatched));
                let urls = server.urls();
                self.server = Some(server);
                Ok(urls)
            }
            Err(err) => {
                self.start_control_socket(engine);
                Err(format!("Could not start the web server: {err:#}"))
            }
        }
    }

    fn server_log_path(&self) -> Option<std::path::PathBuf> {
        self.server
            .as_ref()
            .and_then(dux_web::background::BackgroundServer::server_log_path)
    }

    fn ownership(&self) -> Option<TuiOwnership> {
        self.server
            .as_ref()
            .and_then(dux_web::background::BackgroundServer::ownership)
    }

    fn publish_ownership_events(&mut self, events: &[PtyOwnershipEvent]) {
        if let Some(server) = self.serving_mut() {
            server.publish_ownership_events(events);
        }
    }

    fn stop(&mut self, engine: &mut Engine) {
        if !self.is_serving() {
            return;
        }
        // Stopping trips the PTY forwarders' teardown flag before it waits on
        // anything, then reaps the legs and the runtime under bounded timeouts.
        self.hand_over(engine);
        self.start_control_socket(engine);
    }
}

#[cfg(test)]
mod tests {
    use std::io::{Read, Write};
    use std::net::{SocketAddr, TcpListener, TcpStream};
    use std::os::unix::fs::PermissionsExt;
    use std::path::{Path, PathBuf};
    use std::sync::atomic::Ordering;
    use std::time::{Duration, Instant};

    use dux_core::background_serve::{BackgroundServeCompanion, ServeClaims};
    use dux_core::config::DuxPaths;
    use dux_core::engine::{EventReaction, MISSING_PROVIDERS_STATUS_KEY, StatusUpdate};
    use dux_core::serve_log::StartupNotes;

    use super::WebCompanion;

    struct ScratchRoot(PathBuf);

    impl ScratchRoot {
        fn new(name: &str) -> Self {
            static COUNTER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
            let seq = COUNTER.fetch_add(1, Ordering::Relaxed);
            let path = std::env::temp_dir()
                .join(format!("dux-companion-{name}-{}-{seq}", std::process::id()));
            let _ = std::fs::remove_dir_all(&path);
            std::fs::create_dir_all(&path).expect("create temp root");
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o700))
                .expect("owner-only temp root");
            Self(path)
        }

        fn path(&self) -> &Path {
            &self.0
        }
    }

    impl Drop for ScratchRoot {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn engine_with_control_socket(
        name: &str,
        config_toml: &str,
    ) -> (dux_core::engine::Engine, ScratchRoot) {
        let scratch = ScratchRoot::new(name);
        let paths = DuxPaths {
            root: scratch.path().to_path_buf(),
            config_path: scratch.path().join("config.toml"),
            sessions_db_path: scratch.path().join("sessions.sqlite3"),
            worktrees_root: scratch.path().join("worktrees"),
            lock_path: scratch.path().join("dux.lock"),
            socket_path: scratch.path().join("dux.sock"),
        };
        std::fs::create_dir_all(&paths.worktrees_root).expect("worktrees dir");
        std::fs::write(&paths.config_path, config_toml).expect("write config");
        let mut engine = dux_web::bootstrap::bootstrap_engine(&paths).expect("bootstrap engine");
        engine.config.server.tailscale = "no".to_string();
        engine
            .changed_files_poller_started
            .store(true, Ordering::Relaxed);
        assert_eq!(
            dux_core::control_socket::open(&mut engine.single_instance_lock, &paths.socket_path),
            None
        );
        (engine, scratch)
    }

    fn collect_events_frames_over_ws(
        addr: SocketAddr,
        window: Duration,
    ) -> std::thread::JoinHandle<Vec<serde_json::Value>> {
        std::thread::spawn(move || {
            let mut stream =
                TcpStream::connect_timeout(&addr, Duration::from_secs(3)).expect("connect ws");
            stream
                .set_read_timeout(Some(Duration::from_secs(3)))
                .expect("handshake timeout");
            write!(
                stream,
                "GET /ws/events HTTP/1.1\r\n\
                 Host: {addr}\r\n\
                 Origin: http://{addr}\r\n\
                 Upgrade: websocket\r\n\
                 Connection: Upgrade\r\n\
                 Sec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\n\
                 Sec-WebSocket-Version: 13\r\n\r\n"
            )
            .expect("send upgrade");
            let mut buf = Vec::new();
            let mut byte = [0u8; 1];
            while !buf.ends_with(b"\r\n\r\n") {
                stream.read_exact(&mut byte).expect("read handshake");
                buf.push(byte[0]);
            }
            let headers = String::from_utf8_lossy(&buf);
            assert!(
                headers.starts_with("HTTP/1.1 101"),
                "expected 101 upgrade, got {headers}"
            );

            stream
                .set_read_timeout(Some(Duration::from_millis(40)))
                .expect("frame timeout");
            let mut frames = Vec::new();
            let deadline = Instant::now() + window;
            while Instant::now() < deadline {
                let mut header = [0u8; 2];
                match stream.read_exact(&mut header) {
                    Ok(()) => {}
                    Err(err)
                        if matches!(
                            err.kind(),
                            std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                        ) =>
                    {
                        continue;
                    }
                    Err(_) => break,
                }
                let opcode = header[0] & 0x0f;
                let masked = (header[1] & 0x80) != 0;
                let mut len = u64::from(header[1] & 0x7f);
                if len == 126 {
                    let mut ext = [0u8; 2];
                    if stream.read_exact(&mut ext).is_err() {
                        break;
                    }
                    len = u64::from(u16::from_be_bytes(ext));
                } else if len == 127 {
                    let mut ext = [0u8; 8];
                    if stream.read_exact(&mut ext).is_err() {
                        break;
                    }
                    len = u64::from_be_bytes(ext);
                }
                let mask = if masked {
                    let mut m = [0u8; 4];
                    if stream.read_exact(&mut m).is_err() {
                        break;
                    }
                    Some(m)
                } else {
                    None
                };
                let payload_len = usize::try_from(len).expect("frame length fits usize");
                let mut payload = vec![0u8; payload_len];
                if stream.read_exact(&mut payload).is_err() {
                    break;
                }
                if let Some(m) = mask {
                    for (idx, b) in payload.iter_mut().enumerate() {
                        *b ^= m[idx % 4];
                    }
                }
                if opcode == 0x8 {
                    break;
                }
                if opcode == 0x1
                    && let Ok(frame) = serde_json::from_slice::<serde_json::Value>(&payload)
                    && matches!(
                        frame.get("event").and_then(serde_json::Value::as_str),
                        Some("status" | "status_cleared")
                    )
                {
                    frames.push(frame);
                }
            }
            frames
        })
    }

    fn connect_and_collect(
        companion: &mut WebCompanion,
        engine: &mut dux_core::engine::Engine,
        addr: SocketAddr,
        window: Duration,
    ) -> Vec<serde_json::Value> {
        let reader = collect_events_frames_over_ws(addr, window);
        let deadline = Instant::now() + window + Duration::from_secs(2);
        while !reader.is_finished() && Instant::now() < deadline {
            companion.service(engine);
            std::thread::sleep(Duration::from_millis(5));
        }
        reader.join().expect("ws reader thread")
    }

    #[test]
    fn starting_the_background_server_keeps_other_held_unwatched_messages_for_the_first_browser() {
        let (mut engine, _scratch) =
            engine_with_control_socket("held-messages", "[defaults]\nprovider = \"ghost\"\n");
        while engine.worker_rx.try_recv().is_ok() {}

        let mut companion = WebCompanion::new();
        companion.start_control_socket(&mut engine);
        assert!(companion.has_core() && !companion.is_serving());

        // An unwatched warning and an unwatched error arrive while only the control
        // socket core is running, before the background web server starts.
        companion.on_reaction(
            &mut engine,
            &EventReaction::Status(
                StatusUpdate::warning("Could not refresh pull requests right now.")
                    .with_key("pr-sync"),
            ),
        );
        companion.on_reaction(
            &mut engine,
            &EventReaction::Status(
                StatusUpdate::error("Agent launch failed for alpha.").with_key("launch:alpha"),
            ),
        );

        let listener = TcpListener::bind("127.0.0.1:0").expect("bind loopback");
        let addr = listener.local_addr().expect("local addr");
        companion
            .start(
                &mut engine,
                vec![listener],
                vec![format!("http://{addr}")],
                ServeClaims::Nothing,
                StartupNotes::default(),
            )
            .expect("background serve starts");

        // The first browser receives the standing missing-providers warning AND both
        // other messages that were held before the background server started.
        let first_frames = connect_and_collect(
            &mut companion,
            &mut engine,
            addr,
            Duration::from_millis(350),
        );
        let has_key = |frames: &[serde_json::Value], key: &str| {
            frames
                .iter()
                .filter(|f| f["event"] == "status" && f["key"] == key)
                .count()
        };
        assert_eq!(
            has_key(&first_frames, MISSING_PROVIDERS_STATUS_KEY),
            1,
            "first browser must see missing-providers once: {first_frames:?}"
        );
        assert_eq!(
            has_key(&first_frames, "pr-sync"),
            1,
            "first browser must see the warning held before background serve started: {first_frames:?}"
        );
        assert_eq!(
            has_key(&first_frames, "launch:alpha"),
            1,
            "first browser must see the error held before background serve started: {first_frames:?}"
        );

        // A second browser connecting right after does not replay the carried warning/error.
        let second_frames = connect_and_collect(
            &mut companion,
            &mut engine,
            addr,
            Duration::from_millis(250),
        );
        assert_eq!(
            has_key(&second_frames, "pr-sync"),
            0,
            "second browser must not replay carried warning: {second_frames:?}"
        );
        assert_eq!(
            has_key(&second_frames, "launch:alpha"),
            0,
            "second browser must not replay carried error: {second_frames:?}"
        );

        // Stopping and restarting while unwatched preserves a new held error across the cycle.
        companion.on_reaction(
            &mut engine,
            &EventReaction::Status(
                StatusUpdate::error("Worktree removal failed for beta.")
                    .with_key("worktree-remove:beta"),
            ),
        );
        companion.stop(&mut engine);
        let listener2 = TcpListener::bind("127.0.0.1:0").expect("bind second loopback");
        let addr2 = listener2.local_addr().expect("second local addr");
        companion
            .start(
                &mut engine,
                vec![listener2],
                vec![format!("http://{addr2}")],
                ServeClaims::Nothing,
                StartupNotes::default(),
            )
            .expect("second background serve starts");
        let after_restart = connect_and_collect(
            &mut companion,
            &mut engine,
            addr2,
            Duration::from_millis(350),
        );
        assert_eq!(
            has_key(&after_restart, "worktree-remove:beta"),
            1,
            "error held before stop/start must survive to the next serve's first browser: {after_restart:?}"
        );

        companion.release(&mut engine);
    }
}
