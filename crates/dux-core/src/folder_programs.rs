//! Programs still working in a worktree dux is deleting, which the delete did
//! not start: the question that names them, and stopping exactly those when
//! the person answers that they should stop.

use std::collections::VecDeque;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::process_sessions::ProcRow;
use crate::prose::{Prose, ProseSegment};
use crate::status_text::{StatusAsk, StatusText};

/// A program standing in a folder: what it runs, which process it is, and the
/// agent or terminal dux started it under, when dux knows.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FolderProgram {
    /// The process id.
    pub pid: u32,
    /// When it started, so a later process reusing the pid is never taken for it.
    pub start_time: u64,
    /// The process's name.
    pub command: String,
    /// The session dux started it in, which ties it to the agent tab or
    /// terminal it runs under.
    pub session: crate::process_sessions::ProcessSession,
    /// What dux started it under (`agent "x"`, `"Terminal 1" of project "y"`).
    pub under: Option<Prose>,
}

/// A [`FolderProgram`] as a question carries it to a surface and back.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct NamedProgram {
    /// The process id.
    pub pid: u32,
    /// Nanoseconds since boot, as a decimal string: the value passes 2^53
    /// after a few months of uptime, past what a browser's number holds.
    #[serde(with = "start_time_text")]
    pub start_time: u64,
    /// The process's name.
    pub command: String,
    /// The session it runs in: its leader's pid.
    pub session: u32,
    /// When the session's leader started, as `start_time` is written.
    #[serde(with = "start_time_text")]
    pub session_start: u64,
    /// What dux started it under, in parts; absent when dux does not know.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub under: Option<Vec<ProseSegment>>,
}

impl NamedProgram {
    /// The session this names, in the boot the machine is in now.
    pub(crate) fn process_session(&self) -> crate::process_sessions::ProcessSession {
        crate::process_sessions::ProcessSession {
            sid: self.session,
            started_at: self.session_start,
            boot: crate::process_sessions::current_boot(),
        }
    }

    /// Whether `found` is the process this names, in the session it names.
    fn is(&self, found: &FolderProgram) -> bool {
        self.pid == found.pid
            && self.start_time == found.start_time
            && self.process_session() == found.session
    }
}

impl From<&FolderProgram> for NamedProgram {
    fn from(program: &FolderProgram) -> Self {
        Self {
            pid: program.pid,
            start_time: program.start_time,
            command: program.command.clone(),
            session: program.session.sid,
            session_start: program.session.started_at,
            under: program.under.clone().map(Prose::into_segments),
        }
    }
}

mod start_time_text {
    use serde::{Deserialize, Deserializer, Serializer};

    pub(super) fn serialize<S: Serializer>(
        value: &impl std::fmt::Display,
        serializer: S,
    ) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&value.to_string())
    }

    pub(super) fn deserialize<'de, D: Deserializer<'de>>(deserializer: D) -> Result<u64, D::Error> {
        String::deserialize(deserializer)?
            .parse()
            .map_err(serde::de::Error::custom)
    }
}

/// This dux process among every run of dux: a question or settle from
/// another run cannot be placed in this run's order.
fn this_run() -> &'static str {
    static RUN: OnceLock<String> = OnceLock::new();
    RUN.get_or_init(|| {
        let started = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        format!("{}-{started}", std::process::id())
    })
}

/// The next place in the one order this process gives every question and
/// every settle, so a settle closes only the questions asked before it.
fn next_turn() -> u64 {
    static TURNS: AtomicU64 = AtomicU64::new(0);
    TURNS.fetch_add(1, Ordering::SeqCst) + 1
}

/// Which question this is: the run of dux that asked it, and its place in
/// that run's order of questions and settles.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct QuestionId {
    /// The dux run that asked it.
    pub run: String,
    /// Its place in that run's order.
    pub turn: u64,
}

impl QuestionId {
    /// The identity of a question asked now.
    pub fn next() -> Self {
        Self {
            run: this_run().to_string(),
            turn: next_turn(),
        }
    }
}

/// What answering "stop them and delete" acts on: the worktree, how its branch
/// goes, and the programs the question named.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct StopProgramsTarget {
    /// The question this answers, sent back with the answer so a question
    /// settled since it was asked is refused.
    pub asked: QuestionId,
    /// The project the worktree belongs to.
    pub project_id: String,
    /// The worktree, as an absolute path.
    pub folder: String,
    /// Whether the delete asked for the worktree's branch to go too.
    pub delete_branch: bool,
    /// Whether the delete was of a worktree dux cannot tell it made, asked
    /// after a confirmation that said so.
    #[serde(default)]
    pub maker_unknown: bool,
    /// The programs to stop, and nothing else.
    pub programs: Vec<NamedProgram>,
}

/// The question a kept worktree puts to the person; see [`StatusAsk::StopPrograms`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct StopProgramsAsk {
    /// What the answer "stop them and delete" acts on, sent back with it.
    pub target: StopProgramsTarget,
    /// The question alone, in parts, for the dialog that asks it.
    pub question: Vec<ProseSegment>,
}

/// "`npm exec` (pid 12, under agent `x`) has it as its current folder", one
/// entry per program.
fn programs_clause(programs: &[NamedProgram]) -> Prose {
    let mut prose = Prose::new();
    for (index, program) in programs.iter().enumerate() {
        if index > 0 {
            prose.push_text(if index + 1 == programs.len() {
                " and "
            } else {
                ", "
            });
        }
        prose.push_name(program.command.as_str());
        prose.push_text(format!(" (pid {}", program.pid));
        if let Some(under) = &program.under {
            prose = prose
                .text(", under ")
                .then(Prose::from_segments(under.iter().cloned()));
        }
        prose.push_text(")");
    }
    prose.push_text(if programs.len() == 1 {
        " has it as its current folder"
    } else {
        " have it as their current folder"
    });
    prose
}

/// "it" or "them", for the programs.
fn them(programs: &[NamedProgram]) -> &'static str {
    if programs.len() == 1 { "it" } else { "them" }
}

/// The question for a worktree kept because `programs` stand in it, with the
/// answer's target attached as its [`StatusAsk`].
pub fn question(target: StopProgramsTarget) -> StatusText {
    let prose = Prose::new()
        .text("The worktree at ")
        .name(crate::home_path::shorten_home(Path::new(&target.folder)))
        .text(" is still in use: ")
        .then(programs_clause(&target.programs))
        .text(format!(
            ". Stop {} and delete the worktree, or keep the worktree.",
            them(&target.programs)
        ));
    StatusText::from(prose.clone()).with_ask(StatusAsk::StopPrograms(Box::new(StopProgramsAsk {
        target,
        question: prose.into_segments(),
    })))
}

/// Which questions about the programs in a worktree are settled, so no
/// surface keeps asking them.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Settled {
    /// The question about this worktree: it was answered, or the worktree is
    /// being removed.
    Worktree(String),
    /// Every question about a worktree of this project: the project is no
    /// longer in dux, so none of them can be answered by stopping and deleting.
    Project(String),
}

impl Settled {
    /// Whether this settles the question about the worktree at `folder` of
    /// project `project_id`.
    pub fn settles_question_of(&self, project_id: &str, folder: &str) -> bool {
        match self {
            Self::Worktree(settled) => settled == folder,
            Self::Project(settled) => settled == project_id,
        }
    }
}

/// A [`Settled`] at its place in this run's order: it closes only the
/// questions asked before it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Settle {
    /// What it settles.
    pub settled: Settled,
    /// Its place in this run's order of questions and settles.
    pub turn: u64,
}

impl Settle {
    /// Whether this closes the question whose answer acts on `target`: one
    /// about the same worktree or project, asked earlier in this run.
    pub fn closes(&self, target: &StopProgramsTarget) -> bool {
        self.closes_question(&target.asked, &target.project_id, &target.folder)
    }

    /// Whether this closes question `asked` about the worktree at `folder`
    /// of project `project_id`.
    pub fn closes_question(&self, asked: &QuestionId, project_id: &str, folder: &str) -> bool {
        asked.run == this_run()
            && asked.turn < self.turn
            && self.settled.settles_question_of(project_id, folder)
    }

    /// What every browser hears, as a cleared status key: the run, the turn,
    /// then the folder or project. `lib/stopPrograms.ts` reads the same keys.
    pub fn key(&self) -> String {
        let run = this_run();
        let turn = self.turn;
        match &self.settled {
            Settled::Worktree(folder) => format!("stop-programs-settled:{run}:{turn}:{folder}"),
            Settled::Project(project_id) => {
                format!("stop-programs-settled-project:{run}:{turn}:{project_id}")
            }
        }
    }
}

/// Whether a question still stands, as far as this run of dux can tell.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Standing {
    /// Nothing settled it since it was asked.
    Stands,
    /// A settle after it closed it.
    Settled,
    /// dux cannot tell: another run asked it, or settles after it were
    /// forgotten.
    Unknown,
}

#[derive(Debug, Default)]
struct Settles {
    kept: VecDeque<Settle>,
    /// The turn of the newest settle no longer kept.
    forgotten_through: u64,
}

/// The most recent settles, shared by handle, so a screen that missed the
/// announcement of one (its connection was down) can ask whether its question
/// still stands, and a stop answering a settled question is refused.
#[derive(Clone, Debug, Default)]
pub struct SettledLedger(Arc<Mutex<Settles>>);

impl SettledLedger {
    /// How many settles are remembered; the oldest go first.
    const KEPT: usize = 256;

    /// Remember that `settled` happened now, at the next place in the order.
    pub fn record(&self, settled: Settled) -> Settle {
        let mut settles = self
            .0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if settles.kept.len() == Self::KEPT
            && let Some(oldest) = settles.kept.pop_front()
        {
            settles.forgotten_through = oldest.turn;
        }
        // Drawn under the lock, so the kept settles stay in turn order.
        let settle = Settle {
            settled,
            turn: next_turn(),
        };
        settles.kept.push_back(settle.clone());
        settle
    }

    /// Whether question `asked`, about the worktree at `folder` of project
    /// `project_id`, still stands.
    pub fn standing(&self, asked: &QuestionId, project_id: &str, folder: &str) -> Standing {
        if asked.run != this_run() {
            return Standing::Unknown;
        }
        let settles = self
            .0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if settles
            .kept
            .iter()
            .any(|settle| settle.closes_question(asked, project_id, folder))
        {
            Standing::Settled
        } else if settles.forgotten_through > asked.turn {
            Standing::Unknown
        } else {
            Standing::Stands
        }
    }
}

/// The question in `text`, when it carries one.
pub fn asked(text: &StatusText) -> Option<&StopProgramsAsk> {
    match text.ask() {
        Some(StatusAsk::StopPrograms(ask)) => Some(ask),
        Some(StatusAsk::ReviewCopy(_) | StatusAsk::CopyCommand { .. }) | None => None,
    }
}

/// The sentence for a person who chose to keep the worktree.
pub fn kept(folder: &str) -> StatusText {
    crate::status_text![
        "Kept the worktree at ",
        n(crate::home_path::shorten_home(Path::new(folder))),
        " and left the programs in it running. Remove it from the worktree manager once \
         nothing works in it, if you still want it gone."
    ]
}

/// The busy sentence while the programs stop and the worktree goes.
pub fn stopping(target: &StopProgramsTarget) -> StatusText {
    let mut text = crate::status_text!["Stopping "];
    let names: Vec<&str> = target
        .programs
        .iter()
        .map(|program| program.command.as_str())
        .collect();
    text.push_names(&names);
    text.push(crate::status_text![
        ", then deleting the worktree at ",
        n(crate::home_path::shorten_home(Path::new(&target.folder))),
        "\u{2026}"
    ]);
    text
}

/// Why the programs a person asked dux to stop did not all stop.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum StopFailure {
    /// The process list could not be read, so nothing was signalled.
    Unreadable(String),
    /// dux could not tell what stands in the folder now, for the reason given,
    /// so nothing was signalled.
    Unsure(Prose),
    /// These were still running after SIGTERM, the wait and SIGKILL, or could
    /// not be signalled at all.
    Survived(Vec<NamedProgram>),
}

/// The final for programs that did not all stop: the worktree is kept.
pub fn stop_failed(folder: &str, failure: &StopFailure) -> StatusText {
    let shown = crate::home_path::shorten_home(Path::new(folder));
    match failure {
        StopFailure::Unreadable(why) => crate::status_text![
            "Kept the worktree at ",
            n(shown),
            format!(
                ": dux could not read the process list to stop the programs in it ({why}), so \
                 nothing was stopped or deleted. Try again in a moment."
            )
        ],
        StopFailure::Unsure(reason) => {
            // The reason is a clause that ends with what to do, so it ends the
            // sentence; joined by "because", its own colon is the only one.
            let mut text = crate::status_text![
                "Kept the worktree at ",
                n(shown),
                ", and nothing was stopped or deleted, because "
            ];
            text.push(StatusText::from(crate::engine::strip_trailing_period(
                reason,
            )));
            text.push(".");
            text
        }
        StopFailure::Survived(left) => {
            let mut text = crate::status_text!["Kept the worktree at ", n(shown), ": "];
            for (index, program) in left.iter().enumerate() {
                if index > 0 {
                    text.push(if index + 1 == left.len() {
                        " and "
                    } else {
                        ", "
                    });
                }
                text.push_name(&program.command);
                text.push(format!(" (pid {})", program.pid));
            }
            text.push(format!(
                " {} still running after dux asked {} to stop and then force-stopped {}, or \
                 could not be signalled, so nothing was deleted. Stop {} yourself (it may \
                 belong to another user), then remove the worktree from the worktree manager.",
                if left.len() == 1 { "was" } else { "were" },
                them(left),
                them(left),
                them(left)
            ));
            text
        }
    }
}

/// Stop the programs `target` names that dux finds standing in the folder
/// now, each only while it is the same process (pid and start time) in the
/// same session: SIGTERM, up to `grace`, then SIGKILL. A named program dux
/// does not find there is left alone. Blocking: worker threads only.
///
/// # Errors
///
/// Fails when the process list cannot be read, when dux cannot tell what
/// stands in the folder, or when a program it signalled is still running at
/// the end.
pub fn stop_named(
    target: &StopProgramsTarget,
    grace: Duration,
    registry: &crate::process_sessions::AgentProcessRegistry,
) -> Result<(), StopFailure> {
    let folder = Path::new(&target.folder);
    stop_named_with(
        target,
        grace,
        &|| match registry.cwd_occupancy(folder, &[]) {
            None => Ok(Vec::new()),
            Some(crate::process_sessions::CwdOccupancy::Programs(programs)) => Ok(programs),
            Some(crate::process_sessions::CwdOccupancy::Unsure(reason)) => {
                Err(StopFailure::Unsure(reason))
            }
        },
        &crate::process_sessions::read_process_table_strict,
    )
}

pub(crate) fn stop_named_with(
    target: &StopProgramsTarget,
    grace: Duration,
    find: &dyn Fn() -> Result<Vec<FolderProgram>, StopFailure>,
    read_table: &dyn Fn() -> Result<Vec<ProcRow>, String>,
) -> Result<(), StopFailure> {
    let found = find()?;
    let named: Vec<&FolderProgram> = found
        .iter()
        .filter(|program| target.programs.iter().any(|named| named.is(program)))
        .collect();
    if named.is_empty() {
        return Ok(());
    }
    let rows: Vec<ProcRow> = read_table()
        .map_err(StopFailure::Unreadable)?
        .into_iter()
        .filter(|row| {
            !row.exited
                && named
                    .iter()
                    .any(|program| program.pid == row.pid && program.start_time == row.start_time)
        })
        .collect();
    if rows.is_empty() {
        return Ok(());
    }
    let left = crate::process_sessions::terminate_exactly_with(&rows, grace, read_table)
        .map_err(StopFailure::Unreadable)?;
    if left.is_empty() {
        return Ok(());
    }
    Err(StopFailure::Survived(
        target
            .programs
            .iter()
            .filter(|program| {
                left.iter()
                    .any(|row| row.pid == program.pid && row.start_time == program.start_time)
            })
            .cloned()
            .collect(),
    ))
}
