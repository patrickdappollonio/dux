//! Tracks branches an agent's worktree visits and plans/executes pinned
//! compare-and-delete branch cleanup from git reflog provenance.

use std::path::Path;
use std::process::Stdio;

use anyhow::Result;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use crate::model::BranchProvenance;

// Git writes this HEAD reflog prefix untranslated for checkout and switch.
const CHECKOUT_SUBJECT: &str = "checkout: moving from ";

const CREATED_SUBJECT: &str = "branch: Created from ";

pub(crate) const REFLOG_SCAN_CAP: usize = 1000;

const REFLOG_SCAN_STEP: usize = 64;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ReflogEntry {
    /// Unix timestamp in whole seconds.
    pub(crate) unix: i64,
    pub(crate) oid: String,
    /// `None` if not valid UTF-8.
    pub(crate) subject: Option<String>,
}

/// Where an incremental HEAD reflog scan stopped: the newest entry it read.
pub(crate) type ReflogCursor = ReflogEntry;

// Returns reflog entries newest-first, overriding user git config with NUL/US framing.
fn read_reflog(dir: &Path, reference: &str, limit: Option<usize>) -> Result<Vec<ReflogEntry>> {
    let mut command = crate::git::git_program();
    command
        .args([
            "-c",
            "log.showSignature=false",
            "-c",
            "i18n.logOutputEncoding=UTF-8",
            "-C",
        ])
        .arg(dir)
        .args([
            "log",
            "--walk-reflogs",
            "--encoding=UTF-8",
            "--no-color",
            "--no-abbrev-commit",
            "--date=unix",
            "--format=%gd%x1f%H%x1f%gs",
            "-z",
        ]);
    if let Some(limit) = limit {
        command.arg(format!("-n{limit}"));
    }
    let output = crate::git::read_output(command.args([reference, "--"]).stdin(Stdio::null()))?;
    if !output.status.success() {
        return Err(crate::command_output::CommandFailed::new(
            "git log --walk-reflogs failed",
            dir,
            &String::from_utf8_lossy(&output.stderr),
        )
        .into());
    }
    Ok(parse_reflog(&output.stdout))
}

fn parse_reflog(stdout: &[u8]) -> Vec<ReflogEntry> {
    stdout
        .split(|byte| *byte == 0)
        .filter_map(|record| {
            let record = record.strip_prefix(b"\n").unwrap_or(record);
            let mut fields = record.splitn(3, |byte| *byte == 0x1f);
            let selector = std::str::from_utf8(fields.next()?).ok()?;
            let oid = std::str::from_utf8(fields.next()?).ok()?;
            let subject = fields.next()?;
            let unix = selector
                .rsplit_once("@{")?
                .1
                .strip_suffix('}')?
                .parse()
                .ok()?;
            Some(ReflogEntry {
                unix,
                oid: oid.to_string(),
                subject: std::str::from_utf8(subject)
                    .ok()
                    .map(|subject| subject.trim_end_matches('\n').to_string()),
            })
        })
        .collect()
}

// Git refnames contain no spaces, so splitting on ` to ` cleanly separates `from` and `to`.
fn checkout_names(subject: &str) -> Option<(&str, &str)> {
    let rest = subject.strip_prefix(CHECKOUT_SUBJECT)?;
    let (from, to) = rest.rsplit_once(" to ")?;
    (!from.is_empty() && !to.is_empty() && !from.contains(' ') && !to.contains(' '))
        .then_some((from, to))
}

fn local_branches(repo: &Path) -> Result<std::collections::HashSet<String>> {
    let output = crate::git::read_output(
        crate::git::git_program()
            .arg("-C")
            .arg(repo)
            .args(["for-each-ref", "--format=%(refname)", "refs/heads/"])
            .stdin(Stdio::null()),
    )?;
    if !output.status.success() {
        return Err(crate::command_output::CommandFailed::new(
            "git for-each-ref failed",
            repo,
            &String::from_utf8_lossy(&output.stderr),
        )
        .into());
    }
    Ok(output
        .stdout
        .split(|byte| *byte == b'\n')
        .filter_map(|line| std::str::from_utf8(line).ok())
        .filter_map(|line| line.strip_prefix("refs/heads/"))
        .filter(|name| !name.is_empty())
        .map(str::to_string)
        .collect())
}

// Git reflog timestamps have 1-second resolution.
fn created_second(created_at: DateTime<Utc>) -> i64 {
    created_at.timestamp()
}

/// Scans `worktree`'s HEAD reflog since `created_at` (incrementally from
/// `cursor`) and returns existing local branch names plus the new cursor.
pub(crate) fn scan_head_reflog(
    worktree: &Path,
    created_at: DateTime<Utc>,
    cursor: Option<&ReflogCursor>,
) -> Result<(Vec<String>, Option<ReflogCursor>)> {
    let mut entries = read_reflog(worktree, "HEAD", Some(REFLOG_SCAN_STEP))?;
    let found = cursor.and_then(|cursor| entries.iter().position(|entry| entry == cursor));
    let fresh = match (cursor, found) {
        (Some(_), Some(at)) => {
            entries.truncate(at);
            entries
        }
        _ if entries.len() < REFLOG_SCAN_STEP => entries,
        _ => {
            let mut all = read_reflog(worktree, "HEAD", Some(REFLOG_SCAN_CAP))?;
            if let Some(at) = cursor.and_then(|cursor| all.iter().position(|e| e == cursor)) {
                all.truncate(at);
            }
            all
        }
    };
    let new_cursor = fresh.first().cloned().or_else(|| cursor.cloned());
    if fresh.is_empty() {
        return Ok((Vec::new(), new_cursor));
    }
    let since = created_second(created_at);
    let mut candidates: Vec<&str> = Vec::new();
    for entry in fresh.iter().filter(|entry| entry.unix >= since) {
        if let Some((from, to)) = entry.subject.as_deref().and_then(checkout_names) {
            for name in [to, from] {
                if !candidates.contains(&name) {
                    candidates.push(name);
                }
            }
        }
    }
    if candidates.is_empty() {
        return Ok((Vec::new(), new_cursor));
    }
    let existing = local_branches(worktree)?;
    let names = candidates
        .into_iter()
        .filter(|name| existing.contains(*name))
        .map(str::to_string)
        .collect();
    Ok((names, new_cursor))
}

/// The ref dux made a birth branch as: its own reflog's creation entry.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct BranchIdentity {
    /// When the creation entry was written, in whole seconds.
    pub unix: i64,
    /// The commit the branch was created at.
    pub oid: String,
}

fn oldest_branch_entry(repo: &Path, name: &str) -> Result<Option<ReflogEntry>> {
    Ok(read_reflog(repo, &format!("refs/heads/{name}"), None)?.pop())
}

/// Returns `refs/heads/<name>`'s creation identity if its oldest reflog entry is a creation.
pub(crate) fn branch_creation_entry(repo: &Path, name: &str) -> Result<Option<BranchIdentity>> {
    Ok(oldest_branch_entry(repo, name)?.and_then(|entry| {
        entry
            .subject
            .as_deref()
            .is_some_and(|subject| subject.starts_with(CREATED_SUBJECT))
            .then_some(BranchIdentity {
                unix: entry.unix,
                oid: entry.oid,
            })
    }))
}

/// When a branch was made, as git can prove it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum BranchBirth {
    After,
    Before,
    // Missing/expired reflog, same-second tie, or git error.
    Unknown,
}

pub(crate) fn branch_birth(repo: &Path, name: &str, created_at: DateTime<Utc>) -> BranchBirth {
    let since = created_second(created_at);
    match branch_creation_entry(repo, name) {
        Ok(Some(entry)) if entry.unix > since => BranchBirth::After,
        Ok(Some(entry)) if entry.unix < since => BranchBirth::Before,
        _ => BranchBirth::Unknown,
    }
}

/// One row of the session database's branch list.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BranchHistoryEntry {
    /// The branch's name.
    pub name: String,
    /// Whether this is the branch the agent was born on, under its current name.
    pub born_here: bool,
    /// Reflog creation identity when first recorded (`None` if unavailable);
    /// distinguishes the original branch if the name is later recreated.
    pub identity: Option<BranchIdentity>,
    /// The commit the branch pointed at when dux last saw the agent on it,
    /// which a branch whose reflog git expired must still descend from.
    pub tip: Option<String>,
    /// When dux first recorded the branch, `None` for one not recorded yet.
    /// A branch recorded when the list was created carries that moment.
    pub first_seen_at: Option<chrono::DateTime<chrono::Utc>>,
    /// The names a dux rename moved this branch away from, oldest first.
    pub former_names: Vec<String>,
}

impl BranchHistoryEntry {
    fn unrecorded(name: String, identity: Option<BranchIdentity>, tip: Option<String>) -> Self {
        Self {
            name,
            born_here: false,
            identity,
            tip,
            first_seen_at: None,
            former_names: Vec::new(),
        }
    }

    pub(crate) fn born(
        name: String,
        identity: Option<BranchIdentity>,
        tip: Option<String>,
    ) -> Self {
        Self {
            born_here: true,
            ..Self::unrecorded(name, identity, tip)
        }
    }
}

/// A branch dux saw the agent's worktree on: its name, which ref it is (its
/// reflog creation entry, when git still has it) and where it pointed then.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SeenBranch {
    /// The branch's name.
    pub name: String,
    /// Its creation entry, `None` when its reflog cannot say.
    pub identity: Option<BranchIdentity>,
    /// The commit it pointed at, `None` when git could not say.
    pub tip: Option<String>,
}

/// Who made a branch the delete dialog offers, as far as dux can prove it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BranchOrigin {
    /// The branch dux created for this agent, and the ref under its name is
    /// still that one.
    Dux,
    /// The agent's birth branch, which existed before it.
    Attached,
    /// The agent's birth branch, which came with the worktree it adopted.
    Adopted,
    /// The agent's birth branch, with a provenance this build does not know.
    NotDux,
    /// git proves it was made after the agent was born. Not proof that this
    /// agent made it: another worktree may have.
    After,
    /// git proves it existed before the agent was born.
    Before,
    /// git cannot say when it was made.
    Unknown,
}

impl BranchOrigin {
    /// Whether dux can vouch the branch is its own: the default of every box
    /// that would delete it.
    pub fn is_duxs(self) -> bool {
        match self {
            Self::Dux => true,
            Self::Attached
            | Self::Adopted
            | Self::NotDux
            | Self::After
            | Self::Before
            | Self::Unknown => false,
        }
    }
}

// Legacy birth branches may predate the agent record by up to 10 minutes
// (large worktree checkouts finish after branch creation), never postdate it.
pub(crate) const LEGACY_BIRTH_WINDOW_SECS: i64 = 600;

pub(crate) fn within_legacy_window(unix: i64, created_at: DateTime<Utc>) -> bool {
    let created = created_second(created_at);
    unix <= created && created - unix <= LEGACY_BIRTH_WINDOW_SECS
}

/// Whether the ref under a recorded name is still the one recorded.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SameBranch {
    /// Creation entry matches, or reflog expired and tip still descends from recorded tip.
    Yes,
    /// Its creation entry is a different one: a different branch.
    Replaced,
    /// Reflog unavailable and tip does not descend from recorded tip.
    Unconfirmed,
}

pub(crate) fn descends_from(repo: &Path, name: &str, oid: &str) -> bool {
    descends_from_checked(repo, name, oid).unwrap_or(false)
}

// `merge-base --is-ancestor` exits 0 or 1 with its answer, and with anything
// else when it could not answer, which is also how it says `oid` is no commit
// git has, an answer of no once `commit_exists` confirms it.
fn descends_from_checked(repo: &Path, name: &str, oid: &str) -> Result<bool> {
    let output = crate::git::read_output(
        crate::git::git_program()
            .arg("-C")
            .arg(repo)
            .args(["merge-base", "--is-ancestor", "--", oid])
            .arg(format!("refs/heads/{name}"))
            .stdin(Stdio::null()),
    )?;
    match output.status.code() {
        Some(0) => Ok(true),
        Some(1) => Ok(false),
        _ if !commit_exists(repo, oid)? => Ok(false),
        _ => Err(crate::command_output::CommandFailed::new(
            "git merge-base --is-ancestor failed",
            repo,
            &String::from_utf8_lossy(&output.stderr),
        )
        .into()),
    }
}

// `rev-parse --verify --quiet` exits 1 when `oid` names no commit git has,
// and with anything else when it could not look.
fn commit_exists(repo: &Path, oid: &str) -> Result<bool> {
    let output = crate::git::read_output(
        crate::git::git_program()
            .arg("-C")
            .arg(repo)
            .args(["rev-parse", "--verify", "--quiet", "--end-of-options"])
            .arg(format!("{oid}^{{commit}}"))
            .stdin(Stdio::null()),
    )?;
    match output.status.code() {
        Some(0) => Ok(true),
        Some(1) => Ok(false),
        _ => Err(crate::command_output::CommandFailed::new(
            "git rev-parse --verify failed",
            repo,
            &String::from_utf8_lossy(&output.stderr),
        )
        .into()),
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ExpiredReflog {
    ByTip,
    Unproven,
}

fn same_branch(
    repo: &Path,
    name: &str,
    recorded: &BranchIdentity,
    tip: Option<&str>,
    expired: ExpiredReflog,
) -> SameBranch {
    same_branch_checked(repo, name, recorded, tip, expired).unwrap_or(SameBranch::Unconfirmed)
}

// Fails only when a git call that failed could have turned the answer into
// `Yes`; a failed reflog read is treated as an expired one, as `same_branch` does.
fn same_branch_checked(
    repo: &Path,
    name: &str,
    recorded: &BranchIdentity,
    tip: Option<&str>,
    expired: ExpiredReflog,
) -> Result<SameBranch> {
    let created = branch_creation_entry(repo, name);
    match created {
        Ok(Some(now)) if now == *recorded => return Ok(SameBranch::Yes),
        Ok(Some(_)) => return Ok(SameBranch::Replaced),
        Ok(None) | Err(_) => {}
    }
    let holds = if expired == ExpiredReflog::ByTip {
        tip_still_holds_checked(repo, name, tip)
    } else {
        Ok(false)
    };
    match (holds, created) {
        (Ok(true), _) => Ok(SameBranch::Yes),
        (Ok(false), Ok(_)) => Ok(SameBranch::Unconfirmed),
        (Err(err), _) | (Ok(false), Err(err)) => Err(err),
    }
}

// Returns false when `tip` is `None`: the creation OID is a shared base commit
// in most branches, so it is not substituted for a recorded tip.
fn tip_still_holds(repo: &Path, name: &str, tip: Option<&str>) -> bool {
    tip_still_holds_checked(repo, name, tip).unwrap_or(false)
}

fn tip_still_holds_checked(repo: &Path, name: &str, tip: Option<&str>) -> Result<bool> {
    tip.map_or(Ok(false), |tip| descends_from_checked(repo, name, tip))
}

// Treats a row with neither identity nor tip as `SameBranch::Yes` (no evidence of replacement).
pub(crate) fn sameness(repo: &Path, entry: &BranchHistoryEntry) -> SameBranch {
    let tip = entry.tip.as_deref();
    match (&entry.identity, tip) {
        (Some(recorded), _) => same_branch(repo, &entry.name, recorded, tip, ExpiredReflog::ByTip),
        (None, Some(_)) if tip_still_holds(repo, &entry.name, tip) => SameBranch::Yes,
        (None, Some(_)) => SameBranch::Unconfirmed,
        (None, None) => SameBranch::Yes,
    }
}

/// Whether `branch` in `repo` is the birth branch dux created for the agent born on `birth`,
/// with `provenance`, at `created_at`, as git shows it; asked while no worktree of the agent's
/// has it checked out. Blocking: it runs git.
pub(crate) fn created_for_the_agent(
    repo: &Path,
    branch: &str,
    birth: Option<&BranchHistoryEntry>,
    provenance: BranchProvenance,
    created_at: DateTime<Utc>,
) -> bool {
    provenance == BranchProvenance::CreatedByDux
        && birth.is_some_and(|birth| {
            birth.born_here
                && birth.name == branch
                && birth_is_duxs(repo, birth, None, Some(created_at))
        })
}

// Allows expired-reflog tip matching (or legacy check) only while the agent's
// worktree still has the branch checked out, since renames move HEAD with it.
fn birth_is_duxs(
    repo: &Path,
    entry: &BranchHistoryEntry,
    checked_out_here: Option<&str>,
    created_at: Option<DateTime<Utc>>,
) -> bool {
    birth_is_duxs_checked(repo, entry, checked_out_here, created_at).unwrap_or(false)
}

// Fails only when a git call that failed could have proved the branch dux's.
fn birth_is_duxs_checked(
    repo: &Path,
    entry: &BranchHistoryEntry,
    checked_out_here: Option<&str>,
    created_at: Option<DateTime<Utc>>,
) -> Result<bool> {
    let here = checked_out_here == Some(entry.name.as_str());
    match &entry.identity {
        Some(identity) => {
            let expired = if here {
                ExpiredReflog::ByTip
            } else {
                ExpiredReflog::Unproven
            };
            Ok(
                same_branch_checked(repo, &entry.name, identity, entry.tip.as_deref(), expired)?
                    == SameBranch::Yes,
            )
        }
        None if here => Ok(true),
        None => created_at.map_or(Ok(false), |at| {
            Ok(legacy_birth_identity(repo, &entry.name, at)?.is_some())
        }),
    }
}

fn legacy_birth_identity(
    repo: &Path,
    name: &str,
    created_at: DateTime<Utc>,
) -> Result<Option<BranchIdentity>> {
    Ok(branch_creation_entry(repo, name)?
        .filter(|entry| within_legacy_window(entry.unix, created_at)))
}

fn recorded_birth(identity: &BranchIdentity, created_at: DateTime<Utc>) -> BranchBirth {
    let since = created_second(created_at);
    match identity.unix.cmp(&since) {
        std::cmp::Ordering::Greater => BranchBirth::After,
        std::cmp::Ordering::Less => BranchBirth::Before,
        std::cmp::Ordering::Equal => BranchBirth::Unknown,
    }
}

pub(crate) fn branch_origin(
    repo: &Path,
    entry: &BranchHistoryEntry,
    provenance: BranchProvenance,
    created_at: DateTime<Utc>,
    checked_out_here: Option<&str>,
) -> BranchOrigin {
    if entry.born_here {
        match provenance {
            BranchProvenance::CreatedByDux => {
                if birth_is_duxs(repo, entry, checked_out_here, Some(created_at)) {
                    return BranchOrigin::Dux;
                }
                return match branch_birth(repo, &entry.name, created_at) {
                    BranchBirth::After => BranchOrigin::After,
                    BranchBirth::Before => BranchOrigin::Before,
                    BranchBirth::Unknown => BranchOrigin::Unknown,
                };
            }
            BranchProvenance::AttachedExisting => return BranchOrigin::Attached,
            BranchProvenance::Adopted => return BranchOrigin::Adopted,
            BranchProvenance::Unknown => return BranchOrigin::NotDux,
        }
    }
    let birth = match &entry.identity {
        Some(identity) => recorded_birth(identity, created_at),
        None => branch_birth(repo, &entry.name, created_at),
    };
    match birth {
        BranchBirth::After => BranchOrigin::After,
        BranchBirth::Before => BranchOrigin::Before,
        BranchBirth::Unknown => BranchOrigin::Unknown,
    }
}

/// Which delete-dialog box a branch belongs to.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BranchRole {
    /// The branch the worktree is on: the first box.
    Current,
    /// Any other branch the worktree has been on: the second box.
    Other,
}

/// A branch named together with the commit the user was shown it at.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PinnedBranch {
    /// The branch's name.
    pub name: String,
    /// The full object id it pointed at when the dialog read it.
    pub oid: String,
}

/// One delete-dialog box's answer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BoxAnswer {
    /// No dialog was shown (cascade, rollback, reset, or CLI without branch flag);
    /// only a proven dux-created birth branch is deleted.
    Unasked,
    /// The box was on screen and not ticked.
    Keep,
    /// The box was ticked, over exactly these branches at these commits.
    Delete(Vec<PinnedBranch>),
    /// The dialog had no answer from git to pin anything to (still checking,
    /// or the check failed), so nothing it covers is deleted.
    NotChecked {
        /// Whether the check failed rather than not having finished.
        failed: bool,
    },
    /// The dialog did not show this box at all (it had no branch to offer in
    /// it), so nothing it would have covered is deleted.
    NotOffered,
    /// Legacy `delete_branch=true` caller without pins: deletes the current and
    /// birth branches, pinned at removal time.
    Legacy,
}

/// What a delete request says about the agent's branches, one answer per box.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BranchDeleteRequest {
    /// The first box: the branch the worktree is on.
    pub current: BoxAnswer,
    /// The second box: every other branch the worktree has been on.
    pub others: BoxAnswer,
    /// Branches shown in each box so a branch keeps the reason of the box that
    /// showed it even if the worktree switched branches before deletion.
    pub offered: Vec<(BranchRole, String)>,
}

impl BranchDeleteRequest {
    /// Nobody was asked about either box.
    pub fn unasked() -> Self {
        Self {
            current: BoxAnswer::Unasked,
            others: BoxAnswer::Unasked,
            offered: Vec::new(),
        }
    }

    fn answer_for(&self, role: BranchRole, name: &str) -> &BoxAnswer {
        let shown = self
            .offered
            .iter()
            .find(|(_, offered)| offered == name)
            .map_or(role, |(shown, _)| *shown);
        match shown {
            BranchRole::Current => &self.current,
            BranchRole::Other => &self.others,
        }
    }

    /// The single "also delete the branch" answer of a caller that predates
    /// the second box and the pins.
    pub fn from_legacy(delete_branch: Option<bool>) -> Self {
        match delete_branch {
            None => Self::unasked(),
            Some(false) => Self {
                current: BoxAnswer::Keep,
                others: BoxAnswer::Keep,
                offered: Vec::new(),
            },
            Some(true) => Self {
                current: BoxAnswer::Legacy,
                others: BoxAnswer::Legacy,
                offered: Vec::new(),
            },
        }
    }
}

/// Why a branch the delete could have removed was kept.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", tag = "kind")]
pub enum KeptBecause {
    /// The person unticked a box that started ticked.
    UserDeclined,
    /// Its box was not ticked.
    NotTicked,
    /// The birth branch predates the agent, by its provenance.
    NotDuxs {
        /// The provenance, stored spelling.
        provenance: String,
    },
    /// Nobody was asked, and it is not the branch dux made for the agent.
    NobodyAsked,
    /// The birth branch, but dux could not prove the ref under its name is
    /// still the one it made.
    NotProven,
    /// Not offered by the dialog (recorded later, switched onto since, or no box
    /// shown for it).
    NotOffered,
    /// A different branch has the name now than the one the agent was on.
    Replaced,
    /// git no longer keeps the record that would say which branch it is, and
    /// it does not descend from where the agent left it.
    Unconfirmed,
    /// A dialog pinned it, but dux has no record of this agent on it.
    Unrecorded,
    /// The dialog had not finished checking it, or could not.
    NotChecked {
        /// Whether the check failed.
        failed: bool,
    },
    /// The project's own branch.
    Protected,
    /// git could not say where it points.
    Unverifiable,
}

impl KeptBecause {
    /// Whether a branch kept for this reason was one the person ticked or the plan was to
    /// delete: a pinned branch dux would not take (protected, unrecorded) or a branch the
    /// removal could not prove or read, as against one whose box was unticked, that nobody
    /// asked about, or that is not dux's to delete unasked.
    pub fn asked_to_delete(&self) -> bool {
        match self {
            Self::NotProven | Self::Unverifiable | Self::Protected | Self::Unrecorded => true,
            Self::UserDeclined
            | Self::NotTicked
            | Self::NotDuxs { .. }
            | Self::NobodyAsked
            | Self::NotOffered
            | Self::Replaced
            | Self::Unconfirmed
            | Self::NotChecked { .. } => false,
        }
    }

    /// Why the branch was kept, as a clause for a one-line report (the
    /// command line's `branch: x kept (…)`).
    pub fn reason(&self) -> String {
        match self {
            Self::UserDeclined => "you chose to keep it".to_string(),
            Self::NotTicked => "its box was not ticked".to_string(),
            Self::NotDuxs { provenance } => {
                format!(
                    "it {}",
                    BranchProvenance::from_str(provenance).kept_reason()
                )
            }
            Self::NobodyAsked => "nobody was asked whether to delete it".to_string(),
            Self::NotProven => {
                "dux could not prove it is still the branch it made for this agent".to_string()
            }
            Self::NotOffered => "the dialog did not offer it".to_string(),
            Self::Replaced => "a different branch now has that name".to_string(),
            Self::Unconfirmed => "dux cannot confirm it is the same branch".to_string(),
            Self::Unrecorded => "dux has no record of this agent on it".to_string(),
            Self::NotChecked { failed: false } => {
                "the dialog had not finished checking it".to_string()
            }
            Self::NotChecked { failed: true } => "the dialog could not check it".to_string(),
            Self::Protected => "it is the project's own branch".to_string(),
            Self::Unverifiable => "git could not say where it points".to_string(),
        }
    }
}

/// A branch the removal deletes, pinned.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlannedDelete {
    /// Which box it came from.
    pub role: BranchRole,
    /// Whether it is the agent's birth branch, which is what a left-over
    /// folder's record carries the agent's provenance for.
    #[serde(default)]
    pub born_here: bool,
    /// The branch and its commit.
    pub branch: PinnedBranch,
    /// For the agent's birth branch, the rule that shows dux created it for the agent, which
    /// a removal whose worktree folder is gone asks before it deletes the branch; `None` for
    /// any other branch.
    #[serde(default)]
    pub birth_rule: Option<ResolveRule>,
}

/// A branch whose fate is decided at the removal, by git, because nobody
/// pinned it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResolveAtRemoval {
    /// Which box it belongs to.
    pub role: BranchRole,
    /// Whether it is the agent's birth branch.
    #[serde(default)]
    pub born_here: bool,
    /// The branch.
    pub name: String,
    /// The rule.
    pub rule: ResolveRule,
}

/// How a [`ResolveAtRemoval`] is decided.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", tag = "kind")]
pub enum ResolveRule {
    /// The birth branch: deleted only when it is dux's (its provenance says
    /// dux created it and the ref under its name is still the one it made).
    DuxsBirth {
        /// The agent's provenance, stored spelling.
        provenance: String,
        /// The recorded identity, `None` for a legacy row.
        identity: Option<BranchIdentity>,
        /// When the agent was created, which a legacy row's own creation
        /// entry is compared with.
        #[serde(default)]
        agent_created_at: Option<DateTime<Utc>>,
        /// Where the branch pointed when dux last saw the agent on it.
        #[serde(default)]
        tip: Option<String>,
    },
    /// A caller that predates pins asked for it: deleted at the commit it
    /// points at when the removal runs.
    Legacy,
}

/// A branch the plan keeps, with why.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlannedKeep {
    /// Which box it belongs to.
    pub role: BranchRole,
    /// The branch.
    pub name: String,
    /// Why.
    pub because: KeptBecause,
    /// The identity the agent's list recorded for it, so the removal can say
    /// when a different branch has the name by then.
    #[serde(default)]
    pub identity: Option<BranchIdentity>,
    /// Where it pointed when dux last saw the agent on it.
    #[serde(default)]
    pub tip: Option<String>,
}

/// Everything a removal does with the agent's branches, decided once when the
/// delete is admitted and carried unchanged to the worker that runs it.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct BranchPlan {
    /// Branches deleted, each only while it still points at its commit.
    pub delete: Vec<PlannedDelete>,
    /// Branches git decides about when the removal runs.
    pub resolve: Vec<ResolveAtRemoval>,
    /// Branches kept, for the message. One that no longer exists when the
    /// removal runs is left out of it.
    pub keep: Vec<PlannedKeep>,
}

impl BranchPlan {
    pub(crate) fn encode(&self) -> Result<String> {
        Ok(serde_json::to_string(self)?)
    }

    pub(crate) fn decode(text: &str) -> Result<Self> {
        Ok(serde_json::from_str(text)?)
    }
}

struct Planner<'a> {
    provenance: BranchProvenance,
    created_at: Option<DateTime<Utc>>,
    protected: &'a [String],
    // Matched by name across boxes so a branch switching role mid-dialog still matches.
    pins: Vec<PinnedBranch>,
    plan: BranchPlan,
}

impl Planner<'_> {
    fn keep(&mut self, role: BranchRole, entry: &BranchHistoryEntry, because: KeptBecause) {
        self.plan.keep.push(PlannedKeep {
            role,
            name: entry.name.clone(),
            because,
            identity: entry.identity.clone(),
            tip: entry.tip.clone(),
        });
    }

    fn unticked(&self, entry: &BranchHistoryEntry) -> KeptBecause {
        match self.provenance {
            BranchProvenance::CreatedByDux if entry.born_here => KeptBecause::UserDeclined,
            BranchProvenance::CreatedByDux => KeptBecause::NotTicked,
            _ if entry.born_here => KeptBecause::NotDuxs {
                provenance: self.provenance.as_str().to_string(),
            },
            _ => KeptBecause::NotTicked,
        }
    }

    /// The rule that deletes the birth branch `entry` only while it is dux's.
    fn birth_rule(&self, entry: &BranchHistoryEntry) -> ResolveRule {
        ResolveRule::DuxsBirth {
            provenance: self.provenance.as_str().to_string(),
            identity: entry.identity.clone(),
            agent_created_at: self.created_at,
            tip: entry.tip.clone(),
        }
    }

    fn resolve(&mut self, role: BranchRole, entry: &BranchHistoryEntry, how: ResolveRule) {
        self.plan.resolve.push(ResolveAtRemoval {
            role,
            born_here: entry.born_here,
            name: entry.name.clone(),
            rule: how,
        });
    }

    fn plan(&mut self, role: BranchRole, entry: &BranchHistoryEntry, answer: &BoxAnswer) {
        let name = entry.name.as_str();
        let pinned = self.pins.iter().position(|pin| pin.name == name);
        let pinned = pinned.map(|at| self.pins.remove(at));
        if self.protected.iter().any(|p| p == name) {
            if pinned.is_some() {
                self.keep(role, entry, KeptBecause::Protected);
            }
            return;
        }
        if let Some(branch) = pinned {
            self.plan.delete.push(PlannedDelete {
                role,
                born_here: entry.born_here,
                branch,
                birth_rule: entry.born_here.then(|| self.birth_rule(entry)),
            });
            return;
        }
        match answer {
            // Ticked, but not over this branch: the dialog did not offer it.
            BoxAnswer::Delete(_) | BoxAnswer::NotOffered => {
                self.keep(role, entry, KeptBecause::NotOffered);
            }
            BoxAnswer::Keep => {
                let because = self.unticked(entry);
                self.keep(role, entry, because);
            }
            BoxAnswer::NotChecked { failed } => {
                self.keep(role, entry, KeptBecause::NotChecked { failed: *failed });
            }
            BoxAnswer::Unasked if entry.born_here => {
                let how = self.birth_rule(entry);
                self.resolve(role, entry, how);
            }
            BoxAnswer::Legacy if entry.born_here || role == BranchRole::Current => {
                self.resolve(role, entry, ResolveRule::Legacy);
            }
            BoxAnswer::Unasked | BoxAnswer::Legacy => {
                self.keep(role, entry, KeptBecause::NobodyAsked);
            }
        }
    }
}

fn pins_of(answer: &BoxAnswer) -> &[PinnedBranch] {
    match answer {
        BoxAnswer::Delete(pins) => pins,
        BoxAnswer::Keep
        | BoxAnswer::NotChecked { .. }
        | BoxAnswer::NotOffered
        | BoxAnswer::Unasked
        | BoxAnswer::Legacy => &[],
    }
}

/// Returns whether the agent's source branch is protected from deletion
/// (true unless it is the agent's initial, current, or adopted branch).
pub fn source_branch_is_protected(managed: &crate::model::ManagedWorkspace) -> bool {
    let own = managed.source_branch == managed.initial_branch
        || managed.source_branch == managed.branch_name;
    let adopted = match managed.branch_provenance {
        BranchProvenance::Adopted => true,
        BranchProvenance::CreatedByDux
        | BranchProvenance::AttachedExisting
        | BranchProvenance::Unknown => false,
    };
    !(own || adopted)
}

/// Builds a deletion plan when no dialog was shown: only a proven dux-made
/// birth branch is deleted, and a protected source branch is kept.
pub fn unasked_plan(
    managed: &crate::model::ManagedWorkspace,
    created_at: DateTime<Utc>,
    history: &[BranchHistoryEntry],
) -> BranchPlan {
    let mut history = history.to_vec();
    if !history.iter().any(|entry| entry.born_here) && !managed.initial_branch.is_empty() {
        history.retain(|entry| entry.name != managed.initial_branch);
        history.insert(
            0,
            BranchHistoryEntry::born(managed.initial_branch.clone(), None, None),
        );
    }
    let protected: Vec<String> = source_branch_is_protected(managed)
        .then(|| managed.source_branch.clone())
        .into_iter()
        .filter(|name| !name.is_empty())
        .collect();
    plan_branch_removal(
        &managed.branch_name,
        &history,
        managed.branch_provenance,
        Some(created_at),
        &BranchDeleteRequest::unasked(),
        &protected,
    )
}

/// Purely computes a [`BranchPlan`] from the agent's history and dialog answers.
/// Pins match by name across boxes; protected and unrecorded pins are kept.
pub fn plan_branch_removal(
    current: &str,
    history: &[BranchHistoryEntry],
    provenance: BranchProvenance,
    created_at: Option<DateTime<Utc>>,
    request: &BranchDeleteRequest,
    protected: &[String],
) -> BranchPlan {
    let mut pins: Vec<(BranchRole, PinnedBranch)> = Vec::new();
    for (role, answer) in [
        (BranchRole::Current, &request.current),
        (BranchRole::Other, &request.others),
    ] {
        pins.extend(pins_of(answer).iter().map(|pin| (role, pin.clone())));
    }
    let mut planner = Planner {
        provenance,
        created_at,
        protected,
        pins: pins.iter().map(|(_, pin)| pin.clone()).collect(),
        plan: BranchPlan::default(),
    };
    if !current.is_empty() {
        let entry = history
            .iter()
            .find(|entry| entry.name == current)
            .cloned()
            .unwrap_or_else(|| BranchHistoryEntry::unrecorded(current.to_string(), None, None));
        let answer = request.answer_for(BranchRole::Current, &entry.name);
        planner.plan(BranchRole::Current, &entry, answer);
    }
    let mut seen: Vec<&str> = Vec::new();
    for entry in history {
        let name = entry.name.as_str();
        if name.is_empty() || name == current || seen.contains(&name) {
            continue;
        }
        seen.push(name);
        let answer = request.answer_for(BranchRole::Other, name);
        planner.plan(BranchRole::Other, entry, answer);
    }
    let unmatched = std::mem::take(&mut planner.pins);
    for pin in unmatched {
        let role = pins
            .iter()
            .find(|(_, p)| *p == pin)
            .map_or(BranchRole::Other, |(role, _)| *role);
        let entry = BranchHistoryEntry::unrecorded(pin.name, None, None);
        planner.keep(role, &entry, KeptBecause::Unrecorded);
    }
    planner.plan
}

/// What became of one branch.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BranchFate {
    /// Deleted.
    Deleted,
    /// It did not exist any more.
    AlreadyGone,
    /// It no longer pointed at the commit the user was shown, so it was kept.
    Moved,
    /// git refused, or another worktree has it checked out; it is still there.
    Refused {
        /// Why, in git's words or dux's.
        reason: String,
    },
    /// The plan kept it.
    Kept(KeptBecause),
}

/// One branch's outcome, for the message.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BranchOutcome {
    /// Which box it belonged to.
    pub role: BranchRole,
    /// The branch.
    pub name: String,
    /// What happened.
    pub fate: BranchFate,
}

impl BranchOutcome {
    /// Whether the branch is still there for the user to deal with.
    pub fn still_there(&self) -> bool {
        match self.fate {
            BranchFate::Deleted | BranchFate::AlreadyGone => false,
            BranchFate::Moved | BranchFate::Refused { .. } | BranchFate::Kept(_) => true,
        }
    }

    /// Whether the branch is still there though the person ticked it for deletion or the plan
    /// was to delete it: one kept because its box was unticked or nobody asked is not.
    pub fn stayed_though_asked(&self) -> bool {
        match &self.fate {
            BranchFate::Deleted | BranchFate::AlreadyGone => false,
            BranchFate::Moved | BranchFate::Refused { .. } => true,
            BranchFate::Kept(because) => because.asked_to_delete(),
        }
    }
}

/// A plan with every branch pinned, as the worker resolved it right before
/// the worktree is removed.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct ResolvedPlan {
    pub(crate) delete: Vec<PlannedDelete>,
    pub(crate) keep: Vec<(BranchRole, String, KeptBecause)>,
}

/// Resolves deferred plan entries against git and drops gone kept branches.
/// Blocking; call on a worker while `worktree` still exists to read its HEAD.
pub(crate) fn resolve_plan(repo: &Path, worktree: &Path, plan: &BranchPlan) -> ResolvedPlan {
    resolve_plan_checked(repo, worktree, plan).0
}

/// Whether the removal takes `later` as the agent's branch to delete; when it
/// does not, why, with git's reason when a git call that failed could have
/// proved it dux's. `here` is git's answer about the branch the worktree is on.
fn later_is_duxs(
    repo: &Path,
    later: &ResolveAtRemoval,
    here: &Result<Option<String>>,
) -> Result<(), (KeptBecause, Option<String>)> {
    let reason = crate::git::unpushed_count_failure_reason;
    let (provenance, identity, agent_created_at, tip) = match &later.rule {
        ResolveRule::Legacy => return Ok(()),
        ResolveRule::DuxsBirth {
            provenance,
            identity,
            agent_created_at,
            tip,
        } => (provenance, identity, agent_created_at, tip),
    };
    let provenance = BranchProvenance::from_str(provenance);
    if provenance != BranchProvenance::CreatedByDux {
        let because = KeptBecause::NotDuxs {
            provenance: provenance.as_str().to_string(),
        };
        return Err((because, None));
    }
    let entry = BranchHistoryEntry::born(later.name.clone(), identity.clone(), tip.clone());
    let proof = |here: Option<&str>| birth_is_duxs_checked(repo, &entry, here, *agent_created_at);
    match proof(here.as_ref().ok().and_then(Option::as_deref)) {
        Ok(true) => Ok(()),
        Ok(false) => {
            // Unsure only when the branch being checked out there, which git
            // could not say, would have proved it.
            let unsure = here
                .as_ref()
                .err()
                .filter(|_| !matches!(proof(Some(&later.name)), Ok(false)));
            Err((KeptBecause::NotProven, unsure.map(reason)))
        }
        Err(err) => Err((KeptBecause::NotProven, Some(reason(&err)))),
    }
}

/// [`resolve_plan`], with git's reason when a git call failed where an answer
/// could have deleted one more branch, so the plan resolved may keep a branch
/// the same plan resolved again deletes.
fn resolve_plan_checked(
    repo: &Path,
    worktree: &Path,
    plan: &BranchPlan,
) -> (ResolvedPlan, Option<String>) {
    let here = crate::git::current_branch_opt(worktree);
    resolve_plan_with(repo, plan, &here, Pins::Kept)
}

/// Which pinned deletes a plan resolved by [`resolve_plan_with`] keeps deleting.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Pins {
    /// Every one, at its pin.
    Kept,
    /// Only the agent's birth branch while git shows dux created it for the agent, as a
    /// removal whose worktree folder is gone asks; a branch a caller that predates pins asked
    /// for is kept too.
    ProvenDuxs,
}

/// [`resolve_plan_checked`] with `here`, git's answer about the branch the worktree is on, and
/// the pinned deletes `pins` keeps.
fn resolve_plan_with(
    repo: &Path,
    plan: &BranchPlan,
    here: &Result<Option<String>>,
    pins: Pins,
) -> (ResolvedPlan, Option<String>) {
    let mut resolved = ResolvedPlan::default();
    let mut doubt: Option<String> = None;
    for planned in &plan.delete {
        let proven = || {
            let rule = planned.birth_rule.clone().filter(|_| planned.born_here)?;
            let later = ResolveAtRemoval {
                role: planned.role,
                born_here: true,
                name: planned.branch.name.clone(),
                rule,
            };
            later_is_duxs(repo, &later, here).ok()
        };
        match pins {
            Pins::ProvenDuxs if proven().is_none() => resolved.keep.push((
                planned.role,
                planned.branch.name.clone(),
                KeptBecause::NotProven,
            )),
            Pins::Kept | Pins::ProvenDuxs => resolved.delete.push(planned.clone()),
        }
    }
    for later in &plan.resolve {
        if pins == Pins::ProvenDuxs && later.rule == ResolveRule::Legacy {
            resolved
                .keep
                .push((later.role, later.name.clone(), KeptBecause::NotProven));
            continue;
        }
        match (
            later_is_duxs(repo, later, here),
            crate::git::resolve_branch_oid(repo, &later.name),
        ) {
            (_, Ok(None)) => {}
            (Err((because, unsure)), _) => {
                if let Some(unsure) = unsure {
                    doubt.get_or_insert(unsure);
                }
                resolved
                    .keep
                    .push((later.role, later.name.clone(), because));
            }
            (Ok(()), Ok(Some(oid))) => resolved.delete.push(PlannedDelete {
                role: later.role,
                born_here: later.born_here,
                branch: PinnedBranch {
                    name: later.name.clone(),
                    oid,
                },
                birth_rule: None,
            }),
            (Ok(()), Err(err)) => {
                doubt.get_or_insert_with(|| crate::git::unpushed_count_failure_reason(&err));
                resolved
                    .keep
                    .push((later.role, later.name.clone(), KeptBecause::Unverifiable));
            }
        }
    }
    for kept in &plan.keep {
        if matches!(crate::git::resolve_branch_oid(repo, &kept.name), Ok(None)) {
            continue;
        }
        let entry = BranchHistoryEntry::unrecorded(
            kept.name.clone(),
            kept.identity.clone(),
            kept.tip.clone(),
        );
        // Current branch is checked out in this worktree, so skip sameness; for other
        // kept branches, report Replaced/Unconfirmed if another branch took the name.
        let sameness = if kept.role == BranchRole::Current {
            SameBranch::Yes
        } else {
            sameness(repo, &entry)
        };
        let because = match (&kept.because, sameness) {
            (KeptBecause::Protected | KeptBecause::Unrecorded, _) | (_, SameBranch::Yes) => {
                kept.because.clone()
            }
            (_, SameBranch::Replaced) => KeptBecause::Replaced,
            (_, SameBranch::Unconfirmed) => KeptBecause::Unconfirmed,
        };
        resolved.keep.push((kept.role, kept.name.clone(), because));
    }
    (resolved, doubt)
}

/// What a removal whose worktree folder is not there did: whether git still registers a
/// worktree at its path, which it left registered, and what became of each branch.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FolderGone {
    /// Whether git registers a worktree at the folder's path.
    pub registration: crate::storage::Registration,
    /// What became of each branch the plan named, the current one first.
    pub branches: Vec<BranchOutcome>,
}

/// Handles the agent's branches for a removal of the worktree at `worktree` in `repo` whose
/// folder is not there: git's registration of whatever worktree it has at that path is left
/// as it is, and a branch the plan deletes goes only while git shows dux created it for this
/// agent and no worktree git registers has it checked out; every other branch stays.
/// Blocking: it runs git.
///
/// # Errors
///
/// Fails, deleting nothing, when git cannot list the repository's worktrees.
pub fn remove_branches_with_folder_gone(
    repo: &Path,
    worktree: &Path,
    plan: &BranchPlan,
) -> Result<FolderGone> {
    let registration = if crate::git::worktree_registration_checked(repo, worktree)? {
        crate::storage::Registration::Registered
    } else {
        crate::storage::Registration::Unregistered
    };
    let (resolved, _) = resolve_plan_with(repo, plan, &Ok(None), Pins::ProvenDuxs);
    Ok(FolderGone {
        registration,
        branches: execute_plan(repo, &resolved),
    })
}

/// Executes compare-and-delete for every pinned branch after worktree removal,
/// returning outcomes with the current branch first.
pub(crate) fn execute_plan(repo: &Path, resolved: &ResolvedPlan) -> Vec<BranchOutcome> {
    let mut outcomes: Vec<BranchOutcome> = resolved
        .delete
        .iter()
        .map(|planned| {
            let kept = crate::git::KeptBranch {
                name: planned.branch.name.clone(),
                oid: Some(planned.branch.oid.clone()),
                provenance: None,
            };
            let fate = match crate::git::delete_kept_branch(repo, &kept) {
                Ok(crate::git::KeptBranchDeletion::Deleted) => BranchFate::Deleted,
                Ok(crate::git::KeptBranchDeletion::AlreadyGone) => BranchFate::AlreadyGone,
                Ok(crate::git::KeptBranchDeletion::Moved) => BranchFate::Moved,
                Ok(crate::git::KeptBranchDeletion::Refused { reason }) => {
                    BranchFate::Refused { reason }
                }
                Ok(crate::git::KeptBranchDeletion::Unverifiable) => {
                    BranchFate::Kept(KeptBecause::Unverifiable)
                }
                Err(err) => BranchFate::Refused {
                    reason: format!("{err:#}"),
                },
            };
            BranchOutcome {
                role: planned.role,
                name: planned.branch.name.clone(),
                fate,
            }
        })
        .collect();
    outcomes.extend(
        resolved
            .keep
            .iter()
            .map(|(role, name, because)| BranchOutcome {
                role: *role,
                name: name.clone(),
                fate: BranchFate::Kept(because.clone()),
            }),
    );
    outcomes.sort_by_key(|outcome| outcome.role != BranchRole::Current);
    outcomes
}

/// `[a]`, `[a] and [b]`, `[a], [b] and [c]`, each a name.
fn push_names(text: &mut crate::status_text::StatusText, names: &[&str]) {
    for (index, name) in names.iter().enumerate() {
        if index > 0 {
            text.push(if index + 1 == names.len() {
                " and "
            } else {
                ", "
            });
        }
        text.push_quoted(name);
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum Group {
    Deleted,
    AlreadyGone,
    Moved,
    Kept(KeptBecause),
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Named {
    One,
    Several,
}

impl Named {
    fn of(count: usize) -> Self {
        if count == 1 { Self::One } else { Self::Several }
    }
}

fn predicate(group: &Group, named: Named) -> String {
    let pick =
        |single: &str, plural: &str| if named == Named::One { single } else { plural }.to_string();
    match group {
        Group::Deleted => pick(
            ", the other branch the agent was on.",
            ", the other branches the agent was on.",
        ),
        Group::AlreadyGone => pick(" was already gone.", " were already gone."),
        Group::Moved => pick(
            " was kept because it moved after you were shown it; what is on it now is not \
             what the dialog counted.",
            " were kept because they moved after you were shown them; what is on them now \
             is not what the dialog counted.",
        ),
        Group::Kept(because) => match because {
            KeptBecause::UserDeclined => pick(
                " was kept because you chose to keep it.",
                " were kept because you chose to keep them.",
            ),
            KeptBecause::NotTicked => pick(
                " was kept because its box was not ticked.",
                " were kept because their box was not ticked.",
            ),
            KeptBecause::NotDuxs { provenance } => {
                let reason = BranchProvenance::from_str(provenance).kept_reason();
                pick(
                    &format!(" {reason} and was kept."),
                    &format!(" {reason} and were kept."),
                )
            }
            KeptBecause::NobodyAsked => pick(
                " was kept: this agent was on it, but nobody was asked whether to delete it.",
                " were kept: this agent was on them, but nobody was asked whether to delete \
                 them.",
            ),
            KeptBecause::NotProven => pick(
                " was kept because dux could not prove it is still the branch it made for \
                 this agent.",
                " were kept because dux could not prove they are still the branches it made \
                 for this agent.",
            ),
            KeptBecause::NotOffered => pick(
                " was kept because the dialog did not offer it.",
                " were kept because the dialog did not offer them.",
            ),
            KeptBecause::Replaced => pick(
                " was kept because a different branch now has that name.",
                " were kept because different branches now have those names.",
            ),
            KeptBecause::Unconfirmed => pick(
                " was kept because dux cannot confirm it is the same branch the agent was on.",
                " were kept because dux cannot confirm they are the same branches the agent \
                 was on.",
            ),
            KeptBecause::Unrecorded => pick(
                " was kept because dux has no record of this agent on it.",
                " were kept because dux has no record of this agent on them.",
            ),
            KeptBecause::NotChecked { failed: false } => pick(
                " was kept because the dialog had not finished checking it.",
                " were kept because the dialog had not finished checking them.",
            ),
            KeptBecause::NotChecked { failed: true } => pick(
                " was kept because the dialog could not check it.",
                " were kept because the dialog could not check them.",
            ),
            KeptBecause::Protected => pick(
                " was kept because it is the project's own branch.",
                " were kept because they are the project's own branches.",
            ),
            KeptBecause::Unverifiable => pick(
                " was kept because git could not say where it points.",
                " were kept because git could not say where they point.",
            ),
        },
    }
}

/// Formats branch outcomes as shared status text (`None` if nothing to note).
/// Omits a deleted current branch because the caller's opening already states it.
pub fn branch_outcomes_note(outcomes: &[BranchOutcome]) -> Option<crate::status_text::StatusText> {
    let mut sentences: Vec<crate::status_text::StatusText> = Vec::new();
    let mut leftover: Vec<&str> = Vec::new();
    let group_of = |fate: &BranchFate| match fate {
        BranchFate::Deleted => Some(Group::Deleted),
        BranchFate::AlreadyGone => Some(Group::AlreadyGone),
        BranchFate::Moved => Some(Group::Moved),
        BranchFate::Kept(because) => Some(Group::Kept(because.clone())),
        BranchFate::Refused { .. } => None,
    };
    for outcome in outcomes.iter().filter(|o| o.role == BranchRole::Current) {
        match &outcome.fate {
            BranchFate::Deleted | BranchFate::AlreadyGone | BranchFate::Refused { .. } => {}
            fate => {
                if let Some(group) = group_of(fate) {
                    let mut text = crate::status_text!["Its branch ", q(outcome.name)];
                    text.push(predicate(&group, Named::One));
                    sentences.push(text);
                    leftover.push(&outcome.name);
                }
            }
        }
    }
    let others: Vec<&BranchOutcome> = outcomes
        .iter()
        .filter(|o| o.role == BranchRole::Other)
        .collect();
    let mut groups: Vec<(Group, Vec<&str>)> = Vec::new();
    for outcome in &others {
        let Some(group) = group_of(&outcome.fate) else {
            continue;
        };
        match groups.iter_mut().find(|(g, _)| *g == group) {
            Some((_, names)) => names.push(&outcome.name),
            None => groups.push((group, vec![&outcome.name])),
        }
    }
    for (group, names) in &groups {
        let mut text = crate::status_text::StatusText::new();
        if *group == Group::Deleted {
            text.push("Also deleted ");
        }
        push_names(&mut text, names);
        text.push(predicate(group, Named::of(names.len())));
        sentences.push(text);
        if !matches!(group, Group::Deleted | Group::AlreadyGone) {
            leftover.extend(names.iter().copied());
        }
    }
    for outcome in &others {
        if let BranchFate::Refused { reason } = &outcome.fate {
            sentences.push(crate::git::branch_refusal_note(&outcome.name, reason));
        }
    }
    if !leftover.is_empty() {
        let mut tail = crate::status_text::StatusText::new();
        tail.push(if leftover.len() == 1 {
            "Delete it yourself with "
        } else {
            "Delete any of them yourself with "
        });
        for (index, name) in leftover.iter().enumerate() {
            if index > 0 {
                tail.push(if index + 1 == leftover.len() {
                    " or "
                } else {
                    ", "
                });
            }
            tail.push_name(crate::git::branch_delete_command(name));
        }
        tail.push(if leftover.len() == 1 {
            " if you no longer need it."
        } else {
            " if you no longer need them."
        });
        sentences.push(tail);
    }
    let mut sentences = sentences.into_iter();
    let mut note = sentences.next()?;
    for sentence in sentences {
        note.push(" ");
        note.push(sentence);
    }
    Some(note)
}

impl BranchPlan {
    /// Builds a plan from a pre-plan pending removal's single `delete_branch` flag.
    pub(crate) fn legacy(
        managed: &crate::model::ManagedWorkspace,
        created_at: Option<DateTime<Utc>>,
        delete_branch: Option<bool>,
    ) -> Self {
        let mut history = Vec::new();
        if !managed.initial_branch.is_empty() {
            history.push(BranchHistoryEntry::born(
                managed.initial_branch.clone(),
                None,
                None,
            ));
        }
        plan_branch_removal(
            &managed.branch_name,
            &history,
            managed.branch_provenance,
            created_at,
            &BranchDeleteRequest::from_legacy(delete_branch),
            &[],
        )
    }

    /// Compatibility `delete_branch` flag for older dux builds: true only when the
    /// plan deletes exactly the current and birth branches, else false (safe).
    pub(crate) fn old_rule_answer(&self, managed: &crate::model::ManagedWorkspace) -> bool {
        let mut old: Vec<&str> = vec![managed.branch_name.as_str()];
        if !managed.initial_branch.is_empty() {
            old.push(managed.initial_branch.as_str());
        }
        old.sort_unstable();
        old.dedup();
        let mut planned: Vec<&str> = self
            .delete
            .iter()
            .map(|planned| planned.branch.name.as_str())
            .collect();
        planned.sort_unstable();
        planned.dedup();
        !planned.is_empty() && planned == old
    }

    /// Applies `rename` to every branch name in the plan while keeping pinned OIDs
    /// unchanged.
    pub(crate) fn renamed(&self, rename: impl Fn(&str) -> String) -> Self {
        let mut plan = self.clone();
        for planned in &mut plan.delete {
            planned.branch.name = rename(&planned.branch.name);
        }
        for later in &mut plan.resolve {
            later.name = rename(&later.name);
        }
        for kept in &mut plan.keep {
            kept.name = rename(&kept.name);
        }
        plan
    }
}

/// Removes `worktree` and executes `plan`; if the folder stays behind, attaches
/// every planned branch pin to the returned [`crate::git::LeftoverWorktreeFolder`].
///
/// # Errors
///
/// Fails when the worktree removal fails.
pub fn remove_worktree_with_plan(
    repo: &Path,
    worktree: &Path,
    plan: &BranchPlan,
    provenance: BranchProvenance,
) -> Result<Vec<BranchOutcome>> {
    let resolved = resolve_plan(repo, worktree, plan);
    if let Err(err) = crate::git::remove_worktree_keep_branch(repo, worktree) {
        return Err(match err.downcast::<crate::git::LeftoverWorktreeFolder>() {
            Ok(mut leftover) => {
                for planned in &resolved.delete {
                    if leftover
                        .kept_branches
                        .iter()
                        .any(|kept| kept.name == planned.branch.name)
                    {
                        continue;
                    }
                    leftover.kept_branches.push(crate::git::KeptBranch {
                        name: planned.branch.name.clone(),
                        oid: Some(planned.branch.oid.clone()),
                        provenance: Some(if planned.born_here {
                            provenance
                        } else {
                            BranchProvenance::Unknown
                        }),
                    });
                }
                anyhow::Error::new(leftover)
            }
            Err(err) => err,
        });
    }
    Ok(execute_plan(repo, &resolved))
}

/// One branch a delete dialog offers, pinned.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct OfferedBranch {
    /// The branch.
    pub name: String,
    /// The full object id it points at, which is what a tick deletes.
    pub oid: String,
    /// Who made it, as far as dux can prove.
    pub origin: BranchOrigin,
}

/// Everything a delete dialog shows about the agent's branches, read from git
/// off the UI thread.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BranchOffer {
    /// Checked-out branch name when the offer was read, distinguishing a
    /// protected branch from a failed lookup when `current` is `None`.
    pub current_name: String,
    /// The branch the worktree is on, `None` when git could not read it (the
    /// first box then deletes nothing).
    pub current: Option<OfferedBranch>,
    /// What ticking only the first box loses: the current branch's commits on
    /// no remote and no local branch that stays, or why git could not count.
    pub current_unpushed: Result<crate::git::UnpushedCommits, String>,
    /// Every other branch the worktree has been on that still exists, is
    /// still the branch the agent was on, and is not the project's own.
    pub others: Vec<OfferedBranch>,
    /// What ticking only the second box loses.
    pub others_unpushed: Result<crate::git::UnpushedCommits, String>,
    /// What ticking both boxes loses, which is more than the two counts
    /// apart whenever a commit is on branches in both boxes.
    pub both_unpushed: Result<crate::git::UnpushedCommits, String>,
    /// Branches the agent was on that are the project's own, which no box
    /// offers and the dialog names as kept.
    pub protected: Vec<String>,
    /// Branches the HEAD reflog showed that the agent's list did not have yet,
    /// each with its identity, for the engine to record.
    pub newly_seen: Vec<SeenBranch>,
    /// Uncommitted file count deleted with the worktree (0 if the folder is
    /// already gone), or the reason git could not check.
    pub uncommitted_files: crate::delete_agent_prose::UncommittedAnswer,
}

impl BranchOffer {
    /// Default state of the current-branch box: ticked only for a proven dux
    /// branch or one git proves was created after the agent.
    pub fn current_default(&self) -> bool {
        self.current.as_ref().is_some_and(|current| {
            matches!(current.origin, BranchOrigin::Dux | BranchOrigin::After)
        })
    }

    /// What deleting the boxes ticked right now loses, and the branches it
    /// deletes; `None` when no box with a branch is ticked.
    pub fn lost(
        &self,
        current: crate::delete_agent_prose::BoxState,
        others: crate::delete_agent_prose::BoxState,
    ) -> Option<(Vec<&str>, &Result<crate::git::UnpushedCommits, String>)> {
        use crate::delete_agent_prose::BoxState;
        let others_ticked = others == BoxState::Ticked;
        let current = self
            .current
            .as_ref()
            .filter(|_| current == BoxState::Ticked);
        let others: Vec<&str> = if others_ticked {
            self.others
                .iter()
                .map(|other| other.name.as_str())
                .collect()
        } else {
            Vec::new()
        };
        let lost = match (current.is_some(), !others.is_empty()) {
            (false, false) => return None,
            (true, false) => &self.current_unpushed,
            (false, true) => &self.others_unpushed,
            (true, true) => &self.both_unpushed,
        };
        let mut names: Vec<&str> = current.iter().map(|c| c.name.as_str()).collect();
        names.extend(others);
        Some((names, lost))
    }

    /// Failure reasons for `[current, others]` unpushed counts (any failed box
    /// is disabled and kept); see [`crate::delete_agent_prose::box_count_failures`].
    pub fn count_failures(&self) -> [Option<&str>; 2] {
        crate::delete_agent_prose::box_count_failures(
            self.current.as_ref().map(|_| &self.current_unpushed),
            (!self.others.is_empty()).then_some(&self.others_unpushed),
            &self.both_unpushed,
        )
    }

    /// The second box's default: ticked only when dux can prove every branch
    /// in it is its own.
    pub fn others_default(&self) -> bool {
        !self.others.is_empty() && self.others.iter().all(|other| other.origin.is_duxs())
    }
}

fn count_at(
    repo: &Path,
    oids: &[&str],
    branches: &[&str],
    local: &std::collections::HashSet<String>,
) -> Result<crate::git::UnpushedCommits, String> {
    let outside: Vec<&str> = local
        .iter()
        .map(String::as_str)
        .filter(|name| !branches.contains(name))
        .collect();
    crate::git::unpushed_commits_at(repo, oids, &outside).map_err(|err| {
        crate::logger::warn(&format!(
            "could not count the unpushed commits for the delete dialog: {err:#}"
        ));
        crate::git::unpushed_count_failure_reason(&err)
    })
}

pub(crate) fn identities_of(repo: &Path, names: Vec<String>) -> Vec<SeenBranch> {
    names
        .into_iter()
        .map(|name| SeenBranch {
            identity: branch_creation_entry(repo, &name).ok().flatten(),
            tip: crate::git::resolve_branch_oid(repo, &name).ok().flatten(),
            name,
        })
        .collect()
}

/// What the offer reads in the agent's `worktree`: the branches its HEAD
/// reflog names since the agent was created and the branch checked out there,
/// once git confirms the worktree is the agent's; when it is not, nothing is
/// read and the refusal says why, or, for a folder dux cannot confirm it made,
/// that it does not look there.
fn reads_in_worktree(
    inputs: &crate::engine::BranchDeleteInputs,
    worktree: &Path,
) -> (
    Option<crate::engine::FolderRefused>,
    Vec<String>,
    Option<String>,
) {
    if let Some(unlooked) = inputs
        .check
        .as_ref()
        .and_then(crate::engine::FolderCheck::unlooked)
    {
        return (Some(unlooked), Vec::new(), None);
    }
    if let Some(refused) = inputs
        .check
        .as_ref()
        .and_then(|check| check.confirm("count the uncommitted files").err())
    {
        return (Some(refused), Vec::new(), None);
    }
    // Another folder holds the person's branches, which no box may offer.
    if inputs.worktree_gone {
        return (None, Vec::new(), None);
    }
    let seen = scan_head_reflog(worktree, inputs.created_at, None).map_or_default(|(seen, _)| seen);
    let checked_out_here = crate::git::current_branch_opt(worktree).ok().flatten();
    (None, seen, checked_out_here)
}

/// Builds a [`BranchOffer`] by rescanning the HEAD reflog and resolving each
/// unreplaced branch OID once for commit counts. Blocking; run on a worker.
pub fn delete_branch_offer(inputs: &crate::engine::BranchDeleteInputs) -> BranchOffer {
    let repo = Path::new(&inputs.project_path);
    let worktree = Path::new(&inputs.worktree_path);
    let (refused, seen, checked_out_here) = reads_in_worktree(inputs, worktree);
    let mut history = inputs.history.clone();
    let fresh: Vec<String> = seen
        .into_iter()
        .filter(|name| !history.iter().any(|entry| entry.name == *name))
        .collect();
    let newly_seen = identities_of(repo, fresh);
    history.extend(newly_seen.iter().map(|seen| {
        BranchHistoryEntry::unrecorded(seen.name.clone(), seen.identity.clone(), seen.tip.clone())
    }));
    let local = local_branches(repo);
    if let Err(err) = &local {
        crate::logger::warn(&format!(
            "could not list the branches for the delete dialog: {err:#}"
        ));
    }
    let offer = |entry: &BranchHistoryEntry| -> Option<OfferedBranch> {
        let oid = crate::git::resolve_branch_oid(repo, &entry.name)
            .ok()
            .flatten()?;
        Some(OfferedBranch {
            name: entry.name.clone(),
            oid,
            origin: branch_origin(
                repo,
                entry,
                inputs.branch_provenance,
                inputs.created_at,
                checked_out_here.as_deref(),
            ),
        })
    };
    let is_protected = |name: &str| inputs.protected.iter().any(|p| p == name);
    let mut protected: Vec<String> = Vec::new();
    let mut current = None;
    if !inputs.branch_name.is_empty() {
        if is_protected(&inputs.branch_name) {
            protected.push(inputs.branch_name.clone());
        } else {
            let entry = history
                .iter()
                .find(|entry| entry.name == inputs.branch_name)
                .cloned()
                .unwrap_or_else(|| {
                    BranchHistoryEntry::unrecorded(inputs.branch_name.clone(), None, None)
                });
            current = offer(&entry);
        }
    }
    let mut others: Vec<OfferedBranch> = Vec::new();
    for entry in &history {
        let name = entry.name.as_str();
        if name == inputs.branch_name
            || others.iter().any(|other| other.name == name)
            || protected.iter().any(|p| p == name)
            || local.as_ref().is_ok_and(|local| !local.contains(name))
        {
            continue;
        }
        if is_protected(name) {
            protected.push(name.to_string());
        } else if sameness(repo, entry) == SameBranch::Yes {
            others.extend(offer(entry));
        }
    }
    let count = |oids: &[&str], branches: &[&str]| match &local {
        Ok(local) => count_at(repo, oids, branches, local),
        Err(err) => Err(crate::git::unpushed_count_failure_reason(err)),
    };
    let current_unpushed = match &current {
        Some(current) => count(&[current.oid.as_str()], &[current.name.as_str()]),
        None => count(&[], &[]),
    };
    let other_oids: Vec<&str> = others.iter().map(|other| other.oid.as_str()).collect();
    let other_names: Vec<&str> = others.iter().map(|other| other.name.as_str()).collect();
    let others_unpushed = count(&other_oids, &other_names);
    let mut all_oids = other_oids.clone();
    let mut all_names = other_names.clone();
    if let Some(current) = &current {
        all_oids.push(current.oid.as_str());
        all_names.push(current.name.as_str());
    }
    let both_unpushed = count(&all_oids, &all_names);
    let uncommitted_files = match refused {
        Some(refused) => Err(refused.into_prose().plain()),
        None => worktree_uncommitted_files(worktree),
    };
    BranchOffer {
        current_name: inputs.branch_name.clone(),
        current,
        current_unpushed,
        others,
        others_unpushed,
        both_unpushed,
        protected,
        newly_seen,
        uncommitted_files,
    }
}

/// The agent's recorded branch list as a delete decides over it, with the
/// birth and current branches always present even when a store write failed.
pub(crate) fn delete_history(
    mut history: Vec<BranchHistoryEntry>,
    managed: &crate::model::ManagedWorkspace,
) -> Vec<BranchHistoryEntry> {
    if !history.iter().any(|entry| entry.born_here) && !managed.initial_branch.is_empty() {
        history.retain(|entry| entry.name != managed.initial_branch);
        history.insert(
            0,
            BranchHistoryEntry::born(managed.initial_branch.clone(), None, None),
        );
    }
    if !managed.branch_name.is_empty()
        && !history
            .iter()
            .any(|entry| entry.name == managed.branch_name)
    {
        history.push(BranchHistoryEntry::unrecorded(
            managed.branch_name.clone(),
            None,
            None,
        ));
    }
    history
}

/// What a delete of a project needs to work out each agent's branch plan off
/// the engine's thread: read from memory, with the session database's path
/// for the branch lists the plans are made from.
#[derive(Clone, Debug, PartialEq)]
pub struct ProjectDeleteBranches {
    pub(crate) db_path: std::path::PathBuf,
    /// Every agent of the project in a worktree dux made, in the order the
    /// delete takes them, except those whose own worktree removal is running.
    pub agents: Vec<AgentDeleteBranches>,
    /// The branches that the worktree removals under way may delete, those
    /// of any project's agents that wait for the agents' programs to end or
    /// run, and those of the worktree manager, sorted: the project delete
    /// leaves the removals be, and a branch they may delete in the project's
    /// repository does not stay.
    pub(crate) leaving: Vec<Leaving>,
    /// The deletions under way that have not yet decided which branches they
    /// remove, sorted.
    pub(crate) undecided: Vec<Undecided>,
}

/// What a project delete is asked about when git is asked what it loses:
/// each of the project's agents with its folder, and what the delete would
/// do with each agent's branches, which every other delete in the repository
/// changes. A surface asks git again when it changes.
#[derive(Clone, Debug, PartialEq)]
pub struct ProjectDeleteQuestion {
    /// Each of the project's agents, by id, with its folder.
    pub folders: Vec<(String, String)>,
    /// What the delete would do with the agents' branches, without the
    /// deletions in a repository dux has learned is not the project's: only
    /// to compare, as the count asks git about every deletion itself.
    pub branches: ProjectDeleteBranches,
}

impl ProjectDeleteQuestion {
    /// The whole question as a short text, the same for the same question
    /// while dux runs, which a client compares to know when to ask again: a
    /// hash of its `Debug` text, so every field of the question takes part.
    pub fn digest(&self) -> String {
        use std::hash::{Hash as _, Hasher as _};
        let mut hasher = std::hash::DefaultHasher::new();
        format!("{self:?}").hash(&mut hasher);
        format!("{:016x}", hasher.finish())
    }
}

/// What a deletion under way is while it has not named the branches it
/// deletes.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Deciding {
    /// A delete of an agent, a worktree or a project.
    Delete,
    /// An agent's create, which deletes the branch it made when it fails.
    Create,
}

impl Deciding {
    /// Why dux cannot count an agent's commits while this deletion has not
    /// named the branches it deletes.
    fn reason(self) -> &'static str {
        match self {
            Self::Delete => "another delete is under way in this repository",
            Self::Create => "an agent is being created in this repository",
        }
    }
}

/// A deletion under way that has not yet named the branches it deletes.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct Undecided {
    /// The checkout it runs git in, which names its repository.
    pub(crate) repo: std::path::PathBuf,
    /// What it is.
    pub(crate) deciding: Deciding,
}

/// The branches one worktree removal under way may delete.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct Leaving {
    /// The checkout the removal runs git in, which names its repository.
    pub(crate) repo: std::path::PathBuf,
    /// The names of the branches it deletes or leaves to git to decide.
    pub(crate) branches: Vec<String>,
}

impl Leaving {
    /// The branches `plan` may delete, run in the checkout at `repo`.
    pub(crate) fn of_plan(repo: &str, plan: &BranchPlan) -> Self {
        Self {
            repo: std::path::PathBuf::from(repo),
            branches: may_go(plan).collect(),
        }
    }
}

/// One agent of a project in a worktree dux made, with where the plan for its
/// branches comes from when the project is deleted.
#[derive(Clone, Debug, PartialEq)]
pub struct AgentDeleteBranches {
    /// The agent's id.
    pub session_id: String,
    /// The agent's name as the dialogs show it.
    pub agent: String,
    /// The worktree dux made for it.
    pub worktree: String,
    pub(crate) plan: PlanSource,
}

/// Where the plan a project delete runs for one agent's branches comes from.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum PlanSource {
    /// The agent's own delete already made it.
    Made(BranchPlan),
    /// Made, as the delete will make it, from the agent's recorded branches
    /// under `request`: the answers of the agent's own delete, or nobody's.
    Planned {
        managed: crate::model::ManagedWorkspace,
        created_at: DateTime<Utc>,
        protected: Vec<String>,
        request: BranchDeleteRequest,
    },
    /// The agent's own delete is under way, and dux cannot see its plan.
    Unseen,
}

/// The commits a project delete loses with one agent's branches: those on no
/// branch that stays and no remote.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AgentLostCommits {
    /// The agent's id.
    pub session_id: String,
    /// The agent's name as the dialogs show it.
    pub agent: String,
    /// The branches the delete removes with the agent's worktree.
    pub branches: Vec<String>,
    /// How many commits only they hold, or why dux could not tell whether a
    /// branch goes or git could not count them.
    pub lost: crate::delete_agent_prose::UnpushedAnswer,
}

/// The plan a project delete runs for `agent`'s branches, or why dux could
/// not make it with the plan made without the agent's recorded branches;
/// `store` is opened on first use.
fn project_plan(
    agent: &AgentDeleteBranches,
    db_path: &Path,
    store: &mut Option<Result<crate::storage::SessionStore, String>>,
) -> Result<BranchPlan, (String, BranchPlan)> {
    match &agent.plan {
        PlanSource::Made(plan) => Ok(plan.clone()),
        PlanSource::Unseen => Err((
            "dux could not see what the delete already under way does with its branches"
                .to_string(),
            BranchPlan::default(),
        )),
        PlanSource::Planned {
            managed,
            created_at,
            protected,
            request,
        } => {
            let plan = |recorded: Vec<BranchHistoryEntry>| {
                plan_branch_removal(
                    &managed.branch_name,
                    &delete_history(recorded, managed),
                    managed.branch_provenance,
                    Some(*created_at),
                    request,
                    protected,
                )
            };
            let store = store.get_or_insert_with(|| {
                crate::storage::SessionStore::open_live(db_path)
                    .map_err(|err| crate::git::unpushed_count_failure_reason(&err))
            });
            let recorded = match store {
                Ok(store) => store
                    .load_branch_history(&agent.session_id)
                    .map_err(|err| crate::git::unpushed_count_failure_reason(&err)),
                Err(reason) => Err(reason.clone()),
            };
            match recorded {
                Ok(recorded) => Ok(plan(recorded)),
                Err(reason) => Err((reason, plan(Vec::new()))),
            }
        }
    }
}

/// What a project delete does with one agent's branches.
struct Going<'a> {
    agent: &'a AgentDeleteBranches,
    /// The branches it deletes, or why dux cannot tell which.
    branches: Result<Vec<PinnedBranch>, String>,
    /// The branches it deletes, or every one it may delete when dux cannot
    /// tell: another agent's commits on them are counted as lost.
    may_go: Vec<String>,
}

/// The names of the branches `plan` deletes or leaves to git to decide.
fn may_go(plan: &BranchPlan) -> impl Iterator<Item = String> + '_ {
    plan.delete
        .iter()
        .map(|planned| planned.branch.name.clone())
        .chain(plan.resolve.iter().map(|later| later.name.clone()))
}

/// How long the git reads of the question a project delete asks may take, in
/// all, before what has not answered is given up on.
pub(crate) const PROJECT_DELETE_LIMIT: std::time::Duration = crate::folder_wait::SILENT_AFTER;

/// What a delete of the project checked out at `repo` does with `worktrees`,
/// as [`crate::project_prose::ProjectWorktrees::asking_git`] asks git, and
/// what each agent loses in commits, as [`project_lost_commits`] counts it,
/// all of it within [`PROJECT_DELETE_LIMIT`]: what git has not answered by
/// then is given up on, and the answers say so. Blocking: reads the session
/// database and runs git in `repo`.
pub fn project_delete_look(
    repo: &Path,
    worktrees: crate::project_prose::ProjectWorktrees,
    inputs: &ProjectDeleteBranches,
) -> (
    crate::project_prose::ProjectWorktrees,
    Vec<AgentLostCommits>,
) {
    let _limit = crate::git::reads_limited_to(PROJECT_DELETE_LIMIT);
    let worktrees = worktrees.asking_git(repo);
    let lost = project_lost_commits(repo, inputs, &worktrees);
    (worktrees, lost)
}

/// For each worktree in `worktrees` that a project delete removes, the
/// branches the delete removes with it, by the plan of the agent whose delete
/// removes it (the last of the agents that share it), and the commits on them
/// that no branch that stays and no remote holds. An agent is left out only
/// when its delete removes no branch; when dux cannot tell whether a branch
/// goes, or git cannot count, the agent's answer says why. Blocking: reads the
/// session database and runs git in `repo`.
pub fn project_lost_commits(
    repo: &Path,
    inputs: &ProjectDeleteBranches,
    worktrees: &crate::project_prose::ProjectWorktrees,
) -> Vec<AgentLostCommits> {
    let _limit = crate::git::reads_limited_to(PROJECT_DELETE_LIMIT);
    let mut store = None;
    let mut going: Vec<Going<'_>> = Vec::new();
    for (index, agent) in inputs.agents.iter().enumerate() {
        // Each agent leaves before the next is deleted, so only the last one
        // in a worktree finds it unshared and removes it.
        let shared_later = inputs.agents[index + 1..]
            .iter()
            .any(|later| crate::project_browser::same_directory(&later.worktree, &agent.worktree));
        if shared_later || !worktrees.removes(&agent.worktree) {
            continue;
        }
        let plan = match project_plan(agent, &inputs.db_path, &mut store) {
            Err((reason, plan)) => {
                going.push(Going {
                    agent,
                    branches: Err(reason),
                    may_go: may_go(&plan).collect(),
                });
                continue;
            }
            Ok(plan) => plan,
        };
        let (resolved, doubt) = resolve_plan_checked(repo, Path::new(&agent.worktree), &plan);
        let branches: Vec<PinnedBranch> = resolved
            .delete
            .into_iter()
            .map(|planned| planned.branch)
            .collect();
        if doubt.is_none() && branches.is_empty() {
            continue;
        }
        going.push(match doubt {
            None => Going {
                agent,
                may_go: branches.iter().map(|branch| branch.name.clone()).collect(),
                branches: Ok(branches),
            },
            Some(reason) => Going {
                agent,
                may_go: may_go(&plan).collect(),
                branches: Err(reason),
            },
        });
    }
    let local = local_branches(repo);
    if let Err(err) = &local {
        crate::logger::warn(&format!(
            "could not list the branches for the delete project dialog: {err:#}"
        ));
    }
    // A commit on two branches that may both go is counted as lost with each.
    let mut ours = SameRepository::as_checkout(repo);
    let leaving: Vec<String> = inputs
        .leaving
        .iter()
        .filter(|removal| ours.holds(&removal.repo))
        .flat_map(|removal| removal.branches.iter().cloned())
        .collect();
    let undecided = inputs
        .undecided
        .iter()
        .filter(|undecided| ours.holds(&undecided.repo))
        .map(|undecided| undecided.deciding)
        .min();
    let all_going: Vec<&str> = going
        .iter()
        .flat_map(|going| going.may_go.iter().map(String::as_str))
        .chain(leaving.iter().map(String::as_str))
        .collect();
    going
        .iter()
        .map(|going| AgentLostCommits {
            session_id: going.agent.session_id.clone(),
            agent: going.agent.agent.clone(),
            branches: going.branches.as_ref().map_or_default(|branches| {
                branches.iter().map(|branch| branch.name.clone()).collect()
            }),
            lost: match (&going.branches, &local) {
                (Err(reason), _) => Err(reason.clone()),
                (Ok(branches), Ok(local)) => {
                    let oids: Vec<&str> =
                        branches.iter().map(|branch| branch.oid.as_str()).collect();
                    let counted = count_at(repo, &oids, &all_going, local);
                    if let Some(deciding) = undecided {
                        counted.and_then(|counted| {
                            // The count stands only when it is the same with
                            // every branch of the repository gone.
                            let every: Vec<&str> = local.iter().map(String::as_str).collect();
                            let most = count_at(repo, &oids, &every, local)?;
                            if most.count == counted.count {
                                Ok(counted)
                            } else {
                                Err(deciding.reason().to_string())
                            }
                        })
                    } else {
                        counted
                    }
                }
                (Ok(_), Err(err)) => Err(crate::git::unpushed_count_failure_reason(err)),
            },
        })
        .collect()
}

/// How long a project delete's count waits, in all, for git to say which
/// repository each deletion under way is in, before it takes those it could
/// not tell for the project's.
const REPOSITORY_WAIT: std::time::Duration = std::time::Duration::from_secs(2);

/// Which checkouts are of the repository checked out at one path, asked of
/// git once for each, all of it within [`REPOSITORY_WAIT`] and the deadline of
/// the thread's git reads; what dux learned of them before is not trusted, as
/// a checkout may have become another repository's since.
struct SameRepository {
    /// The checkout as given.
    path: std::path::PathBuf,
    /// The checkout's real path, which another checkout is compared with.
    checkout: std::path::PathBuf,
    /// The git common directory of the checkout, once asked.
    common_dir: std::cell::OnceCell<Option<std::path::PathBuf>>,
    asked: std::collections::HashMap<std::path::PathBuf, bool>,
    by: std::time::Instant,
}

impl SameRepository {
    /// For the repository checked out at `checkout`.
    fn as_checkout(checkout: &Path) -> Self {
        Self {
            path: checkout.to_path_buf(),
            checkout: crate::worktree_ops::path_key(checkout),
            common_dir: std::cell::OnceCell::new(),
            asked: std::collections::HashMap::new(),
            by: std::time::Instant::now() + REPOSITORY_WAIT,
        }
    }

    /// Whether `checkout` is of the same repository; one git cannot name, or
    /// whose folder does not answer in time, counts as of it. Blocking: may
    /// run git.
    fn holds(&mut self, checkout: &Path) -> bool {
        let key = crate::worktree_ops::path_key(checkout);
        if key == self.checkout {
            return true;
        }
        if let Some(holds) = self.asked.get(&key) {
            return *holds;
        }
        let by = self.by;
        let ours = self
            .common_dir
            .get_or_init(|| common_dir_by(&self.path, by))
            .clone();
        let holds = match (common_dir_by(checkout, by), ours) {
            (Some(its), Some(ours)) => its == ours,
            _ => true,
        };
        self.asked.insert(key, holds);
        holds
    }
}

/// The git common directory of the checkout at `path`, asked of git until `by`
/// or the deadline of the thread's git reads, the earlier; `None` when git
/// names none or does not answer by then.
fn common_dir_by(path: &Path, by: std::time::Instant) -> Option<std::path::PathBuf> {
    let left = by.saturating_duration_since(std::time::Instant::now());
    let left = crate::git::read_time_left().map_or(left, |read| read.min(left));
    crate::known_repositories::ask(path, left)
}

/// Counts uncommitted files in `worktree` without resolving or recording
/// branches. Blocking (shells out to git); call on a background worker.
///
/// # Errors
///
/// Returns a dialog-ready failure reason after logging the git error.
pub fn worktree_uncommitted_files(worktree: &Path) -> crate::delete_agent_prose::UncommittedAnswer {
    crate::git::uncommitted_file_count(worktree).map_err(|err| {
        crate::logger::warn(&format!(
            "could not count the uncommitted files for the delete dialog: {err:#}"
        ));
        crate::git::unpushed_count_failure_reason(&err)
    })
}

/// One delete-dialog box as a request carries it.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct BoxWire {
    /// Whether the box was ticked.
    #[serde(default)]
    pub delete: bool,
    /// The branches the ticked box covers, each at the commit the dialog read.
    #[serde(default)]
    pub branches: Vec<PinnedBranch>,
    /// Why the box pins nothing other than being unticked (`pending`, `failed`,
    /// or `not_offered`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unchecked: Option<Unchecked>,
    /// Every branch the box showed, ticked or not.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub offered: Vec<String>,
}

/// Why a dialog box had nothing to pin.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Unchecked {
    /// The check had not finished.
    Pending,
    /// The check failed.
    Failed,
    /// The dialog did not show the box: it had no branch to offer in it.
    NotOffered,
}

/// Both boxes as a delete request carries them. A box left out was not asked.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct BranchAnswersWire {
    /// The first box: the branch the worktree is on.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub current: Option<BoxWire>,
    /// The second box: every other branch the worktree has been on.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub others: Option<BoxWire>,
}

// 40 (SHA-1) or 64 (SHA-256) lowercase hex digits.
fn is_full_oid(oid: &str) -> bool {
    matches!(oid.len(), 40 | 64) && oid.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

/// Whether `name` could be a branch name at all. Membership in the agent's
/// own list is what really admits one; this only refuses what no refname is.
fn is_plausible_branch_name(name: &str) -> bool {
    !name.is_empty()
        && !name.contains("..")
        && !name.contains("@{")
        && !name
            .chars()
            .any(|c| c.is_control() || matches!(c, ' ' | ':' | '~' | '^' | '?' | '*' | '[' | '\\'))
}

impl BranchAnswersWire {
    /// Validates wire answers into a [`BranchDeleteRequest`], rejecting malformed
    /// pins and any combination with `legacy` (`delete_branch`).
    ///
    /// # Errors
    ///
    /// Returns a sentence describing what is invalid in the request.
    pub fn to_request(
        answers: Option<&Self>,
        legacy: Option<bool>,
    ) -> Result<BranchDeleteRequest, String> {
        let Some(answers) = answers else {
            return Ok(BranchDeleteRequest::from_legacy(legacy));
        };
        if legacy.is_some() {
            return Err(
                "delete_branch cannot be combined with the branch answers; send one or the other"
                    .to_string(),
            );
        }
        let mut named: Vec<String> = Vec::new();
        let mut parse = |which: &str, answer: Option<&BoxWire>, single: bool| {
            let Some(answer) = answer else {
                return Ok(BoxAnswer::Unasked);
            };
            for pin in &answer.branches {
                if !is_plausible_branch_name(&pin.name) {
                    return Err(format!("the {which} box names an invalid branch"));
                }
                if !is_full_oid(&pin.oid) {
                    return Err(format!(
                        "the {which} box pins branch {} to {}, which is not a full commit id",
                        pin.name, pin.oid
                    ));
                }
                if named.contains(&pin.name) {
                    return Err(format!("branch {} is named twice", pin.name));
                }
                named.push(pin.name.clone());
            }
            match (answer.unchecked, answer.delete, answer.branches.len()) {
                (Some(_), _, n) if n > 0 => Err(format!(
                    "the {which} box says it was not checked but pins branches"
                )),
                (Some(Unchecked::NotOffered), _, _) => Ok(BoxAnswer::NotOffered),
                (Some(unchecked), _, _) => Ok(BoxAnswer::NotChecked {
                    failed: unchecked == Unchecked::Failed,
                }),
                (None, false, 0) => Ok(BoxAnswer::Keep),
                (None, false, _) => Err(format!("the {which} box is not ticked but pins branches")),
                (None, true, 0) => Err(format!(
                    "the {which} box is ticked but pins no branch; nothing was deleted"
                )),
                (None, true, n) if single && n > 1 => {
                    Err(format!("the {which} box pins more than one branch"))
                }
                (None, true, _) => Ok(BoxAnswer::Delete(answer.branches.clone())),
            }
        };
        let current = parse("first", answers.current.as_ref(), true)?;
        let others = parse("second", answers.others.as_ref(), false)?;
        let mut offered = Vec::new();
        for (role, answer) in [
            (BranchRole::Current, &answers.current),
            (BranchRole::Other, &answers.others),
        ] {
            for name in answer.iter().flat_map(|answer| answer.offered.iter()) {
                if !is_plausible_branch_name(name) {
                    return Err("a box names an invalid branch it showed".to_string());
                }
                offered.push((role, name.clone()));
            }
        }
        Ok(BranchDeleteRequest {
            current,
            others,
            offered,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn git(dir: &Path, args: &[&str]) -> String {
        let out = crate::test_git::fixture_git()
            .args(args)
            .current_dir(dir)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "git {args:?} failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8_lossy(&out.stdout).trim().to_string()
    }

    /// A repository on `main` with one commit, and a worktree on `agent`
    /// (made the way dux makes one) at `<tmp>/wt`.
    fn repo_and_worktree(tmp: &Path) -> (PathBuf, PathBuf) {
        let repo = tmp.join("repo");
        std::fs::create_dir_all(&repo).unwrap();
        git(&repo, &["init", "--initial-branch=main"]);
        git(&repo, &["config", "user.email", "t@example.com"]);
        git(&repo, &["config", "user.name", "t"]);
        std::fs::write(repo.join("f"), "x").unwrap();
        git(&repo, &["add", "."]);
        git(&repo, &["commit", "-m", "init"]);
        let worktree = tmp.join("wt");
        git(
            &repo,
            &["worktree", "add", "-b", "agent", worktree.to_str().unwrap()],
        );
        (repo, worktree)
    }

    fn long_ago() -> DateTime<Utc> {
        Utc::now() - chrono::Duration::hours(1)
    }

    fn oid(repo: &Path, name: &str) -> String {
        git(repo, &["rev-parse", &format!("refs/heads/{name}")])
    }

    fn entry(name: &str) -> BranchHistoryEntry {
        BranchHistoryEntry {
            name: name.to_string(),
            born_here: false,
            identity: None,
            tip: None,
            first_seen_at: None,
            former_names: Vec::new(),
        }
    }

    fn birth(name: &str) -> BranchHistoryEntry {
        BranchHistoryEntry {
            born_here: true,
            ..entry(name)
        }
    }

    fn pin(name: &str, oid: &str) -> PinnedBranch {
        PinnedBranch {
            name: name.to_string(),
            oid: oid.to_string(),
        }
    }

    // ── the HEAD reflog ─────────────────────────────────────────────────────

    /// `a -> b -> a` between two branch checks leaves the branch name exactly
    /// where it was; only the HEAD reflog shows `b`.
    #[test]
    fn the_head_reflog_shows_a_branch_the_worktree_passed_through() {
        let tmp = tempfile::tempdir().unwrap();
        let (_repo, wt) = repo_and_worktree(tmp.path());
        git(&wt, &["switch", "-c", "visited"]);
        git(&wt, &["switch", "agent"]);
        let (seen, cursor) = scan_head_reflog(&wt, long_ago(), None).unwrap();
        assert!(seen.contains(&"visited".to_string()), "{seen:?}");

        // From the cursor on, only what happened since is read.
        let (again, _) = scan_head_reflog(&wt, long_ago(), cursor.as_ref()).unwrap();
        assert!(again.is_empty(), "nothing new since the cursor: {again:?}");
        git(&wt, &["switch", "-c", "later"]);
        let (next, _) = scan_head_reflog(&wt, long_ago(), cursor.as_ref()).unwrap();
        assert_eq!(next, vec!["later".to_string(), "agent".to_string()]);
    }

    /// A detached hop, a branch deleted since, and a dash-leading name: only
    /// local branches that exist are recorded, read as names, never options.
    #[test]
    fn the_head_reflog_keeps_only_branches_that_exist() {
        let tmp = tempfile::tempdir().unwrap();
        let (repo, wt) = repo_and_worktree(tmp.path());
        git(&wt, &["switch", "--detach"]);
        git(&wt, &["switch", "-c", "gone"]);
        git(&repo, &["update-ref", "refs/heads/-dash", "HEAD"]);
        git(
            &wt,
            &[
                "symbolic-ref",
                "-m",
                "checkout: moving from gone to -dash",
                "HEAD",
                "refs/heads/-dash",
            ],
        );
        git(&wt, &["switch", "agent"]);
        git(&repo, &["branch", "-D", "gone"]);
        let (seen, _) = scan_head_reflog(&wt, long_ago(), None).unwrap();
        assert!(seen.contains(&"-dash".to_string()), "{seen:?}");
        assert!(seen.contains(&"agent".to_string()), "{seen:?}");
        assert!(
            !seen.iter().any(|name| name == "gone" || name == "HEAD"),
            "{seen:?}"
        );
    }

    #[test]
    fn the_reflog_reads_unicode_names_whatever_the_output_encoding() {
        let tmp = tempfile::tempdir().unwrap();
        let (repo, wt) = repo_and_worktree(tmp.path());
        git(&repo, &["config", "i18n.logOutputEncoding", "UTF-16"]);
        git(&wt, &["switch", "-c", "ünïcødé-分支"]);
        let (seen, _) = scan_head_reflog(&wt, long_ago(), None).unwrap();
        assert!(seen.contains(&"ünïcødé-分支".to_string()), "{seen:?}");
    }

    /// Entries from before the agent existed (an adopted worktree's history)
    /// are not the agent's.
    #[test]
    fn the_head_reflog_ignores_switches_before_the_agent_was_born() {
        let tmp = tempfile::tempdir().unwrap();
        let (_repo, wt) = repo_and_worktree(tmp.path());
        git(&wt, &["switch", "-c", "older"]);
        git(&wt, &["switch", "agent"]);
        let born = Utc::now() + chrono::Duration::hours(1);
        let (seen, _) = scan_head_reflog(&wt, born, None).unwrap();
        assert!(seen.is_empty(), "{seen:?}");
    }

    // ── who made a branch ───────────────────────────────────────────────────

    #[test]
    fn a_branch_made_after_the_agent_is_after_and_one_made_before_is_before() {
        let tmp = tempfile::tempdir().unwrap();
        let (repo, _wt) = repo_and_worktree(tmp.path());
        git(&repo, &["branch", "fresh"]);
        assert_eq!(branch_birth(&repo, "fresh", long_ago()), BranchBirth::After);
        let later = Utc::now() + chrono::Duration::hours(1);
        assert_eq!(branch_birth(&repo, "fresh", later), BranchBirth::Before);
        // The very same second proves nothing either way.
        let created = branch_creation_entry(&repo, "fresh").unwrap().unwrap();
        let same = DateTime::from_timestamp(created.unix, 500_000_000).unwrap();
        assert_eq!(branch_birth(&repo, "fresh", same), BranchBirth::Unknown);
    }

    #[test]
    fn a_branch_with_no_creation_entry_is_unknown() {
        let tmp = tempfile::tempdir().unwrap();
        let (repo, _wt) = repo_and_worktree(tmp.path());
        // Plumbing with no message writes an entry that is not a creation.
        git(&repo, &["update-ref", "refs/heads/silent", "HEAD"]);
        assert_eq!(
            branch_birth(&repo, "silent", long_ago()),
            BranchBirth::Unknown
        );

        git(&repo, &["branch", "aged"]);
        git(&repo, &["commit", "--allow-empty", "-m", "next"]);
        git(
            &repo,
            &[
                "update-ref",
                "-m",
                "later move",
                "refs/heads/aged",
                "refs/heads/main",
            ],
        );
        git(
            &repo,
            &["reflog", "delete", "--rewrite", "refs/heads/aged@{1}"],
        );
        assert_eq!(
            branch_birth(&repo, "aged", long_ago()),
            BranchBirth::Unknown
        );
    }

    /// The birth row names a name; the ref under it must be the one dux made.
    /// A dux rename keeps the reflog and so the identity; a different branch
    /// made later under the same name does not.
    #[test]
    fn the_birth_branch_is_duxs_only_while_its_ref_is_the_one_dux_made() {
        let tmp = tempfile::tempdir().unwrap();
        let (repo, _wt) = repo_and_worktree(tmp.path());
        git(&repo, &["branch", "minted"]);
        let identity = branch_creation_entry(&repo, "minted").unwrap().unwrap();
        let born = |name: &str| BranchHistoryEntry {
            name: name.to_string(),
            born_here: true,
            identity: Some(identity.clone()),
            tip: None,
            first_seen_at: None,
            former_names: Vec::new(),
        };
        let origin = |entry: &BranchHistoryEntry| {
            branch_origin(
                &repo,
                entry,
                BranchProvenance::CreatedByDux,
                long_ago(),
                None,
            )
        };
        assert_eq!(origin(&born("minted")), BranchOrigin::Dux);
        git(&repo, &["branch", "-m", "minted", "renamed"]);
        assert_eq!(
            origin(&born("renamed")),
            BranchOrigin::Dux,
            "renamed by dux"
        );
        // Same name, different ref (made a second later, so a new entry).
        std::thread::sleep(std::time::Duration::from_millis(1100));
        git(&repo, &["branch", "minted"]);
        assert_ne!(origin(&born("minted")), BranchOrigin::Dux);
    }

    #[test]
    fn a_legacy_birth_branch_is_duxs_only_while_checked_out_here() {
        let tmp = tempfile::tempdir().unwrap();
        let (repo, _wt) = repo_and_worktree(tmp.path());
        let legacy = birth("agent");
        let origin = |here: Option<&str>| {
            branch_origin(
                &repo,
                &legacy,
                BranchProvenance::CreatedByDux,
                long_ago(),
                here,
            )
        };
        assert_eq!(origin(Some("agent")), BranchOrigin::Dux);
        assert_ne!(origin(Some("elsewhere")), BranchOrigin::Dux);
        assert_ne!(origin(None), BranchOrigin::Dux);
    }

    // ── the plan ────────────────────────────────────────────────────────────

    const A: &str = "1111111111111111111111111111111111111111";
    const B: &str = "2222222222222222222222222222222222222222";

    fn planned(plan: &BranchPlan) -> Vec<(&str, &str)> {
        plan.delete
            .iter()
            .map(|d| (d.branch.name.as_str(), d.branch.oid.as_str()))
            .collect()
    }

    fn kept<'a>(plan: &'a BranchPlan, name: &str) -> Option<&'a KeptBecause> {
        plan.keep
            .iter()
            .find(|keep| keep.name == name)
            .map(|keep| &keep.because)
    }

    fn history() -> Vec<BranchHistoryEntry> {
        vec![birth("born"), entry("cur"), entry("visited")]
    }

    #[test]
    fn both_boxes_ticked_delete_exactly_what_they_pinned() {
        let request = BranchDeleteRequest {
            current: BoxAnswer::Delete(vec![pin("cur", A)]),
            others: BoxAnswer::Delete(vec![pin("born", B)]),
            offered: Vec::new(),
        };
        let plan = plan_branch_removal(
            "cur",
            &history(),
            BranchProvenance::CreatedByDux,
            None,
            &request,
            &[],
        );
        assert_eq!(planned(&plan), vec![("cur", A), ("born", B)]);
        assert_eq!(
            kept(&plan, "visited"),
            Some(&KeptBecause::NotOffered),
            "recorded after the dialog read the list"
        );
        assert_eq!(plan.resolve, Vec::new());
    }

    #[test]
    fn an_unticked_box_keeps_its_branches_and_says_why() {
        let request = BranchDeleteRequest {
            current: BoxAnswer::Delete(vec![pin("cur", A)]),
            others: BoxAnswer::Keep,
            offered: Vec::new(),
        };
        let plan = plan_branch_removal(
            "cur",
            &history(),
            BranchProvenance::CreatedByDux,
            None,
            &request,
            &[],
        );
        assert_eq!(planned(&plan), vec![("cur", A)]);
        assert_eq!(kept(&plan, "born"), Some(&KeptBecause::UserDeclined));
        assert_eq!(kept(&plan, "visited"), Some(&KeptBecause::NotTicked));

        let request = BranchDeleteRequest {
            current: BoxAnswer::Keep,
            others: BoxAnswer::Delete(vec![pin("born", B), pin("visited", A)]),
            offered: Vec::new(),
        };
        let plan = plan_branch_removal(
            "cur",
            &history(),
            BranchProvenance::AttachedExisting,
            None,
            &request,
            &[],
        );
        assert_eq!(planned(&plan), vec![("born", B), ("visited", A)]);
        assert_eq!(kept(&plan, "cur"), Some(&KeptBecause::NotTicked));
    }

    #[test]
    fn an_unasked_delete_leaves_only_the_birth_branch_to_git() {
        let plan = plan_branch_removal(
            "cur",
            &history(),
            BranchProvenance::CreatedByDux,
            None,
            &BranchDeleteRequest::unasked(),
            &[],
        );
        assert_eq!(plan.delete, Vec::new());
        assert_eq!(plan.resolve.len(), 1);
        assert_eq!(plan.resolve[0].name, "born");
        assert_eq!(kept(&plan, "cur"), Some(&KeptBecause::NobodyAsked));
        assert_eq!(kept(&plan, "visited"), Some(&KeptBecause::NobodyAsked));
    }

    #[test]
    fn a_dialog_that_had_not_checked_deletes_nothing() {
        let request = BranchDeleteRequest {
            current: BoxAnswer::NotChecked { failed: false },
            others: BoxAnswer::NotChecked { failed: true },
            offered: Vec::new(),
        };
        let plan = plan_branch_removal(
            "cur",
            &history(),
            BranchProvenance::CreatedByDux,
            None,
            &request,
            &[],
        );
        assert!(plan.delete.is_empty() && plan.resolve.is_empty());
        assert_eq!(
            kept(&plan, "cur"),
            Some(&KeptBecause::NotChecked { failed: false })
        );
        assert_eq!(
            kept(&plan, "born"),
            Some(&KeptBecause::NotChecked { failed: true })
        );
    }

    #[test]
    fn protected_and_unknown_branches_are_never_planned() {
        let mut list = history();
        list.push(entry("main"));
        let request = BranchDeleteRequest {
            current: BoxAnswer::Delete(vec![pin("cur", A)]),
            others: BoxAnswer::Delete(vec![pin("main", A), pin("stranger", B)]),
            offered: Vec::new(),
        };
        let plan = plan_branch_removal(
            "cur",
            &list,
            BranchProvenance::CreatedByDux,
            None,
            &request,
            &["main".to_string()],
        );
        assert_eq!(planned(&plan), vec![("cur", A)]);
        assert_eq!(kept(&plan, "main"), Some(&KeptBecause::Protected));
        assert_eq!(kept(&plan, "stranger"), Some(&KeptBecause::Unrecorded));
    }

    // ── the request ─────────────────────────────────────────────────────────

    fn ticked(branches: Vec<PinnedBranch>) -> BoxWire {
        BoxWire {
            delete: true,
            branches,
            unchecked: None,
            offered: Vec::new(),
        }
    }

    #[test]
    fn a_malformed_request_is_refused_and_never_read_as_an_unpinned_delete() {
        let refused = |answers: BranchAnswersWire| {
            BranchAnswersWire::to_request(Some(&answers), None).unwrap_err()
        };
        refused(BranchAnswersWire {
            current: Some(ticked(vec![pin("cur", "1234abc")])),
            others: None,
        });
        refused(BranchAnswersWire {
            current: Some(ticked(Vec::new())),
            others: None,
        });
        refused(BranchAnswersWire {
            current: Some(ticked(vec![pin("cur", A)])),
            others: Some(ticked(vec![pin("cur", B)])),
        });
        refused(BranchAnswersWire {
            current: None,
            others: Some(ticked(vec![pin("a b", A)])),
        });
        assert!(
            BranchAnswersWire::to_request(Some(&BranchAnswersWire::default()), Some(true)).is_err(),
            "the older answer cannot be combined with the boxes"
        );
        assert_eq!(
            BranchAnswersWire::to_request(
                Some(&BranchAnswersWire {
                    current: Some(ticked(vec![pin("cur", A)])),
                    others: Some(BoxWire::default()),
                }),
                None
            )
            .unwrap(),
            BranchDeleteRequest {
                current: BoxAnswer::Delete(vec![pin("cur", A)]),
                others: BoxAnswer::Keep,
                offered: Vec::new(),
            }
        );
    }

    // ── execution ───────────────────────────────────────────────────────────

    fn delete(name: &str, oid: &str) -> PlannedDelete {
        PlannedDelete {
            role: BranchRole::Other,
            born_here: false,
            branch: pin(name, oid),
            birth_rule: None,
        }
    }

    fn fate_of<'a>(outcomes: &'a [BranchOutcome], name: &str) -> &'a BranchFate {
        &outcomes.iter().find(|o| o.name == name).unwrap().fate
    }

    /// Compare-and-delete: a branch that moved since the dialog is kept, one
    /// already gone is said to be gone, one checked out in another worktree is
    /// refused.
    #[test]
    fn a_branch_is_deleted_only_while_it_points_where_the_dialog_saw_it() {
        let tmp = tempfile::tempdir().unwrap();
        let (repo, wt) = repo_and_worktree(tmp.path());
        git(&repo, &["branch", "still"]);
        git(&repo, &["branch", "moving"]);
        let shown = oid(&repo, "moving");
        git(&repo, &["branch", "gone"]);
        let gone = oid(&repo, "gone");
        git(&repo, &["branch", "-D", "gone"]);
        git(&wt, &["commit", "--allow-empty", "-m", "on agent"]);
        git(
            &repo,
            &["update-ref", "refs/heads/moving", "refs/heads/agent"],
        );
        let resolved = ResolvedPlan {
            delete: vec![
                delete("still", &oid(&repo, "still")),
                delete("moving", &shown),
                delete("gone", &gone),
                delete("agent", &oid(&repo, "agent")),
            ],
            keep: Vec::new(),
        };
        let outcomes = execute_plan(&repo, &resolved);
        assert_eq!(fate_of(&outcomes, "still"), &BranchFate::Deleted);
        assert_eq!(fate_of(&outcomes, "moving"), &BranchFate::Moved);
        assert_eq!(fate_of(&outcomes, "gone"), &BranchFate::AlreadyGone);
        assert!(
            matches!(fate_of(&outcomes, "agent"), BranchFate::Refused { reason } if reason.contains("checked out")),
            "{outcomes:?}"
        );
        assert!(!local_branches(&repo).unwrap().contains("still"));
        assert!(local_branches(&repo).unwrap().contains("moving"));
    }

    #[test]
    fn a_symbolic_ref_is_removed_as_itself_and_its_target_survives() {
        let tmp = tempfile::tempdir().unwrap();
        let (repo, _wt) = repo_and_worktree(tmp.path());
        git(&repo, &["branch", "target"]);
        let at = oid(&repo, "target");
        git(
            &repo,
            &["symbolic-ref", "refs/heads/alias", "refs/heads/target"],
        );
        let resolved = ResolvedPlan {
            delete: vec![delete("alias", &at)],
            keep: Vec::new(),
        };
        let _ = execute_plan(&repo, &resolved);
        assert_eq!(oid(&repo, "target"), at, "the target is untouched");
    }

    #[test]
    fn unpushed_commits_are_counted_from_the_pinned_commit() {
        let tmp = tempfile::tempdir().unwrap();
        let (repo, wt) = repo_and_worktree(tmp.path());
        let pinned = oid(&repo, "agent");
        git(&wt, &["commit", "--allow-empty", "-m", "after the dialog"]);
        let at_pin = crate::git::unpushed_commits_at(&repo, &[pinned.as_str()], &[]).unwrap();
        let by_name = crate::git::unpushed_commit_count(&repo, &["agent"]).unwrap();
        assert_eq!(at_pin.count + 1, by_name.count);
    }

    #[test]
    fn a_left_over_folder_keeps_every_planned_branch_at_its_pin() {
        let tmp = tempfile::tempdir().unwrap();
        let (repo, wt) = repo_and_worktree(tmp.path());
        git(&repo, &["branch", "visited"]);
        let plan = BranchPlan {
            delete: vec![
                PlannedDelete {
                    role: BranchRole::Current,
                    born_here: true,
                    branch: pin("agent", &oid(&repo, "agent")),
                    birth_rule: None,
                },
                delete("visited", A),
            ],
            ..BranchPlan::default()
        };
        // Something the removal cannot delete: a read-only directory inside.
        let stuck = wt.join("stuck");
        std::fs::create_dir_all(stuck.join("inner")).unwrap();
        std::fs::write(stuck.join("inner/f"), "x").unwrap();
        let mut perms = std::fs::metadata(&stuck).unwrap().permissions();
        std::os::unix::fs::PermissionsExt::set_mode(&mut perms, 0o500);
        std::fs::set_permissions(&stuck, perms.clone()).unwrap();
        let result = remove_worktree_with_plan(&repo, &wt, &plan, BranchProvenance::CreatedByDux);
        std::os::unix::fs::PermissionsExt::set_mode(&mut perms, 0o700);
        let _ = std::fs::set_permissions(&stuck, perms);
        let err = result.expect_err("the folder stays");
        let Some(leftover) = err.downcast_ref::<crate::git::LeftoverWorktreeFolder>() else {
            // Running as root: nothing is read-only, so there is no left-over.
            return;
        };
        let names: Vec<(&str, Option<&str>)> = leftover
            .kept_branches
            .iter()
            .map(|kept| (kept.name.as_str(), kept.oid.as_deref()))
            .collect();
        assert!(names.contains(&("visited", Some(A))), "{names:?}");
        assert!(names.iter().any(|(name, _)| *name == "agent"), "{names:?}");
        assert!(local_branches(&repo).unwrap().contains("visited"));
    }

    // ── the offer ───────────────────────────────────────────────────────────

    fn inputs(
        repo: &Path,
        wt: &Path,
        current: &str,
        provenance: BranchProvenance,
        history: Vec<BranchHistoryEntry>,
        protected: &[&str],
    ) -> crate::engine::BranchDeleteInputs {
        crate::engine::BranchDeleteInputs {
            project_path: repo.to_string_lossy().into_owned(),
            branch_name: current.to_string(),
            initial_branch: current.to_string(),
            branch_provenance: provenance,
            worktree_path: wt.to_string_lossy().into_owned(),
            created_at: long_ago(),
            history,
            protected: protected.iter().map(|p| (*p).to_string()).collect(),
            session_id: "s1".to_string(),
            check: None,
            worktree_gone: false,
        }
    }

    #[test]
    fn an_adopted_agents_own_branch_is_offered_as_adopted() {
        let tmp = tempfile::tempdir().unwrap();
        let (repo, wt) = repo_and_worktree(tmp.path());
        let offer = delete_branch_offer(&inputs(
            &repo,
            &wt,
            "agent",
            BranchProvenance::Adopted,
            vec![birth("agent")],
            &[],
        ));
        let current = offer.current.as_ref().expect("the first box");
        assert_eq!(current.origin, BranchOrigin::Adopted);
        assert!(!offer.current_default());
        assert_eq!(offer.protected, Vec::<String>::new());
    }

    /// The branch listing a dialog cannot read is said the way a failed
    /// unpushed count is: one line, never git's multi-line error.
    #[test]
    fn a_branch_listing_that_cannot_be_read_is_said_in_one_line() {
        let tmp = tempfile::tempdir().unwrap();
        let (_repo, wt) = repo_and_worktree(tmp.path());
        let not_a_repo = tmp.path().join("not-a-repo");
        std::fs::create_dir(&not_a_repo).unwrap();
        let offer = delete_branch_offer(&inputs(
            &not_a_repo,
            &wt,
            "agent",
            BranchProvenance::CreatedByDux,
            vec![birth("agent")],
            &[],
        ));
        let reason = offer
            .current_unpushed
            .as_ref()
            .expect_err("the branches cannot be listed");
        let expected = local_branches(&not_a_repo)
            .map(|_| String::new())
            .expect_err("the folder is not a repository");
        assert_eq!(
            *reason,
            crate::git::unpushed_count_failure_reason(&expected),
            "the reason is the one a failed count gives"
        );
        assert!(!reason.contains('\n'), "in one line: {reason}");
    }

    /// A worktree whose only work is an untracked file: the branch check is
    /// rightly clean (no commit is unpushed), and the offer must still say
    /// that removing the worktree deletes that file, since
    /// `git worktree remove --force` takes it with the folder.
    #[test]
    fn the_offer_counts_an_untracked_file_the_worktree_removal_would_delete() {
        let tmp = tempfile::tempdir().unwrap();
        let (repo, wt) = repo_and_worktree(tmp.path());
        git(&repo, &["update-ref", "refs/remotes/origin/agent", "HEAD"]);
        std::fs::write(wt.join("RELEASE_NOTES.md"), "draft").unwrap();
        let offer = delete_branch_offer(&inputs(
            &repo,
            &wt,
            "agent",
            BranchProvenance::CreatedByDux,
            vec![birth("agent")],
            &[],
        ));
        assert_eq!(offer.current_unpushed.as_ref().map(|c| c.count), Ok(0));
        assert_eq!(offer.uncommitted_files, Ok(1));
        let warning = crate::delete_agent_prose::worktree_files_prose(
            "check-fable",
            &offer.uncommitted_files,
        )
        .expect("a warning");
        assert_eq!(
            warning.plain(),
            "1 file in check-fable isn't committed and will be deleted."
        );
    }

    #[test]
    fn the_offer_counts_no_files_for_a_missing_worktree() {
        let tmp = tempfile::tempdir().unwrap();
        let (repo, wt) = repo_and_worktree(tmp.path());
        std::fs::remove_dir_all(&wt).unwrap();
        let offer = delete_branch_offer(&inputs(
            &repo,
            &wt,
            "agent",
            BranchProvenance::CreatedByDux,
            vec![birth("agent")],
            &[],
        ));
        assert_eq!(offer.uncommitted_files, Ok(0));
    }

    #[test]
    fn the_projects_own_branch_is_named_as_protected() {
        let tmp = tempfile::tempdir().unwrap();
        let (repo, wt) = repo_and_worktree(tmp.path());
        let offer = delete_branch_offer(&inputs(
            &repo,
            &wt,
            "agent",
            BranchProvenance::CreatedByDux,
            vec![birth("agent"), entry("main")],
            &["main"],
        ));
        assert_eq!(offer.protected, vec!["main".to_string()]);
        assert!(offer.others.is_empty(), "{:?}", offer.others);
        assert!(offer.current.is_some());
    }

    #[test]
    fn a_different_branch_under_a_recorded_name_is_not_offered() {
        let tmp = tempfile::tempdir().unwrap();
        let (repo, wt) = repo_and_worktree(tmp.path());
        git(&repo, &["branch", "spike"]);
        let recorded = branch_creation_entry(&repo, "spike").unwrap().unwrap();
        git(&repo, &["branch", "-D", "spike"]);
        std::thread::sleep(std::time::Duration::from_millis(1100));
        git(&wt, &["commit", "--allow-empty", "-m", "elsewhere"]);
        git(&repo, &["branch", "spike", "refs/heads/agent"]);
        let spike = BranchHistoryEntry {
            identity: Some(recorded.clone()),
            ..entry("spike")
        };
        let offer = delete_branch_offer(&inputs(
            &repo,
            &wt,
            "agent",
            BranchProvenance::CreatedByDux,
            vec![birth("agent"), spike],
            &[],
        ));
        assert!(offer.others.is_empty(), "{:?}", offer.others);

        let plan = BranchPlan {
            keep: vec![PlannedKeep {
                role: BranchRole::Other,
                name: "spike".to_string(),
                because: KeptBecause::NotOffered,
                identity: Some(recorded),
                tip: None,
            }],
            ..BranchPlan::default()
        };
        let resolved = resolve_plan(&repo, &wt, &plan);
        assert_eq!(
            resolved.keep,
            vec![(
                BranchRole::Other,
                "spike".to_string(),
                KeptBecause::Replaced
            )]
        );
    }

    /// A dux-made birth branch whose reflog git expired is still dux's while
    /// the agent's worktree has it checked out and still holds the commit dux
    /// made it at; anywhere else it cannot be proven.
    #[test]
    fn an_expired_reflog_does_not_unmake_the_birth_branch() {
        let tmp = tempfile::tempdir().unwrap();
        let (repo, wt) = repo_and_worktree(tmp.path());
        let identity = branch_creation_entry(&repo, "agent").unwrap().unwrap();
        git(&wt, &["commit", "--allow-empty", "-m", "work"]);
        git(
            &repo,
            &["reflog", "expire", "--expire=all", "refs/heads/agent"],
        );
        assert_eq!(branch_creation_entry(&repo, "agent").unwrap(), None);
        let born = BranchHistoryEntry {
            tip: Some(identity.oid.clone()),
            identity: Some(identity),
            ..birth("agent")
        };
        assert!(birth_is_duxs(&repo, &born, Some("agent"), None));
        assert!(!birth_is_duxs(&repo, &born, Some("other"), None));
        // With no tip recorded, the commit the branch was made at proves
        // nothing: it is in almost every branch.
        let untipped = BranchHistoryEntry { tip: None, ..born };
        assert!(!birth_is_duxs(&repo, &untipped, Some("agent"), None));
        assert_eq!(sameness(&repo, &untipped), SameBranch::Unconfirmed);
    }

    /// A birth row's tip is the commit the branch was made at, which a
    /// different branch of the same name made from main also descends from:
    /// once the reflog is gone and the agent has switched away, nothing proves
    /// the name is still dux's, so it is neither offered as dux's nor deleted
    /// unasked.
    #[test]
    fn a_recreated_birth_name_off_the_agents_worktree_is_not_duxs() {
        let tmp = tempfile::tempdir().unwrap();
        let (repo, wt) = repo_and_worktree(tmp.path());
        let identity = branch_creation_entry(&repo, "agent").unwrap().unwrap();
        git(&wt, &["switch", "-c", "elsewhere"]);
        git(&repo, &["branch", "-D", "agent"]);
        git(
            &repo,
            &["update-ref", "refs/heads/agent", "refs/heads/main"],
        );
        git(
            &repo,
            &["reflog", "expire", "--expire=all", "refs/heads/agent"],
        );
        assert_eq!(branch_creation_entry(&repo, "agent").unwrap(), None);
        let born = BranchHistoryEntry {
            tip: Some(identity.oid.clone()),
            identity: Some(identity),
            ..birth("agent")
        };
        assert!(!birth_is_duxs(
            &repo,
            &born,
            Some("elsewhere"),
            Some(long_ago())
        ));
        assert_ne!(
            branch_origin(
                &repo,
                &born,
                BranchProvenance::CreatedByDux,
                long_ago(),
                Some("elsewhere"),
            ),
            BranchOrigin::Dux
        );
        let plan = plan_branch_removal(
            "elsewhere",
            &[born, entry("elsewhere")],
            BranchProvenance::CreatedByDux,
            Some(long_ago()),
            &BranchDeleteRequest::unasked(),
            &[],
        );
        let resolved = resolve_plan(&repo, &wt, &plan);
        assert!(
            !resolved.delete.iter().any(|d| d.branch.name == "agent"),
            "{resolved:?}"
        );
        assert_eq!(oid(&repo, "agent"), oid(&repo, "main"));
    }

    #[test]
    fn a_row_without_an_identity_is_held_to_its_recorded_tip() {
        let tmp = tempfile::tempdir().unwrap();
        let (repo, wt) = repo_and_worktree(tmp.path());
        let tip = oid(&repo, "agent");
        git(&wt, &["commit", "--allow-empty", "-m", "on top"]);
        let tipped = BranchHistoryEntry {
            tip: Some(tip),
            ..entry("agent")
        };
        assert_eq!(sameness(&repo, &tipped), SameBranch::Yes);
        git(
            &repo,
            &["update-ref", "refs/heads/elsewhere", "refs/heads/agent~1"],
        );
        git(&wt, &["commit", "--allow-empty", "-m", "more"]);
        let moved = BranchHistoryEntry {
            tip: Some(oid(&repo, "agent")),
            ..entry("elsewhere")
        };
        assert_eq!(sameness(&repo, &moved), SameBranch::Unconfirmed);
        assert_eq!(sameness(&repo, &entry("elsewhere")), SameBranch::Yes);
    }

    /// The current branch is checked out in the agent's own worktree: an
    /// unticked one keeps its box's reason, whatever its recorded identity.
    #[test]
    fn the_current_branch_keeps_its_box_reason() {
        let tmp = tempfile::tempdir().unwrap();
        let (repo, wt) = repo_and_worktree(tmp.path());
        let plan = BranchPlan {
            keep: vec![PlannedKeep {
                role: BranchRole::Current,
                name: "agent".to_string(),
                because: KeptBecause::NotTicked,
                identity: Some(BranchIdentity {
                    unix: 1,
                    oid: "c".repeat(40),
                }),
                tip: None,
            }],
            ..BranchPlan::default()
        };
        assert_eq!(
            resolve_plan(&repo, &wt, &plan).keep,
            vec![(
                BranchRole::Current,
                "agent".to_string(),
                KeptBecause::NotTicked
            )]
        );
    }

    #[test]
    fn a_legacy_birth_branch_made_with_the_agent_is_duxs() {
        let tmp = tempfile::tempdir().unwrap();
        let (repo, _wt) = repo_and_worktree(tmp.path());
        let made = branch_creation_entry(&repo, "agent").unwrap().unwrap();
        let born_with = DateTime::from_timestamp(made.unix + 1, 0).unwrap();
        assert!(birth_is_duxs(&repo, &birth("agent"), None, Some(born_with)));
        let long_after = DateTime::from_timestamp(made.unix + 3600, 0).unwrap();
        assert!(!birth_is_duxs(
            &repo,
            &birth("agent"),
            None,
            Some(long_after)
        ));
    }

    #[test]
    fn a_box_does_not_count_commits_another_branch_keeps() {
        let tmp = tempfile::tempdir().unwrap();
        let (repo, wt) = repo_and_worktree(tmp.path());
        git(&wt, &["commit", "--allow-empty", "-m", "shared"]);
        git(&repo, &["branch", "keeper", "refs/heads/agent"]);
        git(&wt, &["commit", "--allow-empty", "-m", "only here"]);
        let tip = oid(&repo, "agent");
        let alone = crate::git::unpushed_commits_at(&repo, &[tip.as_str()], &[]).unwrap();
        let kept = crate::git::unpushed_commits_at(&repo, &[tip.as_str()], &["keeper"]).unwrap();
        assert_eq!((alone.count, kept.count), (3, 1));
    }

    /// A pin is matched by name whichever box carried it, so a branch the
    /// worktree switched off mid-dialog is still deleted as ticked, and a pin
    /// for a branch the agent never had is kept and named.
    #[test]
    fn pins_are_matched_by_name_and_an_unrecorded_one_is_reported() {
        let request = BranchDeleteRequest {
            current: BoxAnswer::Delete(vec![pin("visited", A)]),
            others: BoxAnswer::Delete(vec![pin("stranger", B)]),
            offered: Vec::new(),
        };
        let plan = plan_branch_removal(
            "cur",
            &history(),
            BranchProvenance::CreatedByDux,
            None,
            &request,
            &[],
        );
        assert_eq!(planned(&plan), vec![("visited", A)]);
        assert_eq!(kept(&plan, "stranger"), Some(&KeptBecause::Unrecorded));
        assert_eq!(kept(&plan, "cur"), Some(&KeptBecause::NotOffered));
    }

    #[test]
    fn a_box_the_dialog_did_not_show_deletes_nothing() {
        let request = BranchDeleteRequest {
            current: BoxAnswer::Keep,
            others: BoxAnswer::NotOffered,
            offered: Vec::new(),
        };
        let plan = plan_branch_removal(
            "cur",
            &history(),
            BranchProvenance::CreatedByDux,
            None,
            &request,
            &[],
        );
        assert_eq!(plan.delete, Vec::new());
        assert_eq!(plan.resolve, Vec::new());
        assert_eq!(kept(&plan, "born"), Some(&KeptBecause::NotOffered));
    }

    /// An older dux reading the pending row deletes no more than the plan:
    /// it is told yes only when the plan deletes exactly the two branches its
    /// own yes would.
    #[test]
    fn the_older_answer_is_yes_only_for_exactly_its_own_two_branches() {
        let managed = crate::model::ManagedWorkspace {
            project_id: "p".to_string(),
            project_path: None,
            source_branch: "main".to_string(),
            branch_name: "cur".to_string(),
            initial_branch: "born".to_string(),
            branch_provenance: BranchProvenance::CreatedByDux,
            worktree_path: "/wt".to_string(),
        };
        let plan = |names: &[&str]| BranchPlan {
            delete: names.iter().map(|name| delete(name, A)).collect(),
            ..BranchPlan::default()
        };
        assert!(plan(&["born", "cur"]).old_rule_answer(&managed));
        assert!(!plan(&["cur"]).old_rule_answer(&managed));
        assert!(!plan(&["born", "cur", "visited"]).old_rule_answer(&managed));
        assert!(!BranchPlan::default().old_rule_answer(&managed));
    }

    /// A dux-made `born` with three commits of its own, and `drifted` made on
    /// top of it with one more: ticking only one box loses only what no
    /// branch that stays holds, and ticking both loses all four, which the two
    /// counts apart would hide.
    #[test]
    fn each_tick_state_counts_exactly_what_its_delete_loses() {
        let tmp = tempfile::tempdir().unwrap();
        let (repo, wt) = repo_and_worktree(tmp.path());
        for n in 0..3 {
            git(
                &wt,
                &["commit", "--allow-empty", "-m", &format!("born {n}")],
            );
        }
        git(&wt, &["switch", "-c", "drifted"]);
        git(&wt, &["commit", "--allow-empty", "-m", "drifted"]);
        let identity = branch_creation_entry(&repo, "agent").unwrap();
        let born = BranchHistoryEntry {
            identity,
            ..birth("agent")
        };
        let offer = delete_branch_offer(&inputs(
            &repo,
            &wt,
            "drifted",
            BranchProvenance::CreatedByDux,
            vec![born, entry("drifted")],
            &[],
        ));
        let count =
            |answer: &Result<crate::git::UnpushedCommits, String>| answer.as_ref().unwrap().count;
        assert_eq!(
            (
                count(&offer.current_unpushed),
                count(&offer.others_unpushed),
                count(&offer.both_unpushed)
            ),
            (1, 0, 4)
        );
        let (deleted, lost) = offer
            .lost(
                crate::delete_agent_prose::BoxState::Ticked,
                crate::delete_agent_prose::BoxState::Ticked,
            )
            .unwrap();
        assert_eq!(deleted, vec!["drifted", "agent"]);
        assert_eq!(count(lost), 4);
        assert_eq!(
            offer.lost(
                crate::delete_agent_prose::BoxState::Unticked,
                crate::delete_agent_prose::BoxState::Unticked
            ),
            None
        );
    }

    /// A different branch put under a recorded name by plumbing has no
    /// creation entry, and the base commit every branch holds is no proof it
    /// is the same branch: it is not offered, and a delete says dux cannot
    /// confirm it.
    #[test]
    fn a_branch_whose_reflog_cannot_say_is_not_taken_on_a_shared_commit() {
        let tmp = tempfile::tempdir().unwrap();
        let (repo, wt) = repo_and_worktree(tmp.path());
        git(&wt, &["commit", "--allow-empty", "-m", "on agent"]);
        git(&repo, &["branch", "spike", "refs/heads/agent"]);
        let recorded = branch_creation_entry(&repo, "spike").unwrap().unwrap();
        let tip = oid(&repo, "spike");
        git(&repo, &["branch", "-D", "spike"]);
        // Plumbing with no message: no creation entry, and a tip that does not
        // descend from the recorded one, though both hold the base commit.
        git(
            &repo,
            &["update-ref", "refs/heads/spike", "refs/heads/main"],
        );
        let spike = BranchHistoryEntry {
            identity: Some(recorded),
            tip: Some(tip),
            ..entry("spike")
        };
        assert_eq!(sameness(&repo, &spike), SameBranch::Unconfirmed);
        let offer = delete_branch_offer(&inputs(
            &repo,
            &wt,
            "agent",
            BranchProvenance::CreatedByDux,
            vec![birth("agent"), spike.clone()],
            &[],
        ));
        assert!(offer.others.is_empty(), "{:?}", offer.others);
        let plan = BranchPlan {
            keep: vec![PlannedKeep {
                role: BranchRole::Other,
                name: "spike".to_string(),
                because: KeptBecause::NotOffered,
                identity: spike.identity,
                tip: spike.tip,
            }],
            ..BranchPlan::default()
        };
        assert_eq!(
            resolve_plan(&repo, &wt, &plan).keep,
            vec![(
                BranchRole::Other,
                "spike".to_string(),
                KeptBecause::Unconfirmed
            )]
        );
    }

    /// Overwrite the loose object of `oid` so git cannot read it.
    fn corrupt_object(repo: &Path, oid: &str) {
        let object = repo.join(".git/objects").join(&oid[..2]).join(&oid[2..]);
        let mut permissions = std::fs::metadata(&object).unwrap().permissions();
        std::os::unix::fs::PermissionsExt::set_mode(&mut permissions, 0o644);
        std::fs::set_permissions(&object, permissions).unwrap();
        std::fs::write(&object, "not an object").unwrap();
    }

    /// The agent's birth branch dux made, decided at the removal by its
    /// recorded identity and tip.
    fn duxs_birth(name: &str, identity: BranchIdentity, tip: &str) -> BranchPlan {
        BranchPlan {
            resolve: vec![ResolveAtRemoval {
                role: BranchRole::Current,
                born_here: true,
                name: name.to_string(),
                rule: ResolveRule::DuxsBirth {
                    provenance: BranchProvenance::CreatedByDux.as_str().to_string(),
                    identity: Some(identity),
                    agent_created_at: Some(long_ago()),
                    tip: Some(tip.to_string()),
                },
            }],
            ..BranchPlan::default()
        }
    }

    /// With its reflog gone, the birth branch is dux's only if it still
    /// descends from its recorded tip; when git cannot read that commit, dux
    /// cannot tell, and says so rather than keeping the branch as not its own.
    #[test]
    fn a_recorded_tip_git_cannot_read_leaves_the_birth_branch_in_doubt() {
        let tmp = tempfile::tempdir().unwrap();
        let (repo, wt) = repo_and_worktree(tmp.path());
        let identity = branch_creation_entry(&repo, "agent").unwrap().unwrap();
        git(&wt, &["commit", "--allow-empty", "-m", "seen"]);
        let tip = oid(&repo, "agent");
        git(&wt, &["commit", "--allow-empty", "-m", "after"]);
        std::fs::remove_file(repo.join(".git/logs/refs/heads/agent")).unwrap();
        let plan = duxs_birth("agent", identity, &tip);
        assert!(
            resolve_plan_checked(&repo, &wt, &plan).1.is_none(),
            "a readable tip leaves no doubt"
        );
        corrupt_object(&repo, &tip);

        assert!(descends_from_checked(&repo, "agent", &tip).is_err());
        let (resolved, doubt) = resolve_plan_checked(&repo, &wt, &plan);
        assert!(doubt.is_some(), "{resolved:?}");
    }

    /// A recorded tip git no longer has is no proof, and no doubt either.
    #[test]
    fn a_recorded_tip_git_does_not_have_is_an_answer_of_no() {
        let tmp = tempfile::tempdir().unwrap();
        let (repo, _wt) = repo_and_worktree(tmp.path());
        let missing = "0123456789012345678901234567890123456789";
        assert!(!descends_from_checked(&repo, "agent", missing).unwrap());
    }

    /// When git cannot say where a branch left to the removal points, dux
    /// cannot tell whether it goes, and says so.
    #[test]
    fn a_branch_git_cannot_resolve_leaves_the_plan_in_doubt() {
        let tmp = tempfile::tempdir().unwrap();
        let (repo, wt) = repo_and_worktree(tmp.path());
        let plan = BranchPlan {
            resolve: vec![ResolveAtRemoval {
                role: BranchRole::Current,
                born_here: true,
                name: "agent".to_string(),
                rule: ResolveRule::Legacy,
            }],
            ..BranchPlan::default()
        };
        assert!(resolve_plan_checked(&repo, &wt, &plan).1.is_none());
        std::fs::write(repo.join(".git/packed-refs"), "not a ref\n").unwrap();

        let (resolved, doubt) = resolve_plan_checked(&repo, &wt, &plan);
        assert!(doubt.is_some(), "{resolved:?}");
        assert_eq!(
            resolved.keep,
            vec![(
                BranchRole::Current,
                "agent".to_string(),
                KeptBecause::Unverifiable
            )]
        );
    }

    /// A legacy birth branch made minutes before the agent's record (a big
    /// checkout in between) is dux's; one made after the record never is.
    #[test]
    fn the_legacy_window_reaches_back_minutes_and_never_forward() {
        let tmp = tempfile::tempdir().unwrap();
        let (repo, _wt) = repo_and_worktree(tmp.path());
        let made = branch_creation_entry(&repo, "agent").unwrap().unwrap();
        let minutes_later = DateTime::from_timestamp(made.unix + 300, 0).unwrap();
        assert!(birth_is_duxs(
            &repo,
            &birth("agent"),
            None,
            Some(minutes_later)
        ));
        let at_the_edge = DateTime::from_timestamp(made.unix + 600, 0).unwrap();
        assert!(birth_is_duxs(
            &repo,
            &birth("agent"),
            None,
            Some(at_the_edge)
        ));
        let past_the_edge = DateTime::from_timestamp(made.unix + 601, 0).unwrap();
        assert!(!birth_is_duxs(
            &repo,
            &birth("agent"),
            None,
            Some(past_the_edge)
        ));
        let before_it = DateTime::from_timestamp(made.unix - 60, 0).unwrap();
        assert!(!birth_is_duxs(
            &repo,
            &birth("agent"),
            None,
            Some(before_it)
        ));
    }

    /// A branch the second box showed and the user left unticked, which the
    /// worktree switched onto before the delete, is reported as unticked,
    /// not as one the dialog did not offer.
    #[test]
    fn a_branch_keeps_the_reason_of_the_box_that_showed_it() {
        let request = BranchDeleteRequest {
            current: BoxAnswer::Delete(vec![pin("born", A)]),
            others: BoxAnswer::Keep,
            offered: vec![
                (BranchRole::Current, "born".to_string()),
                (BranchRole::Other, "cur".to_string()),
            ],
        };
        let plan = plan_branch_removal(
            "cur",
            &history(),
            BranchProvenance::CreatedByDux,
            None,
            &request,
            &[],
        );
        assert_eq!(planned(&plan), vec![("born", A)]);
        assert_eq!(kept(&plan, "cur"), Some(&KeptBecause::NotTicked));
    }

    // ── the message ─────────────────────────────────────────────────────────

    #[test]
    fn the_message_names_each_branch_with_its_own_fate() {
        let outcome = |role, name: &str, fate| BranchOutcome {
            role,
            name: name.to_string(),
            fate,
        };
        let note = branch_outcomes_note(&[
            outcome(
                BranchRole::Current,
                "cur",
                BranchFate::Kept(KeptBecause::NobodyAsked),
            ),
            outcome(BranchRole::Other, "a", BranchFate::Deleted),
            outcome(BranchRole::Other, "b", BranchFate::Deleted),
            outcome(BranchRole::Other, "c", BranchFate::Moved),
            outcome(
                BranchRole::Other,
                "d",
                BranchFate::Kept(KeptBecause::NotDuxs {
                    provenance: "attached".to_string(),
                }),
            ),
        ])
        .unwrap()
        .to_string();
        assert_eq!(
            note,
            "Its branch \"cur\" was kept: this agent was on it, but nobody was asked whether to \
             delete it. Also deleted \"a\" and \"b\", the other branches the agent was on. \"c\" \
             was kept because it moved after you were shown it; what is on it now is not what \
             the dialog counted. \"d\" existed before this agent and was kept. Delete any of \
             them yourself with git branch -D 'cur', git branch -D 'c' or git branch -D 'd' if \
             you no longer need them."
        );
    }
}
