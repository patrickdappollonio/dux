//! The one registry of operations in flight on a working copy, keyed by its path:
//! a removal waits for the operations in its folder, refuses new ones, and a second joins it.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use crate::engine::{InFlightKey, RemovedBranches};
use crate::folder_wait::LockedQuietly;

/// What is holding a worktree. Each kind names itself in the sentence a waiting
/// removal shows, so the user is told what dux is waiting for.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq, PartialOrd, Ord)]
pub enum WorktreeOpKind {
    /// A pull.
    Pull,
    /// A commit.
    Commit,
    /// A push.
    Push,
    /// A branch rename.
    BranchRename,
    /// The working copy being recreated.
    RecreateWorkingCopy,
    /// An agent being created in it.
    CreateAgent,
    /// Its startup command.
    StartupCommand,
    /// A save from the editor.
    EditorWrite,
    /// A file upload.
    Upload,
    /// A change to its files from the changes pane.
    GitChange,
    /// A project being added there.
    AddProject,
    /// A repository being cloned there.
    CloneRepository,
}

impl WorktreeOpKind {
    /// The noun phrase a waiting status uses: "waiting for {this} to finish".
    pub fn phrase(self) -> &'static str {
        match self {
            Self::Pull => "a pull",
            Self::Commit => "a commit",
            Self::Push => "a push",
            Self::BranchRename => "a branch rename",
            Self::RecreateWorkingCopy => "the working copy being recreated",
            Self::CreateAgent => "an agent being created in it",
            Self::StartupCommand => "its startup command",
            Self::EditorWrite => "a save from the editor",
            Self::Upload => "a file upload",
            Self::GitChange => "a change to its files from the changes pane",
            Self::AddProject => "a project being added there",
            Self::CloneRepository => "a repository being cloned there",
        }
    }
}

/// "a pull and a push", in a stable order, each kind once.
pub(crate) fn describe_holders(kinds: &[WorktreeOpKind]) -> String {
    let mut kinds = kinds.to_vec();
    kinds.sort();
    kinds.dedup();
    let phrases: Vec<&str> = kinds.iter().map(|kind| kind.phrase()).collect();
    match phrases.as_slice() {
        [] => "nothing".to_string(),
        [one] => (*one).to_string(),
        [init @ .., last] => format!("{} and {last}", init.join(", ")),
    }
}

/// Who owns a hold that is not an RAII guard: a hold the engine takes on the
/// engine thread and releases when the operation's completion event lands.
#[derive(Clone, Debug, Eq, Hash, PartialEq)]
pub enum HoldOwner {
    /// Released by `Engine::clear_in_flight` for this key, so every completion
    /// path that already clears the in-flight key releases the hold too.
    InFlight(InFlightKey),
    /// An agent being created, by the id of its create op. Released when the
    /// create's launch reports back, either way.
    CreateOp(String),
}

/// A new operation was refused because the folder is being removed, or a
/// delete or move of it is running.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct HoldRefused {
    /// The folder the refused operation wanted.
    pub path: PathBuf,
    /// `None` for a worktree removal; for a destructive file operation, what
    /// it is ("an editor delete or move").
    pub by: Option<&'static str>,
}

impl HoldRefused {
    /// The refusal sentence, naming the folder and what dux did not do; each
    /// caller says what it was asked to do.
    pub fn sentence(&self, what: &str) -> crate::status_text::StatusText {
        match self.by {
            None => crate::status_text![
                "dux is removing the worktree at ",
                n(crate::home_path::shorten_home(&self.path)),
                format!(
                    ", so it did not {what}. The agent that owned it was deleted; nothing \
                     new can start in that folder while it goes."
                )
            ],
            Some(by) => crate::status_text![
                capitalize(by),
                " of ",
                n(crate::home_path::shorten_home(&self.path)),
                format!(" is running, so dux did not {what}. Try again once it has finished.")
            ],
        }
    }
}

impl std::fmt::Display for HoldRefused {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self.by {
            None => write!(
                f,
                "dux is removing the worktree at {}, so nothing new can start in it",
                crate::home_path::shorten_home(&self.path)
            ),
            Some(by) => write!(
                f,
                "{by} of {} is running, so nothing new can start in it",
                crate::home_path::shorten_home(&self.path)
            ),
        }
    }
}

/// `text` with its first letter in upper case.
fn capitalize(text: &str) -> String {
    let mut chars = text.chars();
    match chars.next() {
        Some(first) => first.to_uppercase().chain(chars).collect(),
        None => String::new(),
    }
}

impl std::error::Error for HoldRefused {}

/// What older removal or destructive claim overlapped a newer destructive claim
/// after its wait expired.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum OverlappingOperation {
    /// An older worktree removal covering a different path.
    Removal(PathBuf),
    /// An older destructive file operation; `path` is `None` when it is the same
    /// path as the refused claim so sentences never name that path twice.
    Destructive {
        /// What the older operation is ("a changes-pane delete", etc.).
        by: &'static str,
        /// The overlapping path when it differs from the refused claim's path.
        path: Option<PathBuf>,
    },
    /// The overlap cleared right as the wait expired, so no holder could be named.
    Other,
}

/// Why a destructive claim on a folder was refused.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ClaimRefused {
    /// A removal or destructive operation covers the claimed path or an ancestor.
    CoveredByRemoval {
        /// What is running, or `None` for a worktree removal.
        by: Option<&'static str>,
        /// The covering path when it differs from the claimed path; `None` when
        /// they name the same folder so sentences never repeat it.
        covering: Option<PathBuf>,
    },
    /// Active operations are running inside the claimed folder.
    HoldersRunning {
        /// Human description of the active holders.
        holders: String,
    },
    /// An overlapping older removal or destructive claim outlasted `wait`.
    OverlappingWaitExpired {
        /// What is still running.
        overlap: OverlappingOperation,
        /// How long the claim waited.
        wait: Duration,
    },
}

impl ClaimRefused {
    /// The refusal sentence for a destructive operation `what` on `target`,
    /// carrying every named path as a chip, naming no path twice, and appending
    /// a next-step instruction once from the variant.
    pub fn prose(&self, what: &str, target: &Path) -> crate::prose::Prose {
        let mut prose = crate::prose::Prose::new()
            .text(format!("Could not {what} "))
            .name(crate::home_path::shorten_home(target))
            .text(": ");
        match self {
            Self::CoveredByRemoval {
                by: None,
                covering: None,
            } => {
                prose.push_text("dux is already removing it. Try again once it has finished.");
            }
            Self::CoveredByRemoval {
                by: None,
                covering: Some(cov),
            } => {
                prose.push_text("dux is removing the worktree at ");
                prose.push_name(crate::home_path::shorten_home(cov));
                prose.push_text(". Try again once it has finished.");
            }
            Self::CoveredByRemoval {
                by: Some(by),
                covering: None,
            } => {
                prose.push_text(format!(
                    "{by} is already running on it. Try again once it has finished."
                ));
            }
            Self::CoveredByRemoval {
                by: Some(by),
                covering: Some(cov),
            } => {
                prose.push_text(format!("{by} of "));
                prose.push_name(crate::home_path::shorten_home(cov));
                prose.push_text(" is running. Try again once it has finished.");
            }
            Self::HoldersRunning { holders } => {
                prose.push_text(format!(
                    "{holders} is running in it. Try again once it has finished."
                ));
            }
            Self::OverlappingWaitExpired { overlap, wait } => {
                let secs = wait.as_secs();
                match overlap {
                    OverlappingOperation::Removal(path) => {
                        prose.push_text("dux is still removing the worktree at ");
                        prose.push_name(crate::home_path::shorten_home(path));
                        prose.push_text(format!(
                            " after {secs} seconds; try again once it has finished."
                        ));
                    }
                    OverlappingOperation::Destructive { by, path: None } => {
                        prose.push_text(format!(
                            "{by} is still running on it after {secs} seconds; try again once it \
                             has finished."
                        ));
                    }
                    OverlappingOperation::Destructive {
                        by,
                        path: Some(path),
                    } => {
                        prose.push_text(format!("{by} of "));
                        prose.push_name(crate::home_path::shorten_home(path));
                        prose.push_text(format!(
                            " is still running after {secs} seconds; try again once it has \
                             finished."
                        ));
                    }
                    OverlappingOperation::Other => {
                        prose.push_text(format!(
                            "another delete or removal there is still running after {secs} \
                             seconds; try again once it has finished."
                        ));
                    }
                }
            }
        }
        prose
    }
}

impl std::fmt::Display for ClaimRefused {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::CoveredByRemoval {
                by: None,
                covering: None,
            } => f.write_str("dux is already removing it"),
            Self::CoveredByRemoval {
                by: None,
                covering: Some(cov),
            } => write!(
                f,
                "dux is removing the worktree at {}",
                crate::home_path::shorten_home(cov)
            ),
            Self::CoveredByRemoval {
                by: Some(by),
                covering: None,
            } => write!(f, "{by} is already running on it"),
            Self::CoveredByRemoval {
                by: Some(by),
                covering: Some(cov),
            } => write!(
                f,
                "{by} of {} is running",
                crate::home_path::shorten_home(cov)
            ),
            Self::HoldersRunning { holders } => write!(f, "{holders} is running in it"),
            Self::OverlappingWaitExpired { overlap, wait } => {
                let secs = wait.as_secs();
                match overlap {
                    OverlappingOperation::Removal(path) => write!(
                        f,
                        "dux is still removing the worktree at {} after {secs} seconds; try again \
                         once it has finished",
                        crate::home_path::shorten_home(path)
                    ),
                    OverlappingOperation::Destructive { by, path: None } => write!(
                        f,
                        "{by} is still running on it after {secs} seconds; try again once it has \
                         finished"
                    ),
                    OverlappingOperation::Destructive {
                        by,
                        path: Some(path),
                    } => write!(
                        f,
                        "{by} of {} is still running after {secs} seconds; try again once it has \
                         finished",
                        crate::home_path::shorten_home(path)
                    ),
                    OverlappingOperation::Other => write!(
                        f,
                        "another delete or removal there is still running after {secs} seconds; \
                         try again once it has finished"
                    ),
                }
            }
        }
    }
}

impl std::error::Error for ClaimRefused {}

/// What a finished removal reports to the removals that joined it.
pub(crate) type RemovalResult = Result<RemovedBranches, crate::status_text::StatusText>;

/// The shared slot a leading removal writes its outcome into and every joiner
/// waits on.
#[derive(Default)]
struct OutcomeSlot {
    outcome: Mutex<Option<RemovalResult>>,
    ready: Condvar,
}

struct Removal {
    id: u64,
    slot: Arc<OutcomeSlot>,
    /// Renames recorded while this removal was pending: old name to new name.
    renames: Vec<(String, String)>,
}

/// A path as the registry compares it: every spelling (see [`spellings`]), or
/// without the canonical one for a destructive claim on a link.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Spelled {
    lexical: PathBuf,
    canonical: PathBuf,
    written: PathBuf,
    lexical_only: bool,
}

impl Spelled {
    fn of(path: &Path) -> Self {
        let (lexical, canonical) = crate::folder_wait::lexical_and_real(path);
        Self {
            lexical,
            canonical,
            written: path.components().collect(),
            lexical_only: false,
        }
    }

    /// The forms this path is compared under: as it was registered, and as dux
    /// has learned since, for a path registered before any look at it.
    fn forms(&self) -> Vec<PathBuf> {
        let _quiet = crate::folder_wait::ask_nothing();
        let (lexical, canonical) = crate::folder_wait::lexical_and_real(&self.written);
        let mut forms = vec![self.lexical.clone(), self.written.clone(), lexical];
        if !self.lexical_only {
            forms.extend([self.canonical.clone(), canonical]);
        }
        forms.sort();
        forms.dedup();
        forms
    }

    /// THE registry comparison, the same rule as [`folder_contains`]: some
    /// spelling of `inner` is some spelling of `self` or under it.
    fn contains(&self, inner: &Spelled) -> bool {
        let outers = self.forms();
        inner
            .forms()
            .iter()
            .any(|inner| outers.iter().any(|outer| spelled_under(inner, outer)))
    }

    /// Whether the two name the same folder (each contains the other).
    fn same(&self, other: &Spelled) -> bool {
        self.contains(other) && other.contains(self)
    }
}

struct PathEntry {
    /// The path this entry is for, both spellings.
    spelled: Spelled,
    /// RAII holds by id, and owner-keyed holds by owner.
    guarded: HashMap<u64, WorktreeOpKind>,
    owned: HashMap<HoldOwner, WorktreeOpKind>,
    removal: Option<Removal>,
    /// A destructive file operation's claim: its id, what it is, and what it
    /// covers (a link's claim covers the link alone); a removal waits for it.
    destructive: Option<(u64, &'static str, Spelled)>,
}

impl PathEntry {
    fn new(spelled: Spelled) -> Self {
        Self {
            spelled,
            guarded: HashMap::new(),
            owned: HashMap::new(),
            removal: None,
            destructive: None,
        }
    }
}

impl PathEntry {
    fn kinds(&self) -> Vec<WorktreeOpKind> {
        self.guarded
            .values()
            .chain(self.owned.values())
            .copied()
            .collect()
    }

    fn is_idle(&self) -> bool {
        self.guarded.is_empty()
            && self.owned.is_empty()
            && self.removal.is_none()
            && self.destructive.is_none()
    }
}

#[derive(Default)]
struct State {
    paths: HashMap<PathBuf, PathEntry>,
    /// Owner-keyed holds point back at their path so a release by owner needs
    /// no path.
    owners: HashMap<HoldOwner, PathBuf>,
    /// Every deletion admitted and not yet ended that may delete branches, by
    /// the id of its ticket.
    branch_deletes: HashMap<u64, (PathBuf, BranchesGoing)>,
    next_id: u64,
}

impl State {
    /// A removal or destructive claim on `path` or any folder containing it,
    /// under any spelling: the refusal for anything new there.
    fn removal_covering(&self, path: &Spelled) -> Option<HoldRefused> {
        self.paths.values().find_map(|entry| {
            if entry.removal.is_some() && entry.spelled.contains(path) {
                return Some(HoldRefused {
                    path: entry.spelled.lexical.clone(),
                    by: None,
                });
            }
            entry
                .destructive
                .as_ref()
                .filter(|(_, _, claimed)| claimed.contains(path))
                .map(|(_, by, claimed)| HoldRefused {
                    path: claimed.lexical.clone(),
                    by: Some(*by),
                })
        })
    }

    /// What an older removal or destructive claim overlapping `path` is, when
    /// one is (see [`Self::overlapping_older`]).
    fn overlapping_older_kind(&self, path: &Spelled, id: u64) -> Option<OverlappingOperation> {
        let short_path = crate::home_path::shorten_home(&path.lexical);
        self.paths.values().find_map(|entry| {
            if entry.removal.as_ref().is_some_and(|removal| {
                removal.id < id
                    && !entry.spelled.same(path)
                    && (entry.spelled.contains(path) || path.contains(&entry.spelled))
            }) {
                return Some(OverlappingOperation::Removal(entry.spelled.lexical.clone()));
            }
            entry
                .destructive
                .as_ref()
                .filter(|(claim, _, claimed)| {
                    *claim < id && (claimed.contains(path) || path.contains(claimed))
                })
                .map(|(_, by, claimed)| {
                    let same = claimed.same(path)
                        || crate::home_path::shorten_home(&claimed.lexical) == short_path;
                    OverlappingOperation::Destructive {
                        by,
                        path: (!same).then(|| claimed.lexical.clone()),
                    }
                })
        })
    }

    /// Whether an older removal or destructive claim overlaps `path` (a claim on
    /// the same folder counts); nested removals never run git at once.
    fn overlapping_older(&self, path: &Spelled, id: u64) -> bool {
        self.overlapping_older_kind(path, id).is_some()
    }

    /// Every operation holding `path` or any folder inside it, under any
    /// spelling.
    fn kinds_within(&self, path: &Spelled) -> Vec<WorktreeOpKind> {
        self.paths
            .values()
            .filter(|entry| path.contains(&entry.spelled))
            .flat_map(PathEntry::kinds)
            .collect()
    }

    /// The entry for `path` (keyed by its lexical spelling), made if new.
    fn entry_for(&mut self, path: &Spelled) -> &mut PathEntry {
        self.paths
            .entry(path.lexical.clone())
            .or_insert_with(|| PathEntry::new(path.clone()))
    }

    fn mint(&mut self) -> u64 {
        self.next_id += 1;
        self.next_id
    }

    fn tidy(&mut self, key: &Path) {
        if self.paths.get(key).is_some_and(PathEntry::is_idle) {
            self.paths.remove(key);
        }
    }
}

#[derive(Default)]
struct Inner {
    state: Mutex<State>,
    /// Notified whenever a hold is released or a removal finishes.
    changed: Condvar,
    /// What each folder's last failed check said, so a check that fails the same
    /// way every round reaches dux.log once.
    failed_checks: Mutex<crate::command_output::RepeatedFailures<PathBuf>>,
}

/// The registry. `Clone` shares it.
#[derive(Clone, Default)]
pub struct WorktreeOps {
    inner: Arc<Inner>,
}

impl std::fmt::Debug for WorktreeOps {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("WorktreeOps").finish_non_exhaustive()
    }
}

/// The key a path is registered under: its nearest existing ancestor resolved
/// plus the rest as spelled, so it matches before and after the folder exists.
/// Answered as [`crate::folder_wait::lexical_and_real`] answers.
pub(crate) fn path_key(path: &Path) -> PathBuf {
    crate::folder_wait::lexical_and_real(path).1
}

/// The lexical key: its parent resolved (like [`path_key`]) and its own last
/// component kept and never followed, so a link names itself, not its target.
pub fn lexical_key(path: &Path) -> PathBuf {
    crate::folder_wait::lexical_and_real(path).0
}

/// Every spelling a recorded path stands for: as written, lexical and
/// canonical. The written one matches whatever dux knows of the links in it.
pub fn spellings(path: &Path) -> Vec<PathBuf> {
    let (lexical, canonical) = crate::folder_wait::lexical_and_real(path);
    let mut spellings = vec![lexical];
    for other in [canonical, path.components().collect()] {
        if !spellings.contains(&other) {
            spellings.push(other);
        }
    }
    spellings
}

/// Whether `inner` is `outer` or inside it, under every spelling of both and by
/// components, so `/w/agent` does not contain `/w/agent-two`.
pub fn folder_contains(outer: &Path, inner: &Path) -> bool {
    let outers = spellings(outer);
    spellings(inner)
        .iter()
        .any(|inner| outers.iter().any(|outer| spelled_under(inner, outer)))
}

/// `reported`, a path git or the system gave with its links resolved, spelled
/// under `folder` as dux or the person wrote it when it lies there, so a
/// sentence names the folder they know; else `reported` as it is.
pub fn as_written_under(folder: &Path, reported: &Path) -> PathBuf {
    let written = folder.components().collect::<PathBuf>();
    spellings(folder)
        .iter()
        .find_map(|spelling| reported.strip_prefix(spelling).ok())
        .map_or_else(
            || reported.to_path_buf(),
            |rest| {
                if rest.as_os_str().is_empty() {
                    written.clone()
                } else {
                    written.join(rest)
                }
            },
        )
}

/// Whether `inner`, a folder the system reported resolved or one dux keeps, is
/// one of `outers` ([`spellings`]) or inside it. Reads nothing from disk.
pub(crate) fn known_under(outers: &[PathBuf], inner: &Path) -> bool {
    let _quiet = crate::folder_wait::ask_nothing();
    spellings(inner)
        .iter()
        .any(|inner| outers.iter().any(|outer| spelled_under(inner, outer)))
}

/// Whether `inner`'s own lexical path (not following a leaf link) is `outer`
/// or inside it, under every spelling of `outer`.
pub fn folder_contains_lexical(outer: &Path, inner: &Path) -> bool {
    let inner = lexical_key(inner);
    spellings(outer)
        .iter()
        .any(|outer| spelled_under(&inner, outer))
}

/// Whether `inner` is `outer` or under it, component by component; on macOS
/// the comparison ignores case, on Linux it is exact.
pub(crate) fn spelled_under(inner: &Path, outer: &Path) -> bool {
    under_with_case(inner, outer, CaseRule::of_this_platform())
}

/// Whether two spellings name the same path, under the same comparison as
/// [`spelled_under`] (without case on macOS).
pub fn spelled_same(a: &Path, b: &Path) -> bool {
    spelled_under(a, b) && spelled_under(b, a)
}

/// How two spellings of a path compare by letter case.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum CaseRule {
    /// Case is folded, as the filesystem does on macOS.
    Folded,
    /// Case is kept, as written.
    Exact,
}

impl CaseRule {
    /// The rule of the platform dux runs on: folded on macOS, exact elsewhere.
    pub(crate) fn of_this_platform() -> Self {
        if cfg!(target_os = "macos") {
            Self::Folded
        } else {
            Self::Exact
        }
    }
}

/// A key two spellings of one relative path share under [`spelled_same`]'s
/// comparison, for names read from disk against paths git reports.
pub(crate) fn case_key_with(path: &Path, case: CaseRule) -> PathBuf {
    if case == CaseRule::Exact {
        return path.to_path_buf();
    }
    path.components()
        .map(|part| part.as_os_str().to_string_lossy().to_lowercase())
        .collect()
}

fn under_with_case(inner: &Path, outer: &Path, case: CaseRule) -> bool {
    if case == CaseRule::Exact {
        return inner.starts_with(outer);
    }
    let mut inner = inner.components();
    for outer in outer.components() {
        match inner.next() {
            Some(inner)
                if inner.as_os_str().to_string_lossy().to_lowercase()
                    == outer.as_os_str().to_string_lossy().to_lowercase() => {}
            _ => return false,
        }
    }
    true
}

impl WorktreeOps {
    /// An empty registry.
    pub fn new() -> Self {
        Self::default()
    }

    fn lock(&self) -> LockedQuietly<'_, State> {
        LockedQuietly::lock(&self.inner.state)
    }

    /// Records that checking `folder` failed and said `said`; answers `false`
    /// when that is what the last check of it said too.
    pub(crate) fn note_failed_check(&self, folder: &Path, said: &str) -> bool {
        let key = path_key(folder);
        let remembered = || {
            self.inner
                .failed_checks
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
        };
        // A worktree that no longer exists has nothing left to be remembered about.
        let others = remembered().subjects();
        let gone = crate::folder_wait::gone_among(others);
        let mut failed = remembered();
        failed.forget_gone_except(&key, |other| gone.contains(other));
        failed.failed(key, said)
    }

    /// Records that checking `folder` worked.
    pub(crate) fn note_good_check(&self, folder: &Path) {
        let key = path_key(folder);
        self.inner
            .failed_checks
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .recovered(&key);
    }

    /// Register an operation on `path` for as long as the returned guard lives.
    /// Refused once a removal of the path has been announced.
    ///
    /// # Errors
    ///
    /// Fails with the refusal once a removal or a destructive operation covers the path.
    #[must_use = "a refused hold or claim must be answered, never dropped"]
    pub fn hold(
        &self,
        path: impl AsRef<Path>,
        kind: WorktreeOpKind,
    ) -> Result<WorktreeOpGuard, HoldRefused> {
        let spelled = Spelled::of(path.as_ref());
        let mut state = self.lock();
        if let Some(refused) = state.removal_covering(&spelled) {
            return Err(refused);
        }
        let id = state.mint();
        state.entry_for(&spelled).guarded.insert(id, kind);
        Ok(WorktreeOpGuard {
            ops: self.clone(),
            key: spelled.lexical,
            id,
        })
    }

    /// Register an operation on `path` that `owner` releases later with
    /// [`Self::release_owner`]; a second hold for the same owner replaces the first.
    #[must_use = "a refused hold or claim must be answered, never dropped"]
    pub(crate) fn hold_as(
        &self,
        owner: HoldOwner,
        path: impl AsRef<Path>,
        kind: WorktreeOpKind,
    ) -> Result<(), HoldRefused> {
        let spelled = Spelled::of(path.as_ref());
        let mut state = self.lock();
        if let Some(refused) = state.removal_covering(&spelled) {
            return Err(refused);
        }
        Self::release_owner_locked(&mut state, &owner);
        state.entry_for(&spelled).owned.insert(owner.clone(), kind);
        state.owners.insert(owner, spelled.lexical);
        Ok(())
    }

    fn release_owner_locked(state: &mut State, owner: &HoldOwner) -> bool {
        let Some(key) = state.owners.remove(owner) else {
            return false;
        };
        if let Some(entry) = state.paths.get_mut(&key) {
            entry.owned.remove(owner);
        }
        state.tidy(&key);
        true
    }

    /// Release the hold `owner` took, when it took one. Cheap when it did not.
    pub(crate) fn release_owner(&self, owner: &HoldOwner) {
        let released = Self::release_owner_locked(&mut self.lock(), owner);
        if released {
            self.inner.changed.notify_all();
        }
    }

    /// Record that `old` was renamed to `new` for the worktree `owner` holds;
    /// kept only while a removal of that worktree is pending.
    pub(crate) fn record_branch_rename(&self, owner: &HoldOwner, old: &str, new: &str) {
        let mut state = self.lock();
        let Some(key) = state.owners.get(owner).cloned() else {
            return;
        };
        if let Some(removal) = state
            .paths
            .get_mut(&key)
            .and_then(|entry| entry.removal.as_mut())
        {
            removal.renames.push((old.to_string(), new.to_string()));
        }
    }

    /// Record that a deletion admitted now may delete branches of the
    /// repository checked out at `repo`, `going`, until the returned ticket
    /// drops: from its admission until it has ended, a delete of a project of
    /// that repository counts those branches as going, or says it cannot
    /// count while they are not named.
    pub(crate) fn admit_branch_delete(
        &self,
        repo: &Path,
        going: BranchesGoing,
    ) -> BranchDeleteTicket {
        let mut state = self.lock();
        let id = state.mint();
        state.branch_deletes.insert(id, (repo.to_path_buf(), going));
        BranchDeleteTicket {
            ops: self.clone(),
            id,
        }
    }

    /// What the deletions admitted and not yet ended may delete: the branches
    /// of those that named them, and those that have not yet, each in one
    /// order whatever order they were admitted in.
    pub(crate) fn branch_deletes(
        &self,
    ) -> (
        Vec<crate::branch_history::Leaving>,
        Vec<crate::branch_history::Undecided>,
    ) {
        let (mut named, mut undecided) = (Vec::new(), Vec::new());
        for (repo, going) in self.lock().branch_deletes.values() {
            match going {
                BranchesGoing::Named(branches) => named.push(crate::branch_history::Leaving {
                    repo: repo.clone(),
                    branches: branches.clone(),
                }),
                BranchesGoing::Unnamed(deciding) => {
                    undecided.push(crate::branch_history::Undecided {
                        repo: repo.clone(),
                        deciding: *deciding,
                    });
                }
            }
        }
        named.sort();
        undecided.sort();
        (named, undecided)
    }

    /// The operations holding `path`, or any folder inside it, right now: a
    /// removal of `path` deletes those folders too.
    pub fn holders(&self, path: impl AsRef<Path>) -> Vec<WorktreeOpKind> {
        let spelled = Spelled::of(path.as_ref());
        self.lock().kinds_within(&spelled)
    }

    /// Every path an operation holds that `pick` accepts, with what holds it.
    pub(crate) fn holders_where(
        &self,
        pick: &dyn Fn(&Path) -> bool,
    ) -> Vec<(PathBuf, Vec<WorktreeOpKind>)> {
        self.lock()
            .paths
            .values()
            .filter(|entry| pick(&entry.spelled.lexical))
            .map(|entry| (entry.spelled.lexical.clone(), entry.kinds()))
            .filter(|(_, kinds)| !kinds.is_empty())
            .collect()
    }

    /// The refusal for starting something in `path` while a removal of it or
    /// of a folder containing it is under way; `None` when nothing covers it.
    pub(crate) fn removal_refusal(&self, path: impl AsRef<Path>) -> Option<HoldRefused> {
        let spelled = Spelled::of(path.as_ref());
        self.lock().removal_covering(&spelled)
    }

    /// Whether a removal of `path`, or of a folder containing it, has been
    /// announced and not yet finished.
    pub fn is_being_removed(&self, path: impl AsRef<Path>) -> bool {
        let spelled = Spelled::of(path.as_ref());
        self.lock().removal_covering(&spelled).is_some()
    }

    /// Whether a removal of `path` itself has been announced and not finished;
    /// a removal of a folder around it does not count.
    pub fn removal_announced_at(&self, path: impl AsRef<Path>) -> bool {
        let spelled = Spelled::of(path.as_ref());
        self.lock()
            .paths
            .values()
            .any(|entry| entry.removal.is_some() && entry.spelled.same(&spelled))
    }

    /// Announce a removal of `path`; from now on new holds on it are refused.
    /// The first announcement leads, and one made while another is unfinished joins it.
    #[must_use = "a refused hold or claim must be answered, never dropped"]
    pub fn announce_removal(&self, path: impl AsRef<Path>) -> RemovalClaim {
        let spelled = Spelled::of(path.as_ref());
        let mut state = self.lock();
        if let Some((key, removal)) = state.paths.iter().find_map(|(key, entry)| {
            entry
                .removal
                .as_ref()
                .filter(|_| entry.spelled.same(&spelled))
                .map(|removal| (key.clone(), removal))
        }) {
            return RemovalClaim::Join(RemovalJoin {
                key,
                slot: Arc::clone(&removal.slot),
            });
        }
        let id = state.mint();
        let slot = Arc::new(OutcomeSlot::default());
        state.entry_for(&spelled).removal = Some(Removal {
            id,
            slot: Arc::clone(&slot),
            renames: Vec::new(),
        });
        RemovalClaim::Lead(RemovalLease {
            ops: self.clone(),
            key: spelled.lexical.clone(),
            spelled,
            id,
            slot,
            finished: false,
        })
    }
}

impl WorktreeOps {
    /// Claim `path` for a destructive file operation, the same claim a removal
    /// takes: nothing new can start in it or inside it until the lease drops.
    ///
    /// # Errors
    ///
    /// When a removal already covers the path or an operation is running inside it.
    #[must_use = "a refused hold or claim must be answered, never dropped"]
    pub fn claim_for_destructive(
        &self,
        path: impl AsRef<Path>,
    ) -> Result<DestructiveClaim, ClaimRefused> {
        self.claim_for_destructive_within(path, DESTRUCTIVE_CLAIM_WAIT)
    }

    /// Claim like [`Self::claim_for_destructive`], saying what the operation is
    /// so anything it refuses meanwhile names it truthfully.
    ///
    /// # Errors
    ///
    /// When a removal still covers the path or an operation is still running
    /// inside it after `wait`.
    #[must_use = "a refused hold or claim must be answered, never dropped"]
    pub fn claim_for_destructive_as(
        &self,
        path: impl AsRef<Path>,
        wait: Duration,
        by: &'static str,
    ) -> Result<DestructiveClaim, ClaimRefused> {
        self.claim_destructive(path.as_ref(), wait, by)
    }

    /// Claim like [`Self::claim_for_destructive`], waiting at most `wait` for a
    /// removal in or under the folder; blocking, so not on the engine thread.
    #[must_use = "a refused hold or claim must be answered, never dropped"]
    pub(crate) fn claim_for_destructive_within(
        &self,
        path: impl AsRef<Path>,
        wait: Duration,
    ) -> Result<DestructiveClaim, ClaimRefused> {
        self.claim_destructive(path.as_ref(), wait, "a delete or move")
    }

    fn claim_destructive(
        &self,
        path: &Path,
        wait: Duration,
        by: &'static str,
    ) -> Result<DestructiveClaim, ClaimRefused> {
        // A claim on a link covers the link alone: deleting or moving one
        // leaves its target where it is.
        let mut spelled = Spelled::of(path);
        spelled.lexical_only = crate::folder_wait::is_link(path);
        let claim = {
            let mut state = self.lock();
            if let Some(covering) = state.removal_covering(&spelled) {
                let same = Spelled::of(&covering.path).same(&spelled)
                    || crate::home_path::shorten_home(&covering.path)
                        == crate::home_path::shorten_home(path);
                return Err(ClaimRefused::CoveredByRemoval {
                    by: covering.by,
                    covering: (!same).then_some(covering.path),
                });
            }
            let id = state.mint();
            let mut entry_spelling = spelled.clone();
            entry_spelling.lexical_only = false;
            state.entry_for(&entry_spelling).destructive = Some((id, by, spelled.clone()));
            DestructiveClaim {
                ops: self.clone(),
                key: spelled.lexical.clone(),
                spelled,
                id,
            }
        };
        let holders = self.lock().kinds_within(&claim.spelled);
        if !holders.is_empty() {
            return Err(ClaimRefused::HoldersRunning {
                holders: describe_holders(&holders),
            });
        }
        if !self.wait_for_older_overlapping(&claim.spelled, claim.id, wait) {
            let overlap = self
                .lock()
                .overlapping_older_kind(&claim.spelled, claim.id)
                .unwrap_or(OverlappingOperation::Other);
            return Err(ClaimRefused::OverlappingWaitExpired { overlap, wait });
        }
        Ok(claim)
    }

    /// Block until no removal or destructive claim older than `id` overlaps
    /// `key` (see `State::overlapping_older`), or `timeout` passes (`false`).
    fn wait_for_older_overlapping(&self, path: &Spelled, id: u64, timeout: Duration) -> bool {
        let deadline = Instant::now() + timeout;
        let mut state = self.lock();
        loop {
            if !state.overlapping_older(path, id) {
                return true;
            }
            let now = Instant::now();
            if now >= deadline {
                return false;
            }
            state = state.wait_timeout(&self.inner.changed, deadline - now);
        }
    }
}

/// How long a destructive file operation waits for a removal running inside
/// its folder before it is refused.
pub const DESTRUCTIVE_CLAIM_WAIT: Duration = Duration::from_secs(5);

/// A destructive file operation's claim on a folder (see
/// [`WorktreeOps::claim_for_destructive`]): nothing new starts in it until it drops.
pub struct DestructiveClaim {
    ops: WorktreeOps,
    key: PathBuf,
    spelled: Spelled,
    id: u64,
}

impl DestructiveClaim {
    /// The folder claimed, as a path key.
    pub fn path(&self) -> &Path {
        &self.key
    }

    /// Whether this claim is on exactly `path`.
    pub fn covers(&self, path: &Path) -> bool {
        self.spelled.same(&Spelled::of(path))
    }
}

impl std::fmt::Debug for DestructiveClaim {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DestructiveClaim")
            .field("path", &self.key)
            .finish_non_exhaustive()
    }
}

impl Drop for DestructiveClaim {
    fn drop(&mut self) {
        {
            let mut state = self.ops.lock();
            if let Some(entry) = state.paths.get_mut(&self.key)
                && entry
                    .destructive
                    .as_ref()
                    .is_some_and(|(id, _, _)| *id == self.id)
            {
                entry.destructive = None;
            }
            state.tidy(&self.key);
        }
        self.ops.inner.changed.notify_all();
    }
}

/// An RAII hold. Dropping it releases the path, panics included.
pub struct WorktreeOpGuard {
    ops: WorktreeOps,
    key: PathBuf,
    id: u64,
}

impl std::fmt::Debug for WorktreeOpGuard {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("WorktreeOpGuard")
            .field("path", &self.key)
            .finish_non_exhaustive()
    }
}

impl Drop for WorktreeOpGuard {
    fn drop(&mut self) {
        {
            let mut state = self.ops.lock();
            if let Some(entry) = state.paths.get_mut(&self.key) {
                entry.guarded.remove(&self.id);
            }
            state.tidy(&self.key);
        }
        self.ops.inner.changed.notify_all();
    }
}

/// Which branches a deletion admitted in a repository may delete.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum BranchesGoing {
    /// These, by name.
    Named(Vec<String>),
    /// Some it has not named yet; it is this kind of deletion.
    Unnamed(crate::branch_history::Deciding),
}

/// A deletion's record of the branches it may delete, from its admission
/// until this drops; see [`WorktreeOps::admit_branch_delete`].
#[derive(Debug)]
#[must_use = "the deletion's branches count as going only while the ticket lives"]
pub(crate) struct BranchDeleteTicket {
    ops: WorktreeOps,
    id: u64,
}

impl BranchDeleteTicket {
    /// Say that the deletion deletes `branch`, and no other; `None` when it
    /// deletes none.
    pub(crate) fn names(&self, branch: Option<&str>) {
        if let Some((_, going)) = self.ops.lock().branch_deletes.get_mut(&self.id) {
            *going = BranchesGoing::Named(branch.map(str::to_string).into_iter().collect());
        }
    }
}

impl Drop for BranchDeleteTicket {
    fn drop(&mut self) {
        self.ops.lock().branch_deletes.remove(&self.id);
    }
}

/// What announcing a removal gave the caller.
pub enum RemovalClaim {
    /// This removal runs git.
    Lead(RemovalLease),
    /// Another removal of the same path is running; wait for its outcome.
    Join(RemovalJoin),
}

impl RemovalClaim {
    /// The path being removed.
    pub fn path(&self) -> &Path {
        match self {
            Self::Lead(lease) => &lease.key,
            Self::Join(join) => &join.key,
        }
    }
}

impl std::fmt::Debug for RemovalClaim {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Lead(lease) => f.debug_tuple("Lead").field(&lease.key).finish(),
            Self::Join(join) => f.debug_tuple("Join").field(&join.key).finish(),
        }
    }
}

/// The right to remove a path; dropping it unfinished withdraws the
/// announcement, so the path is usable again and any joiner learns nothing was removed.
pub struct RemovalLease {
    ops: WorktreeOps,
    key: PathBuf,
    spelled: Spelled,
    id: u64,
    slot: Arc<OutcomeSlot>,
    finished: bool,
}

impl std::fmt::Debug for RemovalLease {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RemovalLease")
            .field("key", &self.key)
            .field("id", &self.id)
            .field("finished", &self.finished)
            .finish_non_exhaustive()
    }
}

impl RemovalLease {
    /// The path this lease may remove.
    pub fn path(&self) -> &Path {
        &self.key
    }

    /// The registry this lease was taken in.
    pub fn ops(&self) -> &WorktreeOps {
        &self.ops
    }

    /// The operations still holding the path.
    pub fn holders(&self) -> Vec<WorktreeOpKind> {
        self.ops.lock().kinds_within(&self.spelled)
    }

    /// Block until nothing holds the path, or `timeout` passes. On a timeout,
    /// answers with what was still holding it. Run it on a worker thread only.
    pub(crate) fn wait_for_holders(&self, timeout: Duration) -> Result<(), Vec<WorktreeOpKind>> {
        let deadline = Instant::now() + timeout;
        let mut state = self.ops.lock();
        loop {
            let kinds = state.kinds_within(&self.spelled);
            if kinds.is_empty() {
                return Ok(());
            }
            let now = Instant::now();
            if now >= deadline {
                return Err(kinds);
            }
            state = state.wait_timeout(&self.ops.inner.changed, deadline - now);
        }
    }

    /// Block until no other overlapping removal is running, or `timeout` passes
    /// (`false`); nested removals never run git at once. Run on a worker thread only.
    pub(crate) fn wait_for_overlapping_removals(&self, timeout: Duration) -> bool {
        self.ops
            .wait_for_older_overlapping(&self.spelled, self.id, timeout)
    }

    /// `branch` as it is called now, following every rename recorded while
    /// this removal was pending.
    pub fn renamed(&self, branch: &str) -> String {
        let state = self.ops.lock();
        let renames = state
            .paths
            .get(&self.key)
            .and_then(|entry| entry.removal.as_ref())
            .filter(|removal| removal.id == self.id)
            .map_or_default(|removal| removal.renames.clone());
        drop(state);
        let mut current = branch.to_string();
        for (old, new) in renames {
            if current == old {
                current = new;
            }
        }
        current
    }

    /// Finish the removal, handing its outcome to every joiner.
    pub fn finish(mut self, outcome: RemovalResult) {
        self.finished = true;
        self.close(outcome);
    }

    fn close(&mut self, outcome: RemovalResult) {
        {
            let mut state = self.ops.lock();
            if let Some(entry) = state.paths.get_mut(&self.key)
                && entry.removal.as_ref().is_some_and(|r| r.id == self.id)
            {
                entry.removal = None;
            }
            state.tidy(&self.key);
        }
        *self
            .slot
            .outcome
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(outcome);
        self.slot.ready.notify_all();
        self.ops.inner.changed.notify_all();
    }
}

impl Drop for RemovalLease {
    fn drop(&mut self) {
        if !self.finished {
            self.finished = true;
            self.close(Err(crate::status_text![
                "the removal of ",
                n(crate::home_path::shorten_home(&self.key)),
                " stopped before it ran"
            ]));
        }
    }
}

/// A removal that joined one already running for the same path.
pub struct RemovalJoin {
    key: PathBuf,
    slot: Arc<OutcomeSlot>,
}

impl std::fmt::Debug for RemovalJoin {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RemovalJoin")
            .field("key", &self.key)
            .finish_non_exhaustive()
    }
}

impl RemovalJoin {
    /// The path the joined removal is removing.
    pub fn path(&self) -> &Path {
        &self.key
    }

    /// Block until the leading removal finishes and take its outcome, or
    /// `None` when `timeout` passes first. Run it on a worker thread only.
    pub fn wait(self, timeout: Duration) -> Option<RemovalResult> {
        let deadline = Instant::now() + timeout;
        let mut outcome = self
            .slot
            .outcome
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        loop {
            if let Some(result) = outcome.as_ref() {
                return Some(result.clone());
            }
            let now = Instant::now();
            if now >= deadline {
                return None;
            }
            outcome = self
                .slot
                .ready
                .wait_timeout(outcome, deadline - now)
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .0;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// macOS compares spellings without case and Linux exactly; both rules are
    /// pinned here, on every platform, through the helper the containment rule uses.
    #[test]
    fn spellings_compare_without_case_where_the_filesystem_does() {
        let outer = Path::new("/Users/Me/Work");
        let inner = Path::new("/users/me/work/agent");
        assert!(under_with_case(inner, outer, CaseRule::Folded));
        assert!(!under_with_case(inner, outer, CaseRule::Exact));
        assert!(!under_with_case(
            Path::new("/users/me/workshop"),
            outer,
            CaseRule::Folded
        ));
        assert!(under_with_case(
            Path::new("/Users/Me/Work/agent"),
            outer,
            CaseRule::Exact
        ));
        assert_eq!(spelled_under(inner, outer), cfg!(target_os = "macos"));
    }

    /// A path git reports resolved is named under the folder as it was
    /// written, through the link the person or dux went by.
    #[test]
    fn a_resolved_path_is_spelled_under_the_folder_as_written() {
        let dir = tempfile::tempdir().unwrap();
        let real = dir.path().join("real");
        std::fs::create_dir_all(real.join("wt").join("inner")).unwrap();
        let link = dir.path().join("link");
        std::os::unix::fs::symlink(&real, &link).unwrap();
        let folder = link.join("wt");
        let resolved = real.canonicalize().unwrap().join("wt").join("inner");

        assert_eq!(as_written_under(&folder, &resolved), folder.join("inner"));
        assert_eq!(
            as_written_under(&folder, resolved.parent().unwrap()),
            folder
        );
        let elsewhere = dir.path().canonicalize().unwrap().join("elsewhere");
        assert_eq!(as_written_under(&folder, &elsewhere), elsewhere);
    }

    /// A link inside a folder that points outside is inside it (lexical
    /// spelling), and a link outside that points inside is inside too (canonical).
    #[test]
    fn containment_holds_under_either_spelling_of_a_link() {
        let dir = tempfile::tempdir().unwrap();
        let folder = dir.path().join("wt");
        let outside = dir.path().join("outside");
        std::fs::create_dir_all(folder.join("inner")).unwrap();
        std::fs::create_dir_all(&outside).unwrap();
        let link_in = folder.join("link-out");
        std::os::unix::fs::symlink(&outside, &link_in).unwrap();
        let link_out = dir.path().join("link-in");
        std::os::unix::fs::symlink(folder.join("inner"), &link_out).unwrap();
        assert!(
            folder_contains(&folder, &link_in),
            "recorded at a link inside"
        );
        assert!(
            folder_contains(&folder, &link_out),
            "recorded at a link to inside"
        );
        assert!(
            !folder_contains(&folder, &outside),
            "the outside folder itself"
        );
    }

    /// A delete or move's claim is keyed on a link's own path, and what it
    /// refuses meanwhile names it truthfully.
    #[test]
    fn a_destructive_claim_names_itself_in_what_it_refuses() {
        let ops = WorktreeOps::new();
        let _claim = ops
            .claim_for_destructive_as("/work/folder", Duration::ZERO, "an editor delete or move")
            .unwrap();
        let refused = ops
            .hold("/work/folder/inner", WorktreeOpKind::EditorWrite)
            .unwrap_err();
        let sentence = refused.sentence("save the file").to_string();
        assert!(
            sentence.starts_with("An editor delete or move of "),
            "{sentence}"
        );
        assert!(!sentence.contains("removing the worktree"), "{sentence}");
        let claimed = ops
            .claim_for_destructive_within("/work/folder/inner", Duration::ZERO)
            .unwrap_err()
            .to_string();
        assert!(claimed.contains("an editor delete or move of"), "{claimed}");
    }

    /// A removal never joins a destructive claim: it leads, and waits for
    /// the claim (bounded) under the nested-ordering rule.
    #[test]
    fn a_removal_waits_for_a_destructive_claim_instead_of_joining_it() {
        let ops = WorktreeOps::new();
        let claim = ops.claim_for_destructive("/work/agent").unwrap();
        let RemovalClaim::Lead(lease) = ops.announce_removal("/work/agent") else {
            panic!("a removal leads; it never joins a destructive claim");
        };
        assert!(!lease.wait_for_overlapping_removals(Duration::from_millis(20)));
        drop(claim);
        assert!(lease.wait_for_overlapping_removals(Duration::from_millis(20)));
    }

    #[test]
    fn a_destructive_claim_keeps_everything_out_of_the_folder_until_it_ends() {
        let ops = WorktreeOps::new();
        let lease = ops.claim_for_destructive("/work/folder").unwrap();
        assert!(
            ops.hold("/work/folder/inner", WorktreeOpKind::EditorWrite)
                .is_err()
        );
        assert!(ops.claim_for_destructive("/work/folder").is_err());
        drop(lease);
        let hold = ops
            .hold("/work/folder/inner", WorktreeOpKind::EditorWrite)
            .unwrap();
        let Err(refused) = ops.claim_for_destructive("/work/folder") else {
            panic!("a folder something is running in cannot be claimed");
        };
        assert!(refused.to_string().contains("running in it"), "{refused}");
        drop(hold);
    }
    use crate::model::BranchKeptReason;

    fn kept() -> RemovedBranches {
        RemovedBranches::Kept(BranchKeptReason::UserDeclined)
    }

    #[test]
    fn containment_is_by_components_not_by_text() {
        let dir = tempfile::tempdir().unwrap();
        let wt = dir.path().join("agent");
        assert!(folder_contains(&wt, &wt));
        assert!(folder_contains(&wt, &wt.join("frontend").join("src")));
        assert!(!folder_contains(&wt, &dir.path().join("agent-two")));
        assert!(!folder_contains(&wt.join("frontend"), &wt));
    }

    #[test]
    fn a_key_built_before_the_folder_exists_matches_one_built_after() {
        let dir = tempfile::tempdir().unwrap();
        let real = dir.path().join("real");
        std::fs::create_dir_all(&real).unwrap();
        let link = dir.path().join("link");
        std::os::unix::fs::symlink(&real, &link).unwrap();
        let through_link = link.join("project").join("fresh");
        let before = path_key(&through_link);
        std::fs::create_dir_all(real.join("project").join("fresh")).unwrap();
        assert_eq!(before, path_key(&through_link));
        assert_eq!(before, path_key(&real.join("project").join("fresh")));
    }

    #[test]
    fn a_removal_covers_everything_inside_its_folder() {
        let ops = WorktreeOps::new();
        let dir = tempfile::tempdir().unwrap();
        let wt = dir.path().join("wt");
        let inside = wt.join("frontend");
        let _editor = ops.hold(&inside, WorktreeOpKind::EditorWrite).unwrap();
        assert_eq!(ops.holders(&wt), vec![WorktreeOpKind::EditorWrite]);
        let _lease = ops.announce_removal(&wt);
        assert!(ops.is_being_removed(&inside));
        let refused = ops.hold(&inside, WorktreeOpKind::Upload).unwrap_err();
        assert_eq!(
            refused.path,
            path_key(&wt),
            "names the folder being removed"
        );
        assert!(
            ops.hold(dir.path().join("wt-two"), WorktreeOpKind::Upload)
                .is_ok()
        );
    }

    /// Removals of `/a` and `/a/c` never run git at the same time: the later
    /// one waits for the earlier one to finish, whichever is the outer.
    #[test]
    fn a_removal_waits_for_an_earlier_removal_of_a_folder_around_or_inside_it() {
        let ops = WorktreeOps::new();
        let dir = tempfile::tempdir().unwrap();
        let outer = dir.path().join("a");
        let inner = outer.join("c");
        let RemovalClaim::Lead(first) = ops.announce_removal(&outer) else {
            panic!("leads");
        };
        let RemovalClaim::Lead(second) = ops.announce_removal(&inner) else {
            panic!("a different folder leads its own removal");
        };
        assert!(
            first.wait_for_overlapping_removals(Duration::ZERO),
            "the earlier one goes first"
        );
        assert!(
            !second.wait_for_overlapping_removals(Duration::from_millis(50)),
            "the later one waits while the earlier one runs"
        );
        let waiter = std::thread::spawn(move || {
            second.wait_for_overlapping_removals(Duration::from_secs(10))
        });
        std::thread::sleep(Duration::from_millis(50));
        first.finish(Ok(kept()));
        assert!(waiter.join().unwrap(), "and goes once it has finished");
        // An unrelated sibling never waits.
        let RemovalClaim::Lead(_a) = ops.announce_removal(dir.path().join("x")) else {
            panic!()
        };
        let RemovalClaim::Lead(b) = ops.announce_removal(dir.path().join("y")) else {
            panic!()
        };
        assert!(b.wait_for_overlapping_removals(Duration::ZERO));
    }

    #[test]
    fn a_hold_is_refused_once_a_removal_is_announced() {
        let ops = WorktreeOps::new();
        let dir = tempfile::tempdir().unwrap();
        let wt = dir.path().join("wt");
        let _lease = ops.announce_removal(&wt);
        let refused = ops.hold(&wt, WorktreeOpKind::EditorWrite).unwrap_err();
        assert_eq!(refused.path, path_key(&wt));
        assert!(
            ops.hold_as(
                HoldOwner::CreateOp("op-1".into()),
                &wt,
                WorktreeOpKind::CreateAgent
            )
            .is_err()
        );
    }

    #[test]
    fn the_key_is_the_same_before_and_after_the_directory_goes() {
        let dir = tempfile::tempdir().unwrap();
        let wt = dir.path().join("wt");
        std::fs::create_dir(&wt).unwrap();
        std::fs::create_dir(dir.path().join("x")).unwrap();
        let before = path_key(&wt);
        std::fs::remove_dir(&wt).unwrap();
        assert_eq!(before, path_key(&wt));
        assert_eq!(
            before,
            path_key(&dir.path().join("x").join("..").join("wt"))
        );
    }

    #[test]
    fn a_removal_waits_for_a_hold_and_wakes_when_it_is_released() {
        let ops = WorktreeOps::new();
        let dir = tempfile::tempdir().unwrap();
        let wt = dir.path().join("wt");
        let guard = ops.hold(&wt, WorktreeOpKind::Pull).unwrap();
        let RemovalClaim::Lead(lease) = ops.announce_removal(&wt) else {
            panic!("the first removal leads");
        };
        assert_eq!(lease.holders(), vec![WorktreeOpKind::Pull]);
        let (tx, rx) = std::sync::mpsc::channel();
        let waiter = std::thread::spawn(move || {
            let waited = lease.wait_for_holders(Duration::from_secs(20));
            tx.send(waited.is_ok()).unwrap();
            lease
        });
        assert!(
            rx.recv_timeout(Duration::from_millis(200)).is_err(),
            "the removal must still be waiting while the pull holds the path"
        );
        drop(guard);
        assert!(rx.recv_timeout(Duration::from_secs(20)).unwrap());
        waiter.join().unwrap().finish(Ok(kept()));
        assert!(!ops.is_being_removed(&wt));
        assert!(ops.hold(&wt, WorktreeOpKind::Pull).is_ok());
    }

    #[test]
    fn a_wait_that_runs_out_names_what_still_holds_the_path() {
        let ops = WorktreeOps::new();
        let wt = PathBuf::from("/nonexistent-dux-test/wt");
        let _guard = ops.hold(&wt, WorktreeOpKind::Push).unwrap();
        let _owned = ops.hold_as(
            HoldOwner::InFlight(InFlightKey::Pull("x".into())),
            &wt,
            WorktreeOpKind::Pull,
        );
        let RemovalClaim::Lead(lease) = ops.announce_removal(&wt) else {
            panic!("leads");
        };
        let still = lease
            .wait_for_holders(Duration::from_millis(20))
            .unwrap_err();
        assert_eq!(describe_holders(&still), "a pull and a push");
    }

    #[test]
    fn an_owned_hold_is_released_by_its_owner() {
        let ops = WorktreeOps::new();
        let wt = PathBuf::from("/nonexistent-dux-test/wt");
        let owner = HoldOwner::InFlight(InFlightKey::BranchRename("s1".into()));
        ops.hold_as(owner.clone(), &wt, WorktreeOpKind::BranchRename)
            .unwrap();
        assert_eq!(ops.holders(&wt), vec![WorktreeOpKind::BranchRename]);
        ops.release_owner(&owner);
        assert_eq!(ops.holders(&wt), Vec::<WorktreeOpKind>::new());
    }

    #[test]
    fn a_second_removal_joins_the_first_and_takes_its_outcome() {
        let ops = WorktreeOps::new();
        let wt = PathBuf::from("/nonexistent-dux-test/wt");
        let RemovalClaim::Lead(lease) = ops.announce_removal(&wt) else {
            panic!("leads");
        };
        let RemovalClaim::Join(join) = ops.announce_removal(&wt) else {
            panic!("the second removal of the same path joins");
        };
        let joined = std::thread::spawn(move || join.wait(Duration::from_secs(20)));
        lease.finish(Err("boom".into()));
        assert_eq!(joined.join().unwrap(), Some(Err("boom".into())));
    }

    #[test]
    fn a_dropped_lease_withdraws_the_announcement_and_tells_joiners() {
        let ops = WorktreeOps::new();
        let wt = PathBuf::from("/nonexistent-dux-test/wt");
        let lease = ops.announce_removal(&wt);
        let RemovalClaim::Join(join) = ops.announce_removal(&wt) else {
            panic!("joins");
        };
        drop(lease);
        assert!(!ops.is_being_removed(&wt));
        assert!(matches!(join.wait(Duration::from_secs(1)), Some(Err(_))));
    }

    #[test]
    fn a_rename_recorded_while_a_removal_is_pending_is_followed() {
        let ops = WorktreeOps::new();
        let wt = PathBuf::from("/nonexistent-dux-test/wt");
        let owner = HoldOwner::InFlight(InFlightKey::BranchRename("s1".into()));
        ops.hold_as(owner.clone(), &wt, WorktreeOpKind::BranchRename)
            .unwrap();
        let RemovalClaim::Lead(lease) = ops.announce_removal(&wt) else {
            panic!("leads");
        };
        ops.record_branch_rename(&owner, "old", "new");
        ops.release_owner(&owner);
        assert_eq!(lease.renamed("old"), "new");
        assert_eq!(lease.renamed("other"), "other");
    }

    #[test]
    fn a_rename_with_no_removal_pending_is_not_kept() {
        let ops = WorktreeOps::new();
        let wt = PathBuf::from("/nonexistent-dux-test/wt");
        let owner = HoldOwner::InFlight(InFlightKey::BranchRename("s1".into()));
        ops.hold_as(owner.clone(), &wt, WorktreeOpKind::BranchRename)
            .unwrap();
        ops.record_branch_rename(&owner, "old", "new");
        ops.release_owner(&owner);
        let RemovalClaim::Lead(lease) = ops.announce_removal(&wt) else {
            panic!("leads");
        };
        assert_eq!(lease.renamed("old"), "old");
    }

    /// Nested ordering for a destructive claim: an editor delete or move of a
    /// folder around a worktree being removed waits, like two nested removals.
    #[test]
    fn a_destructive_claim_waits_for_or_refuses_a_removal_inside_it() {
        let ops = WorktreeOps::new();
        let dir = tempfile::tempdir().unwrap();
        let outer = dir.path().join("p");
        let inner = outer.join("x");
        std::fs::create_dir_all(&inner).unwrap();
        let RemovalClaim::Lead(_running) = ops.announce_removal(&inner) else {
            panic!("leads");
        };
        assert!(
            ops.claim_for_destructive(&outer).is_err(),
            "an editor delete/move of a folder around a worktree being removed was cleared to run \
             at the same time as that removal"
        );
    }

    /// A worktree that fails its check and is then removed is not remembered:
    /// a folder made at the same path fails as a new failure.
    #[test]
    fn a_failed_check_of_a_removed_worktree_is_forgotten() {
        let dir = tempfile::tempdir().unwrap();
        let gone = dir.path().join("gone");
        let other = dir.path().join("other");
        std::fs::create_dir(&gone).unwrap();
        std::fs::create_dir(&other).unwrap();
        let ops = WorktreeOps::new();
        assert!(ops.note_failed_check(&gone, "git said no"));
        assert!(!ops.note_failed_check(&gone, "git said no"));

        std::fs::remove_dir(&gone).unwrap();
        assert!(ops.note_failed_check(&other, "git said no"));
        std::fs::create_dir(&gone).unwrap();

        assert!(
            ops.note_failed_check(&gone, "git said no"),
            "nothing is remembered about the removed worktree"
        );
    }
}
