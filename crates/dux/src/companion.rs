//! Where the two surfaces meet: the one crate depending on both `dux-tui` and
//! `dux-web`, implementing `dux-core`'s `BackgroundServeCompanion` over it.

use dux_core::background_serve::{
    BackgroundServeCompanion, DrainedMaintenance, PtyOwnershipEvent, ServiceOutcome, TuiOwnership,
};
use dux_core::engine::{Engine, EventReaction};
use dux_web::background::{BackgroundServer, Retiring};

/// Holds the background web server, or the control socket's own core, when
/// either is running.
#[derive(Default)]
pub(crate) struct WebCompanion {
    server: Option<BackgroundServer>,
    /// A core a start or a stop asked to stop that still owes answers to the
    /// requests it already accepted: `service` answers them a turn at a time, so
    /// the thread that draws the screen never waits for them. A list, because a
    /// second start or stop can arrive inside the first's bound.
    retiring: Vec<Retiring>,
    /// What the last hand-over's drain did, reported with the next service turn.
    carried: ServiceOutcome,
    /// Unwatched warnings/errors carried across core hand-overs for the first browser.
    held_unwatched: Vec<dux_core::statusline::KeyedWireStatus>,
}

impl WebCompanion {
    pub(crate) fn new() -> Self {
        Self::default()
    }

    fn serving(&self) -> Option<&BackgroundServer> {
        self.server.as_ref().filter(|server| server.serves_web())
    }

    fn serving_mut(&mut self) -> Option<&mut BackgroundServer> {
        self.server.as_mut().filter(|server| server.serves_web())
    }

    /// How many requests the control socket has begun handling, for a test that
    /// must know the serve started on one before it stops.
    #[cfg(test)]
    fn control_requests_started(&self) -> usize {
        self.server
            .as_ref()
            .map_or(0, BackgroundServer::control_requests_started)
    }

    /// Stop the core there is, letting the control socket finish what it
    /// already accepted on the caller's thread: the terminal UI is leaving, so
    /// no later turn will do it.
    fn hand_over(&mut self, engine: &mut Engine) {
        self.retire();
        while !self.turn_retiring(engine) {
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
    }

    /// Take the core there is into `retiring`, with its control socket asked to
    /// stop: a start or a stop that follows answers what it already accepted
    /// one turn at a time, so nothing waits here.
    fn retire(&mut self) {
        let Some(mut server) = self.server.take() else {
            return;
        };
        // What the core held for the first browser leaves with it now, so the
        // serve that replaces it restores them before any browser connects.
        self.held_unwatched.extend(server.drain_held_unwatched());
        self.retiring.push(server.retire());
    }

    /// Answer what the retiring cores still owe, one turn's worth each; `true`
    /// once none is left. What each turn did is carried to this service turn,
    /// and what they hold for the first browser moves to the core there is.
    fn turn_retiring(&mut self, engine: &mut Engine) -> bool {
        let mut owed = Vec::new();
        self.retiring.retain_mut(|retiring| {
            let gone = retiring.turn(engine);
            owed.push(retiring.take_handed());
            !gone
        });
        for handed in owed {
            self.carried.absorb(handed.drained);
            match self.server.as_mut() {
                Some(server) => server.restore_held_unwatched(handed.held_unwatched),
                None => self.held_unwatched.extend(handed.held_unwatched),
            }
            if let Some(err) = handed.error {
                dux_core::logger::warn(&format!(
                    "[server] the background web server had already stopped serving before it was \
                     turned off: {err:#}"
                ));
            }
        }
        self.retiring.is_empty()
    }

    /// Drop a serve whose required listener died, returning the sentence that
    /// replaces the status line's "serving on ..." so it stops being a lie.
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
            // The serve's request channel closed or its loop was asked to stop;
            // nothing routine does that, so retiring it keeps the status line from lying.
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
        // A retiring core's turn comes first: it owes answers to the requests
        // the start or stop before it left behind.
        self.turn_retiring(engine);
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
        self.server.is_some() || !self.retiring.is_empty()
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
        // The control socket moves to the new serve; the core it leaves answers
        // what it already accepted on the next service turns.
        self.retire();
        // The listeners are already bound, so a failure here is a runtime or
        // adoption problem, not a busy port; dropping them with the error releases the addresses.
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
        // The serve that was running answers what it already accepted on the
        // next service turns, beside the control socket the plain core serves.
        self.retire();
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
            let _ = stream.write_all(&[0x88, 0x80, 0, 0, 0, 0]);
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

    fn start_companion_on_loopback(
        companion: &mut WebCompanion,
        engine: &mut dux_core::engine::Engine,
    ) -> SocketAddr {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind loopback");
        let addr = listener.local_addr().expect("local addr");
        companion
            .start(
                engine,
                vec![listener],
                vec![format!("http://{addr}")],
                ServeClaims::Nothing,
                StartupNotes::default(),
            )
            .expect("background serve starts");
        addr
    }

    fn count_status_key(frames: &[serde_json::Value], key: &str) -> usize {
        frames
            .iter()
            .filter(|f| f["event"] == "status" && f["key"] == key)
            .count()
    }

    /// Send `GET <uri>` over the control socket at `path` on its own thread, so
    /// it is in flight before anything answers it.
    fn control_request(
        path: &std::path::Path,
        uri: &str,
    ) -> std::thread::JoinHandle<Result<String, String>> {
        use std::io::{Read, Write};

        let path = path.to_path_buf();
        let uri = uri.to_string();
        std::thread::spawn(move || {
            let mut stream = std::os::unix::net::UnixStream::connect(&path)
                .map_err(|e| format!("connect failed: {e}"))?;
            stream
                .set_read_timeout(Some(Duration::from_secs(15)))
                .map_err(|e| e.to_string())?;
            write!(
                stream,
                "GET {uri} HTTP/1.1\r\nHost: dux\r\nConnection: close\r\n\r\n"
            )
            .map_err(|e| format!("write failed: {e}"))?;
            let mut response = String::new();
            stream
                .read_to_string(&mut response)
                .map_err(|e| format!("read failed: {e}"))?;
            Ok(response)
        })
    }

    /// A request whose body is still arriving, over the control socket at
    /// `path`: the core that accepted it cannot finish while it waits for the
    /// rest, so a hand-over that waited for that core would wait to its bound.
    /// The stream is returned so the test decides when the body stops.
    fn control_request_with_a_body_still_arriving(
        path: &std::path::Path,
    ) -> std::os::unix::net::UnixStream {
        use std::io::Write;

        let mut stream =
            std::os::unix::net::UnixStream::connect(path).expect("connect the control socket");
        write!(
            stream,
            "POST /api/v1/auth/password HTTP/1.1\r\nHost: dux\r\nConnection: close\r\n\
             Content-Type: application/json\r\nContent-Length: 200\r\n\r\n{{"
        )
        .expect("send the headers and the body's first byte");
        stream
    }

    /// Service `companion` the way the terminal UI's loop does until `request`
    /// has its answer, and return that answer.
    fn serviced_until_answered(
        companion: &mut WebCompanion,
        engine: &mut dux_core::engine::Engine,
        request: std::thread::JoinHandle<Result<String, String>>,
    ) -> String {
        let deadline = Instant::now() + Duration::from_secs(10);
        while !request.is_finished() && Instant::now() < deadline {
            companion.service(engine);
            std::thread::sleep(Duration::from_millis(5));
        }
        request
            .join()
            .expect("the request thread")
            .expect("the request was answered")
    }

    #[test]
    fn starting_the_background_server_keeps_other_held_unwatched_messages_for_the_first_browser() {
        let (mut engine, _scratch) =
            engine_with_control_socket("held-messages", "[defaults]\nprovider = \"ghost\"\n");
        while engine.worker_rx.try_recv().is_ok() {}

        let mut companion = WebCompanion::new();
        companion.start_control_socket(&mut engine);
        assert!(companion.has_core() && !companion.is_serving());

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

        let addr = start_companion_on_loopback(&mut companion, &mut engine);

        let first_frames = connect_and_collect(
            &mut companion,
            &mut engine,
            addr,
            Duration::from_millis(350),
        );
        assert_eq!(
            count_status_key(&first_frames, MISSING_PROVIDERS_STATUS_KEY),
            1,
            "first browser must see missing-providers once: {first_frames:?}"
        );
        assert_eq!(
            count_status_key(&first_frames, "pr-sync"),
            1,
            "first browser must see the warning held before background serve started: {first_frames:?}"
        );
        assert_eq!(
            count_status_key(&first_frames, "launch:alpha"),
            1,
            "first browser must see the error held before background serve started: {first_frames:?}"
        );

        let second_frames = connect_and_collect(
            &mut companion,
            &mut engine,
            addr,
            Duration::from_millis(250),
        );
        assert_eq!(
            count_status_key(&second_frames, "pr-sync"),
            0,
            "second browser must not replay carried warning: {second_frames:?}"
        );
        assert_eq!(
            count_status_key(&second_frames, "launch:alpha"),
            0,
            "second browser must not replay carried error: {second_frames:?}"
        );

        let disconnect_deadline = Instant::now() + Duration::from_secs(2);
        while companion.browsers() != 0 && Instant::now() < disconnect_deadline {
            companion.service(&mut engine);
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(companion.browsers(), 0, "second browser disconnected");
        std::thread::sleep(Duration::from_millis(20));

        companion.on_reaction(
            &mut engine,
            &EventReaction::Status(
                StatusUpdate::error("Worktree removal failed for beta.")
                    .with_key("worktree-remove:beta"),
            ),
        );
        companion.stop(&mut engine);
        let addr2 = start_companion_on_loopback(&mut companion, &mut engine);
        let after_restart = connect_and_collect(
            &mut companion,
            &mut engine,
            addr2,
            Duration::from_millis(350),
        );
        assert_eq!(
            count_status_key(&after_restart, "worktree-remove:beta"),
            1,
            "error held before stop/start must survive to the next serve's first browser: {after_restart:?}"
        );

        companion.release(&mut engine);
    }

    /// Stopping the background serve never keeps the thread that draws the screen
    /// waiting for the control socket's in-flight requests: it returns at once,
    /// and the turns after it answer them before the hand-over completes.
    #[test]
    fn a_stop_answers_the_control_sockets_requests_after_it_returns() {
        let (mut engine, scratch) = engine_with_control_socket("stop-in-flight", "");
        let socket = scratch.path().join("dux.sock");
        let mut companion = WebCompanion::new();
        start_companion_on_loopback(&mut companion, &mut engine);
        assert!(companion.is_serving());

        let workspace = control_request(&socket, "/api/v1/workspace");
        // No turn has run since, so the request waits on the core that took it.
        let slow_body = control_request_with_a_body_still_arriving(&socket);
        std::thread::sleep(Duration::from_millis(100));

        let started = Instant::now();
        companion.stop(&mut engine);
        let took = started.elapsed();
        assert!(
            took < Duration::from_millis(500),
            "the stop kept the drawing thread for {took:?}"
        );

        let answer = serviced_until_answered(&mut companion, &mut engine, workspace);
        assert!(answer.starts_with("HTTP/1.1 200"), "{answer}");
        assert!(answer.contains("\"projects\""), "{answer}");

        // The core the stop left still holds the connection it accepted, so the
        // socket is served by whatever core comes next.
        drop(slow_body);
        companion.service(&mut engine);

        // The plain core serves the socket again.
        let workspace = control_request(&socket, "/api/v1/workspace");
        let answer = serviced_until_answered(&mut companion, &mut engine, workspace);
        assert!(answer.starts_with("HTTP/1.1 200"), "{answer}");
        companion.release(&mut engine);
    }

    /// The same when the serve starts: an in-flight control request delays
    /// nothing, and the turns after the start answer it.
    #[test]
    fn a_start_answers_the_control_sockets_requests_after_it_returns() {
        let (mut engine, scratch) = engine_with_control_socket("start-in-flight", "");
        let socket = scratch.path().join("dux.sock");
        let mut companion = WebCompanion::new();
        companion.start_control_socket(&mut engine);
        assert!(!companion.is_serving());

        let workspace = control_request(&socket, "/api/v1/workspace");
        let slow_body = control_request_with_a_body_still_arriving(&socket);
        std::thread::sleep(Duration::from_millis(100));

        let started = Instant::now();
        start_companion_on_loopback(&mut companion, &mut engine);
        let took = started.elapsed();
        assert!(
            took < Duration::from_millis(500),
            "the start kept the drawing thread for {took:?}"
        );
        assert!(
            companion.is_serving(),
            "the serve the start asked for is up"
        );

        let answer = serviced_until_answered(&mut companion, &mut engine, workspace);
        assert!(answer.starts_with("HTTP/1.1 200"), "{answer}");
        assert!(answer.contains("\"projects\""), "{answer}");

        drop(slow_body);
        companion.service(&mut engine);
        companion.release(&mut engine);
    }

    /// `method <uri>` with a JSON `body` over the control socket at `path`, on
    /// its own thread.
    fn control_request_with_body(
        path: &std::path::Path,
        method: &str,
        uri: &str,
        body: &str,
    ) -> std::thread::JoinHandle<Result<String, String>> {
        let (path, method, uri, body) = (
            path.to_path_buf(),
            method.to_string(),
            uri.to_string(),
            body.to_string(),
        );
        std::thread::spawn(move || {
            let mut stream = std::os::unix::net::UnixStream::connect(&path)
                .map_err(|e| format!("connect failed: {e}"))?;
            stream
                .set_read_timeout(Some(Duration::from_secs(15)))
                .map_err(|e| e.to_string())?;
            write!(
                stream,
                "{method} {uri} HTTP/1.1\r\nHost: dux\r\nConnection: close\r\n\
                 Content-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
                body.len()
            )
            .map_err(|e| format!("write failed: {e}"))?;
            let mut response = String::new();
            stream
                .read_to_string(&mut response)
                .map_err(|e| format!("read failed: {e}"))?;
            Ok(response)
        })
    }

    /// Stopping the serve closes its web listeners at once, while the control
    /// socket's request it accepted is still unfinished: a browser that comes
    /// after the stop is not served, and the port can be bound again.
    #[test]
    fn a_stop_closes_the_web_listeners_at_once() {
        let (mut engine, scratch) = engine_with_control_socket("stop-closes-web", "");
        let socket = scratch.path().join("dux.sock");
        let mut companion = WebCompanion::new();
        let addr = start_companion_on_loopback(&mut companion, &mut engine);
        let slow_body = control_request_with_a_body_still_arriving(&socket);
        std::thread::sleep(Duration::from_millis(100));

        companion.stop(&mut engine);

        let deadline = Instant::now() + Duration::from_millis(500);
        while TcpStream::connect_timeout(&addr, Duration::from_millis(100)).is_ok() {
            assert!(
                Instant::now() < deadline,
                "{addr} still accepts browsers after the stop"
            );
            std::thread::sleep(Duration::from_millis(5));
        }
        TcpListener::bind(addr).expect("the port is free again right after the stop");

        drop(slow_body);
        companion.release(&mut engine);
    }

    /// While a control-socket request the stopped serve accepted never finishes,
    /// no turn waits for that serve: not while it answers, and not when its bound
    /// passes and the request is cut.
    #[test]
    fn no_turn_waits_for_a_stopped_serve_whose_request_never_finishes() {
        let (mut engine, scratch) = engine_with_control_socket("stop-cut", "");
        let socket = scratch.path().join("dux.sock");
        let mut companion = WebCompanion::new();
        start_companion_on_loopback(&mut companion, &mut engine);
        let slow_body = control_request_with_a_body_still_arriving(&socket);
        std::thread::sleep(Duration::from_millis(100));

        companion.stop(&mut engine);
        let deadline = Instant::now() + Duration::from_secs(15);
        let mut longest = Duration::ZERO;
        while !companion.retiring.is_empty() {
            assert!(Instant::now() < deadline, "the stopped serve never ended");
            let started = Instant::now();
            companion.service(&mut engine);
            longest = longest.max(started.elapsed());
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(
            longest < Duration::from_millis(500),
            "a turn waited {longest:?} for the stopped serve"
        );

        drop(slow_body);
        companion.release(&mut engine);
    }

    /// A change a control-socket request makes on the serve a stop left behind
    /// reaches the terminal UI on the turn that answered it, while that serve
    /// is still there.
    #[test]
    fn a_change_a_stopped_serve_answers_reaches_the_turn_that_answered_it() {
        let (mut engine, scratch) = engine_with_control_socket("stop-change", "");
        let socket = scratch.path().join("dux.sock");
        let mut companion = WebCompanion::new();
        start_companion_on_loopback(&mut companion, &mut engine);
        let slow_body = control_request_with_a_body_still_arriving(&socket);
        let change = control_request_with_body(
            &socket,
            "PUT",
            "/api/v1/ui/changes-pane",
            r#"{"visible":false}"#,
        );
        std::thread::sleep(Duration::from_millis(100));

        companion.stop(&mut engine);
        let deadline = Instant::now() + Duration::from_secs(10);
        let mut reported = false;
        while !reported && !change.is_finished() {
            assert!(Instant::now() < deadline, "the change was never answered");
            reported = companion.service(&mut engine).mutated;
            std::thread::sleep(Duration::from_millis(5));
        }
        reported |= companion.service(&mut engine).mutated;
        assert!(
            !companion.retiring.is_empty(),
            "test premise: the stopped serve is still there"
        );
        assert!(
            reported,
            "the change reached the terminal UI while the stopped serve was there"
        );
        let answer = change
            .join()
            .expect("the request thread")
            .expect("answered");
        assert!(answer.starts_with("HTTP/1.1 2"), "{answer}");

        drop(slow_body);
        companion.release(&mut engine);
    }

    /// One turn of [`WebCompanion::service`], split into what the retiring
    /// cores handed over and what the core there is did.
    fn service_split_by_core(
        companion: &mut WebCompanion,
        engine: &mut dux_core::engine::Engine,
    ) -> (super::ServiceOutcome, super::ServiceOutcome) {
        companion.turn_retiring(engine);
        let retiring = companion.take_handed_over();
        let mut current = companion.service_core(engine);
        current.absorb(companion.take_handed_over());
        (retiring, current)
    }

    /// A status a control-socket request makes on the serve a stop left behind
    /// reaches the terminal UI on the turn that answered it, while that serve
    /// is still there.
    #[test]
    fn a_status_a_stopped_serve_raises_reaches_the_turn_that_answered_it() {
        let (mut engine, scratch) = engine_with_control_socket("stop-status", "");
        let socket = scratch.path().join("dux.sock");
        let mut companion = WebCompanion::new();
        start_companion_on_loopback(&mut companion, &mut engine);
        let started = companion.control_requests_started();
        let slow_body = control_request_with_a_body_still_arriving(&socket);
        let change = control_request_with_body(
            &socket,
            "PUT",
            "/api/v1/ui/changes-pane",
            r#"{"visible":false}"#,
        );
        // A request the serve has not begun handling before the stop is handed
        // to the next core, so wait for it to have begun on both: the body that
        // never arrives, and the change.
        let wait = Instant::now() + Duration::from_secs(10);
        while companion.control_requests_started() < started + 2 {
            assert!(Instant::now() < wait, "the change never reached the serve");
            std::thread::sleep(Duration::from_millis(5));
        }

        companion.stop(&mut engine);
        let deadline = Instant::now() + Duration::from_secs(10);
        let raised = loop {
            assert!(
                Instant::now() < deadline,
                "the change was never answered by the stopped serve"
            );
            let (retiring, current) = service_split_by_core(&mut companion, &mut engine);
            assert!(
                !current
                    .statuses
                    .iter()
                    .any(|status| status.message.contains("Changes pane")),
                "test premise: the stopped serve, not the core that replaced it, answers the \
                 change"
            );
            if retiring.mutated {
                assert!(
                    !companion.retiring.is_empty(),
                    "test premise: the stopped serve is still there"
                );
                break retiring.statuses;
            }
            std::thread::sleep(Duration::from_millis(5));
        };
        assert!(
            raised
                .iter()
                .any(|status| status.message.contains("Changes pane")),
            "the status must reach the terminal UI on the turn that answered the change: \
             {raised:?}"
        );
        let answer = change
            .join()
            .expect("the request thread")
            .expect("answered");
        assert!(answer.starts_with("HTTP/1.1 2"), "{answer}");

        drop(slow_body);
        companion.release(&mut engine);
    }

    /// A warning the stopped serve holds for the first browser, raised after the
    /// stop took the ones it held then, reaches the first browser of the serve
    /// that replaced it.
    #[test]
    fn a_warning_a_stopped_serve_holds_reaches_the_next_serves_first_browser() {
        let (mut engine, _scratch) = engine_with_control_socket("stop-held", "");
        while engine.worker_rx.try_recv().is_ok() {}
        let mut companion = WebCompanion::new();
        start_companion_on_loopback(&mut companion, &mut engine);

        // Stopped the way `stop` stops it, with a warning in hand that the stop
        // did not take: one the serve raised once it was stopping.
        let mut server = companion.server.take().expect("serving");
        server.restore_held_unwatched(vec![dux_core::statusline::KeyedWireStatus {
            key: Some("raised-while-stopping".to_string()),
            tone: "warning".to_string(),
            message: "Could not refresh pull requests right now.".to_string(),
            segments: None,
            scope: dux_core::statusline::StatusScope::All,
            sticky: false,
        }]);
        companion.retiring.push(server.retire());
        let addr = start_companion_on_loopback(&mut companion, &mut engine);
        let deadline = Instant::now() + Duration::from_secs(10);
        while !companion.retiring.is_empty() {
            assert!(Instant::now() < deadline, "the stopped serves never ended");
            companion.service(&mut engine);
            std::thread::sleep(Duration::from_millis(5));
        }

        let frames = connect_and_collect(
            &mut companion,
            &mut engine,
            addr,
            Duration::from_millis(350),
        );
        assert_eq!(
            count_status_key(&frames, "raised-while-stopping"),
            1,
            "the next serve's first browser sees it: {frames:?}"
        );
        companion.release(&mut engine);
    }
}
