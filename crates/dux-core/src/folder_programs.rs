//! Programs still working in a worktree dux is deleting, which the delete did
//! not start: the question that names them, and stopping exactly those when
//! the person answers that they should stop.

use std::path::Path;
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
    /// What dux started it under ("agent `x`", "project terminal `y`").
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
    /// What dux started it under, in parts; absent when dux does not know.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub under: Option<Vec<ProseSegment>>,
}

impl From<&FolderProgram> for NamedProgram {
    fn from(program: &FolderProgram) -> Self {
        Self {
            pid: program.pid,
            start_time: program.start_time,
            command: program.command.clone(),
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

/// What answering "stop them and delete" acts on: the worktree, how its branch
/// goes, and the programs the question named.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct StopProgramsTarget {
    /// The project the worktree belongs to.
    pub project_id: String,
    /// The worktree, as an absolute path.
    pub folder: String,
    /// Whether the delete asked for the worktree's branch to go too.
    pub delete_branch: bool,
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

/// The question in `text`, when it carries one.
pub fn asked(text: &StatusText) -> Option<&StopProgramsAsk> {
    match text.ask() {
        Some(StatusAsk::StopPrograms(ask)) => Some(ask),
        Some(StatusAsk::ReviewCopy(_)) | None => None,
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

/// Stop exactly the programs `target` names, each only while it is the same
/// process (pid and start time) and still stands in the folder or cannot be
/// read: SIGTERM, up to `grace`, then SIGKILL. Blocking: worker threads only.
///
/// # Errors
///
/// Fails when the process list cannot be read, or when a named program is
/// still running at the end.
pub fn stop_named(target: &StopProgramsTarget, grace: Duration) -> Result<(), StopFailure> {
    stop_named_with(
        target,
        grace,
        &crate::process_sessions::read_process_table_strict,
        &crate::file_drop::process_cwds,
    )
}

pub(crate) fn stop_named_with(
    target: &StopProgramsTarget,
    grace: Duration,
    read_table: &dyn Fn() -> Result<Vec<ProcRow>, String>,
    cwds: &dyn Fn(&[u32]) -> crate::file_drop::CwdReport,
) -> Result<(), StopFailure> {
    let table = read_table().map_err(StopFailure::Unreadable)?;
    let named: Vec<ProcRow> = table
        .into_iter()
        .filter(|row| {
            !row.exited
                && target
                    .programs
                    .iter()
                    .any(|program| program.pid == row.pid && program.start_time == row.start_time)
        })
        .collect();
    let pids: Vec<u32> = named.iter().map(|row| row.pid).collect();
    let report = cwds(&pids);
    let folder = Path::new(&target.folder);
    // One that has left the folder since it was named is no longer in the way.
    let in_the_way: Vec<ProcRow> = named
        .into_iter()
        .filter(|row| {
            report
                .found
                .get(&row.pid)
                .is_none_or(|cwd| crate::worktree_ops::folder_contains(folder, cwd))
        })
        .collect();
    if in_the_way.is_empty() {
        return Ok(());
    }
    let left = crate::process_sessions::end_exactly_with(&in_the_way, grace, read_table)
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
