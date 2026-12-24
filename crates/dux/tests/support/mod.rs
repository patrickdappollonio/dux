//! What the command line's journeys share: running the built binary on a
//! config folder, making that folder, and serving a real dux on it in this
//! process.
//!
//! A journey that serves dux is a test binary of its own, because the dux it
//! starts stops only on a stop signal to the whole process.

use std::path::Path;
use std::process::{Command, Output, Stdio};
use std::time::{Duration, Instant};

use dux_core::config::{DuxPaths, PlanAddr, ServerPlan, TailscaleMode};
use dux_core::lockfile::LockFileContents;

pub(crate) struct Run {
    out: Output,
}

impl Run {
    pub(crate) fn code(&self) -> i32 {
        self.out.status.code().expect("exited normally")
    }
    pub(crate) fn stdout(&self) -> String {
        String::from_utf8_lossy(&self.out.stdout).into_owned()
    }
    pub(crate) fn stderr(&self) -> String {
        String::from_utf8_lossy(&self.out.stderr).into_owned()
    }
}

/// Run the built dux on the config folder `home`, feeding it `input`.
pub(crate) fn dux(home: &Path, args: &[&str], input: &str) -> Run {
    use std::io::Write;
    let mut child = Command::new(env!("CARGO_BIN_EXE_dux"))
        .args(args)
        .env("DUX_HOME", home)
        .env_remove("DUX_REMOTE")
        .env(dux_core::test_scratch::SPAWNED_BY_A_TEST, "1")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("the dux binary runs");
    child
        .stdin
        .take()
        .expect("stdin is piped")
        .write_all(input.as_bytes())
        .expect("feed dux its input");
    Run {
        out: child.wait_with_output().expect("dux ends"),
    }
}

/// An empty, owner-only config folder named for `name`, removed when it drops.
pub(crate) fn scratch_home(prefix: &str, name: &str) -> dux_core::test_scratch::ScratchDir {
    let dir = tempfile::Builder::new()
        .prefix(&format!("dux-{prefix}-{name}-"))
        .tempdir()
        .expect("make the config folder");
    std::fs::set_permissions(
        dir.path(),
        <std::fs::Permissions as std::os::unix::fs::PermissionsExt>::from_mode(0o700),
    )
    .expect("make the config folder owner-only");
    dux_core::test_scratch::ScratchDir::from(dir)
}

/// A dux served in this process by [`serve`], stopped when it drops, also while a
/// test unwinds.
pub(crate) struct Serving {
    pub(crate) port: u16,
    server: Option<std::thread::JoinHandle<anyhow::Result<()>>>,
    /// Whether [`serve`] saw it answer on its port as this process's dux. A stop signal sent
    /// before the serve's handler is installed ends this whole test process instead. An
    /// answer shows that the serve has started the task that installs the handler, not that
    /// the task has run yet.
    answered: bool,
}

/// How long a stopped serve may take to end before the test fails naming it.
const STOP_WAIT: Duration = Duration::from_secs(30);

impl Serving {
    /// Stop the serve as a stop signal does and wait for it to end, so nothing
    /// it runs is left in its config folder.
    pub(crate) fn stop(mut self) {
        match self.signal_and_join() {
            Ok(None | Some(Ok(Ok(())))) => {}
            Ok(Some(Ok(Err(error)))) => panic!("dux did not stop cleanly: {error:#}"),
            Ok(Some(Err(payload))) => std::panic::resume_unwind(payload),
            Err(why) => panic!("{why}"),
        }
    }

    /// Send the stop signal and wait up to [`STOP_WAIT`] for the serve to end; `Err`
    /// says why it is still running.
    fn signal_and_join(
        &mut self,
    ) -> Result<Option<std::thread::Result<anyhow::Result<()>>>, String> {
        let Some(server) = self.server.take() else {
            return Ok(None);
        };
        if !self.answered {
            // Dropping the handle leaves the serve's thread to end with the process.
            drop(server);
            return Err(format!(
                "the dux served on port {} never answered, so it was sent no stop signal, which \
                 would have ended this test process; it stops when the process ends",
                self.port
            ));
        }
        rustix::process::kill_process(rustix::process::getpid(), rustix::process::Signal::TERM)
            .map_err(|error| {
                format!(
                    "the dux served on port {} is still running: the stop signal could not be \
                     sent to this process: {error}",
                    self.port
                )
            })?;
        let deadline = Instant::now() + STOP_WAIT;
        while !server.is_finished() {
            if Instant::now() >= deadline {
                return Err(format!(
                    "the dux served on port {} is still running {} seconds after its stop signal",
                    self.port,
                    STOP_WAIT.as_secs()
                ));
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        Ok(Some(server.join()))
    }
}

impl Drop for Serving {
    /// A serve still running fails the test, unless the test is already unwinding, when
    /// a second panic would abort the process and the reason goes to stderr instead.
    fn drop(&mut self) {
        if let Err(why) = self.signal_and_join() {
            if std::thread::panicking() {
                use std::io::Write as _;
                let _ = writeln!(std::io::stderr().lock(), "{why}");
            } else {
                panic!("{why}");
            }
        }
    }
}

/// Serve dux on `root` in this process, on a loopback port, and wait until
/// its control socket and its port answer. The port is one
/// the system handed out and this function let go, so another process can take
/// it first; the serve then stops and this panics saying so.
pub(crate) fn serve(root: &Path) -> Serving {
    let paths = DuxPaths {
        root: root.to_path_buf(),
        config_path: root.join("config.toml"),
        sessions_db_path: root.join("sessions.sqlite3"),
        worktrees_root: root.join("worktrees"),
        lock_path: root.join("dux.lock"),
        socket_path: root.join("dux.sock"),
    };
    let port = std::net::TcpListener::bind("127.0.0.1:0")
        .expect("bind a loopback port")
        .local_addr()
        .expect("the bound port")
        .port();
    let addr = std::net::SocketAddr::from(([127, 0, 0, 1], port));
    let plan = ServerPlan {
        addrs: vec![PlanAddr::required(addr)],
        primary: addr,
        tailscale: TailscaleMode::No,
        forced_no: false,
    };
    // `dux keys ls` through the API reads the terminal UI's bindings, which
    // the dux binary installs before it serves.
    dux_tui::install_canonical_renderer();
    // Held from the start, so a panic below stops the serve as it unwinds.
    let mut serving = Serving {
        port,
        server: Some(std::thread::spawn(move || {
            dux_web::run_server(&paths, plan, "test".to_string(), &[])
        })),
        answered: false,
    };
    let lock_path = root.join("dux.lock");
    let deadline = Instant::now() + Duration::from_secs(30);
    while Instant::now() < deadline {
        // A serve that stopped (the port was taken between the probe above
        // and its bind, or it could not start) says why.
        if let Some(server) = serving.server.take_if(|server| server.is_finished()) {
            match server.join() {
                Ok(Ok(())) => panic!("dux stopped serving before it answered"),
                Ok(Err(error)) => panic!("dux could not serve: {error:#}"),
                Err(payload) => std::panic::resume_unwind(payload),
            }
        }
        let socket = std::fs::read_to_string(&lock_path)
            .map_or_default(|text| LockFileContents::parse(&text).control_socket);
        // The control socket is bound before the port is, so the port is
        // ready only once it answers as this process's dux.
        if socket.is_some_and(|socket| std::os::unix::net::UnixStream::connect(socket).is_ok())
            && answers_as_this_dux(port)
        {
            serving.answered = true;
            return serving;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    panic!("dux never answered on its control socket and its port");
}

/// Whether `GET /api/v1/build` on the loopback `port` names this process's
/// server run, which no other program on the port can.
fn answers_as_this_dux(port: u16) -> bool {
    use std::io::{Read, Write};

    let addr = std::net::SocketAddr::from(([127, 0, 0, 1], port));
    let timeout = Duration::from_secs(2);
    let Ok(mut stream) = std::net::TcpStream::connect_timeout(&addr, timeout) else {
        return false;
    };
    if stream.set_read_timeout(Some(timeout)).is_err()
        || write!(
            stream,
            "GET /api/v1/build HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\n\r\n"
        )
        .is_err()
    {
        return false;
    }
    let mut response = String::new();
    stream.read_to_string(&mut response).is_ok()
        && response.contains(&dux_web::build_routes::build_identity().process)
}
