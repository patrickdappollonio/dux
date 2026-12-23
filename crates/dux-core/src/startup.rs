//! Runs a project's startup command in a new worktree and keeps, lists and
//! reads the logs those runs write.

use std::fmt::Write as _;
use std::fs;
use std::io::Write as _;
use std::os::unix::fs::OpenOptionsExt as _;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Instant;

use anyhow::{Context, Result, anyhow};
use chrono::{DateTime, Local, Utc};

use crate::config::{DuxPaths, StartupCommandTerminalConfig};
use crate::model::{AgentSession, Project};
use crate::status_text::StatusText;

pub(crate) const LOG_ROOT: &str = "startup-command-logs";

/// One startup command to run in a new agent's worktree, with what it runs under.
#[derive(Clone, Debug)]
pub struct StartupCommandRun {
    /// The project the command belongs to.
    pub project: Project,
    /// The agent whose worktree it runs in.
    pub session: AgentSession,
    /// The agent's project worktree. Built only from a
    /// [`crate::model::ProjectWorktree`], which a standalone agent does not
    /// have, so no run can be built for one.
    pub worktree: StartupWorktree,
    /// The command text, as the project configures it.
    pub command: String,
    /// The shell the command is handed to.
    pub terminal: StartupCommandTerminalConfig,
    /// The environment the command runs with.
    pub env: Vec<(String, String)>,
}

/// The worktree a startup command runs in and the branch it is on, taken from
/// a managed working copy or a worktree the person made.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StartupWorktree {
    /// The branch the worktree is on.
    pub branch_name: String,
    /// The worktree's path.
    pub worktree_path: String,
}

impl From<&crate::model::ManagedWorkspace> for StartupWorktree {
    fn from(managed: &crate::model::ManagedWorkspace) -> Self {
        Self {
            branch_name: managed.branch_name.clone(),
            worktree_path: managed.worktree_path.clone(),
        }
    }
}

impl From<crate::model::ProjectWorktree<'_>> for StartupWorktree {
    fn from(worktree: crate::model::ProjectWorktree<'_>) -> Self {
        Self {
            branch_name: worktree.branch_name.to_string(),
            worktree_path: worktree.worktree_path.to_string(),
        }
    }
}

/// How one startup command run ended.
#[derive(Clone, Debug)]
pub struct StartupCommandResult {
    /// The agent it ran for.
    pub session_id: String,
    /// The project's display name.
    pub project_name: String,
    /// The log file the run wrote.
    pub log_path: PathBuf,
    /// `Ok` when the command succeeded, else how it failed.
    pub status: Result<(), StatusText>,
    /// Whether the run's log is there to open. Without one, `status` is a
    /// whole sentence of its own.
    pub log_kept: bool,
}

/// How a run that did not succeed ended, as a status reads it.
#[derive(Clone, Debug)]
pub struct StartupRunFailed {
    /// How it failed: a whole sentence when no log was kept, else the part
    /// a sentence that sends the person to the log takes in.
    pub said: StatusText,
    /// Whether the run's log is there to open.
    pub log_kept: bool,
}

impl StartupCommandResult {
    /// How the run ended, with whether its log is there to open.
    ///
    /// # Errors
    ///
    /// How the run failed, when it did.
    pub fn ended(&self) -> Result<(), StartupRunFailed> {
        self.status.clone().map_err(|said| StartupRunFailed {
            said,
            log_kept: self.log_kept,
        })
    }
}

/// One recorded startup command run.
#[derive(Clone, Debug)]
pub struct StartupCommandLogEntry {
    /// The run's log file.
    pub path: PathBuf,
    /// The log file's name, for a picker.
    pub display_name: String,
    /// When the log was last written, when the filesystem could say.
    pub modified_at: Option<DateTime<Local>>,
}

/// Whose startup command logs a listing covers.
#[derive(Clone, Debug)]
pub enum StartupCommandLogScope {
    /// One agent's runs.
    Agent {
        /// The project the agent belongs to.
        project_id: String,
        /// The agent.
        session_id: String,
    },
    /// Every run under one project, across its agents.
    Project {
        /// The project.
        project_id: String,
    },
}

/// Every run recorded for one scope, newest first, plus the newest run's
/// contents pre-loaded so a picker can draw it in the frame it opens.
/// `content` is empty exactly when `entries` is.
#[derive(Clone, Debug, Default)]
pub struct StartupCommandLogListing {
    /// Every run, newest first.
    pub entries: Vec<StartupCommandLogEntry>,
    /// The newest run's log, or empty when there are none.
    pub content: String,
}

/// The directory one agent's startup command logs are kept in.
pub fn agent_log_dir(paths: &DuxPaths, project_id: &str, session_id: &str) -> PathBuf {
    paths.root.join(LOG_ROOT).join(project_id).join(session_id)
}

pub(crate) fn delete_agent_logs(
    paths: &DuxPaths,
    project_id: &str,
    session_id: &str,
) -> Result<()> {
    let dir = agent_log_dir(paths, project_id, session_id);
    if !dir.exists() {
        return Ok(());
    }
    fs::remove_dir_all(&dir).with_context(|| format!("failed to delete {}", dir.display()))
}

/// Delete an agent's startup-command logs in the background; errors are logged,
/// because the session is already gone.
pub(crate) fn spawn_delete_startup_command_logs(
    paths: DuxPaths,
    project_id: String,
    session_id: String,
) {
    std::thread::spawn(move || {
        if let Err(err) = delete_agent_logs(&paths, &project_id, &session_id) {
            crate::logger::error(&format!(
                "failed to delete startup command logs for session {session_id}: {err:#}"
            ));
        }
    });
}

pub(crate) fn list_agent_logs(
    paths: &DuxPaths,
    project_id: &str,
    session_id: &str,
) -> Result<Vec<StartupCommandLogEntry>> {
    list_logs_in_dir(&agent_log_dir(paths, project_id, session_id))
}

pub(crate) fn list_project_logs(
    paths: &DuxPaths,
    project_id: &str,
) -> Result<Vec<StartupCommandLogEntry>> {
    let root = paths.root.join(LOG_ROOT).join(project_id);
    if !root.exists() {
        return Ok(Vec::new());
    }
    let mut logs = Vec::new();
    for entry in
        fs::read_dir(&root).with_context(|| format!("failed to read {}", root.display()))?
    {
        let entry = entry?;
        let path = entry.path();
        if path.is_dir() {
            logs.extend(list_logs_in_dir(&path)?);
        }
    }
    logs.sort_by(|a, b| {
        b.modified_at
            .cmp(&a.modified_at)
            .then_with(|| b.path.cmp(&a.path))
    });
    Ok(logs)
}

fn list_logs_in_dir(dir: &Path) -> Result<Vec<StartupCommandLogEntry>> {
    if !dir.exists() {
        return Ok(Vec::new());
    }
    let mut logs = Vec::new();
    for entry in fs::read_dir(dir).with_context(|| format!("failed to read {}", dir.display()))? {
        let entry = entry?;
        let path = entry.path();
        if path.extension().and_then(|ext| ext.to_str()) != Some("log") {
            continue;
        }
        let modified_at = entry
            .metadata()
            .ok()
            .and_then(|meta| meta.modified().ok())
            .map(DateTime::<Local>::from);
        let display_name = path
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or("startup-command.log")
            .to_string();
        logs.push(StartupCommandLogEntry {
            path,
            display_name,
            modified_at,
        });
    }
    logs.sort_by(|a, b| {
        b.modified_at
            .cmp(&a.modified_at)
            .then_with(|| b.path.cmp(&a.path))
    });
    Ok(logs)
}

/// The whole text of a startup command log.
///
/// # Errors
///
/// Fails when the file cannot be read as UTF-8 text, naming the path.
pub fn read_log(path: &Path) -> Result<String> {
    fs::read_to_string(path).with_context(|| format!("failed to read {}", path.display()))
}

/// Every log run recorded for `scope`, newest first. The one place the scope is
/// matched, so the agent and project spellings cannot drift apart.
///
/// # Errors
///
/// Fails when a log directory exists but cannot be read.
pub fn list_logs_for_scope(
    paths: &DuxPaths,
    scope: StartupCommandLogScope,
) -> Result<Vec<StartupCommandLogEntry>> {
    match scope {
        StartupCommandLogScope::Agent {
            project_id,
            session_id,
        } => list_agent_logs(paths, &project_id, &session_id),
        StartupCommandLogScope::Project { project_id } => list_project_logs(paths, &project_id),
    }
}

/// `scope`'s runs plus the newest run's contents, in one worker-thread trip:
/// both are file I/O, so they belong on the same off-thread hop.
///
/// # Errors
///
/// Fails when a log directory or the newest log cannot be read.
pub fn load_logs_for_scope(
    paths: &DuxPaths,
    scope: StartupCommandLogScope,
) -> Result<StartupCommandLogListing> {
    let entries = list_logs_for_scope(paths, scope)?;
    let content = match entries.first() {
        Some(entry) => read_log(&entry.path)?,
        None => String::new(),
    };
    Ok(StartupCommandLogListing { entries, content })
}

pub(crate) fn open_path(path: &Path) -> Result<()> {
    let opener = if cfg!(target_os = "macos") {
        "open"
    } else {
        "xdg-open"
    };
    // Test builds only: never open a file on the developer's desktop.
    #[cfg(any(test, feature = "test-support"))]
    crate::test_provider::refuse_unlisted_launch("file opener", opener)?;
    crate::browser::spawn_reaped(Command::new(opener).arg(path), opener)
        .with_context(|| format!("failed to run {opener} {}", path.display()))?;
    Ok(())
}

/// Run an agent's startup command in its worktree and record the run's log.
///
/// The command runs in a session of its own, registered for the agent, so
/// deleting the agent ends it and anything it left running. One run per agent
/// at a time; a second is refused rather than run beside the first. When the
/// agent is deleted mid-run, no log is written: its folder went with it.
pub(crate) fn run_startup_command(
    paths: &DuxPaths,
    run: StartupCommandRun,
    registry: &crate::process_sessions::AgentProcessRegistry,
) -> StartupCommandResult {
    if let Some(guard) = registry.begin_startup_run(&run.session.id) {
        run_claimed_startup_command(paths, run, guard)
    } else {
        let log_path = startup_log_path(paths, &run);
        StartupCommandResult {
            status: Err(startup_already_running_message(
                &run.session.display_label(),
            )),
            session_id: run.session.id,
            project_name: run.project.name,
            log_path,
            log_kept: false,
        }
    }
}

fn startup_log_path(paths: &DuxPaths, run: &StartupCommandRun) -> PathBuf {
    let log_dir = agent_log_dir(paths, &run.project.id, &run.session.id);
    let file_stamp = Utc::now().format("%Y%m%dT%H%M%SZ");
    let safe_branch = sanitize_file_component(&run.worktree.branch_name);
    log_dir.join(format!("{file_stamp}-{safe_branch}.log"))
}

/// Run the startup command `run` names under the claim `guard` holds, in its own
/// process session, and wait for it, recording what it left running before it
/// is reaped. `created` is whether `log_dir` was made.
fn execute_startup_command(
    run: &StartupCommandRun,
    guard: &crate::process_sessions::StartupRunGuard,
    created: std::io::Result<()>,
    log_dir: &Path,
    log_path: &Path,
) -> Result<CommandOutcome> {
    created.with_context(|| format!("failed to create {}", log_dir.display()))?;
    let shell = startup_shell_command(&run.terminal.command);
    let shell_args = run.terminal.args.clone();
    // Test builds only: a startup command runs through a stand-in shell,
    // never the developer's own login shell and its profile.
    #[cfg(any(test, feature = "test-support"))]
    crate::test_provider::refuse_unlisted_launch("startup-command shell", &shell)?;
    let started = Utc::now();
    let started_instant = Instant::now();
    let inherited: Vec<String> = std::env::vars_os()
        .filter_map(|(name, _)| name.into_string().ok())
        .collect();
    let mut command = startup_command(run, &shell, &shell_args, log_path, &inherited);
    // Announced before the spawn and kept until the session is registered, so a
    // worktree removal either sees the session or came after the delete that
    // refuses the spawn here.
    let worktree = std::path::Path::new(&run.worktree.worktree_path);
    let Some(spawning) = guard.begin_spawn(worktree) else {
        return Err(anyhow::Error::new(NotStartedDeleted));
    };
    let mut child = command
        .spawn()
        .with_context(|| format!("failed to run startup command through {shell}"))?;
    let stdout = OutputDrain::start(child.stdout.take());
    let stderr = OutputDrain::start(child.stderr.take());
    let process = crate::process_sessions::ProcessSession::started_now(child.id());
    crate::process_sessions::note_spawned(process);
    #[cfg(test)]
    tests_hooks::delay_registration(worktree);
    // Ended at once, by the registration itself, when the agent was
    // deleted between the check above and here.
    let _ended = guard.register_session(process, worktree);
    drop(spawning);
    guard.label(process, "an agent's startup command");
    drop(command);
    // The command (the session's leader) is waited for WITHOUT being
    // reaped first. While it is an unreaped zombie its session number
    // still names this session, so a removal looking now still finds
    // everything the command left running there by that number. What it
    // left running is recorded next, the only evidence those processes
    // are dux's once the number proves nothing; only then is the leader
    // reaped. Reaping first left a window (measured: a removal fell into
    // it under load) where the number no longer counted and nothing was
    // recorded yet, so a job the command left writing in the worktree was
    // invisible to the removal.
    wait_for_exit_unreaped(child.id());
    #[cfg(test)]
    tests_hooks::delay_after_exit(worktree);
    guard.record_survivors(process);
    let status = child.wait();
    if status.is_ok() {
        crate::process_sessions::note_reaped(process);
    }
    let status =
        status.with_context(|| format!("failed to run startup command through {shell}"))?;
    let ended = Utc::now();
    // What the command wrote before it exited. A job it left running may
    // still be writing; that is the job's output, not the command's.
    let stdout_uncaptured = stdout.uncaptured().map(str::to_string);
    let stderr_uncaptured = stderr.uncaptured().map(str::to_string);
    let stdout = stdout.finish();
    let stderr = stderr.finish();
    Ok(CommandOutcome {
        shell,
        shell_args,
        started,
        ended,
        duration_ms: started_instant.elapsed().as_millis(),
        code: status.code(),
        success: status.success(),
        stdout: String::from_utf8_lossy(&stdout).to_string(),
        stderr: String::from_utf8_lossy(&stderr).to_string(),
        stdout_uncaptured,
        stderr_uncaptured,
    })
}

/// The startup command `run` names, set up through `shell` and `shell_args` to run in the worktree
/// with piped output. A conversation mark among `inherited` is dropped before `env` applies.
fn startup_command(
    run: &StartupCommandRun,
    shell: &str,
    shell_args: &[String],
    log_path: &Path,
    inherited: &[String],
) -> Command {
    let mut command = Command::new(shell);
    command
        .args(shell_args)
        .arg(&run.command)
        .current_dir(&run.worktree.worktree_path);
    for name in crate::conversation::marks_to_remove(inherited.iter().map(String::as_str)) {
        command.env_remove(name);
    }
    // The user's variables go first so dux's own `DUX_*` always win.
    for (name, value) in &run.env {
        command.env(name, value);
    }
    command
        .env("DUX_PROJECT_PATH", &run.project.path)
        .env("DUX_WORKTREE_PATH", &run.worktree.worktree_path)
        .env("DUX_AGENT_ID", &run.session.id)
        .env("DUX_AGENT_BRANCH", &run.worktree.branch_name)
        .env("DUX_PROVIDER", run.session.provider.as_str())
        .env("DUX_STARTUP_COMMAND_LOG", log_path);
    // Output goes to pipes that reader threads drain. A backgrounded job
    // inherits them and may hold them open for its whole life, so dux waits
    // for the command (`wait`, not `wait_with_output`), not for the pipes:
    // after the command exits the readers discard whatever the job writes.
    command
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped());
    // SAFETY: the hook runs in the forked child before exec and calls only
    // `setsid`, which is async-signal-safe and touches no Rust state.
    unsafe {
        use std::os::unix::process::CommandExt;
        command.pre_exec(|| {
            rustix::process::setsid().map_err(std::io::Error::from)?;
            Ok(())
        });
    }
    command
}

/// [`run_startup_command`] for a caller that has already claimed the agent's one
/// run, on its own thread, so a second request cannot slip in between the claim
/// and the worker starting. The surfaces claim on the engine thread and refuse
/// there, with a sentence, when the claim is taken.
#[expect(
    clippy::needless_pass_by_value,
    reason = "the caller hands over its claim on the run, and the claim is released when the run ends here"
)]
pub fn run_claimed_startup_command(
    paths: &DuxPaths,
    run: StartupCommandRun,
    guard: crate::process_sessions::StartupRunGuard,
) -> StartupCommandResult {
    let log_dir = agent_log_dir(paths, &run.project.id, &run.session.id);
    // Checked under the claim, before anything is created or started: an agent
    // deleted after its run was claimed gets neither command nor log folder.
    let Some(created) =
        guard.unless_deleted(|| crate::file_modes::create_private_dir_all(&log_dir))
    else {
        crate::logger::info(&format!(
            "the startup command for agent {} was not run: the agent was deleted before it \
             started",
            run.session.id
        ));
        return StartupCommandResult {
            status: Err(crate::status_text![
                "Agent ",
                q(run.session.display_label()),
                " was deleted before its startup command started, so dux did not run it."
            ]),
            session_id: run.session.id,
            project_name: run.project.name,
            log_path: log_dir.join("not-run.log"),
            log_kept: false,
        };
    };
    // A re-run is asked for long after dux last looked at the worktree: one the
    // person removed may have a plain folder or another checkout in its place,
    // which the command would then run in.
    let check = crate::engine::FolderCheck::new(
        &run.session,
        Some(std::path::PathBuf::from(&run.project.path)),
    );
    if let Err(refused) = check.confirm("run the startup command") {
        return StartupCommandResult {
            status: Err(refused.into()),
            session_id: run.session.id,
            project_name: run.project.name,
            log_path: log_dir.join("not-run.log"),
            log_kept: false,
        };
    }
    // The folders above the run's own are dux's too: the project's folder and
    // the root of these logs. The config root was tightened at startup.
    for folder in log_dir.ancestors().skip(1).take(2) {
        crate::file_modes::restrict_to_owner_best_effort(folder, "startup command log folder");
    }
    let timestamp = Utc::now();
    let file_stamp = timestamp.format("%Y%m%dT%H%M%SZ").to_string();
    let safe_branch = sanitize_file_component(&run.worktree.branch_name);
    let log_path = claim_log_path(&log_dir, &file_stamp, &safe_branch);
    let result = execute_startup_command(&run, &guard, created, &log_dir, &log_path);

    if guard.agent_deleted() {
        // Said as it happened: the delete ends the command, but a command that
        // finished first, or would not stop, is not "stopped".
        let label = run.session.display_label();
        let how = match &result {
            Ok(outcome) if outcome.code.is_some() => format!(
                "the command finished on its own first (exit status {})",
                format_exit_code(outcome.code)
            ),
            Ok(_) => "dux stopped the command".to_string(),
            Err(err) if err.is::<NotStartedDeleted>() => {
                "the command was never started".to_string()
            }
            Err(err) => format!("dux could not follow the command to its end ({err:#})"),
        };
        return StartupCommandResult {
            status: Err(crate::status_text![
                "Agent ",
                q(label),
                format!(
                    " was deleted while its startup command was running: {how}, and no log of \
                     the run was kept because the agent's logs were deleted with it."
                )
            ]),
            session_id: run.session.id,
            project_name: run.project.name,
            log_path,
            log_kept: false,
        };
    }

    let (status, log_kept) = run_status(&log_path, &run, result, timestamp);

    StartupCommandResult {
        session_id: run.session.id,
        project_name: run.project.name,
        log_path,
        status,
        log_kept,
    }
}

/// The file a run's log goes in, claimed before the command starts: the file is
/// created here by this run, and a name already taken gets a number of its own
/// rather than replacing the log of the run before it.
fn claim_log_path(log_dir: &Path, file_stamp: &str, safe_branch: &str) -> PathBuf {
    // The creation is what takes the name, so the run owns the file from here,
    // before it has written a line.
    let mut attempt = 0;
    loop {
        let name = if attempt == 0 {
            format!("{file_stamp}-{safe_branch}.log")
        } else {
            format!("{file_stamp}-{safe_branch}-{attempt}.log")
        };
        let path = log_dir.join(name);
        match fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(crate::file_modes::PRIVATE_FILE_MODE)
            .open(&path)
        {
            Ok(_) => return path,
            Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => {
                attempt += 1;
            }
            Err(err) => {
                // A folder dux cannot write to leaves the run without a log,
                // which its result says once the command has run.
                crate::logger::warn(&format!(
                    "could not create a startup command log file at {} ({err})",
                    path.display()
                ));
                return path;
            }
        }
    }
}

/// What the run's result says, and whether its log was kept: the command's own
/// failure first, with a log that could not be kept said beside it rather than
/// in its place, in a whole sentence then. `timestamp` is when the run started,
/// for the log a run that could not be followed still keeps.
fn run_status(
    log_path: &Path,
    run: &StartupCommandRun,
    result: Result<CommandOutcome>,
    timestamp: DateTime<Utc>,
) -> (std::result::Result<(), StatusText>, bool) {
    let unlogged = |what: String| {
        Err(crate::status_text![
            "The startup command of agent ",
            q(run.session.display_label()),
            what
        ])
    };
    match result {
        Ok(outcome) => {
            let run_failure = (!outcome.success).then(|| {
                format!(
                    "exit status {}",
                    outcome.code.map_or_else(
                        || "terminated by signal".to_string(),
                        |code| code.to_string(),
                    )
                )
            });
            match (write_log(log_path, run, &outcome), run_failure) {
                (Err(write_error), Some(failure)) => (
                    unlogged(format!(
                        " failed ({failure}), and its log was not kept: {write_error:#}."
                    )),
                    false,
                ),
                (Err(write_error), None) => (
                    unlogged(format!(
                        " finished, but its log was not kept: {write_error:#}."
                    )),
                    false,
                ),
                (Ok(()), Some(failure)) => (Err(StatusText::plain(failure)), true),
                (Ok(()), None) => (Ok(()), true),
            }
        }
        Err(err) => {
            let fallback = CommandOutcome {
                shell: startup_shell_command(&run.terminal.command),
                shell_args: run.terminal.args.clone(),
                started: timestamp,
                ended: Utc::now(),
                duration_ms: 0,
                code: None,
                success: false,
                stdout: String::new(),
                stderr: format!("{err:#}"),
                stdout_uncaptured: None,
                stderr_uncaptured: None,
            };
            match write_log(log_path, run, &fallback) {
                Ok(()) => (Err(StatusText::plain(format!("{err:#}"))), true),
                Err(write_error) => (
                    unlogged(format!(
                        " did not run ({err:#}), and its log was not kept: {write_error:#}."
                    )),
                    false,
                ),
            }
        }
    }
}

/// Block until the child `pid` has exited, leaving it unreaped (`WNOWAIT`), so
/// its pid and session number stay allocated until the caller reaps it.
/// Interrupted waits are retried; any other error returns at once.
fn wait_for_exit_unreaped(pid: u32) {
    let Some(pid) = rustix::process::Pid::from_raw(pid.cast_signed()) else {
        return;
    };
    let _ = crate::io_retry::retry_on_interrupt_errno(|| {
        rustix::process::waitid(
            rustix::process::WaitId::Pid(pid),
            rustix::process::WaitIdOptions::EXITED | rustix::process::WaitIdOptions::NOWAIT,
        )
    });
}

/// The error a run gives itself when its agent was deleted before the command
/// could start.
#[derive(Debug)]
struct NotStartedDeleted;

impl std::fmt::Display for NotStartedDeleted {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("the agent was deleted before the command started")
    }
}

impl std::error::Error for NotStartedDeleted {}

/// Test-only hooks into the run.
#[cfg(test)]
pub(crate) mod tests_hooks {
    use std::collections::HashMap;
    use std::path::{Path, PathBuf};
    use std::sync::Mutex;
    use std::time::Duration;

    static DELAYS: Mutex<Option<HashMap<PathBuf, Duration>>> = Mutex::new(None);

    /// Hold every run in `worktree` for `delay` between starting its command
    /// and registering its session: the window a removal must not slip into.
    pub(crate) fn delay_registration_in(worktree: &Path, delay: Duration) {
        DELAYS
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get_or_insert_with(HashMap::new)
            .insert(worktree.to_path_buf(), delay);
    }

    static EXIT_DELAYS: Mutex<Option<HashMap<PathBuf, Duration>>> = Mutex::new(None);

    /// Hold every run in `worktree` for `delay` between its command exiting and
    /// what it left running being recorded: the window a removal must not lose
    /// a job in.
    pub(crate) fn delay_after_exit_in(worktree: &Path, delay: Duration) {
        EXIT_DELAYS
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get_or_insert_with(HashMap::new)
            .insert(worktree.to_path_buf(), delay);
    }

    pub(super) fn delay_after_exit(worktree: &Path) {
        let delay = EXIT_DELAYS
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .as_ref()
            .and_then(|delays| delays.get(worktree).copied());
        if let Some(delay) = delay {
            std::thread::sleep(delay);
        }
    }

    pub(super) fn delay_registration(worktree: &Path) {
        let delay = DELAYS
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .as_ref()
            .and_then(|delays| delays.get(worktree).copied());
        if let Some(delay) = delay {
            std::thread::sleep(delay);
        }
    }
}

/// The most of one output stream a startup command's log keeps.
const OUTPUT_LOG_CAP: usize = 16 * 1024 * 1024;

/// How long, once the command has exited, its readers get to take in what it
/// wrote before what they have is the log.
const OUTPUT_SETTLE: std::time::Duration = std::time::Duration::from_millis(500);

/// One of the startup command's output pipes and the thread draining it.
struct OutputDrain {
    shared: Option<std::sync::Arc<DrainShared>>,
    /// The reader thread, which hands the pipe back when it is told to stop.
    reader: Option<std::thread::JoinHandle<Option<std::os::fd::OwnedFd>>>,
    /// The write end of the reader's wake pipe: closing it tells the reader to
    /// stop and hand the pipe back.
    wake: Option<std::os::fd::OwnedFd>,
    /// Why no thread read the pipe, when none could start.
    uncaptured: Option<String>,
}

#[derive(Default)]
struct DrainShared {
    state: std::sync::Mutex<DrainState>,
    changed: std::sync::Condvar,
}

#[derive(Default)]
struct DrainState {
    kept: Vec<u8>,
    /// From now on what is read is thrown away: the log was taken.
    discarding: bool,
    /// The pipe reached end of input (every holder closed it).
    ended: bool,
}

impl OutputDrain {
    /// Start draining `pipe` on a thread of its own, keeping what it reads until
    /// [`Self::finish`], without ever holding dux up or letting a writer block.
    fn start(pipe: Option<impl Into<std::os::fd::OwnedFd>>) -> Self {
        let none = Self {
            shared: None,
            reader: None,
            wake: None,
            uncaptured: None,
        };
        let Some(pipe) = pipe else {
            return none;
        };
        let fd: std::os::fd::OwnedFd = pipe.into();
        // Without a wake pipe the reader cannot be told to stop, so it reads
        // for as long as dux runs, which still never lets a writer block.
        let (wake_read, wake_write) = match std::io::pipe() {
            Ok((read, write)) => (
                Some(std::os::fd::OwnedFd::from(read)),
                Some(std::os::fd::OwnedFd::from(write)),
            ),
            Err(_) => (None, None),
        };
        let shared = std::sync::Arc::new(DrainShared::default());
        let drain = std::sync::Arc::clone(&shared);
        #[cfg(test)]
        if FAIL_NEXT_READER.with(|fail| fail.replace(false)) {
            return Self::hand_over(
                &fd,
                &std::io::Error::other("a reader thread failed to start on purpose"),
            );
        }
        // The reader reads a copy of the read end, so this one is still here to
        // hand on when the thread cannot start.
        let reading = match fd.try_clone() {
            Ok(reading) => reading,
            Err(err) => return Self::hand_over(&fd, &err),
        };
        let spawned = std::thread::Builder::new()
            .name("startup-output".to_string())
            .spawn(move || Self::read_until_done(reading, wake_read.as_ref(), &drain));
        match spawned {
            Ok(reader) => {
                drop(fd);
                Self {
                    shared: Some(shared),
                    reader: Some(reader),
                    wake: wake_write,
                    uncaptured: None,
                }
            }
            Err(err) => Self::hand_over(&fd, &err),
        }
    }

    /// The pipe no thread reads, handed to a drain process so a command writing
    /// past a full pipe is never stopped by SIGPIPE; what it writes is thrown
    /// away, which is said once in `dux.log` and in the run's own log. Nothing is
    /// kept, so `finish` returns at once.
    fn hand_over(fd: &std::os::fd::OwnedFd, err: &std::io::Error) -> Self {
        let then = match spawn_output_drain(fd) {
            Ok(()) => "a drain process throws its output away".to_string(),
            Err(drain) => format!(
                "and no drain process could take the pipe either ({drain}), so a write past a \
                 full pipe stops the command"
            ),
        };
        let reason =
            format!("could not start a thread to read a startup command's output ({err}): {then}");
        crate::logger::warn(&reason);
        Self {
            shared: None,
            reader: None,
            wake: None,
            uncaptured: Some(reason),
        }
    }

    /// Why no thread read this pipe, when one could not start: the run's log
    /// says it rather than leaving an empty output section.
    fn uncaptured(&self) -> Option<&str> {
        self.uncaptured.as_deref()
    }

    /// Read `fd` until it ends or `wake` reports its write end closed, answering
    /// the pipe in that case. Reads only when there is something, so a read
    /// never waits.
    fn read_until_done(
        fd: std::os::fd::OwnedFd,
        wake: Option<&std::os::fd::OwnedFd>,
        drain: &DrainShared,
    ) -> Option<std::os::fd::OwnedFd> {
        use rustix::event::{PollFd, PollFlags};
        let mut buf = [0u8; 8192];
        loop {
            let (pipe_ready, woken) = {
                let mut fds = vec![PollFd::new(&fd, PollFlags::IN)];
                if let Some(wake) = wake {
                    fds.push(PollFd::new(wake, PollFlags::IN));
                }
                match rustix::event::poll(&mut fds, None) {
                    Err(rustix::io::Errno::INTR) => continue,
                    Err(_) => (true, false),
                    Ok(_) => (
                        !fds[0].revents().is_empty(),
                        fds.get(1).is_some_and(|wake| !wake.revents().is_empty()),
                    ),
                }
            };
            if woken {
                return Some(fd);
            }
            if !pipe_ready {
                continue;
            }
            let read =
                crate::io_retry::retry_on_interrupt_errno(|| rustix::io::read(&fd, &mut buf));
            let mut state = drain
                .state
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            match read {
                Ok(0) | Err(_) => {
                    state.ended = true;
                    drain.changed.notify_all();
                    return None;
                }
                Ok(n) => {
                    if !state.discarding {
                        let room = OUTPUT_LOG_CAP.saturating_sub(state.kept.len());
                        state.kept.extend_from_slice(&buf[..n.min(room)]);
                    }
                }
            }
        }
    }

    /// What was read, once the command has exited: everything if the pipe closes
    /// within [`OUTPUT_SETTLE`], otherwise what had arrived. When a job the
    /// command left running still holds the pipe, the read end is handed to a
    /// small drain process so a later write cannot raise SIGPIPE; see
    /// [`spawn_output_drain`].
    fn finish(mut self) -> Vec<u8> {
        let Some(shared) = self.shared.take() else {
            return Vec::new();
        };
        let deadline = std::time::Instant::now() + OUTPUT_SETTLE;
        let (kept, ended) = {
            let mut state = shared
                .state
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            while !state.ended {
                let now = std::time::Instant::now();
                if now >= deadline {
                    break;
                }
                state = shared
                    .changed
                    .wait_timeout(state, deadline - now)
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .0;
            }
            state.discarding = true;
            (std::mem::take(&mut state.kept), state.ended)
        };
        let Some(wake) = self.wake.take() else {
            if !ended {
                crate::logger::warn(
                    "could not hand a startup command's output to a drain of its own (no wake \
                     pipe for its reader); a job it left running may lose its output channel \
                     when dux quits",
                );
            }
            return kept;
        };
        // Wake the reader and wait for it: it is either gone already (the
        // pipe ended) or answers at once with the pipe.
        drop(wake);
        let handed_back = self
            .reader
            .take()
            .and_then(|reader| reader.join().ok())
            .flatten();
        if let Some(fd) = handed_back
            && let Err(err) = spawn_output_drain(&fd)
        {
            crate::logger::warn(&format!(
                "could not hand a startup command's output to a drain of its own ({err}); \
                 a job it left running may lose its output channel when dux quits"
            ));
            let drain = std::sync::Arc::clone(&shared);
            let _ = std::thread::Builder::new()
                .name("startup-output".to_string())
                .spawn(move || Self::read_until_done(fd, None, &drain));
        }
        kept
    }
}

/// Start a process that keeps a left-running job's output pipe open after dux
/// quits: `cat >/dev/null` in a session of its own, in `/`, exiting when the
/// last writer closes. A thread reaps it; dux never follows or waits on it.
fn spawn_output_drain(read_end: &std::os::fd::OwnedFd) -> std::io::Result<()> {
    use std::os::unix::process::CommandExt;
    #[cfg(test)]
    if FAIL_NEXT_DRAIN.with(|fail| fail.replace(false)) {
        return Err(std::io::Error::other("a drain spawn failed on purpose"));
    }
    let mut command = Command::new("/bin/sh");
    command
        .args(["-c", "exec cat >/dev/null"])
        .current_dir("/")
        .stdin(std::process::Stdio::from(read_end.try_clone()?))
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
    // SAFETY: the hook runs in the forked child before exec and calls only
    // `setsid`, which is async-signal-safe and touches no Rust state.
    unsafe {
        command.pre_exec(|| {
            rustix::process::setsid().map_err(std::io::Error::from)?;
            Ok(())
        });
    }
    let mut child = command.spawn()?;
    // The child holds the read end now; the parent's copy closes here.
    drop(command);
    #[cfg(test)]
    SPAWNED_DRAINS.with(|drains| drains.borrow_mut().push(child.id()));
    let _ = std::thread::Builder::new()
        .name("startup-output-drain-reaper".to_string())
        .spawn(move || {
            let _ = child.wait();
        });
    Ok(())
}

#[cfg(test)]
thread_local! {
    /// The drain processes this thread's startup runs started.
    static SPAWNED_DRAINS: std::cell::RefCell<Vec<u32>> = const { std::cell::RefCell::new(Vec::new()) };
    /// Make the next drain spawn on this thread fail.
    static FAIL_NEXT_DRAIN: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    /// Make the next output reader on this thread fail to start.
    static FAIL_NEXT_READER: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// The refusal for a second startup-command run of one agent while the first
/// is still going. Both surfaces say it in these words.
pub(crate) fn startup_already_running_message(agent_label: &str) -> StatusText {
    crate::status_text![
        "The startup command for agent ",
        q(agent_label),
        " is still running. Wait for it to finish, then run it again; its log will show how \
         the current run went."
    ]
}

fn startup_shell_command(raw: &str) -> String {
    startup_shell_command_with(raw, &crate::config::process_env_var)
}

/// [`startup_shell_command`], reading each variable through `var`.
fn startup_shell_command_with(raw: &str, var: &dyn Fn(&str) -> Option<String>) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed == "$SHELL" || trimmed == "${SHELL}" {
        return var("SHELL")
            .filter(|value| !value.trim().is_empty())
            .unwrap_or_else(|| "/bin/sh".to_string());
    }

    crate::config::expand_env_vars_with(trimmed, var).unwrap_or_else(|| trimmed.to_string())
}

struct CommandOutcome {
    shell: String,
    shell_args: Vec<String>,
    started: DateTime<Utc>,
    ended: DateTime<Utc>,
    duration_ms: u128,
    code: Option<i32>,
    success: bool,
    stdout: String,
    stderr: String,
    /// Why no thread read the command's standard output, when one could not start.
    stdout_uncaptured: Option<String>,
    /// Why no thread read its standard error, when one could not start.
    stderr_uncaptured: Option<String>,
}

fn write_log(path: &Path, run: &StartupCommandRun, outcome: &CommandOutcome) -> Result<()> {
    let parent = path
        .parent()
        .ok_or_else(|| anyhow!("startup command log path has no parent"))?;
    // Never created here: the run made the folder when it started, so one gone
    // by now was deleted with its agent. Recreating it would leave a log folder
    // behind for an agent that no longer exists.
    if !parent.is_dir() {
        return Err(anyhow!(
            "the startup command log folder {} no longer exists",
            parent.display()
        ));
    }
    let mut body = String::new();
    body.push_str("dux startup command log\n");
    let _ = writeln!(body, "started_at = {}", outcome.started.to_rfc3339());
    let _ = writeln!(body, "ended_at = {}", outcome.ended.to_rfc3339());
    let _ = writeln!(body, "duration_ms = {}", outcome.duration_ms);
    let _ = writeln!(body, "project_id = {}", run.project.id);
    let _ = writeln!(body, "project_name = {}", run.project.name);
    let _ = writeln!(body, "project_path = {}", run.project.path);
    let _ = writeln!(body, "agent_id = {}", run.session.id);
    let _ = writeln!(body, "agent_branch = {}", run.worktree.branch_name);
    let _ = writeln!(body, "worktree_path = {}", run.worktree.worktree_path);
    let _ = writeln!(body, "provider = {}", run.session.provider.as_str());
    let _ = writeln!(body, "shell = {}", outcome.shell);
    let _ = writeln!(body, "shell_args = {:?}", outcome.shell_args);
    let _ = writeln!(body, "command = {}", run.command);
    let _ = writeln!(body, "exit_code = {}", format_exit_code(outcome.code));
    let _ = writeln!(body, "success = {}", outcome.success);
    body.push_str("\n--- stdout ---\n");
    // An empty section would read as a command that said nothing.
    if let Some(reason) = &outcome.stdout_uncaptured {
        let _ = writeln!(body, "(the output was not captured: {reason})");
    } else {
        body.push_str(&outcome.stdout);
        if !outcome.stdout.ends_with('\n') {
            body.push('\n');
        }
    }
    body.push_str("\n--- stderr ---\n");
    if let Some(reason) = &outcome.stderr_uncaptured {
        let _ = writeln!(body, "(the output was not captured: {reason})");
    } else {
        body.push_str(&outcome.stderr);
        if !outcome.stderr.ends_with('\n') {
            body.push('\n');
        }
    }
    // The run's own file, created when it claimed the name: written here and
    // never created afresh, so a file gone by now is not put back and the result
    // says the log was not kept.
    let mut file = fs::OpenOptions::new()
        .write(true)
        .truncate(true)
        .open(path)
        .with_context(|| format!("failed to write {}", path.display()))?;
    file.write_all(body.as_bytes())
        .with_context(|| format!("failed to write {}", path.display()))?;
    // A log an older install left world-readable is tightened here.
    crate::file_modes::restrict_to_owner_best_effort(path, "startup command log");
    Ok(())
}

fn format_exit_code(code: Option<i32>) -> String {
    code.map_or_else(|| "none".to_string(), |code| code.to_string())
}

fn sanitize_file_component(value: &str) -> String {
    let sanitized = value
        .chars()
        .map(|ch| {
            if ch.is_ascii_alphanumeric() || ch == '-' || ch == '_' {
                ch
            } else {
                '-'
            }
        })
        .collect::<String>();
    sanitized
        .trim_matches('-')
        .chars()
        .take(80)
        .collect::<String>()
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::Utc;
    use std::os::unix::fs::PermissionsExt;
    use tempfile::tempdir;

    use crate::model::{ProjectBranchStatus, ProviderKind, SessionStatus};

    pub(super) fn test_paths(root: &Path) -> DuxPaths {
        DuxPaths {
            root: root.to_path_buf(),
            config_path: root.join("config.toml"),
            sessions_db_path: root.join("sessions.sqlite3"),
            worktrees_root: root.join("worktrees"),
            lock_path: root.join("dux.lock"),
            socket_path: root.join("dux.sock"),
        }
    }

    pub(super) fn test_project(root: &Path) -> Project {
        Project {
            id: "project-1".to_string(),
            name: "demo".to_string(),
            path: root.to_string_lossy().to_string(),
            explicit_default_provider: None,
            default_provider: ProviderKind::from_str("codex"),
            leading_branch: Some("main".to_string()),
            auto_reopen_agents: None,
            startup_command: Some("echo setup".to_string()),
            env: std::collections::BTreeMap::default(),
            current_branch: "main".to_string(),
            branch_status: ProjectBranchStatus::Leading,
            path_missing: false,
            created_at: None,
        }
    }

    /// An agent whose working copy is `worktree`, made a repository's top level
    /// so a run finds it the working copy dux made.
    pub(super) fn test_session(worktree: &Path) -> AgentSession {
        let made = crate::git::test_support::git_command()
            .args(["init", "-q"])
            .arg(worktree)
            .output()
            .expect("git init runs");
        assert!(made.status.success(), "{made:?}");
        let now = Utc::now();
        AgentSession {
            id: "session-1".to_string(),
            slot_tab_id: "session-1-slot".to_string(),
            provider: ProviderKind::from_str("codex"),
            title: None,
            started_providers: Vec::new(),
            desired_running: true,
            auto_reopen_enabled: true,
            status: SessionStatus::Active,
            created_at: now,
            updated_at: now,
            last_focused_tab: None,
            workspace: crate::model::AgentWorkspace::Managed(crate::model::ManagedWorkspace {
                project_id: "project-1".to_string(),
                project_path: Some(worktree.to_string_lossy().to_string()),
                source_branch: "main".to_string(),
                branch_name: "feature/setup".to_string(),
                initial_branch: "feature/setup".to_string(),
                branch_provenance: crate::model::BranchProvenance::CreatedByDux,
                worktree_path: worktree.to_string_lossy().to_string(),
            }),
        }
    }

    #[test]
    fn startup_command_success_writes_log() {
        let tmp = tempdir().expect("tempdir");
        let paths = test_paths(tmp.path());
        let project = test_project(tmp.path());
        let session = test_session(tmp.path());
        let result = run_startup_command(
            &paths,
            StartupCommandRun {
                project,
                worktree: session
                    .workspace
                    .project_worktree()
                    .expect("test_session builds a managed agent")
                    .into(),
                session,
                command: "printf hello".to_string(),
                terminal: StartupCommandTerminalConfig {
                    command: "/bin/sh".to_string(),
                    args: vec!["-c".to_string()],
                },
                env: Vec::new(),
            },
            &crate::process_sessions::AgentProcessRegistry::default(),
        );

        assert!(result.status.is_ok());
        let log = read_log(&result.log_path).expect("log");
        assert!(log.contains("success = true"));
        assert!(log.contains("command = printf hello"));
        assert!(log.contains("--- stdout ---\nhello"));
    }

    /// The log holds the command text and everything it wrote, which build tools
    /// fill with tokens and environment dumps, so its folder and the log are
    /// owner-only, like dux's own log files. The folder is built world-readable
    /// here, the way an install whose config folder dux did not create has it.
    #[test]
    fn a_startup_command_log_and_its_folder_are_owner_only() {
        let tmp = tempdir().expect("tempdir");
        let paths = test_paths(tmp.path());
        let project = test_project(tmp.path());
        let session = test_session(tmp.path());
        let dir = agent_log_dir(&paths, "project-1", "session-1");
        fs::create_dir_all(&dir).expect("log folder");
        fs::set_permissions(&dir, fs::Permissions::from_mode(0o755))
            .expect("world-readable folder");
        let result = run_startup_command(
            &paths,
            StartupCommandRun {
                project,
                worktree: session
                    .workspace
                    .project_worktree()
                    .expect("test_session builds a managed agent")
                    .into(),
                session,
                command: "printf hello".to_string(),
                terminal: StartupCommandTerminalConfig {
                    command: "/bin/sh".to_string(),
                    args: vec!["-c".to_string()],
                },
                env: Vec::new(),
            },
            &crate::process_sessions::AgentProcessRegistry::default(),
        );

        assert!(result.status.is_ok(), "{:?}", result.status);
        for folder in [
            tmp.path().join(LOG_ROOT),
            tmp.path().join(LOG_ROOT).join("project-1"),
            dir.clone(),
        ] {
            let mode = fs::metadata(&folder)
                .expect("log folder")
                .permissions()
                .mode()
                & 0o777;
            assert_eq!(
                mode,
                0o700,
                "{} is not owner-only: {mode:o}",
                folder.display()
            );
        }
        let mode = fs::metadata(&result.log_path)
            .expect("log")
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(mode, 0o600, "the log is not owner-only: {mode:o}");
    }

    /// A shell outside the allowlist (the developer's own login shell, say) is
    /// refused before it runs, and the refusal is the recorded failure.
    #[test]
    fn a_startup_command_through_an_unlisted_shell_is_refused_in_test_builds() {
        let tmp = tempdir().expect("tempdir");
        let paths = test_paths(tmp.path());
        let project = test_project(tmp.path());
        let session = test_session(tmp.path());
        let result = run_startup_command(
            &paths,
            StartupCommandRun {
                project,
                worktree: session
                    .workspace
                    .project_worktree()
                    .expect("test_session builds a managed agent")
                    .into(),
                session,
                command: "printf hello".to_string(),
                terminal: StartupCommandTerminalConfig {
                    command: "/usr/bin/zsh".to_string(),
                    args: vec!["-l".to_string(), "-c".to_string()],
                },
                env: Vec::new(),
            },
            &crate::process_sessions::AgentProcessRegistry::default(),
        );
        let err = result
            .status
            .expect_err("an unlisted shell must be refused");
        assert!(err.starts_with("test guard:"), "{err}");
    }

    #[test]
    fn opening_a_path_is_refused_in_test_builds() {
        let tmp = tempdir().expect("tempdir");
        let err = open_path(tmp.path()).unwrap_err();
        assert!(err.to_string().starts_with("test guard:"), "{err}");
    }

    #[test]
    fn startup_command_shell_defaults_to_login_non_interactive_mode() {
        let terminal = StartupCommandTerminalConfig::default();
        assert_eq!(terminal.command, "$SHELL");
        assert_eq!(terminal.args, ["-l", "-c"]);
    }

    #[test]
    fn startup_command_shell_expands_config_env_vars() {
        let var = |name: &str| (name == "DUX_TEST_STARTUP_SHELL").then(|| "/bin/sh".to_string());
        assert_eq!(
            startup_shell_command_with("$DUX_TEST_STARTUP_SHELL", &var),
            "/bin/sh"
        );
    }

    #[test]
    fn startup_command_failure_is_logged_without_erroring_log_write() {
        let tmp = tempdir().expect("tempdir");
        let paths = test_paths(tmp.path());
        let project = test_project(tmp.path());
        let session = test_session(tmp.path());
        let result = run_startup_command(
            &paths,
            StartupCommandRun {
                project,
                worktree: session
                    .workspace
                    .project_worktree()
                    .expect("test_session builds a managed agent")
                    .into(),
                session,
                command: "printf nope >&2; exit 7".to_string(),
                terminal: StartupCommandTerminalConfig {
                    command: "/bin/sh".to_string(),
                    args: vec!["-c".to_string()],
                },
                env: Vec::new(),
            },
            &crate::process_sessions::AgentProcessRegistry::default(),
        );

        assert!(result.status.is_err());
        assert!(result.log_kept, "the failure sends the person to its log");
        let log = read_log(&result.log_path).expect("log");
        assert!(log.contains("success = false"));
        assert!(log.contains("exit_code = 7"));
        assert!(log.contains("--- stderr ---"));
        assert!(log.contains("nope"));
    }

    /// Two runs of one agent inside one second each keep their own log, and the
    /// list shows both. The claim refuses only a concurrent run, so a command
    /// that exits at once can run again within the same second.
    #[test]
    fn two_runs_of_one_agent_in_one_second_each_keep_a_log() {
        let tmp = tempdir().expect("tempdir");
        let paths = test_paths(tmp.path());
        let registry = crate::process_sessions::AgentProcessRegistry::default();

        let first = run_startup_command(&paths, sleeper_run(tmp.path(), "printf first"), &registry);
        let second =
            run_startup_command(&paths, sleeper_run(tmp.path(), "printf second"), &registry);

        assert_ne!(
            first.log_path, second.log_path,
            "each run keeps a log of its own"
        );
        let first_log = read_log(&first.log_path).expect("the first run's log");
        assert!(
            first_log.contains("--- stdout ---\nfirst"),
            "the first run's log was replaced: {first_log}"
        );
        let second_log = read_log(&second.log_path).expect("the second run's log");
        assert!(
            second_log.contains("--- stdout ---\nsecond"),
            "{second_log}"
        );
        assert_eq!(
            list_agent_logs(&paths, "project-1", "session-1")
                .expect("listing")
                .len(),
            2,
            "the list of logs shows both runs"
        );
    }

    /// A run that failed and whose log could not be written still reports the
    /// failure that ended it, with the missing log beside it rather than in its
    /// place.
    #[test]
    fn a_failed_run_reports_its_exit_status_beside_a_log_it_could_not_write() {
        let tmp = tempdir().expect("tempdir");
        let paths = test_paths(tmp.path());
        let registry = crate::process_sessions::AgentProcessRegistry::default();
        let run = sleeper_run(
            tmp.path(),
            &format!(
                "echo $$ > '{}'; sleep 1; exit 7",
                tmp.path().join("pid.txt").display()
            ),
        );
        let thread_paths = paths.clone();
        let thread_registry = registry.clone();
        let handle =
            std::thread::spawn(move || run_startup_command(&thread_paths, run, &thread_registry));
        wait_for_pid(&tmp.path().join("pid.txt"));
        // The folder goes while the command runs, as it does when the disk is
        // gone from under the log.
        let dir = agent_log_dir(&paths, "project-1", "session-1");
        fs::remove_dir_all(&dir).expect("delete the log folder before the log is written");

        let result = handle.join().expect("run thread");

        assert!(!result.log_kept, "no log to send anyone to");
        let err = result.status.expect_err("the command failed");
        assert!(err.contains("exit status 7"), "{err}");
        assert!(err.contains("its log was not kept"), "{err}");
        assert!(!dir.exists(), "the log folder was not put back");
    }

    #[test]
    fn a_startup_command_inherits_no_conversation_mark_unless_env_sets_one() {
        let tmp = tempdir().expect("tempdir");
        let session = test_session(tmp.path());
        let run = StartupCommandRun {
            project: test_project(tmp.path()),
            worktree: session
                .workspace
                .project_worktree()
                .expect("test_session builds a managed agent")
                .into(),
            session,
            command: "true".to_string(),
            terminal: StartupCommandTerminalConfig {
                command: "/bin/sh".to_string(),
                args: vec!["-c".to_string()],
            },
            env: vec![
                ("CODEX_THREAD_ID".to_string(), "chosen".to_string()),
                ("DUX_REPORT_CHOSEN".to_string(), "mine".to_string()),
            ],
        };
        let inherited = [
            "DUX_REPORT_TOKEN".to_string(),
            "DUX_REPORT_SOCKET".to_string(),
            "DUX_REPORT_CHOSEN".to_string(),
            "UNRELATED_INHERITED".to_string(),
        ];
        let command = startup_command(&run, "/bin/sh", &["-c".to_string()], tmp.path(), &inherited);
        let set = |name: &str| {
            command
                .get_envs()
                .find(|(key, _)| *key == name)
                .map(|(_, value)| value.and_then(|v| v.to_str()))
        };
        assert_eq!(set("OSC7577_TOKEN"), Some(None), "removed");
        assert_eq!(set("CLAUDE_CODE_SESSION_ID"), Some(None), "removed");
        for name in ["DUX_REPORT_TOKEN", "DUX_REPORT_SOCKET"] {
            assert_eq!(set(name), Some(None), "{name} is removed");
        }
        assert_eq!(set("UNRELATED_INHERITED"), None, "left as it was inherited");
        assert_eq!(
            set("DUX_REPORT_CHOSEN"),
            Some(Some("mine")),
            "a mark the project's env sets reaches the command"
        );
        assert_eq!(set("CODEX_THREAD_ID"), Some(Some("chosen")));
    }

    #[test]
    fn startup_command_receives_project_env() {
        let tmp = tempdir().expect("tempdir");
        let paths = test_paths(tmp.path());
        let project = test_project(tmp.path());
        let session = test_session(tmp.path());
        let result = run_startup_command(
            &paths,
            StartupCommandRun {
                project,
                worktree: session
                    .workspace
                    .project_worktree()
                    .expect("test_session builds a managed agent")
                    .into(),
                session,
                command: "printf \"$EDITOR:$API_KEY\"".to_string(),
                terminal: StartupCommandTerminalConfig {
                    command: "/bin/sh".to_string(),
                    args: vec!["-c".to_string()],
                },
                env: vec![
                    ("EDITOR".to_string(), "true".to_string()),
                    ("API_KEY".to_string(), "secret".to_string()),
                ],
            },
            &crate::process_sessions::AgentProcessRegistry::default(),
        );

        assert!(result.status.is_ok());
        let log = read_log(&result.log_path).expect("log");
        assert!(log.contains("--- stdout ---\ntrue:secret"));
    }

    #[test]
    fn a_configured_env_entry_never_replaces_the_variables_dux_sets() {
        let tmp = tempdir().expect("tempdir");
        let paths = test_paths(tmp.path());
        let project = test_project(tmp.path());
        let session = test_session(tmp.path());
        let worktree = session
            .workspace
            .as_managed()
            .expect("test_session builds a managed agent")
            .worktree_path
            .clone();
        let result = run_startup_command(
            &paths,
            StartupCommandRun {
                project,
                worktree: session
                    .workspace
                    .project_worktree()
                    .expect("test_session builds a managed agent")
                    .into(),
                session,
                command: "printf \"$DUX_WORKTREE_PATH\"".to_string(),
                terminal: StartupCommandTerminalConfig {
                    command: "/bin/sh".to_string(),
                    args: vec!["-c".to_string()],
                },
                env: vec![("DUX_WORKTREE_PATH".to_string(), "/elsewhere".to_string())],
            },
            &crate::process_sessions::AgentProcessRegistry::default(),
        );

        assert!(result.status.is_ok());
        let log = read_log(&result.log_path).expect("log");
        assert!(log.contains(&format!("--- stdout ---\n{worktree}")));
    }

    fn sleeper_run(tmp: &Path, command: &str) -> StartupCommandRun {
        let session = test_session(tmp);
        StartupCommandRun {
            project: test_project(tmp),
            worktree: session
                .workspace
                .project_worktree()
                .expect("test_session builds a managed agent")
                .into(),
            session,
            command: command.to_string(),
            terminal: StartupCommandTerminalConfig {
                command: "/bin/sh".to_string(),
                args: vec!["-c".to_string()],
            },
            env: Vec::new(),
        }
    }

    fn wait_for_pid(path: &Path) -> i32 {
        let deadline = Instant::now() + std::time::Duration::from_secs(10);
        loop {
            if let Some(pid) = fs::read_to_string(path)
                .ok()
                .and_then(|text| text.trim().parse().ok())
            {
                return pid;
            }
            assert!(Instant::now() < deadline, "the command never started");
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
    }

    /// A command that backgrounds a job without redirecting its output ends
    /// when the command ends, not when the job does: dux reaps it at once,
    /// records the job as what it left running, and logs exactly what the
    /// command wrote, in the same shape as ever.
    #[test]
    fn a_startup_job_holding_the_output_does_not_hold_the_run() {
        let tmp = tempdir().expect("tempdir");
        let paths = test_paths(tmp.path());
        let pidfile = tmp.path().join("job.pid");
        let registry = crate::process_sessions::AgentProcessRegistry::default();
        let started = Instant::now();
        let result = run_startup_command(
            &paths,
            sleeper_run(
                tmp.path(),
                &format!(
                    "echo before; echo oops >&2; (sleep 30; echo late) & echo $! > '{}'; exit 0",
                    pidfile.display()
                ),
            ),
            &registry,
        );
        let elapsed = started.elapsed();
        let job = wait_for_pid(&pidfile);
        let session = registry.sessions_of("session-1");
        let recorded = registry.survivors_of(&session);
        // The job and its own `sleep` are in the command's process group (the
        // command led its session and group): end them all.
        for leader in &session {
            if let Some(group) = rustix::process::Pid::from_raw(leader.sid.cast_signed()) {
                let _ = rustix::process::kill_process_group(group, rustix::process::Signal::KILL);
            }
        }
        if let Some(pid) = rustix::process::Pid::from_raw(job) {
            let _ = rustix::process::kill_process(pid, rustix::process::Signal::KILL);
        }
        assert!(
            elapsed < std::time::Duration::from_secs(10),
            "the run waited {elapsed:?} for the job it left running"
        );
        assert!(result.status.is_ok(), "{:?}", result.status);
        assert!(
            recorded
                .iter()
                .any(|identity| identity.pid.cast_signed() == job),
            "the job was recorded as what the command left running: {recorded:?}"
        );
        let log = read_log(&result.log_path).expect("log");
        assert!(log.contains("--- stdout ---\nbefore\n"), "{log}");
        assert!(log.contains("--- stderr ---\noops\n"), "{log}");
        assert!(
            !log.contains("\nlate\n"),
            "the job's later output is not the command's: {log}"
        );
        let leftovers: Vec<_> = fs::read_dir(result.log_path.parent().unwrap())
            .unwrap()
            .filter_map(Result::ok)
            .filter(|entry| {
                entry
                    .file_name()
                    .to_string_lossy()
                    .starts_with(".startup-output")
            })
            .collect();
        assert!(leftovers.is_empty(), "no capture file is left behind");
    }

    /// One run per agent: a second run while the first is going is refused
    /// with a sentence, and nothing of it runs.
    #[test]
    fn a_second_run_for_the_same_agent_is_refused_while_the_first_runs() {
        let tmp = tempdir().expect("tempdir");
        let paths = test_paths(tmp.path());
        let registry = crate::process_sessions::AgentProcessRegistry::default();
        let _first = registry.begin_startup_run("session-1").expect("first run");
        let result = run_startup_command(&paths, sleeper_run(tmp.path(), "touch ran"), &registry);
        let err = result.status.expect_err("the second run is refused");
        assert!(err.contains("is still running"), "{err}");
        assert_eq!(
            err.chip_names(),
            ["feature/setup"],
            "the agent is a chip: {err:?}"
        );
        assert!(
            !tmp.path().join("ran").exists(),
            "the refused run never ran"
        );
    }

    /// The command leads a session of its own, registered for its agent, so a
    /// worktree removal can end it and whatever it leaves running.
    #[test]
    fn the_startup_command_runs_in_a_session_of_its_own_registered_for_its_agent() {
        let tmp = tempdir().expect("tempdir");
        let paths = test_paths(tmp.path());
        let registry = crate::process_sessions::AgentProcessRegistry::default();
        let run = sleeper_run(tmp.path(), "echo $$ > pid.txt; sleep 1");
        let thread_registry = registry.clone();
        let handle = std::thread::spawn(move || run_startup_command(&paths, run, &thread_registry));
        let pid = wait_for_pid(&tmp.path().join("pid.txt"));
        let sid = rustix::process::getsid(rustix::process::Pid::from_raw(pid))
            .expect("getsid")
            .as_raw_nonzero()
            .get();
        assert_eq!(sid, pid, "the command leads its own session");
        assert!(registry.startup_running("session-1"));
        let result = handle.join().expect("run thread");
        assert!(result.status.is_ok(), "{:?}", result.status);
        assert!(
            !registry.startup_running("session-1"),
            "the claim is released"
        );
        assert!(
            registry
                .sessions_of("session-1")
                .iter()
                .any(|session| session.sid == pid.cast_unsigned()),
            "its session is registered for the agent"
        );
    }

    /// An agent deleted with its worktree KEPT while its startup command runs:
    /// the result says dux stopped the command only when it did, and never
    /// when the command ran to completion.
    #[test]
    fn a_keep_worktree_delete_does_not_claim_it_stopped_the_command() {
        let tmp = tempdir().expect("tempdir");
        let paths = test_paths(tmp.path());
        let registry = crate::process_sessions::AgentProcessRegistry::default();
        let done = tmp.path().join("done.txt");
        let run = sleeper_run(
            tmp.path(),
            &format!("echo $$ > pid.txt; sleep 1; echo ok > '{}'", done.display()),
        );
        let thread_paths = paths.clone();
        let thread_registry = registry.clone();
        let handle =
            std::thread::spawn(move || run_startup_command(&thread_paths, run, &thread_registry));
        wait_for_pid(&tmp.path().join("pid.txt"));
        // What a keep-worktree delete does: the record goes, nothing is ended.
        delete_agent_logs(&paths, "project-1", "session-1").expect("delete logs");
        let _ = registry.forget_agent("session-1");
        let result = handle.join().expect("run thread");
        let err = result.status.expect_err("the run reports the deletion");
        // Forgetting the agent ends its startup command, so the run is
        // stopped; what matters is that the sentence says what actually
        // happened either way.
        if done.exists() {
            assert!(
                !err.contains("dux stopped the command"),
                "the command ran to completion, but the user is told: {err}"
            );
        } else {
            assert!(
                err.contains("dux stopped the command"),
                "the command was ended, but the user is told: {err}"
            );
        }
        assert!(!err.contains("log:"), "no deleted log is pointed at: {err}");
    }

    /// An agent deleted while its startup command runs takes its log folder
    /// with it, and the run must not put the folder back.
    #[test]
    fn a_run_whose_agent_was_deleted_does_not_recreate_its_log_folder() {
        let tmp = tempdir().expect("tempdir");
        let paths = test_paths(tmp.path());
        let registry = crate::process_sessions::AgentProcessRegistry::default();
        let run = sleeper_run(tmp.path(), "echo $$ > pid.txt; sleep 1");
        let thread_paths = paths.clone();
        let thread_registry = registry.clone();
        let handle =
            std::thread::spawn(move || run_startup_command(&thread_paths, run, &thread_registry));
        wait_for_pid(&tmp.path().join("pid.txt"));
        // What deleting the agent does to its logs and its registration.
        delete_agent_logs(&paths, "project-1", "session-1").expect("delete logs");
        let _ = registry.forget_agent("session-1");
        let result = handle.join().expect("run thread");
        assert!(
            !result.log_kept,
            "the deleted agent's log is not there to open"
        );
        let err = result.status.expect_err("the run reports the deletion");
        assert!(err.contains("was deleted"), "{err}");
        assert_eq!(
            err.chip_names(),
            ["feature/setup"],
            "the agent is a chip: {err:?}"
        );
        assert!(
            !agent_log_dir(&paths, "project-1", "session-1").exists(),
            "the deleted agent's log folder stays gone"
        );
    }

    /// A rerun is claimed on the engine thread and its worker starts
    /// a moment later. An agent deleted (worktree kept) in between has its
    /// logs deleted and its registration forgotten; `startup_session_of` is
    /// still `None`, so the delete ends nothing. The worker must not then
    /// start the deleted agent's command anyway, nor bring its log folder back.
    #[test]
    fn a_rerun_claimed_before_a_delete_never_starts_for_the_deleted_agent() {
        let tmp = tempdir().expect("tempdir");
        let paths = test_paths(tmp.path());
        let registry = crate::process_sessions::AgentProcessRegistry::default();
        // claim_startup_rerun, on the engine thread.
        let guard = registry.begin_startup_run("session-1").expect("claim");
        // The delete lands before the worker runs: what a keep-worktree
        // delete does (logs gone, registry forgotten, nothing to end yet).
        assert!(registry.startup_session_of("session-1").is_none());
        let _ = delete_agent_logs(&paths, "project-1", "session-1");
        let _ = registry.forget_agent("session-1");
        // Now the worker.
        let marker = tmp.path().join("ran-after-delete");
        let result = run_claimed_startup_command(
            &paths,
            sleeper_run(tmp.path(), &format!("touch '{}'", marker.display())),
            guard,
        );
        assert!(!result.log_kept, "no log of a run that never started");
        let ran = marker.exists();
        let log_dir_back = agent_log_dir(&paths, "project-1", "session-1").exists();
        assert!(
            !ran && !log_dir_back,
            "deleted agent's startup command ran: {ran}; its deleted log folder was recreated: \
             {log_dir_back}; result: {:?}",
            result.status
        );
    }

    /// A rerun in an agent's working copy runs only while git finds the
    /// folder a worktree's top level: a plain folder in its place, inside
    /// another checkout that git would act on instead, runs nothing.
    #[test]
    fn a_rerun_in_a_working_copy_that_is_no_worktree_runs_nothing() {
        let tmp = tempdir().expect("tempdir");
        let paths = test_paths(tmp.path());
        let inside = tmp.path().join("inside");
        fs::create_dir_all(&inside).expect("folder");
        let marker = inside.join("ran");
        let mut run = sleeper_run(tmp.path(), &format!("touch '{}'", marker.display()));
        if let Some(managed) = run.session.workspace.as_managed_mut() {
            managed.worktree_path = inside.to_string_lossy().into_owned();
        }
        run.worktree.worktree_path = inside.to_string_lossy().into_owned();
        let registry = crate::process_sessions::AgentProcessRegistry::default();
        let guard = registry.begin_startup_run("session-1").expect("claim");

        let result = run_claimed_startup_command(&paths, run, guard);

        assert!(
            !marker.exists(),
            "the command ran in the checkout around it"
        );
        let refused = result.status.expect_err("refused");
        assert!(
            format!("{refused:#}").contains("no longer a git worktree"),
            "{refused:#}"
        );
    }

    /// Writing a run's log never creates its folder: a folder that is gone by
    /// then was deleted with its agent.
    #[test]
    fn writing_a_log_never_recreates_a_deleted_log_folder() {
        let tmp = tempdir().expect("tempdir");
        let gone = tmp.path().join("deleted-agent");
        let outcome = CommandOutcome {
            shell: "/bin/sh".to_string(),
            shell_args: Vec::new(),
            started: Utc::now(),
            ended: Utc::now(),
            duration_ms: 0,
            code: Some(0),
            success: true,
            stdout: String::new(),
            stderr: String::new(),
            stdout_uncaptured: None,
            stderr_uncaptured: None,
        };
        let err = write_log(
            &gone.join("run.log"),
            &sleeper_run(tmp.path(), "true"),
            &outcome,
        )
        .expect_err("no folder, no log");
        assert!(err.to_string().contains("no longer exists"), "{err:#}");
        assert!(!gone.exists(), "the folder was not put back");
    }

    /// Two runs of one agent in the same second each claim a log file of their
    /// own: the claim creates the file, so the second run cannot take the first
    /// run's name even before either has written anything.
    #[test]
    fn two_runs_of_one_agent_in_one_second_claim_two_log_files() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().to_path_buf();
        let first = claim_log_path(&dir, "20260101T000000Z", "main");
        let second = claim_log_path(&dir, "20260101T000000Z", "main");
        assert_ne!(first, second, "two runs share a log file");
        assert!(first.is_file(), "the claim made {}", first.display());
        assert!(second.is_file(), "the claim made {}", second.display());
        assert_eq!(
            second.file_name().and_then(|name| name.to_str()),
            Some("20260101T000000Z-main-1.log")
        );
    }

    #[test]
    fn delete_agent_logs_removes_session_directory() {
        let tmp = tempdir().expect("tempdir");
        let paths = test_paths(tmp.path());
        let dir = agent_log_dir(&paths, "project-1", "session-1");
        fs::create_dir_all(&dir).expect("log dir");
        fs::write(dir.join("one.log"), "log").expect("log file");

        delete_agent_logs(&paths, "project-1", "session-1").expect("delete logs");

        assert!(!dir.exists());
    }

    /// Seed two agent runs an hour apart and return `(older, newer)` paths.
    /// The listing sorts by mtime then path, so the mtimes are set explicitly
    /// rather than relying on write order.
    fn seed_two_runs(paths: &DuxPaths, session_id: &str) -> (PathBuf, PathBuf) {
        let dir = agent_log_dir(paths, "project-1", session_id);
        fs::create_dir_all(&dir).expect("log dir");
        let older = dir.join("20260101T000000Z-old.log");
        let newer = dir.join("20260101T010000Z-new.log");
        fs::write(&older, "older run output").expect("older log");
        fs::write(&newer, "newer run output").expect("newer log");
        let base = std::time::SystemTime::UNIX_EPOCH + std::time::Duration::from_hours(490_896);
        set_mtime(&older, base);
        set_mtime(&newer, base + std::time::Duration::from_secs(3600));
        (older, newer)
    }

    fn set_mtime(path: &Path, when: std::time::SystemTime) {
        let file = fs::File::options()
            .write(true)
            .open(path)
            .expect("open for mtime");
        file.set_modified(when).expect("set mtime");
    }

    #[test]
    fn load_logs_for_scope_lists_every_run_newest_first_with_the_newest_preloaded() {
        let tmp = tempdir().expect("tempdir");
        let paths = test_paths(tmp.path());
        let (older, newer) = seed_two_runs(&paths, "session-1");

        let listing = load_logs_for_scope(
            &paths,
            StartupCommandLogScope::Agent {
                project_id: "project-1".to_string(),
                session_id: "session-1".to_string(),
            },
        )
        .expect("listing");

        assert_eq!(
            listing
                .entries
                .iter()
                .map(|entry| entry.path.clone())
                .collect::<Vec<_>>(),
            vec![newer, older],
            "every run must be listed, newest first"
        );
        assert_eq!(
            listing.content, "newer run output",
            "and the newest run's contents must arrive pre-loaded"
        );
    }

    #[test]
    fn load_logs_for_scope_spans_every_session_of_a_project() {
        let tmp = tempdir().expect("tempdir");
        let paths = test_paths(tmp.path());
        seed_two_runs(&paths, "session-1");
        let (_, newest) = seed_two_runs(&paths, "session-2");
        // Push session-2's newest past session-1's so the project scope has an
        // unambiguous head.
        set_mtime(
            &newest,
            std::time::SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(1_767_400_000),
        );
        fs::write(&newest, "session two output").expect("rewrite");
        set_mtime(
            &newest,
            std::time::SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(1_767_400_000),
        );

        let listing = load_logs_for_scope(
            &paths,
            StartupCommandLogScope::Project {
                project_id: "project-1".to_string(),
            },
        )
        .expect("listing");

        assert_eq!(listing.entries.len(), 4, "both sessions' runs are in scope");
        assert_eq!(listing.entries[0].path, newest);
        assert_eq!(listing.content, "session two output");
    }

    #[test]
    fn load_logs_for_scope_reports_a_scope_that_has_never_run() {
        let tmp = tempdir().expect("tempdir");
        let paths = test_paths(tmp.path());

        let listing = load_logs_for_scope(
            &paths,
            StartupCommandLogScope::Agent {
                project_id: "project-1".to_string(),
                session_id: "session-1".to_string(),
            },
        )
        .expect("listing");

        assert!(listing.entries.is_empty());
        assert!(
            listing.content.is_empty(),
            "an empty scope carries no placeholder prose; the caller decides \
             what to say about it"
        );
    }

    /// A job the startup command left running does not keep writing into an
    /// unlinked capture file for the command's output: after the run has
    /// returned and its log is written, nothing would read it and no file
    /// would name it, yet it would grow on disk in dux's config folder for as
    /// long as the job runs.
    #[test]
    fn a_left_running_job_does_not_fill_an_invisible_file_in_the_config_folder() {
        let tmp = tempdir().expect("tempdir");
        let paths = test_paths(tmp.path());
        let pidfile = tmp.path().join("job.pid");
        // The job measures its own standard output once it has written, with
        // fstat, and reports the size through a file: the same answer on Linux
        // and macOS, with no /proc. The report is renamed into place so a
        // partial one is never read.
        let report = tmp.path().join("stdout-size");
        let registry = crate::process_sessions::AgentProcessRegistry::default();
        let result = run_startup_command(
            &paths,
            sleeper_run(
                tmp.path(),
                &format!(
                    "(sleep 0.3; head -c 20000000 /dev/zero; \
                     python3 -c \"import os,sys; t=sys.argv[1]+'.tmp'; \
                     open(t,'w').write(str(os.fstat(1).st_size)); os.rename(t,sys.argv[1])\" '{}'; \
                     sleep 30) & echo $! > '{}'; exit 0",
                    report.display(),
                    pidfile.display()
                ),
            ),
            &registry,
        );
        assert!(result.status.is_ok(), "{:?}", result.status);
        let job = wait_for_pid(&pidfile);
        let deadline = Instant::now() + std::time::Duration::from_secs(20);
        let size = loop {
            if let Some(size) = fs::read_to_string(&report)
                .ok()
                .and_then(|text| text.trim().parse::<u64>().ok())
            {
                break Some(size);
            }
            if Instant::now() >= deadline {
                break None;
            }
            std::thread::sleep(std::time::Duration::from_millis(50));
        };
        for leader in &registry.sessions_of("session-1") {
            if let Some(group) = rustix::process::Pid::from_raw(leader.sid.cast_signed()) {
                let _ = rustix::process::kill_process_group(group, rustix::process::Signal::KILL);
            }
        }
        if let Some(pid) = rustix::process::Pid::from_raw(job) {
            let _ = rustix::process::kill_process(pid, rustix::process::Signal::KILL);
        }
        let size = size.expect("the job never reported the size of its standard output");
        assert!(
            size < 1_000_000,
            "the job's standard output holds {size} bytes: an unlinked file in dux's own \
             folder that nothing reads and no listing shows"
        );
    }
}

#[cfg(test)]
mod left_running_job_tests {
    use super::*;
    use std::time::{Duration, Instant};

    /// The descriptors this process holds on the pipe `inode` names.
    #[cfg(target_os = "linux")]
    fn own_handles_on(inode: &str) -> usize {
        std::fs::read_dir("/proc/self/fd")
            .unwrap()
            .filter_map(|entry| std::fs::read_link(entry.ok()?.path()).ok())
            .filter(|target| target.to_string_lossy() == inode)
            .count()
    }

    #[cfg(target_os = "linux")]
    fn pipe_inode(fd: &std::os::fd::OwnedFd) -> String {
        use std::os::fd::AsRawFd;
        std::fs::read_link(format!("/proc/self/fd/{}", fd.as_raw_fd()))
            .unwrap()
            .to_string_lossy()
            .into_owned()
    }

    /// The hand-off ends dux's reader for good: once the output is handed to
    /// the drain process, no descriptor of dux's (the reader thread's
    /// included) is left on the pipe, and the drain still reads it.
    #[test]
    #[cfg(target_os = "linux")]
    fn the_hand_off_leaves_dux_no_reader_on_the_pipe() {
        let (read_end, write_end) = std::io::pipe().unwrap();
        let (read_end, write_end) = (
            std::os::fd::OwnedFd::from(read_end),
            std::os::fd::OwnedFd::from(write_end),
        );
        let inode = pipe_inode(&read_end);
        let drain = OutputDrain::start(Some(read_end));
        rustix::io::write(&write_end, b"before\n").unwrap();
        let kept = drain.finish();
        assert_eq!(kept, b"before\n");
        let drains = SPAWNED_DRAINS.with(|drains| std::mem::take(&mut *drains.borrow_mut()));
        assert_eq!(
            drains.len(),
            1,
            "the still-held pipe went to a drain process"
        );
        assert_eq!(
            own_handles_on(&inode),
            1,
            "the only descriptor left on the pipe is the writer's (the job's): dux holds no \
             reader on it any more"
        );
        // The drain reads on: a writer never blocks, well past a pipe's buffer.
        let writer = std::thread::spawn(move || {
            let chunk = vec![b'x'; 65536];
            for _ in 0..32 {
                rustix::io::write(&write_end, &chunk).unwrap();
            }
            write_end
        });
        let deadline = Instant::now() + Duration::from_secs(10);
        while !writer.is_finished() {
            assert!(Instant::now() < deadline, "the drain stopped reading");
            std::thread::sleep(Duration::from_millis(10));
        }
        drop(writer.join().unwrap());
        // The last writer closed: the drain ends by itself.
        let deadline = Instant::now() + Duration::from_secs(10);
        while std::path::Path::new(&format!("/proc/{}", drains[0])).exists() {
            assert!(
                Instant::now() < deadline,
                "the drain outlived its last writer"
            );
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    /// A reader thread that cannot start must not leave the pipe closed: a
    /// command writing more than a pipe holds would die of SIGPIPE, and nothing
    /// would say dux had closed its end. A drain process takes the pipe instead.
    #[test]
    fn a_command_whose_output_reader_cannot_start_keeps_a_reader_on_its_pipe() {
        let tmp = tempfile::tempdir().unwrap();
        let paths = super::tests::test_paths(tmp.path());
        let session = super::tests::test_session(tmp.path());
        SPAWNED_DRAINS.with(|drains| drains.borrow_mut().clear());
        FAIL_NEXT_READER.with(|fail| fail.set(true));
        let result = run_startup_command(
            &paths,
            StartupCommandRun {
                project: super::tests::test_project(tmp.path()),
                worktree: session.workspace.project_worktree().unwrap().into(),
                session,
                // Far more than a pipe holds: the first write past the buffer
                // gets SIGPIPE unless something still reads the pipe.
                command: "head -c 200000 /dev/zero".to_string(),
                terminal: crate::config::StartupCommandTerminalConfig {
                    command: "/bin/sh".to_string(),
                    args: vec!["-c".to_string()],
                },
                env: Vec::new(),
            },
            &crate::process_sessions::AgentProcessRegistry::default(),
        );
        let status = format!("{:?}", result.status);
        let log = read_log(&result.log_path).expect("log");
        assert!(
            result.status.is_ok(),
            "the command was killed for writing to a pipe dux closed: {status}"
        );
        assert!(log.contains("success = true"), "{log}");
        assert!(log.contains("exit_code = 0"), "{log}");
        // An empty output section must not read as a silent command.
        assert!(log.contains("the output was not captured"), "{log}");
        assert!(
            log.contains("could not start a thread to read a startup command's output"),
            "{log}"
        );
        assert_eq!(
            SPAWNED_DRAINS.with(|drains| drains.borrow().len()),
            1,
            "the pipe nothing read was handed to a drain process"
        );
    }

    /// A drain process that cannot start leaves a reader of dux's draining
    /// the pipe, so the job still never blocks while dux runs.
    #[test]
    fn a_drain_that_cannot_start_leaves_dux_draining() {
        let (read_end, write_end) = std::io::pipe().unwrap();
        let (read_end, write_end) = (
            std::os::fd::OwnedFd::from(read_end),
            std::os::fd::OwnedFd::from(write_end),
        );
        let drain = OutputDrain::start(Some(read_end));
        FAIL_NEXT_DRAIN.with(|fail| fail.set(true));
        assert_eq!(drain.finish(), Vec::<u8>::new());
        assert!(
            SPAWNED_DRAINS.with(|drains| drains.borrow().is_empty()),
            "no drain process started"
        );
        let writer = std::thread::spawn(move || {
            let chunk = vec![b'x'; 65536];
            for _ in 0..32 {
                rustix::io::write(&write_end, &chunk).unwrap();
            }
        });
        let deadline = Instant::now() + Duration::from_secs(10);
        while !writer.is_finished() {
            assert!(Instant::now() < deadline, "nothing drained the pipe");
            std::thread::sleep(Duration::from_millis(10));
        }
        writer.join().unwrap();
    }

    /// Runs only when the parent test asks for it, in a process of its own:
    /// it stands in for a dux that runs a startup command and then quits.
    #[test]
    #[ignore = "a helper the parent test runs in a process of its own"]
    fn helper_run_startup_command_then_quit() {
        let Ok(dir) = std::env::var("DUX_REVIEW16_DIR") else {
            return;
        };
        let dir = PathBuf::from(dir);
        let pidfile = dir.join("job.pid");
        let session = super::tests::test_session(&dir);
        let run = StartupCommandRun {
            project: super::tests::test_project(&dir),
            worktree: session.workspace.project_worktree().unwrap().into(),
            session,
            command: format!(
                "(while true; do echo tick; sleep 0.1; done) & echo $! > '{}'; exit 0",
                pidfile.display()
            ),
            terminal: crate::config::StartupCommandTerminalConfig {
                command: "/bin/sh".to_string(),
                args: vec!["-c".to_string()],
            },
            env: Vec::new(),
        };
        let paths = super::tests::test_paths(&dir);
        let registry = crate::process_sessions::AgentProcessRegistry::default();
        let result = run_startup_command(&paths, run, &registry);
        assert!(result.status.is_ok(), "{:?}", result.status);
        // dux quits now (the process exits when this test returns).
    }

    /// The docs say a job the startup command leaves running in the
    /// background keeps running after the command exits, and it outlives dux
    /// too: its output must not be a pipe whose only reader is a dux thread,
    /// or the job's next write after dux quits would get SIGPIPE and kill it
    /// (a dev server, say).
    #[test]
    fn a_left_running_job_survives_dux_quitting() {
        /// Ends the job the helper left running, on a panic too: the job loops
        /// forever and keeps writing into the folder that is being removed.
        struct EndJob(PathBuf);
        impl Drop for EndJob {
            fn drop(&mut self) {
                let Some(job) = fs::read_to_string(&self.0)
                    .ok()
                    .and_then(|text| text.trim().parse::<i32>().ok())
                    .and_then(rustix::process::Pid::from_raw)
                else {
                    return;
                };
                if let Ok(group) = rustix::process::getpgid(Some(job)) {
                    let _ =
                        rustix::process::kill_process_group(group, rustix::process::Signal::KILL);
                }
                let _ = rustix::process::kill_process(job, rustix::process::Signal::KILL);
            }
        }

        let tmp = tempfile::tempdir().unwrap();
        let _end_job = EndJob(tmp.path().join("job.pid"));
        let exe = std::env::current_exe().unwrap();
        let status = std::process::Command::new(exe)
            .args([
                "startup::left_running_job_tests::helper_run_startup_command_then_quit",
                "--exact",
                "--ignored",
                "--test-threads=1",
                "--nocapture",
            ])
            .env("DUX_REVIEW16_DIR", tmp.path())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()
            .unwrap();
        assert!(status.success(), "the helper run failed");
        let pidfile = tmp.path().join("job.pid");
        let job: i32 = fs::read_to_string(&pidfile)
            .expect("job pid")
            .trim()
            .parse()
            .unwrap();
        let started = Instant::now();
        std::thread::sleep(Duration::from_millis(1500));
        let alive = alive(job.cast_unsigned());
        // Clean up the job's whole group, whatever happened.
        if let Some(pid) = rustix::process::Pid::from_raw(job) {
            if let Ok(pgid) = rustix::process::getpgid(Some(pid)) {
                let _ = rustix::process::kill_process_group(pgid, rustix::process::Signal::KILL);
            }
            let _ = rustix::process::kill_process(pid, rustix::process::Signal::KILL);
        }
        let _ = started;
        assert!(
            alive,
            "the job the startup command left running died once dux quit: its stdout was a \
             pipe only dux read, so its next write raised SIGPIPE"
        );
    }

    /// Running and not a zombie, on any platform.
    fn alive(pid: u32) -> bool {
        crate::file_drop::process_can_answer(pid)
    }

    fn wait_gone(pid: u32) -> bool {
        let deadline = Instant::now() + Duration::from_secs(10);
        while alive(pid) {
            if Instant::now() >= deadline {
                return false;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        true
    }

    /// A command that leaves nothing running holding its output gets no
    /// drain process: its pipes close with it.
    #[test]
    fn no_drain_is_started_when_nothing_holds_the_output() {
        let tmp = tempfile::tempdir().unwrap();
        let paths = super::tests::test_paths(tmp.path());
        let session = super::tests::test_session(tmp.path());
        SPAWNED_DRAINS.with(|drains| drains.borrow_mut().clear());
        let result = run_startup_command(
            &paths,
            StartupCommandRun {
                project: super::tests::test_project(tmp.path()),
                worktree: session.workspace.project_worktree().unwrap().into(),
                session,
                command: "echo done; (sleep 0.1 >/dev/null 2>&1 &) ; exit 0".to_string(),
                terminal: crate::config::StartupCommandTerminalConfig {
                    command: "/bin/sh".to_string(),
                    args: vec!["-c".to_string()],
                },
                env: Vec::new(),
            },
            &crate::process_sessions::AgentProcessRegistry::default(),
        );
        assert!(result.status.is_ok(), "{:?}", result.status);
        assert!(
            SPAWNED_DRAINS.with(|drains| drains.borrow().is_empty()),
            "no drain for a command whose output nothing else holds"
        );
    }

    /// The drain process a left-running job's output is handed to stands in
    /// `/`, belongs to no session dux follows, never occupies the worktree,
    /// and ends by itself once the job is ended by a removal.
    #[test]
    fn the_drain_never_occupies_the_worktree_and_ends_with_the_job() {
        // Whatever happens below, the job's session is ended when the test
        // ends, and with it the drains (their last writer closes).
        struct EndSessions(Vec<crate::process_sessions::ProcessSession>);
        impl Drop for EndSessions {
            fn drop(&mut self) {
                for session in &self.0 {
                    if let Some(group) = rustix::process::Pid::from_raw(session.sid.cast_signed()) {
                        let _ = rustix::process::kill_process_group(
                            group,
                            rustix::process::Signal::KILL,
                        );
                    }
                }
            }
        }

        let tmp = tempfile::tempdir().unwrap();
        let worktree = tmp.path().join("wt");
        fs::create_dir_all(&worktree).unwrap();
        let paths = super::tests::test_paths(tmp.path());
        let session = super::tests::test_session(&worktree);
        let registry = crate::process_sessions::AgentProcessRegistry::default();
        SPAWNED_DRAINS.with(|drains| drains.borrow_mut().clear());
        let result = run_startup_command(
            &paths,
            StartupCommandRun {
                project: super::tests::test_project(tmp.path()),
                worktree: session.workspace.project_worktree().unwrap().into(),
                session,
                // A job that leaves the worktree and keeps writing.
                command: "(cd /; while true; do echo tick; sleep 0.1; done) & exit 0".to_string(),
                terminal: crate::config::StartupCommandTerminalConfig {
                    command: "/bin/sh".to_string(),
                    args: vec!["-c".to_string()],
                },
                env: Vec::new(),
            },
            &registry,
        );
        let sessions = registry.sessions_in(&worktree);
        let _end = EndSessions(sessions.clone());
        assert!(result.status.is_ok(), "{:?}", result.status);
        let drains = SPAWNED_DRAINS.with(|drains| drains.borrow().clone());
        // The job holds both of the command's output streams: one drain each.
        assert_eq!(drains.len(), 2, "each held stream was handed to a drain");
        for drain in &drains {
            assert!(alive(*drain), "the drain runs while the job does");
            assert_eq!(
                crate::file_drop::process_cwds(&[*drain]).found.get(drain),
                Some(&std::path::PathBuf::from("/"))
            );
        }
        // Not in the worktree's way: no tracked session holds it, and its
        // folder is `/`.
        assert_eq!(registry.cwd_occupant(&worktree, &[]), None);
        // A removal of the worktree ends the job (a session dux recorded
        // there) and is not held up by the drains, which then end by
        // themselves.
        assert_ne!(
            sessions,
            Vec::<crate::process_sessions::ProcessSession>::new()
        );
        let outcome = crate::process_sessions::purge(
            &mut crate::process_sessions::SystemProcesses,
            &sessions,
            &registry.survivors_of(&sessions),
            Duration::from_secs(1),
        );
        assert!(
            matches!(outcome, crate::process_sessions::PurgeOutcome::Clean { .. }),
            "{outcome:?}"
        );
        for drain in &drains {
            assert!(
                wait_gone(*drain),
                "the drain ended once the last writer closed"
            );
        }
    }
}
