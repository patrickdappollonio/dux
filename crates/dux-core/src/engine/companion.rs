//! Companion-terminal lifecycle on the headless `Engine`. Companion terminals
//! are plain PTYs distinct from agent providers: no launch or resume flow and no
//! provider semantics, just the configured terminal command. A terminal is owned
//! by an agent session, spawned in that agent's worktree; by a project, spawned
//! at its repo root with no agent attached; or by nothing at all, spawned in the
//! user's home directory.

use std::path::{Path, PathBuf};

use anyhow::{Result, bail};

use crate::model::{CompanionTerminal, TerminalOwner};
use crate::pty::PtyClient;

use super::Engine;

impl TerminalOwner {
    /// Where the next tab of this owner's terminal row spawns: a project's
    /// terminal at its repo root, a standalone terminal in the user's home.
    /// An agent keeps its own terminals, so a row it owned adds no tab.
    /// A look at the folder waits until `deadline` at most.
    fn row_tab_spawn(
        &self,
        engine: &Engine,
        deadline: std::time::Instant,
    ) -> Result<(PathBuf, Vec<(String, String)>)> {
        match self {
            Self::Project(project_id) => engine.project_terminal_spawn(project_id, deadline),
            Self::Standalone => engine.standalone_terminal_spawn(),
            Self::Session(_) => bail!(
                "That terminal belongs to an agent, which keeps its terminals itself, so dux \
                 did not add a tab to it."
            ),
        }
    }
}

/// What a terminal about to open in a folder knows of it now.
#[derive(Debug, PartialEq, Eq)]
enum FolderNow {
    /// A fresh look found it.
    Answers,
    /// A fresh look found nothing there.
    Gone,
    /// It, or the folder holding it, has gone silent.
    Silent(PathBuf),
    /// It has not answered within the short wait.
    NotYet,
    /// No answer will come: the look's thread could not start, or it stopped
    /// without an answer.
    NoAnswerWillCome,
}

/// Why the folder a terminal opens in gave a fresh look no answer in time.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum NoAnswer {
    /// It has not answered within the short wait.
    NotYet,
    /// No answer will come: the look's thread could not start, or it stopped
    /// without an answer.
    WillNotCome,
}

/// What a fresh look at `folder` finds by `deadline`, which is at most
/// [`crate::folder_wait::short_wait`] away, so the engine's thread may ask it.
fn folder_for_a_terminal(folder: &Path, deadline: std::time::Instant) -> FolderNow {
    if let Some(silent) = crate::folder_wait::silent_folder_holding(folder) {
        return FolderNow::Silent(silent);
    }
    folder_now(crate::folder_wait::look(folder).wait_until(deadline))
}

/// What the look at a terminal's folder found, as the terminal reads it.
fn folder_now(found: crate::folder_wait::Late<crate::folder_wait::Place>) -> FolderNow {
    match found {
        crate::folder_wait::Late::Answered(place) if place.is_gone() => FolderNow::Gone,
        crate::folder_wait::Late::Answered(_) => FolderNow::Answers,
        crate::folder_wait::Late::Waiting => FolderNow::NotYet,
        crate::folder_wait::Late::Never => FolderNow::NoAnswerWillCome,
    }
}

/// The refusal to open a terminal in `cwd` when a fresh look by `deadline`
/// finds it gone or silent; otherwise why the folder did not answer in time,
/// `None` when it did.
fn refuse_a_folder_that_does_not_answer(
    cwd: &Path,
    deadline: std::time::Instant,
) -> Result<Option<NoAnswer>> {
    match folder_for_a_terminal(cwd, deadline) {
        FolderNow::Answers => Ok(None),
        FolderNow::NotYet => Ok(Some(NoAnswer::NotYet)),
        FolderNow::NoAnswerWillCome => Ok(Some(NoAnswer::WillNotCome)),
        FolderNow::Gone => bail!(crate::answer::Refused::prose(
            crate::prose::Prose::new()
                .text("The folder ")
                .name(crate::home_path::shorten_home(cwd))
                .text(" is gone, so dux did not open a terminal there.")
        )),
        FolderNow::Silent(silent) => bail!(crate::answer::Refused::prose(
            crate::prose::Prose::new()
                .text("The folder ")
                .name(crate::home_path::shorten_home(&silent))
                .text(format!(
                    " did not answer within {} seconds, so dux did not open a terminal \
                     in ",
                    crate::folder_wait::SILENT_AFTER.as_secs()
                ))
                .name(crate::home_path::shorten_home(cwd))
                .text(
                    ". Check that the drive or network share it is on is connected, then \
                     open the terminal again."
                )
        )),
    }
}

/// The confirmations under way, one for each agent's folder: a terminal asked
/// for while git still answers the last one's waits for that answer rather
/// than starting another git.
static CONFIRMS: crate::folder_wait::Looks<
    crate::engine::FolderCheck,
    Result<(), crate::prose::Prose>,
> = crate::folder_wait::Looks::new();

/// Ask git through `check`, on a thread of its own, whether the folder is what
/// it must be, waiting for the answer until `deadline`.
fn confirm_by(
    check: crate::engine::FolderCheck,
    doing: crate::prose::Prose,
    deadline: std::time::Instant,
) -> crate::folder_wait::Late<Result<(), crate::prose::Prose>> {
    let asked = check.clone();
    CONFIRMS
        .ask(&asked, move || {
            check
                .confirm(doing)
                .map_err(crate::engine::FolderRefused::into_prose)
        })
        .wait_until(deadline)
}

/// Why a terminal's project variables are held back, given where git's
/// confirmation that `folder` is a worktree of `project` stands at the
/// terminal's deadline; `None` once git confirmed it.
fn why_not_confirmed(
    found: crate::folder_wait::Late<Result<(), crate::prose::Prose>>,
    folder: String,
    project: &str,
) -> Option<crate::prose::Prose> {
    let asked = crate::prose::Prose::new()
        .name(folder)
        .text(" is a worktree of project ")
        .quoted(project);
    match found {
        crate::folder_wait::Late::Answered(Ok(())) => None,
        crate::folder_wait::Late::Answered(Err(refused)) => Some(refused),
        crate::folder_wait::Late::Waiting => Some(
            crate::prose::Prose::new()
                .text("git did not answer in time whether ")
                .then(asked)
                .text(". Open another terminal once the folder answers."),
        ),
        crate::folder_wait::Late::Never => Some(
            crate::prose::Prose::new()
                .text("dux has no answer from git whether ")
                .then(asked)
                .text(
                    ": the check could not start or stopped without an answer. Open \
                     another terminal to try again.",
                ),
        ),
    }
}

/// Why a terminal's project variables are held back when its folder did not
/// answer the look in time (`no_answer`), so git was not asked whether
/// `folder` is a worktree of `project`.
fn why_the_folder_held_back_git(
    no_answer: NoAnswer,
    folder: String,
    project: &str,
) -> crate::prose::Prose {
    let prose = crate::prose::Prose::new().text("The folder ").name(folder);
    match no_answer {
        NoAnswer::NotYet => prose
            .text(" did not answer in time for git to confirm it is a worktree of project ")
            .quoted(project)
            .text(". Open another terminal once the folder answers."),
        NoAnswer::WillNotCome => prose
            .text(
                " gave no answer: dux's look at it could not start or stopped without one, \
                 so git was not asked whether it is a worktree of project ",
            )
            .quoted(project)
            .text(". Open another terminal to try again."),
    }
}

impl Engine {
    /// Spawn a companion terminal in the session's worktree, running the
    /// configured terminal command, and return its `(terminal_id, label)`.
    ///
    /// # Errors
    ///
    /// Returns an error for an unknown session, a working copy whose directory
    /// is gone or where a look found a folder dux cannot confirm it made, a folder a
    /// removal has claimed, an environment that cannot be resolved, or a shell that
    /// fails to spawn.
    pub fn create_companion_terminal(
        &mut self,
        session_id: &str,
        rows: u16,
        cols: u16,
    ) -> Result<(String, String)> {
        let session = self
            .sessions
            .iter()
            .find(|s| s.id == session_id)
            .cloned()
            .ok_or_else(|| {
                crate::answer::Refused::unknown(crate::answer::Subject::Session, "unknown session")
            })?;
        // A shell cannot start in a directory that is gone, and the error the
        // spawn would give says nothing about which directory or what to do; nor
        // does one start in a folder dux cannot confirm it made.
        if let Some(reason) = self.directory_out_of_reach_prose(session_id) {
            anyhow::bail!(crate::answer::Refused::prose(reason));
        }
        // Nothing new may start in a folder a removal has claimed.
        if let Some(refused) = self.worktree_ops().removal_refusal(session.directory()) {
            anyhow::bail!("{}", refused.sentence("open a terminal there"));
        }

        // The look at the folder and git's confirmation share one short wait.
        let deadline = std::time::Instant::now() + crate::folder_wait::short_wait();
        let cwd = Path::new(session.directory());
        let no_answer = refuse_a_folder_that_does_not_answer(cwd, deadline)?;

        // An agent's terminal runs with its agent's environment: the project's
        // overlaid on the global one, or the global one alone for a standalone
        // agent or a project record that is gone, never an empty one.
        let (env, held_back) = match session.workspace.probe() {
            crate::model::WorkspaceProbe::Presence | crate::model::WorkspaceProbe::Folder => (
                crate::engine::resolve_env_or_refuse(
                    &self.config.env,
                    self.session_env_overlay(&session),
                    "open the terminal",
                )?,
                None,
            ),
            crate::model::WorkspaceProbe::ProjectRepository => {
                self.persons_worktree_terminal_env(&session, no_answer, deadline)?
            }
        };

        let opened = self.spawn_terminal_in(
            TerminalOwner::Session(session_id.to_string()),
            cwd,
            &env,
            (rows, cols),
            None,
        )?;
        if let Some(why) = held_back {
            self.post_status(crate::engine::StatusUpdate::warning(
                crate::prose::Prose::new()
                    .text("The terminal of agent ")
                    .quoted(session.display_label())
                    .text(" opened with the global environment variables only. ")
                    .then(why),
            ));
        }
        Ok(opened)
    }

    /// The environment a terminal of `session`, an agent in the person's own
    /// worktree, starts with: its project's variables only once git confirms by
    /// `git_by`, in this start, that the folder is the project's worktree; git
    /// is asked only when the folder answered the look (`no_answer` is `None`).
    /// Otherwise it is the global variables alone, with why the project's were
    /// held back.
    fn persons_worktree_terminal_env(
        &self,
        session: &crate::model::AgentSession,
        no_answer: Option<NoAnswer>,
        git_by: std::time::Instant,
    ) -> Result<crate::engine::HeldBackEnv> {
        let overlay = self.project_env_overlay(session);
        let crate::engine::EnvOverlay::Project { name: project, .. } = overlay else {
            let global = crate::engine::resolve_env_or_refuse(
                &self.config.env,
                overlay,
                "open the terminal",
            )?;
            return Ok((global, None));
        };
        let check = self.folder_check(session);
        let folder = crate::home_path::shorten_home(check.folder());
        let why = if let Some(no_answer) = no_answer {
            why_the_folder_held_back_git(no_answer, folder, project)
        } else {
            let found = confirm_by(
                check,
                crate::engine::adding_project_variables(project),
                git_by,
            );
            let Some(why) = why_not_confirmed(found, folder, project) else {
                let with_project = crate::engine::resolve_env_or_refuse(
                    &self.config.env,
                    overlay,
                    "open the terminal",
                )?;
                return Ok((with_project, None));
            };
            why
        };
        let global = crate::engine::resolve_env_or_refuse(
            &self.config.env,
            crate::engine::EnvOverlay::GlobalOnly,
            "open the terminal",
        )?;
        Ok((global, Some(why)))
    }

    /// Spawn a project terminal at the project's repo root in a new row of the
    /// agents list: a plain shell with the project's env and no `startup_command`.
    ///
    /// # Errors
    ///
    /// Returns an error for an unknown project, a project path that is not a
    /// directory on disk, a folder a removal has claimed, an environment that
    /// cannot be resolved, or a shell that fails to spawn.
    pub fn create_project_terminal(
        &mut self,
        project_id: &str,
        rows: u16,
        cols: u16,
    ) -> Result<(String, String)> {
        // Every look at the folder in this start shares one short wait.
        let deadline = std::time::Instant::now() + crate::folder_wait::short_wait();
        let (dir, env) = self.project_terminal_spawn(project_id, deadline)?;
        self.spawn_terminal(
            TerminalOwner::Project(project_id.to_string()),
            &dir,
            &env,
            (rows, cols),
            None,
            deadline,
        )
    }

    /// Spawn a standalone terminal in the user's home directory in a new row of
    /// the agents list, with the global environment and no `startup_command`.
    ///
    /// # Errors
    ///
    /// Returns an error when a removal has claimed the directory, the
    /// environment cannot be resolved, or the shell fails to spawn.
    pub fn create_standalone_terminal(&mut self, rows: u16, cols: u16) -> Result<(String, String)> {
        let deadline = std::time::Instant::now() + crate::folder_wait::short_wait();
        let (dir, env) = self.standalone_terminal_spawn()?;
        self.spawn_terminal(
            TerminalOwner::Standalone,
            &dir,
            &env,
            (rows, cols),
            None,
            deadline,
        )
    }

    /// Spawn a terminal as the last tab of the project or standalone terminal
    /// row `row_id`, where a new row of that kind opens and with its environment.
    ///
    /// # Errors
    ///
    /// Returns an error for a row that is not open, a row whose every tab is
    /// closing, a row already at the `[ui] agent_tabs_max` limit, and every
    /// error a new row can meet.
    pub fn create_terminal_row_tab(
        &mut self,
        row_id: &str,
        rows: u16,
        cols: u16,
    ) -> Result<(String, String)> {
        let Some(row) = self.terminal_rows.get(row_id) else {
            return Err(crate::answer::Refused::unknown(
                crate::answer::Subject::TerminalRow,
                "That terminal is no longer open, so dux did not add a tab to it. Open a new terminal instead.",
            )
            .into());
        };
        if self.terminal_row_is_closing(row_id) {
            return Err(crate::answer::Refused::status(crate::status_text![
                q(self.terminal_row_name(row_id)),
                " is closing, so dux did not open another tab in it. Open a new terminal instead."
            ])
            .into());
        }
        if let Some(full) = self.terminal_row_full_refusal(row_id) {
            bail!("{full}");
        }
        let owner = row.owner.clone();
        // Every look at the folder in this start shares one short wait.
        let deadline = std::time::Instant::now() + crate::folder_wait::short_wait();
        let (dir, env) = owner.row_tab_spawn(self, deadline)?;
        self.spawn_terminal(owner, &dir, &env, (rows, cols), Some(row_id), deadline)
    }

    /// Why terminal row `row_id` takes no more tabs, `None` while it has room
    /// under `[ui] agent_tabs_max` or is not open.
    pub fn terminal_row_full_refusal(
        &self,
        row_id: &str,
    ) -> Option<crate::status_text::StatusText> {
        let row = self.terminal_rows.get(row_id)?;
        let max = usize::from(self.agent_tabs_max());
        let open = row
            .tabs
            .iter()
            .filter(|tab| self.companion_terminals.contains_key(tab.as_str()))
            .count();
        (open >= max).then(|| {
            crate::status_text![
                q(self.terminal_row_name(row_id)),
                format!(" already has the maximum of {max} tabs, so dux did not open another. Close one of its tabs first, or raise "),
                n("agent_tabs_max"),
                " under ",
                n("[ui]"),
                " in ",
                n("config.toml"),
                "."
            ]
        })
    }

    /// The name a terminal row goes by: the label of its first open tab, else
    /// the name it had when its last open tabs closed, or its id when it is not
    /// open.
    pub fn terminal_row_name(&self, row_id: &str) -> String {
        let Some(row) = self.terminal_rows.get(row_id) else {
            return row_id.to_string();
        };
        let open = row
            .tabs
            .iter()
            .find_map(|tab| self.companion_terminals.get(tab))
            .map(|terminal| terminal.label.clone());
        let closing = || {
            self.closing_row_keys(row_id)
                .map(|keys| keys.name.to_string())
        };
        open.or_else(closing).unwrap_or_else(|| row_id.to_string())
    }

    /// The id of the row `terminal_id` is a tab of, `None` for an agent's
    /// terminal and for an id that names no open terminal.
    pub fn terminal_row_id(&self, terminal_id: &str) -> Option<&str> {
        self.terminal_rows.row_of(terminal_id).map(|(id, _)| id)
    }

    /// The agent the row of terminal `terminal_id` sits right after in the
    /// agents list, `None` for the top and for a terminal not in a row.
    pub fn terminal_list_after(&self, terminal_id: &str) -> Option<&str> {
        self.terminal_rows
            .row_of(terminal_id)
            .and_then(|(_, row)| row.list_after.as_deref())
    }

    /// Where a project terminal opens and the environment it gets, refused for
    /// an unknown project, a directory a look by `deadline` finds missing, or
    /// an unresolvable environment.
    fn project_terminal_spawn(
        &self,
        project_id: &str,
        deadline: std::time::Instant,
    ) -> Result<(PathBuf, Vec<(String, String)>)> {
        let project = self
            .projects
            .iter()
            .find(|p| p.id == project_id)
            .ok_or_else(|| {
                crate::answer::Refused::unknown(crate::answer::Subject::Project, "unknown project")
            })?;

        if folder_for_a_terminal(Path::new(&project.path), deadline) == FolderNow::Gone {
            bail!(crate::answer::Refused::status(crate::status_text![
                "the project's path ",
                q(&project.path),
                " does not exist on disk, so a project terminal cannot be opened there"
            ]));
        }

        let env = crate::engine::resolve_env_or_refuse(
            &self.config.env,
            crate::engine::EnvOverlay::Project {
                name: &project.name,
                env: &project.env,
            },
            "open the project terminal",
        )?;
        Ok((PathBuf::from(&project.path), env))
    }

    /// Where a standalone terminal opens and the environment it gets: the
    /// global half only, since there is no project to overlay.
    fn standalone_terminal_spawn(&self) -> Result<(PathBuf, Vec<(String, String)>)> {
        let dir = crate::home_path::standalone_terminal_dir();
        let env = crate::engine::resolve_env_or_refuse(
            &self.config.env,
            crate::engine::EnvOverlay::GlobalOnly,
            "open the standalone terminal",
        )?;
        Ok((dir, env))
    }

    /// Shared spawn for every owner: register a fresh `term-N` PTY. A project
    /// or standalone terminal joins row `join` as its last tab, or opens a new row.
    /// The look at `cwd` waits until `deadline` at most.
    fn spawn_terminal(
        &mut self,
        owner: TerminalOwner,
        cwd: &Path,
        env: &[(String, String)],
        size: (u16, u16),
        join: Option<&str>,
        deadline: std::time::Instant,
    ) -> Result<(String, String)> {
        refuse_a_folder_that_does_not_answer(cwd, deadline)?;
        self.spawn_terminal_in(owner, cwd, env, size, join)
    }

    /// [`Self::spawn_terminal`] in `cwd`, which a fresh look has just found.
    fn spawn_terminal_in(
        &mut self,
        owner: TerminalOwner,
        cwd: &Path,
        env: &[(String, String)],
        (rows, cols): (u16, u16),
        join: Option<&str>,
    ) -> Result<(String, String)> {
        // A companion terminal is a plain shell, so it opts out of agent-signal
        // tracking; `rows` and `cols` come from the caller to match a visible pane,
        // and the label is chosen before the spawn so the registry names the row.
        let label = self.default_terminal_label(&owner);
        // Held until the session is registered below, so a removal claiming the
        // folder either refuses this spawn or waits to see its session.
        let _spawning = self
            .spawn_gate()
            .enter(cwd)
            .map_err(|refused| anyhow::anyhow!("{}", refused.sentence("open a terminal there")))?;
        let client = PtyClient::spawn_entering(
            &self.config.terminal.command,
            &self.config.terminal.args,
            cwd,
            (rows, cols),
            self.config.ui.agent_scrollback_lines,
            crate::pty::PtySpawnOptions {
                env,
                track_agent_signals: false,
                conversation_reports_of: None,
                answers_status_question: false,
                // A companion shell still gets the terminal identity so it sees the
                // same terminal an agent would.
                identity: &self.resolved_identity(),
                agent_environment: None,
            },
        )
        .map_err(crate::answer::Failed)?;

        // An agent's terminal is remembered for the agent's whole life so a
        // worktree removal can end it; a project or standalone terminal is
        // remembered so its session number is never mistaken for a deleted one.
        if let Some(process) = client.process_session() {
            let key = match owner.as_ref() {
                crate::model::TerminalOwnerRef::Session(session_id) => session_id,
                crate::model::TerminalOwnerRef::Project(_)
                | crate::model::TerminalOwnerRef::Standalone => {
                    crate::process_sessions::UNOWNED_PTYS
                }
            };
            let standalone_agent = match owner.as_ref() {
                crate::model::TerminalOwnerRef::Session(session_id) => self
                    .session_by_id(session_id)
                    .is_some_and(|session| session.workspace.as_managed().is_none()),
                _ => false,
            };
            if standalone_agent {
                self.process_registry.register_standalone(key, process, cwd);
            } else {
                self.process_registry.register(key, process, cwd);
            }
            client.set_leader_exit_hook(self.process_registry.leader_exit_hook(process));
            let registry = self.process_registry.clone();
            client.set_recorded_members(Box::new(move || registry.survivors_of(&[process])));
            let name = &label;
            let what = match owner.as_ref() {
                crate::model::TerminalOwnerRef::Session(session_id) => crate::prose::Prose::new()
                    .quoted(name)
                    .text(" of agent ")
                    .quoted(self.session_by_id(session_id).map_or_else(
                        || session_id.to_string(),
                        super::super::model::AgentSession::display_label,
                    )),
                crate::model::TerminalOwnerRef::Project(project_id) => crate::prose::Prose::new()
                    .quoted(name)
                    .text(" of project ")
                    .quoted(
                        self.projects
                            .iter()
                            .find(|project| project.id == project_id)
                            .map_or_else(|| project_id.to_string(), |project| project.name.clone()),
                    ),
                crate::model::TerminalOwnerRef::Standalone => {
                    crate::prose::Prose::new().quoted(name)
                }
            };
            self.process_registry.label(process, what);
        }
        self.terminal_counter += 1;
        let terminal_id = format!("term-{}", self.terminal_counter);
        // The monotonic terminal counter: an agent's dock starts in creation
        // order; reorders rewrite this later.
        let sort_order =
            u64::try_from(self.terminal_counter).expect("the terminal counter fits in u64");
        if owner.is_list_row() {
            if let Some(row) = join.and_then(|row_id| self.terminal_rows.get_mut(row_id)) {
                row.tabs.push(terminal_id.clone());
            } else if self.sorted_by_hand() {
                // Sorted by hand, a new row lands where the person looks: first.
                self.terminal_rows.open_first(owner.clone(), &terminal_id);
            } else {
                // Under any other sort a new list row lands after the last
                // agent in the stored order, behind the rows already there.
                let list_after = self.sessions.last().map(|session| session.id.clone());
                let row_order = self.terminal_rows.sort_order_after_all(sort_order);
                self.terminal_rows
                    .open(owner.clone(), &terminal_id, row_order, list_after);
            }
        }

        self.companion_terminals.insert(
            terminal_id.clone(),
            CompanionTerminal {
                owner,
                label: label.clone(),
                foreground_cmd: None,
                client,
                sort_order,
                created_at: chrono::Utc::now(),
            },
        );

        Ok((terminal_id, label))
    }

    /// The name a new terminal of `owner` gets: "Terminal N", the smallest
    /// positive number no live terminal of the same owner holds. A closed
    /// terminal's number is reused, and an agent's first is always "Terminal 1".
    fn default_terminal_label(&self, owner: &TerminalOwner) -> String {
        let taken: std::collections::HashSet<u64> = self
            .companion_terminals
            .values()
            .filter(|terminal| &terminal.owner == owner)
            .filter_map(|terminal| default_label_number(&terminal.label))
            .collect();
        // Among the first `taken.len() + 1` numbers at least one is free.
        let bound = u64::try_from(taken.len()).map_or(u64::MAX, |len| len.saturating_add(1));
        let number = (1..=bound).find(|n| !taken.contains(n)).unwrap_or(bound);
        format!("Terminal {number}")
    }

    /// Whether the agents list is in manual order, where a new row opens first.
    fn sorted_by_hand(&self) -> bool {
        crate::config_effective::effective_agent_sort(&self.config.ui.agent_sort)
            == crate::flat_list::FlatSortMode::Manual
    }

    /// Put a created agent first in the stored order. Sorted by hand, that makes
    /// it the first row, above the terminal rows that stood above every agent.
    pub(crate) fn list_created_agent_first(&mut self, session: crate::model::AgentSession) {
        if self.sorted_by_hand() {
            self.terminal_rows.below_new_first_agent(&session.id);
        }
        self.sessions.insert(0, session);
    }

    /// Put the row of project or standalone terminal `terminal_id`, every tab
    /// of it, right after `after_agent` in the agents list, or first when `None`.
    pub fn place_terminal_in_list(&mut self, terminal_id: &str, after_agent: Option<String>) {
        let Some(row_id) = self.terminal_row_id(terminal_id).map(str::to_string) else {
            return;
        };
        if let Some(row) = self.terminal_rows.get_mut(&row_id) {
            row.list_after = after_agent;
        }
    }

    /// Where a file dropped onto the pane showing `pty_id` should be saved: an
    /// agent's upload directory, or a terminal plan that asks the shell's live
    /// working directory. `pty_id` is a terminal id, a session id or a tab id.
    pub fn file_drop_destination(
        &self,
        pty_id: &str,
    ) -> Option<crate::file_drop::FileDropDestination> {
        if let Some(terminal) = self.companion_terminals.get(pty_id) {
            if self.terminal_agent_out_of_reach(terminal).is_some() {
                return None;
            }
            return Some(crate::file_drop::FileDropDestination::Terminal(
                terminal.client.working_directory(),
            ));
        }
        let session = self.session_behind_pty(pty_id)?;
        // No destination when the agent's directory is out of reach: the upload
        // directory lives inside it, so creating one would name a path that leads
        // nowhere or write in a folder dux cannot confirm it made.
        if self.directory_out_of_reach_prose(&session.id).is_some() {
            return None;
        }
        Some(crate::file_drop::FileDropDestination::AgentUploads {
            worktree: session.directory().into(),
            // Normalized on every read rather than trusted, so a config that
            // never went through `load_config` still resolves a usable
            // directory.
            relative: crate::config::effective_upload_directory(&self.config.ui.upload_directory),
            write_gitignore: self.upload_seed_allowed(session),
        })
    }

    /// Whether the hidden upload directory is seeded with a self-gitignoring
    /// `.gitignore`: a managed worktree follows the preference, a standalone
    /// folder or a person's own worktree only when git can see it, and an
    /// unclassified folder gets nothing.
    fn upload_seed_allowed(&self, session: &crate::model::AgentSession) -> bool {
        if !self.config.ui.upload_write_gitignore {
            return false;
        }
        match &session.workspace {
            crate::model::AgentWorkspace::Managed(_) => true,
            crate::model::AgentWorkspace::Folder(_) | crate::model::AgentWorkspace::External(_) => {
                self.folder_repo_status(&session.id).git_can_see_path()
            }
        }
    }

    /// Where a file dropped onto the editor's file tree should be saved: the tree
    /// directory inside the agent's worktree, or a terminal's spawn directory
    /// rather than its live one. `relative` is carried through unvalidated.
    pub fn file_drop_tree_destination(
        &self,
        pty_id: &str,
        relative: &str,
    ) -> Option<crate::file_drop::FileDropDestination> {
        if let Some(terminal) = self.companion_terminals.get(pty_id) {
            if self.terminal_agent_out_of_reach(terminal).is_some() {
                return None;
            }
            return Some(crate::file_drop::FileDropDestination::WorktreeDirectory {
                worktree: terminal.client.spawn_dir().to_path_buf(),
                relative: relative.to_string(),
            });
        }
        let session = self.session_behind_pty(pty_id)?;
        if self.directory_out_of_reach_prose(&session.id).is_some() {
            return None;
        }
        Some(crate::file_drop::FileDropDestination::WorktreeDirectory {
            worktree: session.directory().into(),
            relative: relative.to_string(),
        })
    }

    /// Why a file dropped onto the pane showing `pty_id`, an agent's or one of its terminals',
    /// is not saved: the agent's directory is out of reach. `None` otherwise.
    pub fn file_drop_refusal(&self, pty_id: &str) -> Option<crate::prose::Prose> {
        if let Some(terminal) = self.companion_terminals.get(pty_id) {
            return self.terminal_agent_out_of_reach(terminal);
        }
        let session = self.session_behind_pty(pty_id)?;
        self.directory_out_of_reach_prose(&session.id)
    }

    /// Why nothing reaches the folder of the agent `terminal` belongs to, as for the agent's
    /// own pane; `None` for a terminal of a project or of nothing.
    fn terminal_agent_out_of_reach(
        &self,
        terminal: &crate::model::CompanionTerminal,
    ) -> Option<crate::prose::Prose> {
        match terminal.owner.as_ref() {
            crate::model::TerminalOwnerRef::Session(id) => self.directory_out_of_reach_prose(id),
            crate::model::TerminalOwnerRef::Project(_)
            | crate::model::TerminalOwnerRef::Standalone => None,
        }
    }

    /// The agent pane whose changed files a drop on `pty_id` could affect, or
    /// `None` when no agent is behind it. Ownership only: the caller checks
    /// containment against the final path once the file exists.
    pub fn file_drop_refresh_target(&self, pty_id: &str) -> Option<(String, PathBuf)> {
        // The two branches resolve different keyspaces: a companion terminal
        // names its owner by session id, while a bare pane id is a tab id.
        let session = match self.companion_terminals.get(pty_id) {
            Some(terminal) => match terminal.owner.as_ref() {
                crate::model::TerminalOwnerRef::Session(id) => self.session_by_id(id)?,
                crate::model::TerminalOwnerRef::Project(_)
                | crate::model::TerminalOwnerRef::Standalone => return None,
            },
            None => self.session_behind_pty(pty_id)?,
        };
        Some((session.id.clone(), PathBuf::from(session.directory())))
    }

    /// The runtime PTY key a pane's addressed id names, or `None` when nothing
    /// answers to it. A bare session id resolves to its slot tab id, as the agent
    /// PTY socket route does; the answer is a terminal id or a tab id.
    pub fn pty_key_for_pane_id(&self, pane_id: &str) -> Option<String> {
        if self.companion_terminals.contains_key(pane_id) {
            return Some(pane_id.to_string());
        }
        if self.owning_session_for_tab(pane_id).is_some() {
            return Some(pane_id.to_string());
        }
        self.session_by_id(pane_id)
            .map(|session| session.slot_tab_id().to_string())
    }

    /// The agent session a pane's pty id belongs to, after canonicalizing a bare
    /// per-agent spelling and routing tabs through `owning_session_for_tab`. A
    /// companion terminal id owns no session and answers `None`.
    fn session_behind_pty(&self, pty_id: &str) -> Option<&crate::model::AgentSession> {
        let tab_id = self.pty_key_for_pane_id(pty_id)?;
        let session_id = self.owning_session_for_tab(&tab_id)?;
        self.session_by_id(&session_id)
    }
}

/// The number in a label of exactly the default form "Terminal N", N a
/// positive integer written without leading zeros; `None` for any other label.
fn default_label_number(label: &str) -> Option<u64> {
    let digits = label.strip_prefix("Terminal ")?;
    let number: u64 = digits.parse().ok()?;
    (number > 0 && number.to_string() == digits).then_some(number)
}

#[cfg(test)]
mod tests {
    use crate::engine::test_support::{sample_project, sample_session, test_engine};
    use crate::ids::TabId;
    use crate::model::TerminalOwner;

    /// A confirmation whose thread could not start or ended without an answer
    /// is not reported as git being slow: the sentence says what happened.
    #[test]
    fn a_confirmation_that_never_answers_is_not_called_late() {
        let why = super::why_not_confirmed(
            crate::folder_wait::Late::Never,
            "~/work/mine".to_string(),
            "p1",
        )
        .expect("nothing was confirmed")
        .plain();

        assert!(!why.contains("in time"), "{why}");
        assert!(why.contains("stopped without an answer"), "{why}");
        // The check may have stopped after git was asked.
        assert!(!why.contains("could not ask git"), "{why}");
    }

    /// A look at a terminal's folder that will never answer is read as one,
    /// and one still waiting as late.
    #[test]
    fn a_folder_look_that_never_answers_is_read_as_one() {
        assert_eq!(
            super::folder_now(crate::folder_wait::Late::Never),
            super::FolderNow::NoAnswerWillCome
        );
        assert_eq!(
            super::folder_now(crate::folder_wait::Late::Waiting),
            super::FolderNow::NotYet
        );
    }

    /// A look at the folder whose thread could not start, or that stopped
    /// without an answer, is not reported as the folder being slow, and says
    /// git was not asked.
    #[test]
    fn a_folder_look_that_never_answers_is_not_called_late() {
        let why = super::why_the_folder_held_back_git(
            super::NoAnswer::WillNotCome,
            "~/work/mine".to_string(),
            "p1",
        )
        .plain();

        assert!(!why.contains("in time"), "{why}");
        assert!(why.contains("could not start or stopped"), "{why}");
        assert!(why.contains("git was not asked"), "{why}");
    }

    #[test]
    fn a_drop_on_any_tab_of_an_agent_lands_in_that_agent_s_upload_directory() {
        // Every tab of one agent shares one worktree, so which tab is on screen
        // must not change where the file lands. Both a slot tab id and an extra
        // tab id resolve back to the owning agent through
        // `owning_session_for_tab`, which is the half a route would otherwise
        // have to know about.
        let (mut engine, _tmp) = test_engine();
        let worktree = tempfile::tempdir().expect("worktree dir");
        engine.projects.push(sample_project(
            "p1",
            worktree.path().to_string_lossy().as_ref(),
        ));
        let mut session = sample_session("s1", "p1", "feature");
        session
            .workspace
            .as_managed_mut()
            .expect("managed test session")
            .worktree_path = worktree.path().to_string_lossy().to_string();
        engine.sessions.push(session);
        engine.agent_tabs.insert(
            TabId::new("tab-9"),
            crate::model::AgentTab {
                id: "tab-9".to_string(),
                session_id: "s1".to_string(),
                provider: crate::model::ProviderKind::new("claude"),
                sort_order: 1,
                created_at: chrono::Utc::now(),
            },
        );

        for pty_id in ["s1-slot", "tab-9"] {
            let dest = engine
                .file_drop_destination(pty_id)
                .unwrap_or_else(|| panic!("{pty_id} should resolve to a destination"));
            match dest {
                crate::file_drop::FileDropDestination::AgentUploads {
                    worktree: root,
                    relative,
                    write_gitignore,
                } => {
                    assert_eq!(root, worktree.path(), "for {pty_id}");
                    assert_eq!(
                        relative,
                        crate::config::DEFAULT_UPLOAD_DIRECTORY,
                        "for {pty_id}"
                    );
                    assert!(write_gitignore, "for {pty_id}");
                }
                other => panic!("{pty_id} resolved to {other:?}, not the upload directory"),
            }
        }

        assert!(
            engine.file_drop_destination("nobody").is_none(),
            "an unknown pty id must not resolve to a directory"
        );
    }

    /// A companion terminal is the person's own shell: a variable an agent's CLI
    /// would be denied still reaches it.
    #[test]
    fn a_companion_terminal_sees_a_variable_held_back_from_agents() {
        let (mut engine, _tmp) = test_engine();
        let worktree = tempfile::tempdir().expect("worktree dir");
        let path = worktree.path().to_string_lossy().to_string();
        engine.projects.push(sample_project("p1", &path));
        let mut session = sample_session("s1", "p1", "feature");
        session
            .workspace
            .as_managed_mut()
            .expect("managed test session")
            .worktree_path = path;
        engine.sessions.push(session);
        engine.config.agent_environment = crate::config::AgentEnvironmentConfig::default();
        // Cargo gives every test process this variable, and no group passes it.
        let name = "CARGO_MANIFEST_DIR";
        let allowed = crate::agent_environment::AgentEnvironment::default();
        assert!(!allowed.allows(name), "an agent would not get {name}");
        engine.config.terminal.command = "sh".to_string();
        engine.config.terminal.args = vec![
            "-c".to_string(),
            format!("printf 'SEEN:%s:END' \"${{{name}:+yes}}\"; exec cat"),
        ];
        let (terminal_id, _) = engine
            .create_companion_terminal("s1", 24, 80)
            .expect("companion terminal");
        let client = &engine.companion_terminals[&terminal_id].client;
        let grid = || {
            client
                .snapshot()
                .cells
                .iter()
                .map(|cell| cell.symbol.as_str())
                .collect::<String>()
        };
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while !grid().contains(":END") {
            assert!(
                std::time::Instant::now() < deadline,
                "the shell never printed"
            );
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        assert!(grid().contains("SEEN:yes:END"), "{}", grid());
    }

    #[test]
    fn a_pane_addressed_by_the_bare_agent_id_resolves_to_the_slot_tab() {
        // The client's URL grammar spells "whichever tab is in the slot" as the
        // SESSION id, because the slot tab's own id is generated and a hash can
        // be parsed before any spine names it. The agent PTY socket resolves
        // that spelling server-side, so every other id-taking seam must resolve
        // it the same way or the first tab is the one pane nothing works on.
        let (mut engine, _tmp) = test_engine();
        let worktree = tempfile::tempdir().expect("worktree dir");
        engine.projects.push(sample_project(
            "p1",
            worktree.path().to_string_lossy().as_ref(),
        ));
        let mut session = sample_session("s1", "p1", "feature");
        session
            .workspace
            .as_managed_mut()
            .expect("managed test session")
            .worktree_path = worktree.path().to_string_lossy().to_string();
        engine.sessions.push(session);
        engine.agent_tabs.insert(
            TabId::new("tab-9"),
            crate::model::AgentTab {
                id: "tab-9".to_string(),
                session_id: "s1".to_string(),
                provider: crate::model::ProviderKind::new("claude"),
                sort_order: 1,
                created_at: chrono::Utc::now(),
            },
        );
        engine.config.terminal.command = "cat".to_string();
        engine.config.terminal.args = vec![];
        let (terminal, _) = engine
            .create_companion_terminal("s1", 24, 80)
            .expect("companion terminal");

        assert_eq!(
            engine.pty_key_for_pane_id("s1").as_deref(),
            Some("s1-slot"),
            "the bare agent id is the slot tab's alias"
        );
        for already_canonical in ["s1-slot", "tab-9", terminal.as_str()] {
            assert_eq!(
                engine.pty_key_for_pane_id(already_canonical).as_deref(),
                Some(already_canonical),
                "a real pty key answers itself"
            );
        }
        assert!(engine.pty_key_for_pane_id("nobody").is_none());

        // And the alias reaches the destinations, since that is what the upload
        // route asks with.
        match engine.file_drop_destination("s1") {
            Some(crate::file_drop::FileDropDestination::AgentUploads {
                worktree: root, ..
            }) => {
                assert_eq!(root, worktree.path());
            }
            other => panic!("the bare agent id resolved to {other:?}"),
        }
        match engine.file_drop_tree_destination("s1", "assets") {
            Some(crate::file_drop::FileDropDestination::WorktreeDirectory {
                worktree: root,
                relative,
            }) => {
                assert_eq!(root, worktree.path());
                assert_eq!(relative, "assets");
            }
            other => panic!("the bare agent id resolved to {other:?}"),
        }
        assert_eq!(
            engine
                .file_drop_refresh_target("s1")
                .map(|(id, _)| id)
                .as_deref(),
            Some("s1")
        );
    }

    #[test]
    fn an_agent_destination_carries_the_configured_upload_directory_and_gitignore_choice() {
        // The two settings have to reach the destination, or configuring them
        // does nothing at all. A configured value that is unusable degrades
        // through the pure normalizer here, since an in-memory Config never
        // went through `load_config`'s warn-and-correct.
        let (mut engine, _tmp) = test_engine();
        let worktree = tempfile::tempdir().expect("worktree dir");
        engine.projects.push(sample_project(
            "p1",
            worktree.path().to_string_lossy().as_ref(),
        ));
        let mut session = sample_session("s1", "p1", "feature");
        session
            .workspace
            .as_managed_mut()
            .expect("managed test session")
            .worktree_path = worktree.path().to_string_lossy().to_string();
        engine.sessions.push(session);

        engine.config.ui.upload_directory = "tmp/dropped".to_string();
        engine.config.ui.upload_write_gitignore = false;
        match engine.file_drop_destination("s1-slot") {
            Some(crate::file_drop::FileDropDestination::AgentUploads {
                relative,
                write_gitignore,
                ..
            }) => {
                assert_eq!(relative, "tmp/dropped");
                assert!(!write_gitignore);
            }
            other => panic!("resolved to {other:?}"),
        }

        engine.config.ui.upload_directory = "/etc".to_string();
        match engine.file_drop_destination("s1-slot") {
            Some(crate::file_drop::FileDropDestination::AgentUploads { relative, .. }) => {
                assert_eq!(
                    relative,
                    crate::config::DEFAULT_UPLOAD_DIRECTORY,
                    "an absolute upload directory must degrade to the default"
                );
            }
            other => panic!("resolved to {other:?}"),
        }
    }

    /// The upload seed for a STANDALONE agent follows "can git see this path",
    /// which is a different question from "does the changes panel work here".
    ///
    /// A folder INSIDE somebody else's repository is exactly where untracked
    /// uploads would pollute their `git status`, so it gets the seed even
    /// though its own panel stays quiet. A plain folder gets no junk written
    /// into it, and a folder dux could not classify gets nothing either:
    /// writing into the user's directory on a guess is the one direction dux
    /// cannot undo, because it never cleans the folder up.
    #[test]
    fn the_upload_seed_for_a_standalone_agent_follows_git_visibility() {
        let (mut engine, _tmp) = test_engine();
        let folder = tempfile::tempdir().expect("folder");
        engine
            .sessions
            .push(crate::engine::test_support::sample_standalone_session(
                "sa1",
                folder.path().to_string_lossy().as_ref(),
            ));
        engine.config.ui.upload_write_gitignore = true;

        let seeded = |engine: &super::Engine| match engine.file_drop_destination("sa1-slot") {
            Some(crate::file_drop::FileDropDestination::AgentUploads {
                write_gitignore, ..
            }) => write_gitignore,
            other => panic!("resolved to {other:?}"),
        };

        // Unprobed, so unknown: fail closed.
        assert!(!seeded(&engine));

        for (status, expected) in [
            (crate::git::FolderRepoStatus::WorkingRepo, true),
            (
                crate::git::FolderRepoStatus::InsideRepoRootedElsewhere,
                true,
            ),
            (crate::git::FolderRepoStatus::NoRepo, false),
            (crate::git::FolderRepoStatus::Indeterminate, false),
        ] {
            engine
                .folder_repo_statuses
                .insert("sa1".to_string(), status);
            assert_eq!(seeded(&engine), expected, "{status:?}");
        }

        // And the preference still wins outright: switching it off writes
        // nothing anywhere, repository or not.
        engine.config.ui.upload_write_gitignore = false;
        engine
            .folder_repo_statuses
            .insert("sa1".to_string(), crate::git::FolderRepoStatus::WorkingRepo);
        assert!(!seeded(&engine));
    }

    #[test]
    fn a_terminal_of_every_owner_keeps_the_live_working_directory() {
        // The narrowing has to stop at agents. A terminal is where the user is
        // working, whoever owns it, so none of the three kinds may resolve to an
        // upload directory. The standalone one is the case that has no worktree
        // at all, so an upload destination could not even be built for it.
        let (mut engine, _tmp) = test_engine();
        let worktree = tempfile::tempdir().expect("worktree dir");
        engine.projects.push(sample_project(
            "p1",
            worktree.path().to_string_lossy().as_ref(),
        ));
        let mut session = sample_session("s1", "p1", "feature");
        session
            .workspace
            .as_managed_mut()
            .expect("managed test session")
            .worktree_path = worktree.path().to_string_lossy().to_string();
        engine.sessions.push(session);
        engine.config.terminal.command = "cat".to_string();
        engine.config.terminal.args = vec![];

        let (session_terminal, _) = engine
            .create_companion_terminal("s1", 24, 80)
            .expect("session terminal");
        let (project_terminal, _) = engine
            .create_project_terminal("p1", 24, 80)
            .expect("project terminal");
        let (standalone_terminal, _) = engine
            .create_standalone_terminal(24, 80)
            .expect("standalone terminal");

        for pty_id in [&session_terminal, &project_terminal, &standalone_terminal] {
            match engine.file_drop_destination(pty_id) {
                Some(crate::file_drop::FileDropDestination::Terminal(_)) => {}
                other => panic!("{pty_id} resolved to {other:?}, not a live lookup"),
            }
        }
    }

    #[test]
    fn a_drop_on_a_terminal_resolves_to_a_live_lookup_not_a_stored_path() {
        // The distinction that matters: a terminal must NOT hand back a fixed
        // path, because a shell's directory changes the moment someone types
        // `cd`. It hands back a plan that asks the live process.
        let (mut engine, _tmp) = test_engine();
        let worktree = tempfile::tempdir().expect("worktree dir");
        engine.projects.push(sample_project(
            "p1",
            worktree.path().to_string_lossy().as_ref(),
        ));
        let mut session = sample_session("s1", "p1", "feature");
        session
            .workspace
            .as_managed_mut()
            .expect("managed test session")
            .worktree_path = worktree.path().to_string_lossy().to_string();
        engine.sessions.push(session);
        engine.config.terminal.command = "cat".to_string();
        engine.config.terminal.args = vec![];

        let (terminal_id, _) = engine
            .create_companion_terminal("s1", 24, 80)
            .expect("create companion terminal");

        match engine.file_drop_destination(&terminal_id) {
            Some(crate::file_drop::FileDropDestination::Terminal(plan)) => {
                assert_eq!(plan.spawn_dir, worktree.path());
                assert!(
                    plan.shell_pid.is_some(),
                    "the plan must carry a live process to ask, or it can only \
                     ever report the spawn directory"
                );
            }
            other => panic!("a terminal resolved to {other:?}, not a live lookup"),
        }
    }

    /// An agent's own terminal is the agent's: once dux cannot confirm the agent's worktree
    /// is the one it made, a file dropped on the terminal's pane or into its file tree is
    /// refused with the agent's sentence and has nowhere to land, while a project's terminal
    /// in the same folder takes it as before.
    #[test]
    fn a_drop_on_the_terminal_of_an_agent_whose_worktree_was_replaced_is_refused() {
        let (mut engine, _tmp) = test_engine();
        let worktree = tempfile::tempdir().expect("worktree dir");
        engine.projects.push(sample_project(
            "p1",
            worktree.path().to_string_lossy().as_ref(),
        ));
        let mut session = sample_session("s1", "p1", "feature");
        session
            .workspace
            .as_managed_mut()
            .expect("managed test session")
            .worktree_path = worktree.path().to_string_lossy().to_string();
        engine.sessions.push(session);
        engine.config.terminal.command = "cat".to_string();
        engine.config.terminal.args = vec![];
        let (agents, _) = engine
            .create_companion_terminal("s1", 24, 80)
            .expect("the agent's terminal");
        let (projects, _) = engine
            .create_project_terminal("p1", 24, 80)
            .expect("the project's terminal");

        engine.replaced_worktrees.insert("s1".to_string());

        let refusal = engine
            .file_drop_refusal(&agents)
            .expect("the agent's terminal refuses")
            .plain();
        assert!(
            refusal.contains("cannot confirm the folder at"),
            "{refusal}"
        );
        assert!(engine.file_drop_destination(&agents).is_none());
        assert!(engine.file_drop_tree_destination(&agents, "docs").is_none());
        assert!(engine.file_drop_refusal(&projects).is_none());
        assert!(engine.file_drop_destination(&projects).is_some());
        assert!(
            engine
                .file_drop_tree_destination(&projects, "docs")
                .is_some()
        );
    }

    #[test]
    fn a_tree_drop_on_a_terminal_lands_under_the_terminal_s_pinned_spawn_directory() {
        // A terminal now HAS a file tree: its editor is rooted at the directory
        // it started in. So a tree drop naming a terminal means what it says,
        // and it means the same thing an agent's tree drop means, add this file
        // where I pointed. The root is the SPAWN directory, never the live one,
        // for the same reason the editor is pinned there.
        let (mut engine, _tmp) = test_engine();
        let repo = tempfile::tempdir().expect("repo dir");
        engine
            .projects
            .push(sample_project("p1", repo.path().to_string_lossy().as_ref()));
        engine.config.terminal.command = "cat".to_string();
        engine.config.terminal.args = vec![];

        let (terminal_id, _) = engine
            .create_project_terminal("p1", 24, 80)
            .expect("project terminal");

        match engine.file_drop_tree_destination(&terminal_id, "docs") {
            Some(crate::file_drop::FileDropDestination::WorktreeDirectory {
                worktree: root,
                relative,
            }) => {
                assert_eq!(root, repo.path());
                assert_eq!(relative, "docs");
            }
            other => panic!("a terminal tree drop resolved to {other:?}"),
        }

        assert!(
            engine
                .file_drop_tree_destination("nobody", "docs")
                .is_none(),
            "an unknown pty id still has no tree to drop on"
        );
    }

    #[test]
    fn only_a_pane_with_an_agent_behind_it_has_changed_files_to_refresh() {
        // A dropped file is invisible in the Changes pane until something asks
        // for a recompute, and only an agent HAS a changes pane. A terminal
        // owned by a project, or by nothing at all, has no agent behind it, so
        // there is nothing to refresh however useful the file may be.
        let (mut engine, _tmp) = test_engine();
        let worktree = tempfile::tempdir().expect("worktree dir");
        engine.projects.push(sample_project(
            "p1",
            worktree.path().to_string_lossy().as_ref(),
        ));
        let mut session = sample_session("s1", "p1", "feature");
        session
            .workspace
            .as_managed_mut()
            .expect("managed test session")
            .worktree_path = worktree.path().to_string_lossy().to_string();
        engine.sessions.push(session);
        engine.agent_tabs.insert(
            TabId::new("tab-9"),
            crate::model::AgentTab {
                id: "tab-9".to_string(),
                session_id: "s1".to_string(),
                provider: crate::model::ProviderKind::new("claude"),
                sort_order: 1,
                created_at: chrono::Utc::now(),
            },
        );
        engine.config.terminal.command = "cat".to_string();
        engine.config.terminal.args = vec![];

        let (session_terminal, _) = engine
            .create_companion_terminal("s1", 24, 80)
            .expect("session terminal");
        let (project_terminal, _) = engine
            .create_project_terminal("p1", 24, 80)
            .expect("project terminal");
        let (standalone_terminal, _) = engine
            .create_standalone_terminal(24, 80)
            .expect("standalone terminal");

        for pty_id in ["s1-slot", "tab-9", session_terminal.as_str()] {
            assert_eq!(
                engine.file_drop_refresh_target(pty_id),
                Some(("s1".to_string(), std::path::PathBuf::from(worktree.path()))),
                "{pty_id} belongs to agent s1"
            );
        }
        for pty_id in [
            project_terminal.as_str(),
            standalone_terminal.as_str(),
            "nobody",
        ] {
            assert_eq!(
                engine.file_drop_refresh_target(pty_id),
                None,
                "{pty_id} has no agent pane behind it"
            );
        }
    }

    /// Every door onto an agent's directory says the same thing when it is
    /// gone, rather than each one answering with whatever the filesystem said.
    #[test]
    fn a_missing_directory_closes_the_terminal_and_the_upload_doors() {
        let (mut engine, _tmp) = test_engine();
        engine.projects.push(sample_project("p1", "/tmp/p1"));
        engine.sessions.push(sample_session("s1", "p1", "feat"));
        engine
            .folder_repo_statuses
            .insert("s1".to_string(), crate::git::FolderRepoStatus::Missing);

        let reason = engine
            .directory_out_of_reach_reason("s1")
            .expect("the one sentence");
        assert!(reason.contains("/tmp/s1-worktree"), "{reason}");
        assert!(reason.contains("recreated"), "{reason}");

        let err = engine
            .create_companion_terminal("s1", 24, 80)
            .expect_err("a shell cannot start in a directory that is gone");
        assert_eq!(format!("{err:#}"), reason);

        // And a drop has nowhere to land, so no hidden upload directory is
        // created where the working copy was.
        let tab = engine.slot_tab_id_of(crate::ids::SessionIdRef::new("s1"));
        assert!(engine.file_drop_destination(tab.as_str()).is_none());
    }

    #[test]
    fn create_companion_terminal_spawns_and_registers() {
        let (mut engine, _tmp) = test_engine();

        // A real worktree directory the PTY can `cwd` into.
        let worktree = tempfile::tempdir().expect("worktree dir");
        engine.projects.push(sample_project(
            "p1",
            worktree.path().to_string_lossy().as_ref(),
        ));
        let mut session = sample_session("s1", "p1", "feature");
        session
            .workspace
            .as_managed_mut()
            .expect("managed test session")
            .worktree_path = worktree.path().to_string_lossy().to_string();
        engine.sessions.push(session);

        // `cat` is always on PATH and simply echoes: a safe stand-in terminal.
        engine.config.terminal.command = "cat".to_string();
        engine.config.terminal.args = vec![];

        let (terminal_id, label) = engine
            .create_companion_terminal("s1", 24, 80)
            .expect("create companion terminal");

        assert_eq!(terminal_id, "term-1");
        assert_eq!(label, "Terminal 1");
        assert_eq!(engine.terminal_counter, 1);

        let terminal = engine
            .companion_terminals
            .get(&terminal_id)
            .expect("terminal registered");
        assert_eq!(terminal.owner, TerminalOwner::Session("s1".to_string()));
        assert_eq!(terminal.label, "Terminal 1");
        assert!(terminal.foreground_cmd.is_none());
    }

    #[test]
    fn companion_terminals_spawn_with_monotonic_sort_order_and_created_at() {
        let (mut engine, _tmp) = test_engine();

        let worktree = tempfile::tempdir().expect("worktree dir");
        engine.projects.push(sample_project(
            "p1",
            worktree.path().to_string_lossy().as_ref(),
        ));
        let mut session = sample_session("s1", "p1", "feature");
        session
            .workspace
            .as_managed_mut()
            .expect("managed test session")
            .worktree_path = worktree.path().to_string_lossy().to_string();
        engine.sessions.push(session);

        engine.config.terminal.command = "cat".to_string();
        engine.config.terminal.args = vec![];

        let before = chrono::Utc::now();
        let (first, _) = engine
            .create_companion_terminal("s1", 24, 80)
            .expect("first terminal");
        let (second, _) = engine
            .create_companion_terminal("s1", 24, 80)
            .expect("second terminal");
        let after = chrono::Utc::now();

        let t1 = &engine.companion_terminals[&first];
        let t2 = &engine.companion_terminals[&second];

        // Default order equals creation order: the counter-derived sort_order is
        // strictly increasing across spawns.
        assert_eq!(t1.sort_order, 1);
        assert_eq!(t2.sort_order, 2);
        assert!(t1.sort_order < t2.sort_order);

        // created_at is stamped at spawn, within the observed window.
        assert!(t1.created_at >= before && t1.created_at <= after);
        assert!(t2.created_at >= t1.created_at && t2.created_at <= after);
    }

    #[test]
    fn terminal_is_working_tracks_a_running_foreground_app() {
        let (mut engine, _tmp) = test_engine();

        let worktree = tempfile::tempdir().expect("worktree dir");
        engine.projects.push(sample_project(
            "p1",
            worktree.path().to_string_lossy().as_ref(),
        ));
        let mut session = sample_session("s1", "p1", "feature");
        session
            .workspace
            .as_managed_mut()
            .expect("managed test session")
            .worktree_path = worktree.path().to_string_lossy().to_string();
        engine.sessions.push(session);
        engine.config.terminal.command = "cat".to_string();
        engine.config.terminal.args = vec![];

        let (id, _) = engine
            .create_companion_terminal("s1", 24, 80)
            .expect("terminal");

        // Idle shell prompt: no foreground app, no streaming, no typing -> idle.
        engine
            .companion_terminals
            .get_mut(&id)
            .unwrap()
            .foreground_cmd = None;
        assert!(
            !engine.terminal_is_working(&id),
            "an idle terminal at the shell prompt is not working"
        );

        // A foreground app is running (the name changed): busy even with no output.
        engine
            .companion_terminals
            .get_mut(&id)
            .unwrap()
            .foreground_cmd = Some("vim".to_string());
        assert!(
            engine.terminal_is_working(&id),
            "a running foreground app reads as working even while quiet"
        );

        // Typing into the terminal takes precedence over the running app.
        engine.note_pty_input(&id);
        assert!(
            !engine.terminal_is_working(&id),
            "typing suppresses the working cue"
        );
        engine.pty_input.remove(&id);

        // An empty foreground_cmd is treated as no app.
        engine
            .companion_terminals
            .get_mut(&id)
            .unwrap()
            .foreground_cmd = Some(String::new());
        assert!(
            !engine.terminal_is_working(&id),
            "an empty foreground_cmd is not a running app"
        );

        // An unknown terminal id is never working.
        assert!(!engine.terminal_is_working("term-nope"));
    }

    /// Scrolling a terminal must behave the way scrolling an agent does for the
    /// half that is an INFERENCE (output text), and must not touch the half that
    /// is a FACT (a foreground app is running). A `vim` that repaints because the
    /// user scrolled it is still `vim` running, so the row keeps saying Running;
    /// the point of the pointer window is only to stop reading the repaint itself
    /// as evidence.
    #[test]
    fn scrolling_a_terminal_suppresses_the_repaint_but_not_a_running_app() {
        let (mut engine, _tmp) = test_engine();

        let worktree = tempfile::tempdir().expect("worktree dir");
        engine.projects.push(sample_project(
            "p1",
            worktree.path().to_string_lossy().as_ref(),
        ));
        let mut session = sample_session("s1", "p1", "feature");
        session
            .workspace
            .as_managed_mut()
            .expect("managed test session")
            .worktree_path = worktree.path().to_string_lossy().to_string();
        engine.sessions.push(session);
        engine.config.terminal.command = "cat".to_string();
        engine.config.terminal.args = vec![];

        let (id, _) = engine
            .create_companion_terminal("s1", 24, 80)
            .expect("terminal");

        // An idle shell that repaints because the user scrolled it: no app, no
        // progress report, so the repaint is not evidence of anything.
        engine
            .companion_terminals
            .get_mut(&id)
            .unwrap()
            .foreground_cmd = None;
        engine.note_pty_write(&id, b"\x1b[<64;10;5M");
        // Stamp the activity at the pointer stamp's OWN instant rather than
        // reading the clock again. The activity window outlives the pointer one,
        // so two adjacent `Instant::now()` calls would make the assertion depend
        // on how long the gap between these lines happened to be.
        let scrolled_at = engine.pty_pointer[&id].at;
        engine.pty_activity.insert(id.clone(), scrolled_at);
        assert!(
            !engine.terminal_is_working(&id),
            "a repaint caused by the user's own scroll must not read as Running"
        );
        assert!(
            !engine.is_typing(&id),
            "and scrolling must never read as Typing"
        );

        // Now a real app is running in it. Scrolling changes nothing about that.
        engine
            .companion_terminals
            .get_mut(&id)
            .unwrap()
            .foreground_cmd = Some("vim".to_string());
        assert!(
            engine.terminal_is_working(&id),
            "a running foreground app is a fact, not an inference from output, \
             so scrolling must not hide it"
        );
    }

    #[test]
    fn create_companion_terminal_unknown_session_errors() {
        let (mut engine, _tmp) = test_engine();
        engine.config.terminal.command = "cat".to_string();
        engine.config.terminal.args = vec![];

        let err = engine
            .create_companion_terminal("missing", 24, 80)
            .expect_err("missing session should error");
        assert!(
            err.to_string().contains("unknown session"),
            "unexpected error: {err}"
        );
    }

    #[test]
    fn create_project_terminal_spawns_at_project_root_with_project_owner() {
        let (mut engine, _tmp) = test_engine();

        // A real project directory the PTY can `cwd` into.
        let repo = tempfile::tempdir().expect("project dir");
        engine
            .projects
            .push(sample_project("p1", repo.path().to_string_lossy().as_ref()));

        engine.config.terminal.command = "cat".to_string();
        engine.config.terminal.args = vec![];

        let (terminal_id, label) = engine
            .create_project_terminal("p1", 24, 80)
            .expect("create project terminal");

        assert_eq!(terminal_id, "term-1");
        assert_eq!(label, "Terminal 1");

        let terminal = engine
            .companion_terminals
            .get(&terminal_id)
            .expect("terminal registered");
        assert_eq!(terminal.owner, TerminalOwner::Project("p1".to_string()));
        assert_eq!(terminal.label, "Terminal 1");
        assert!(terminal.foreground_cmd.is_none());
    }

    /// A terminal whose environment cannot be resolved is refused, naming the
    /// variable and where to fix it but never its value, and nothing opens.
    #[test]
    fn a_terminal_whose_environment_cannot_be_resolved_is_refused() {
        let (mut engine, _tmp) = test_engine();
        engine.config.terminal.command = "cat".to_string();
        engine.config.terminal.args = vec![];
        engine
            .config
            .env
            .insert("API_TOKEN".to_string(), "hunter2$".to_string());

        let err = engine
            .create_standalone_terminal(24, 80)
            .expect_err("the terminal is refused")
            .to_string();

        assert!(
            err.starts_with(
                "dux did not open the standalone terminal: environment variable API_TOKEN"
            ) && err.contains("Fix or remove it in [env] in config.toml"),
            "{err}"
        );
        assert!(!err.contains("hunter2"), "the value is never named: {err}");
        assert!(engine.companion_terminals.is_empty());
    }

    /// A broken variable in a project's own environment is pointed at there,
    /// and a name that is no variable name is not repeated.
    #[test]
    fn a_project_terminal_refusal_points_at_the_project_and_hides_a_bad_name() {
        let (mut engine, _tmp) = test_engine();
        let repo = tempfile::tempdir().expect("project dir");
        let mut project = sample_project("p1", repo.path().to_string_lossy().as_ref());
        project
            .env
            .insert("sk-pasted token".to_string(), "v".to_string());
        let name = project.name.clone();
        engine.projects.push(project);

        let refusal = engine
            .create_project_terminal("p1", 24, 80)
            .expect_err("the terminal is refused");
        let err = refusal.to_string();

        assert!(
            err.contains(&format!("the environment variables of project \"{name}\"")),
            "{err}"
        );
        assert!(
            crate::answer::reason_of(&refusal)
                .segments
                .is_some_and(|parts| parts.contains(&crate::prose::ProseSegment::Name {
                    name: name.clone(),
                    quoted: true,
                })),
            "the project is a chip: {err}"
        );
        assert!(
            !err.contains("sk-pasted"),
            "the bad name is not repeated: {err}"
        );
        assert!(engine.companion_terminals.is_empty());
    }

    /// A project whose folder is gone gets no terminal, and the refusal names
    /// the folder as a chip.
    #[test]
    fn a_project_terminal_is_refused_for_a_project_folder_that_is_gone() {
        let (mut engine, tmp) = test_engine();
        let gone = tmp.path().join("gone");
        engine
            .projects
            .push(sample_project("p1", gone.to_string_lossy().as_ref()));

        let refusal = engine
            .create_project_terminal("p1", 24, 80)
            .expect_err("there is no folder to open a terminal in");

        assert_eq!(
            refusal.to_string(),
            format!(
                "the project's path \"{}\" does not exist on disk, so a project terminal \
                 cannot be opened there",
                gone.display()
            )
        );
        assert!(
            crate::answer::reason_of(&refusal)
                .segments
                .is_some_and(|parts| parts.contains(&crate::prose::ProseSegment::Name {
                    name: gone.display().to_string(),
                    quoted: true,
                })),
            "the folder is a chip: {refusal}"
        );
        assert!(engine.companion_terminals.is_empty());
    }

    #[test]
    fn create_standalone_terminal_opens_in_the_home_directory_owning_nothing() {
        // The journey: the user asks for a terminal that belongs to nothing. It
        // opens in their home directory, carries the standalone owner, and needs
        // no project and no agent to exist first.
        let (mut engine, _tmp) = test_engine();
        engine.config.terminal.command = "cat".to_string();
        engine.config.terminal.args = vec![];

        let (terminal_id, label) = engine
            .create_standalone_terminal(24, 80)
            .expect("create standalone terminal");

        assert_eq!(terminal_id, "term-1");
        assert_eq!(label, "Terminal 1");

        let terminal = engine
            .companion_terminals
            .get(&terminal_id)
            .expect("terminal registered");
        assert_eq!(terminal.owner, crate::model::TerminalOwner::Standalone);
        assert_eq!(
            terminal.client.spawn_dir(),
            crate::home_path::standalone_terminal_dir(),
            "a standalone terminal opens where the home-directory rule says"
        );
    }

    #[test]
    fn a_standalone_terminal_gets_the_global_env_and_no_project_overlay() {
        // Two projects exist, each with its own env. A standalone terminal
        // belongs to neither, so it must see the global env and nothing else.
        let (mut engine, _tmp) = test_engine();
        engine.config.terminal.command = "cat".to_string();
        engine.config.terminal.args = vec![];
        engine
            .config
            .env
            .insert("DUX_GLOBAL".to_string(), "global".to_string());
        let mut p = sample_project("p1", "/tmp/p1");
        p.env
            .insert("DUX_PROJECT".to_string(), "project".to_string());
        engine.projects.push(p);

        // Measured rather than reasoned about: the shell itself reports what it
        // was handed, so this asserts the environment the CHILD really got and
        // not the argument the call site assembled.
        engine.config.terminal.command = "sh".to_string();
        engine.config.terminal.args = vec![
            "-c".to_string(),
            "echo \"global=[$DUX_GLOBAL] project=[$DUX_PROJECT]\"".to_string(),
        ];

        let (id, _) = engine
            .create_standalone_terminal(24, 80)
            .expect("create standalone terminal");

        let output = read_until(&engine.companion_terminals[&id].client, "global=");
        assert!(
            output.contains("global=[global]"),
            "the global env reaches a standalone terminal; saw: {output}"
        );
        assert!(
            output.contains("project=[]"),
            "no project's env overlays a terminal that belongs to no project; saw: {output}"
        );
    }

    /// A managed agent whose project record is gone still gets the global
    /// environment in its terminal, never an empty one.
    #[test]
    fn an_agent_terminal_whose_project_is_gone_gets_the_global_env() {
        let (mut engine, _tmp) = test_engine();
        let worktree = tempfile::tempdir().expect("worktree dir");
        engine
            .config
            .env
            .insert("DUX_GLOBAL".to_string(), "global".to_string());
        let mut session = sample_session("s1", "gone", "feat");
        session
            .workspace
            .as_managed_mut()
            .expect("managed test session")
            .worktree_path = worktree.path().to_string_lossy().into_owned();
        engine.sessions.push(session);
        engine.config.terminal.command = "sh".to_string();
        engine.config.terminal.args = vec![
            "-c".to_string(),
            "echo \"global=[$DUX_GLOBAL]\"; sleep 5".to_string(),
        ];

        let (id, _) = engine
            .create_companion_terminal("s1", 24, 80)
            .expect("create the agent's terminal");

        let output = read_until(&engine.companion_terminals[&id].client, "global=");
        assert!(output.contains("global=[global]"), "saw: {output}");
    }

    /// Poll a PTY's visible text until `needle` appears, bounded. Terminal output
    /// arrives on the reader thread, so the alternative to polling is asserting
    /// against a buffer that may simply not have been filled yet.
    fn read_until(client: &crate::pty::PtyClient, needle: &str) -> String {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        loop {
            let text = client.visible_text_excerpt(usize::MAX);
            if text.contains(needle) || std::time::Instant::now() >= deadline {
                return text;
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
    }

    /// The report line of `engine_with_a_project_that_reports_its_terminals`,
    /// read once it is complete, with the breaks the terminal put in where it
    /// wrapped a long line removed: a long temporary directory wraps the line
    /// at 80 columns, and the line itself ends in the project environment.
    fn reported_line(client: &crate::pty::PtyClient) -> String {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        loop {
            let text = client.visible_text_excerpt(usize::MAX).replace('\n', "");
            let complete = text
                .split_once("project=[")
                .is_some_and(|(_, rest)| rest.contains(']'));
            if complete || std::time::Instant::now() >= deadline {
                return text;
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
    }

    #[test]
    fn create_project_terminal_unknown_project_errors() {
        let (mut engine, _tmp) = test_engine();
        engine.config.terminal.command = "cat".to_string();
        engine.config.terminal.args = vec![];

        let err = engine
            .create_project_terminal("missing", 24, 80)
            .expect_err("missing project should error");
        assert!(
            err.to_string().contains("unknown project"),
            "unexpected error: {err}"
        );
    }

    /// The project's folder was there when dux last looked and is gone now:
    /// the terminal is refused, never opened in another folder.
    #[test]
    fn a_project_folder_deleted_after_dux_looked_is_still_refused() {
        let (mut engine, tmp) = test_engine();
        let dir = tmp.path().join("was-here");
        std::fs::create_dir_all(&dir).unwrap();
        engine
            .projects
            .push(sample_project("p1", dir.to_string_lossy().as_ref()));
        assert!(crate::folder_wait::place_now(&dir).is_some());
        std::fs::remove_dir(&dir).unwrap();
        engine.config.terminal.command = "cat".to_string();
        engine.config.terminal.args = vec![];
        let made = engine.create_project_terminal("p1", 24, 80);
        assert!(made.is_err(), "a terminal opened: {made:?}");
        assert!(engine.companion_terminals.is_empty());
    }

    /// The project's folder is on a drive that has been silent ten seconds:
    /// the terminal is refused at once, and the refusal names the folder.
    #[test]
    fn a_project_terminal_on_a_silent_drive_is_refused_and_says_why() {
        let (mut engine, tmp) = test_engine();
        let dir = tmp.path().join("far");
        std::fs::create_dir_all(&dir).unwrap();
        engine
            .projects
            .push(sample_project("p1", dir.to_string_lossy().as_ref()));
        let silenced = crate::folder_wait::silence(&dir);
        let _waiting = crate::folder_wait::look(&dir);
        silenced.pass_the_wait();
        engine.config.terminal.command = "cat".to_string();
        engine.config.terminal.args = vec![];
        let began = std::time::Instant::now();
        let made = engine.create_project_terminal("p1", 24, 80);
        assert!(began.elapsed() < std::time::Duration::from_secs(1));
        let refused = made.expect_err("a terminal opened on a silent drive");
        assert!(refused.to_string().contains("did not answer"), "{refused}");
        assert!(engine.companion_terminals.is_empty());
        drop(silenced);
    }

    /// A project's folder that has not answered yet holds a new project
    /// terminal, and a tab added to its row, no longer than the engine's
    /// thread may wait for a folder: every look in one start shares one wait.
    #[test]
    fn a_project_terminal_whose_folder_does_not_answer_waits_once() {
        let (mut engine, _tmp, repo) = engine_with_a_project_that_reports_its_terminals();
        let (first, _) = engine
            .create_project_terminal("p1", 24, 80)
            .expect("project terminal");
        let row = engine
            .terminal_row_id(&first)
            .expect("a project terminal is a row")
            .to_string();
        let wait = crate::folder_wait::short_wait();

        let silenced = crate::folder_wait::silence(repo.path());
        let (opened, opened_took) = {
            let _engine_thread = crate::folder_wait::ask_nothing();
            let began = std::time::Instant::now();
            let opened = engine.create_project_terminal("p1", 24, 80);
            (opened, began.elapsed())
        };
        drop(silenced);
        // The first half's look ends before the folder goes silent again, so
        // the tab half meets a look of its own instead of one that answers.
        assert!(
            matches!(
                crate::folder_wait::look(repo.path())
                    .wait_within(std::time::Duration::from_secs(10)),
                crate::folder_wait::Late::Answered(_)
            ),
            "the folder answers once it is no longer silent"
        );
        let silenced = crate::folder_wait::silence(repo.path());
        let (added, added_took) = {
            let _engine_thread = crate::folder_wait::ask_nothing();
            let began = std::time::Instant::now();
            let added = engine.create_terminal_row_tab(&row, 24, 80);
            (added, began.elapsed())
        };
        drop(silenced);

        opened.expect("the terminal opens once the wait is up");
        added.expect("the tab opens once the wait is up");
        assert!(
            opened_took >= wait,
            "the terminal waited only {opened_took:?}"
        );
        assert!(added_took >= wait, "the tab waited only {added_took:?}");
        assert!(
            opened_took < wait + wait / 2,
            "the terminal waited {opened_took:?}"
        );
        assert!(
            added_took < wait + wait / 2,
            "the tab waited {added_took:?}"
        );
    }

    #[test]
    fn create_project_terminal_path_missing_errors() {
        let (mut engine, _tmp) = test_engine();
        engine
            .projects
            .push(sample_project("p1", "/definitely/not/a/real/path"));
        engine.config.terminal.command = "cat".to_string();
        engine.config.terminal.args = vec![];

        let err = engine
            .create_project_terminal("p1", 24, 80)
            .expect_err("path-missing project should error");
        assert!(
            err.to_string().contains("does not exist on disk"),
            "unexpected error: {err}"
        );
        assert!(
            engine.companion_terminals.is_empty(),
            "no terminal should have been registered"
        );
    }

    /// A project with a real folder and an environment of its own, and a
    /// terminal command that prints where it started and what it was given.
    fn engine_with_a_project_that_reports_its_terminals() -> (
        crate::engine::Engine,
        crate::test_scratch::ScratchDir,
        tempfile::TempDir,
    ) {
        let (mut engine, tmp) = test_engine();
        let repo = tempfile::tempdir().expect("project dir");
        let mut project = sample_project("p1", repo.path().to_string_lossy().as_ref());
        project
            .env
            .insert("DUX_PROJECT".to_string(), "project".to_string());
        engine.projects.push(project);
        engine
            .config
            .env
            .insert("DUX_GLOBAL".to_string(), "global".to_string());
        engine.config.terminal.command = "sh".to_string();
        engine.config.terminal.args = vec![
            "-c".to_string(),
            "echo \"cwd=[$(pwd)] global=[$DUX_GLOBAL] project=[$DUX_PROJECT]\"; sleep 30"
                .to_string(),
        ];
        (engine, tmp, repo)
    }

    /// A tab added to a row opens where a new row of its kind opens, with the
    /// same environment, and joins that row and no other.
    #[test]
    fn a_tab_added_to_a_terminal_row_opens_where_the_row_lives() {
        // Wide enough that the line a tab reports never wraps, however long the folder's path.
        const WIDE: u16 = 1000;

        let (mut engine, _tmp, repo) = engine_with_a_project_that_reports_its_terminals();
        let (project_first, _) = engine
            .create_project_terminal("p1", 24, 80)
            .expect("project terminal");
        let (standalone_first, _) = engine
            .create_standalone_terminal(24, 80)
            .expect("standalone terminal");
        let project_row = engine
            .terminal_row_id(&project_first)
            .expect("a project terminal is a row")
            .to_string();
        let standalone_row = engine
            .terminal_row_id(&standalone_first)
            .expect("a standalone terminal is a row")
            .to_string();
        assert_ne!(project_row, standalone_row);

        let (project_tab, _) = engine
            .create_terminal_row_tab(&project_row, 24, WIDE)
            .expect("a second tab of the project row");
        let (standalone_tab, _) = engine
            .create_terminal_row_tab(&standalone_row, 24, WIDE)
            .expect("a second tab of the standalone row");

        let repo_dir = std::fs::canonicalize(repo.path()).expect("canonical project dir");
        let output = reported_line(&engine.companion_terminals[&project_tab].client);
        assert!(
            output.contains(&format!("cwd=[{}]", repo_dir.display()))
                || output.contains(&format!("cwd=[{}]", repo.path().display())),
            "a project row's tab opens in the project folder: {output}"
        );
        assert!(
            output.contains("global=[global] project=[project]"),
            "{output}"
        );
        let output = reported_line(&engine.companion_terminals[&standalone_tab].client);
        assert!(
            output.contains("global=[global] project=[]"),
            "a standalone row's tab gets the global environment alone: {output}"
        );
        assert_eq!(
            engine.companion_terminals[&standalone_tab]
                .client
                .spawn_dir(),
            crate::home_path::standalone_terminal_dir()
        );

        assert_eq!(
            engine.terminal_rows.get(&project_row).expect("open").tabs,
            vec![project_first, project_tab.clone()]
        );
        assert_eq!(
            engine
                .terminal_rows
                .get(&standalone_row)
                .expect("open")
                .tabs,
            vec![standalone_first, standalone_tab]
        );
        assert_eq!(
            engine.companion_terminals[&project_tab].owner,
            TerminalOwner::Project("p1".to_string())
        );
    }

    /// The row is its own thing: closing its first tab, reordering its tabs or
    /// adding one changes neither its id nor its place in the list, nor the
    /// row a device drives.
    #[test]
    fn a_terminal_row_keeps_its_id_and_place_whichever_tabs_close() {
        let (mut engine, _tmp, _dir) = engine_with_two_agents_and_a_project();
        let (first, _) = engine
            .create_project_terminal("p1", 24, 80)
            .expect("project terminal");
        let row = engine.terminal_row_id(&first).expect("a row").to_string();
        engine.place_terminal_in_list(&first, Some("s1".to_string()));
        let (second, _) = engine
            .create_terminal_row_tab(&row, 24, 80)
            .expect("second tab");
        let (third, _) = engine
            .create_terminal_row_tab(&row, 24, 80)
            .expect("third tab");
        let place = |engine: &crate::engine::Engine, id: &str| {
            let view = engine
                .spine()
                .terminals
                .into_iter()
                .find(|terminal| terminal.id == id)
                .expect("listed");
            let row = view.row.expect("a row tab");
            (
                row.id,
                row.tab_index,
                row.tab_count,
                view.list_after,
                view.sort_order,
            )
        };
        let (_, _, _, list_after, sort_order) = place(&engine, &first);
        assert_eq!(list_after.as_deref(), Some("s1"));

        engine
            .apply(crate::engine::Command::ReorderTerminalRowTabs {
                row_id: row.clone(),
                terminal_ids: vec![third.clone(), first.clone(), second.clone()],
            })
            .expect("reorder the row's tabs");
        assert_eq!(
            place(&engine, &third),
            (row.clone(), 0, 3, list_after.clone(), sort_order)
        );

        engine
            .apply(crate::engine::Command::DeleteTerminal {
                terminal_id: third.clone(),
                force: false,
            })
            .expect("close the first tab");
        engine
            .apply(crate::engine::Command::DeleteTerminal {
                terminal_id: first.clone(),
                force: false,
            })
            .expect("close the tab that opened the row");
        assert_eq!(
            place(&engine, &second),
            (row.clone(), 0, 1, list_after, sort_order),
            "the last tab left is still the same row, in the same place"
        );
        assert_eq!(
            engine.pty_row(&second),
            crate::pty_owners::RowKey::Terminal(row.clone())
        );

        engine
            .apply(crate::engine::Command::DeleteTerminal {
                terminal_id: second,
                force: false,
            })
            .expect("close the last tab");
        assert!(
            engine.terminal_rows.get(&row).is_some(),
            "the row stays while its last tab closes"
        );
        reap_every_close(&mut engine);
        assert!(
            engine.terminal_rows.get(&row).is_none(),
            "the row ends with its last tab"
        );
    }

    /// A row stops at the number of tabs an agent stops at, and says so.
    #[test]
    fn a_terminal_row_stops_at_the_agent_tab_limit() {
        let (mut engine, _tmp, _dir) = engine_with_two_agents_and_a_project();
        engine.config.ui.agent_tabs_max = 2;
        let (first, label) = engine
            .create_project_terminal("p1", 24, 80)
            .expect("project terminal");
        let row = engine.terminal_row_id(&first).expect("a row").to_string();
        engine
            .create_terminal_row_tab(&row, 24, 80)
            .expect("the second tab is within the limit");

        let refused = engine
            .create_terminal_row_tab(&row, 24, 80)
            .expect_err("a third tab is over the limit")
            .to_string();
        assert!(refused.contains(&label), "names the row: {refused}");
        assert!(refused.contains("maximum of 2 tabs"), "{refused}");
        assert!(refused.contains("agent_tabs_max"), "{refused}");
        assert_eq!(engine.terminal_rows.get(&row).expect("open").tabs.len(), 2);
        assert_eq!(engine.companion_terminals.len(), 2);
    }

    /// Closing a whole row ends every tab of it and the row, and nothing of
    /// any other row.
    #[test]
    fn closing_a_terminal_row_ends_every_tab_of_it_and_nothing_else() {
        let (mut engine, _tmp, _dir) = engine_with_two_agents_and_a_project();
        let (first, _) = engine
            .create_project_terminal("p1", 24, 80)
            .expect("project terminal");
        let row = engine.terminal_row_id(&first).expect("a row").to_string();
        let (second, _) = engine
            .create_terminal_row_tab(&row, 24, 80)
            .expect("second tab");
        let (other, _) = engine
            .create_project_terminal("p1", 24, 80)
            .expect("a second row of the same project");
        let (own, _) = engine
            .create_companion_terminal("s1", 24, 80)
            .expect("an agent's terminal");

        engine
            .apply(crate::engine::Command::DeleteTerminalRow {
                row_id: row.clone(),
                force: false,
            })
            .expect("close the row");

        assert!(!engine.companion_terminals.contains_key(&first));
        assert!(!engine.companion_terminals.contains_key(&second));
        assert!(
            engine.terminal_rows.get(&row).is_some(),
            "the row stays while its tabs close"
        );
        reap_every_close(&mut engine);
        assert!(engine.terminal_rows.get(&row).is_none());
        assert!(engine.companion_terminals.contains_key(&other));
        assert!(engine.companion_terminals.contains_key(&own));
        let refused = engine
            .create_terminal_row_tab(&row, 24, 80)
            .expect_err("a closed row takes no tabs")
            .to_string();
        assert!(refused.contains("no longer open"), "{refused}");
    }

    /// An agent's terminals are in no row: the agent is their row.
    #[test]
    fn an_agents_terminal_is_in_no_terminal_row() {
        let (mut engine, _tmp, _dir) = engine_with_two_agents_and_a_project();
        let (own, _) = engine
            .create_companion_terminal("s1", 24, 80)
            .expect("an agent's terminal");
        assert_eq!(engine.terminal_row_id(&own), None);
        assert_eq!(
            engine.pty_row(&own),
            crate::pty_owners::RowKey::Agent("s1".to_string())
        );
        assert!(engine.terminal_rows.iter().next().is_none());
    }

    /// Reap until every closed terminal's `cat` is gone.
    fn reap_every_close(engine: &mut crate::engine::Engine) {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while !engine.terminating_ptys.is_empty() {
            assert!(std::time::Instant::now() < deadline, "never reaped");
            engine.reap_terminating_ptys();
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
    }

    /// An engine with two agents and one project, all on real directories, and
    /// `cat` as the terminal so spawning is cheap.
    fn engine_with_two_agents_and_a_project() -> (
        crate::engine::Engine,
        crate::test_scratch::ScratchDir,
        tempfile::TempDir,
    ) {
        let (mut engine, tmp) = test_engine();
        let dir = tempfile::tempdir().expect("worktree dir");
        let path = dir.path().to_string_lossy().to_string();
        engine.projects.push(sample_project("p1", &path));
        for id in ["s1", "s2"] {
            let mut session = sample_session(id, "p1", id);
            session
                .workspace
                .as_managed_mut()
                .expect("managed test session")
                .worktree_path = path.clone();
            engine.sessions.push(session);
        }
        engine.config.terminal.command = "cat".to_string();
        engine.config.terminal.args = vec![];
        (engine, tmp, dir)
    }

    fn label_of(created: anyhow::Result<(String, String)>) -> String {
        created.expect("terminal spawns").1
    }

    /// What dux calls a terminal's processes in a sentence leads with the
    /// terminal's own name, which already says it is a terminal.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_terminals_processes_go_by_its_name_and_its_owner() {
        for (owner, said_first) in [
            ("agent", "\"Terminal 1\" of agent "),
            ("project", "\"Terminal 1\" of project "),
        ] {
            let (mut engine, _tmp, dir) = engine_with_two_agents_and_a_project();
            let created = if owner == "agent" {
                engine.create_companion_terminal("s1", 24, 80)
            } else {
                engine.create_project_terminal("p1", 24, 80)
            };
            created.expect("terminal spawns");

            // The shell starts in `/` and enters the folder only once its probe
            // has, so it stands there a moment after the spawn returns.
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
            let said = loop {
                if let Some(said) = engine.process_registry.cwd_occupant(dir.path(), &[]) {
                    break said.plain();
                }
                assert!(
                    std::time::Instant::now() < deadline,
                    "{owner}: the terminal's shell never stood in the folder"
                );
                std::thread::sleep(std::time::Duration::from_millis(20));
            };

            assert!(said.starts_with(said_first), "{owner}: {said}");
        }
    }

    #[test]
    fn a_new_terminal_is_numbered_within_its_own_owner() {
        let (mut engine, _tmp, _dir) = engine_with_two_agents_and_a_project();

        assert_eq!(
            label_of(engine.create_companion_terminal("s1", 24, 80)),
            "Terminal 1"
        );
        assert_eq!(
            label_of(engine.create_companion_terminal("s1", 24, 80)),
            "Terminal 2"
        );
        // Terminals elsewhere do not count: every owner's first is number one.
        assert_eq!(
            label_of(engine.create_companion_terminal("s2", 24, 80)),
            "Terminal 1"
        );
        assert_eq!(
            label_of(engine.create_project_terminal("p1", 24, 80)),
            "Terminal 1"
        );
        assert_eq!(
            label_of(engine.create_standalone_terminal(24, 80)),
            "Terminal 1"
        );
        assert_eq!(
            label_of(engine.create_standalone_terminal(24, 80)),
            "Terminal 2"
        );
    }

    #[test]
    fn a_new_terminal_takes_the_lowest_free_default_number_and_ignores_custom_names() {
        let (mut engine, _tmp, _dir) = engine_with_two_agents_and_a_project();
        let (first, _) = engine
            .create_companion_terminal("s1", 24, 80)
            .expect("first terminal");
        let (second, _) = engine
            .create_companion_terminal("s1", 24, 80)
            .expect("second terminal");

        // Closing Terminal 1 frees its number for the next one.
        engine.companion_terminals.remove(&first);
        assert_eq!(
            label_of(engine.create_companion_terminal("s1", 24, 80)),
            "Terminal 1"
        );

        // A renamed terminal no longer holds its number, and a custom name that
        // merely contains a number never claims one.
        engine
            .companion_terminals
            .get_mut(&second)
            .expect("second terminal")
            .label = "Terminal 3 dev server".to_string();
        assert_eq!(
            label_of(engine.create_companion_terminal("s1", 24, 80)),
            "Terminal 2"
        );
        assert_eq!(
            label_of(engine.create_companion_terminal("s1", 24, 80)),
            "Terminal 3"
        );
    }

    /// A terminal row's next tab spawns where its owner's terminals do, and an
    /// agent-owned row refuses one: an agent keeps its own terminals.
    #[test]
    fn an_agent_owned_row_takes_no_next_tab() {
        let (engine, _tmp, _dir) = engine_with_two_agents_and_a_project();
        let refused = TerminalOwner::Session("s1".to_string())
            .row_tab_spawn(&engine, std::time::Instant::now())
            .expect_err("an agent's row takes no tab")
            .to_string();
        assert!(refused.contains("belongs to an agent"), "{refused}");
    }

    /// The agents list in manual order, built the way every surface builds it:
    /// from the spine's terminals, a row named by its first tab.
    fn manual_list(engine: &crate::engine::Engine) -> Vec<String> {
        let views: Vec<crate::viewmodel::TerminalView> = engine
            .spine()
            .terminals
            .into_iter()
            .filter(|view| view.row.as_ref().is_some_and(|row| row.tab_index == 0))
            .collect();
        let facts: Vec<crate::flat_list::TerminalRowFacts<'_>> = views
            .iter()
            .map(|view| crate::flat_list::TerminalRowFacts {
                name: &view.label,
                created_at: chrono::Utc::now(),
                updated_at: chrono::Utc::now(),
                busy: false,
                after_agent: view.list_after.as_deref(),
            })
            .collect();
        crate::flat_list::manual_rows(&engine.sessions, &facts)
            .into_iter()
            .map(|row| match row {
                crate::flat_list::FlatRow::Agent(i) => engine.sessions[i].id.clone(),
                crate::flat_list::FlatRow::Terminal(i) => views[i].id.clone(),
            })
            .collect()
    }

    /// Land a created agent the way its launch does.
    fn launch_created_agent(engine: &mut crate::engine::Engine, id: &str, dir: &std::path::Path) {
        let mut session = sample_session(id, "p1", id);
        session
            .workspace
            .as_managed_mut()
            .expect("managed test session")
            .worktree_path = dir.to_string_lossy().into_owned();
        let client = crate::pty::PtyClient::spawn_with_env("cat", &[], dir, 24, 80, 100, &[])
            .expect("a pty running cat");
        let _ = engine.process_agent_launch_ready(crate::worker::AgentLaunchReadyData {
            spawn_ticket: None,
            held_back: None,
            request: crate::worker::AgentLaunchRequest {
                tab_id: session.slot_tab_id().to_owned(),
                provider: session.provider.clone(),
                replaced_missing_provider: None,
                session,
                provider_config: crate::config::ProviderCommandConfig::default(),
                env: Vec::new(),
                project_env: None,
                identity: crate::term_identity::TerminalIdentity::default(),
                agent_environment: crate::agent_environment::AgentEnvironment::default(),
                resume: false,
                plan: crate::worker::LaunchPlan::as_today(crate::model::ConversationStart::Fresh),
                pty_size: (24, 80),
                scrollback_lines: 100,
                kind: crate::worker::AgentLaunchKind::Create {
                    birth_identity: None,
                    status_message: crate::status_text::StatusText::default(),
                    status_warns: false,
                    status_notes: None,
                    pull_request_pin: None,
                    repo_path: dir.to_string_lossy().into_owned(),
                    owns_worktree: false,
                    startup_result: None,
                    status_op_id: format!("create-{id}"),
                },
                wants_fullscreen: false,
                status_quiet: crate::statusline::QuietSurfaces::LOUD,
            },
            client,
        });
    }

    /// In manual order a new project or standalone terminal row is the first
    /// row, the rows already there keep their order, and a tab that joins a
    /// row stays a tab of it.
    #[test]
    fn in_manual_order_a_new_terminal_row_opens_first() {
        let (mut engine, _tmp, _dir) = engine_with_two_agents_and_a_project();
        engine.config.ui.agent_sort = "manual".to_string();
        let (placed, _) = engine.create_project_terminal("p1", 24, 80).expect("first");
        engine.place_terminal_in_list(&placed, Some("s1".to_string()));
        let (older, _) = engine
            .create_project_terminal("p1", 24, 80)
            .expect("second");
        let (newer, _) = engine.create_standalone_terminal(24, 80).expect("third");
        assert_eq!(manual_list(&engine), [&newer, &older, "s1", &placed, "s2"]);

        let row = engine.terminal_row_id(&older).expect("a row").to_string();
        let (tab, _) = engine.create_terminal_row_tab(&row, 24, 80).expect("tab");
        assert_eq!(engine.terminal_row_id(&tab), Some(row.as_str()));
        assert_eq!(manual_list(&engine), [&newer, &older, "s1", &placed, "s2"]);
    }

    /// Under any other sort a new terminal row lands after the last agent, as
    /// the last of the rows there.
    #[test]
    fn under_another_sort_a_new_terminal_row_lands_after_the_last_agent() {
        let (mut engine, _tmp, _dir) = engine_with_two_agents_and_a_project();
        engine.config.ui.agent_sort = "active".to_string();
        let (first, _) = engine.create_project_terminal("p1", 24, 80).expect("first");
        let (second, _) = engine.create_standalone_terminal(24, 80).expect("second");
        assert_eq!(manual_list(&engine), ["s1", "s2", &first, &second]);
    }

    /// In manual order a new agent is the first row, above the terminal rows
    /// that stood above every agent, which keep their order; under another
    /// sort a new agent leaves every terminal row where it is.
    #[test]
    fn in_manual_order_a_new_agent_opens_above_the_terminals_at_the_top() {
        let (mut engine, _tmp, _dir) = engine_with_two_agents_and_a_project();
        let own_folder = tempfile::tempdir().expect("s3's folder");
        let other_folder = tempfile::tempdir().expect("s4's folder");
        engine.config.ui.agent_sort = "manual".to_string();
        let (top_a, _) = engine.create_project_terminal("p1", 24, 80).expect("a");
        let (top_b, _) = engine.create_standalone_terminal(24, 80).expect("b");
        let (after_s1, _) = engine.create_project_terminal("p1", 24, 80).expect("c");
        engine.place_terminal_in_list(&after_s1, Some("s1".to_string()));

        launch_created_agent(&mut engine, "s3", own_folder.path());
        assert_eq!(
            manual_list(&engine),
            ["s3", &top_b, &top_a, "s1", &after_s1, "s2"]
        );

        engine.config.ui.agent_sort = "created".to_string();
        launch_created_agent(&mut engine, "s4", other_folder.path());
        assert_eq!(engine.terminal_list_after(&after_s1), Some("s1"));
        assert_eq!(engine.terminal_list_after(&top_a), Some("s3"));
    }

    /// A terminal row keeps its place among the rows when the agent it sits
    /// after goes: it moves under the agent above, after the rows already
    /// there, or to the top when that agent was the first.
    #[test]
    fn a_terminal_row_keeps_its_place_when_the_agent_above_it_goes() {
        let (mut engine, _tmp, dir) = engine_with_two_agents_and_a_project();
        let mut third = sample_session("s3", "p1", "s3");
        third
            .workspace
            .as_managed_mut()
            .expect("managed test session")
            .worktree_path = dir.path().to_string_lossy().into_owned();
        engine.sessions.push(third);
        // Opened before the row it ends up behind once s2 goes.
        let (after_s2, _) = engine.create_project_terminal("p1", 24, 80).expect("a");
        let (after_s1, _) = engine.create_project_terminal("p1", 24, 80).expect("b");
        let (top, _) = engine.create_standalone_terminal(24, 80).expect("c");
        engine.place_terminal_in_list(&after_s2, Some("s2".to_string()));
        engine.place_terminal_in_list(&after_s1, Some("s1".to_string()));
        engine.place_terminal_in_list(&top, None);
        engine.config.ui.agent_sort = "manual".to_string();
        assert_eq!(
            manual_list(&engine),
            [&top, "s1", &after_s1, "s2", &after_s2, "s3"]
        );

        engine.finish_delete_session_memory("s2");
        assert_eq!(
            manual_list(&engine),
            [&top, "s1", &after_s1, &after_s2, "s3"]
        );

        engine.finish_delete_session_memory("s1");
        assert_eq!(manual_list(&engine), [&top, &after_s1, &after_s2, "s3"]);
    }
}
