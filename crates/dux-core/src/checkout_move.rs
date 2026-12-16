//! Pre-move occupancy guard for git pull and branch switch: claims and checks
//! every path git would overwrite, replace, or empty before moving HEAD.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{Context, Result, anyhow};

use crate::destructive::Blocker;
use crate::process_sessions::AgentProcessRegistry;
use crate::worktree_ops::{DestructiveClaim, WorktreeOps};

const CLAIMED_BY: &str = "a pull or branch switch";

/// Snapshot of engine occupancy facts for checking a git pull or branch switch
/// off the engine thread (built by `Engine::checkout_move_guard`).
#[derive(Clone, Default)]
pub struct CheckoutMoveGuard {
    registry: AgentProcessRegistry,
    db_path: PathBuf,
    ops: WorktreeOps,
    // Engine-thread snapshot; the session DB is also re-read during clear().
    agents: Vec<crate::model::AgentSession>,
    projects: Vec<(String, String)>,
    ptys: Vec<Pty>,
}

/// A PTY as the occupancy rule takes it: the folder it started in, its
/// process session, what to call it, and whether it is stopping.
pub(crate) type Pty = (
    PathBuf,
    Option<crate::process_sessions::ProcessSession>,
    &'static str,
    bool,
);

impl std::fmt::Debug for CheckoutMoveGuard {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CheckoutMoveGuard")
            .field("db_path", &self.db_path)
            .field("agents", &self.agents.len())
            .field("projects", &self.projects)
            .finish_non_exhaustive()
    }
}

/// Holds the claims on every folder a cleared move would remove, so nothing
/// starts in one of them until git has moved the tree. Drop it after the move.
#[must_use = "the move must run while the clearance is held"]
#[derive(Debug)]
pub struct MoveClearance {
    _claims: Vec<DestructiveClaim>,
}

impl CheckoutMoveGuard {
    pub(crate) fn new(
        registry: AgentProcessRegistry,
        db_path: PathBuf,
        ops: WorktreeOps,
        agents: Vec<crate::model::AgentSession>,
        projects: Vec<(String, String)>,
        ptys: Vec<Pty>,
    ) -> Self {
        Self {
            registry,
            db_path,
            ops,
            agents,
            projects,
            ptys,
        }
    }

    /// Claims and checks every path moving HEAD to commit `target` would touch;
    /// `what` names the action in refusals. Blocking — run on a worker and hold until done.
    pub fn clear(&self, checkout: &Path, target: &str, what: &str) -> Result<MoveClearance> {
        crate::engine::destructive_guard::assert_off_engine_thread(
            "checking what a pull or branch switch would remove",
        );
        let changes = incoming_entries(checkout, target)?;
        let entries = &changes.entries;
        let tracked = tracked_at_head(checkout, &candidate_paths(checkout, entries))?;
        let mut locations =
            locations_git_would_replace(checkout, entries, &|path| tracked.contains(path));
        let mut known: HashSet<PathBuf> = locations.iter().map(|at| at.path.clone()).collect();
        for deleted in &changes.deleted {
            let at = checkout.join(deleted);
            if crate::engine::is_symlink(&at) && known.insert(at.clone()) {
                locations.push(Location {
                    path: at,
                    kind: LocationKind::LinkRemoved,
                });
            }
        }
        for folder in folders_left_empty(checkout, &changes) {
            if known.insert(folder.clone()) {
                locations.push(Location {
                    path: folder,
                    kind: LocationKind::FolderEmptied,
                });
            }
        }
        let mut claims = Vec::with_capacity(locations.len());
        for location in &locations {
            let claim = self
                .ops
                .claim_for_destructive_as(
                    &location.path,
                    crate::worktree_ops::DESTRUCTIVE_CLAIM_WAIT,
                    CLAIMED_BY,
                )
                .map_err(|reason| {
                    refusal(
                        checkout,
                        location,
                        what,
                        Blocker::Claimed,
                        &reason.to_string(),
                    )
                })?;
            claims.push(claim);
        }
        // Where a folder dux has never learned about leads decides nothing here
        // but its own answer, so without one nothing is replaced.
        if !locations.is_empty()
            && let Some(silent) = crate::engine::silent_among(&self.agents, &self.projects)
                .into_iter()
                .find(|folder| crate::folder_wait::known(folder).is_none())
        {
            return Err(anyhow::Error::new(Refusal {
                text: format!(
                    "dux did not {what}: the folder {} did not answer, and dux has never learned \
                     where it leads; check that the drive or network share it is on is \
                     connected, then try again",
                    crate::home_path::shorten_home(&silent)
                ),
                blocker: Blocker::Unreadable,
            }));
        }
        // Wait for in-flight spawns started before the claims to register before checking.
        if !locations.is_empty()
            && !self
                .registry
                .wait_for_spawns(checkout, crate::process_sessions::SPAWN_WAIT)
        {
            return Err(anyhow::Error::new(Refusal {
                text: format!(
                    "dux did not {what}: something dux is starting in {} has not finished \
                     starting; try again in a moment",
                    crate::home_path::shorten_home(checkout)
                ),
                blocker: Blocker::Starting,
            }));
        }
        for (location, claim) in locations.iter().zip(&claims) {
            // Symlinks are judged at their own path only; removing a link spares its target.
            let shape = if crate::engine::is_symlink(&location.path) {
                LocationShape::Link
            } else {
                LocationShape::Folder
            };
            // What lives in it (a folder or a link removed whole) ...
            if let Err((_, blocker, reason)) =
                self.check(&location.path, shape).clear_or_say_why(&[claim])
            {
                return Err(refusal(checkout, location, what, blocker, &reason));
            }
            // ... and what it lives in.
            if let Some((blocker, reason)) =
                self.occupant_around(checkout, &location.path, shape)?
            {
                return Err(refusal(checkout, location, what, blocker, &reason));
            }
        }
        Ok(MoveClearance { _claims: claims })
    }

    // Checks for occupants containing `location` inside `checkout` (excluding
    // ancestors of `checkout` itself); fails closed if the session DB is unreadable.
    fn occupant_around(
        &self,
        checkout: &Path,
        location: &Path,
        shape: LocationShape,
    ) -> Result<Option<(Blocker, String)>> {
        let link = shape == LocationShape::Link;
        let lexical = crate::worktree_ops::lexical_key(location);
        let contains_location = |dir: &Path| {
            if link {
                crate::worktree_ops::spellings(dir)
                    .iter()
                    .any(|outer| crate::worktree_ops::spelled_under(&lexical, outer))
            } else {
                crate::worktree_ops::folder_contains(dir, location)
            }
        };
        let around = |dir: &Path| {
            contains_location(dir) && !crate::worktree_ops::folder_contains(dir, checkout)
        };
        let (stored_agents, stored_projects) = crate::storage::SessionStore::open_live(
            &self.db_path,
        )
        .and_then(|store| Ok((store.load_sessions()?, store.load_projects()?)))
        .map_err(|e| {
            anyhow!(
                "dux could not read its list of agents and projects to confirm nothing lives \
                     there ({e:#})"
            )
        })?;
        if let Some(agent) = self
            .agents
            .iter()
            .chain(&stored_agents)
            .find(|agent| around(Path::new(agent.directory())))
        {
            let occupant = crate::engine::Occupant::Agent {
                id: agent.id.clone(),
                label: agent.display_label(),
                directory: agent.directory().to_string(),
                standalone: agent.workspace.as_managed().is_none(),
                exact: false,
            };
            return Ok(Some((occupant.blocker(), occupant.reason())));
        }
        let stored_projects: Vec<(String, String)> = stored_projects
            .into_iter()
            .map(|project| {
                (
                    project.name.clone().unwrap_or_else(|| project.path.clone()),
                    project.path,
                )
            })
            .collect();
        if let Some((name, path)) = self
            .projects
            .iter()
            .chain(&stored_projects)
            .find(|(_, path)| around(Path::new(path)))
        {
            let occupant = crate::engine::Occupant::Project {
                name: name.clone(),
                path: path.clone(),
            };
            return Ok(Some((occupant.blocker(), occupant.reason())));
        }
        if let Some((_, _, what, _)) = self.ptys.iter().find(|(dir, ..)| around(dir)) {
            return Ok(Some((Blocker::Occupied, (*what).to_string())));
        }
        if let Some((_, kinds)) = self.ops.holders_where(&|held| around(held)).first() {
            return Ok(Some((
                Blocker::Claimed,
                format!(
                    "{} is running there",
                    crate::worktree_ops::describe_holders(kinds)
                ),
            )));
        }
        let sessions = self
            .registry
            .sessions_matching(|started_in| around(started_in));
        if !sessions.is_empty() {
            let running = match self.registry.running_members(&sessions, &[]) {
                Ok(running) => running,
                Err(reason) => return Ok(Some((Blocker::Unreadable, reason))),
            };
            if !running.is_empty() {
                return Ok(Some((
                    Blocker::Occupied,
                    format!(
                        "something dux started there is still running ({})",
                        crate::process_sessions::describe(&running)
                    ),
                )));
            }
        }
        Ok(self
            .registry
            .cwd_occupant_where(&around, &[])
            .map(|reason| (Blocker::Occupied, reason.plain())))
    }

    fn check(&self, folder: &Path, shape: LocationShape) -> crate::destructive::DestructiveCheck {
        let link = shape == LocationShape::Link;
        let facts = crate::engine::OccupancyFacts {
            agents: &self.agents,
            projects: &self.projects,
            ops: &self.ops,
            // Removing a link spares its target and any PTY working there.
            ptys: if link { Vec::new() } else { self.ptys.clone() },
            silent: crate::engine::silent_among(&self.agents, &self.projects),
        };
        let occupant = if link {
            crate::engine::link_occupant_in(folder, None, &facts)
        } else {
            crate::engine::occupant_in(
                folder,
                None,
                crate::engine::StoppingProcesses::Occupy,
                &facts,
            )
        }
        .map(|occupant| (occupant.blocker(), occupant.prose_for(Some(folder))));
        let blocker = occupant
            .as_ref()
            .map_or(Blocker::Occupied, |(blocker, _)| *blocker);
        let occupant = occupant.map(|(_, prose)| prose);
        let sessions = if link {
            self.registry.sessions_matching(|recorded| {
                crate::engine::recorded_at_or_through_link(folder, recorded)
            })
        } else {
            let mut sessions = self.registry.sessions_in(folder);
            sessions.extend(self.registry.standalone_sessions_in(folder));
            sessions
        };
        let known = self.registry.survivors_of(&sessions);
        crate::destructive::DestructiveCheck::new(
            folder,
            occupant,
            sessions,
            known,
            self.registry.clone(),
            self.db_path.clone(),
            self.ops.clone(),
        )
        .occupied_by(blocker)
    }
}

/// dux declined to move the checkout because of what lives where git would write. The text
/// is for the log and the command line; a status says it in a sentence of its own, chosen by
/// the [`Blocker`].
#[derive(Debug)]
pub(crate) struct Refusal {
    text: String,
    blocker: Blocker,
}

impl Refusal {
    pub(crate) fn blocker(&self) -> Blocker {
        self.blocker
    }
}

impl std::fmt::Display for Refusal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.text)
    }
}

impl std::error::Error for Refusal {}

fn refusal(
    checkout: &Path,
    location: &Location,
    what: &str,
    blocker: Blocker,
    reason: &str,
) -> anyhow::Error {
    let relative = location
        .path
        .strip_prefix(checkout)
        .unwrap_or(&location.path)
        .display();
    let change = match location.kind {
        LocationKind::FolderWhereFileGoes => format!(
            "tracks a file at {relative}, so git would delete the folder there with everything \
             in it"
        ),
        LocationKind::Overwritten => {
            format!("tracks {relative}, so git would overwrite the file or link that stands there")
        }
        LocationKind::FileWhereFolderGoes => format!(
            "needs a folder at {relative}, so git would replace the file or link that stands \
             there"
        ),
        LocationKind::LinkRemoved => {
            format!("deletes {relative}, so git would remove the link that stands there")
        }
        LocationKind::FolderEmptied => format!(
            "deletes everything in {relative}, so git would remove the folder itself once it is \
             empty"
        ),
    };
    anyhow::Error::new(Refusal {
        text: format!(
            "dux did not {what}: the commit it would check out {change}, and {reason}. Nothing in \
             {} changed",
            crate::home_path::shorten_home(checkout)
        ),
        blocker,
    })
}

// `gitlink` is true for submodules (mode 160000), where git keeps a real directory.
#[derive(Clone, Debug, PartialEq, Eq)]
struct IncomingEntry {
    path: PathBuf,
    gitlink: bool,
}

/// Resolves `rev` (an OID, `HEAD`, `FETCH_HEAD`, or full ref — not a bare
/// dash-leading name) to its commit OID in `repo`, or `None`.
pub(crate) fn commit_id(repo: &Path, rev: &str) -> Result<Option<String>> {
    let output = Command::new("git")
        .arg("-C")
        .arg(repo)
        .args(["rev-parse", "--verify", "--quiet", "--end-of-options"])
        .arg(format!("{rev}^{{commit}}"))
        .output()
        .with_context(|| format!("failed to run git rev-parse in {}", repo.display()))?;
    if !output.status.success() {
        return Ok(None);
    }
    let id = String::from_utf8_lossy(&output.stdout).trim().to_string();
    Ok((!id.is_empty()).then_some(id))
}

fn incoming_entries(checkout: &Path, target: &str) -> Result<IncomingChanges> {
    let head = commit_id(checkout, "HEAD")?;
    let mut command = Command::new("git");
    command.arg("-C").arg(checkout);
    match &head {
        Some(head) => {
            command.args([
                "diff-tree",
                "-r",
                "-z",
                "--no-renames",
                // Override repo/submodule `ignore = all` so moving submodules are still listed.
                "--ignore-submodules=none",
                "--no-commit-id",
                head,
                target,
            ]);
        }
        None => {
            command.args(["ls-tree", "-r", "-z", "--full-tree", target]);
        }
    }
    let output = command
        .output()
        .with_context(|| format!("failed to run git in {}", checkout.display()))?;
    if !output.status.success() {
        return Err(crate::command_output::CommandFailed::new(
            format!(
                "dux could not work out what the move would change in {}",
                crate::home_path::shorten_home(checkout)
            ),
            checkout,
            &String::from_utf8_lossy(&output.stderr),
        )
        .into());
    }
    Ok(match head {
        Some(_) => parse_raw_diff(&output.stdout),
        None => IncomingChanges {
            entries: parse_ls_tree(&output.stdout),
            deleted: Vec::new(),
        },
    })
}

#[derive(Debug, Default, PartialEq, Eq)]
struct IncomingChanges {
    entries: Vec<IncomingEntry>,
    deleted: Vec<PathBuf>,
}

fn bytes_to_path(bytes: &[u8]) -> PathBuf {
    use std::os::unix::ffi::OsStrExt;
    PathBuf::from(std::ffi::OsStr::from_bytes(bytes))
}

/// `diff-tree -r -z --no-renames` output: a `:srcmode dstmode src dst status`
/// header, then the path, each NUL-terminated.
fn parse_raw_diff(out: &[u8]) -> IncomingChanges {
    let mut changes = IncomingChanges::default();
    let mut fields = out.split(|b| *b == 0);
    while let Some(header) = fields.next() {
        if header.is_empty() {
            continue;
        }
        let Some(path) = fields.next() else { break };
        let fields: Vec<&[u8]> = header
            .strip_prefix(b":")
            .unwrap_or_default()
            .split(|b| *b == b' ')
            .collect();
        let dst_mode = fields.get(1).copied().unwrap_or_default();
        if fields.get(4).is_some_and(|status| status.starts_with(b"D")) {
            changes.deleted.push(bytes_to_path(path));
            continue;
        }
        changes.entries.push(IncomingEntry {
            path: bytes_to_path(path),
            gitlink: dst_mode == b"160000",
        });
    }
    changes
}

// Returns the outermost directories git would rmdir once their tracked files
// are deleted; unreadable directories count as emptied (fail closed).
fn folders_left_empty(checkout: &Path, changes: &IncomingChanges) -> Vec<PathBuf> {
    let case = crate::worktree_ops::CaseRule::of_this_platform();
    let deleted: std::collections::HashSet<PathBuf> = changes
        .deleted
        .iter()
        .map(|path| crate::worktree_ops::case_key_with(path, case))
        .collect();
    let mut candidates: Vec<PathBuf> = Vec::new();
    for path in &changes.deleted {
        let mut at = path.parent();
        while let Some(folder) = at {
            if folder.as_os_str().is_empty() {
                break;
            }
            if !candidates.iter().any(|known| known == folder) {
                candidates.push(folder.to_path_buf());
            }
            at = folder.parent();
        }
    }
    let written_under = |folder: &Path| {
        changes
            .entries
            .iter()
            .any(|entry| crate::worktree_ops::spelled_under(&entry.path, folder))
    };
    let mut removed: Vec<PathBuf> = candidates
        .into_iter()
        .filter(|folder| {
            !written_under(folder) && only_deleted_paths_in(checkout, folder, &deleted, case)
        })
        .collect();
    let all = removed.clone();
    removed.retain(|folder| {
        !all.iter()
            .any(|other| other != folder && folder.starts_with(other))
    });
    removed
        .into_iter()
        .map(|folder| checkout.join(folder))
        .collect()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum LocationShape {
    Link,
    Folder,
}

// Fails closed: missing or unreadable entries count as deleted.
fn only_deleted_paths_in(
    checkout: &Path,
    folder: &Path,
    deleted: &std::collections::HashSet<PathBuf>,
    case: crate::worktree_ops::CaseRule,
) -> bool {
    let is_deleted =
        |path: &Path| deleted.contains(&crate::worktree_ops::case_key_with(path, case));
    let at = checkout.join(folder);
    let Ok(meta) = std::fs::symlink_metadata(&at) else {
        return true;
    };
    if !meta.is_dir() || meta.file_type().is_symlink() {
        return is_deleted(folder);
    }
    let Ok(listing) = std::fs::read_dir(&at) else {
        return true;
    };
    for entry in listing {
        let Ok(entry) = entry else {
            return true;
        };
        let child = folder.join(entry.file_name());
        let is_dir = entry
            .file_type()
            .is_ok_and(|kind| kind.is_dir() && !kind.is_symlink());
        let gone = if is_dir {
            only_deleted_paths_in(checkout, &child, deleted, case)
        } else {
            is_deleted(&child)
        };
        if !gone {
            return false;
        }
    }
    true
}

/// `ls-tree -r -z` output: `mode type id<TAB>path`, NUL-terminated.
fn parse_ls_tree(out: &[u8]) -> Vec<IncomingEntry> {
    out.split(|b| *b == 0)
        .filter(|record| !record.is_empty())
        .filter_map(|record| {
            let tab = record.iter().position(|b| *b == b'\t')?;
            let (meta, path) = record.split_at(tab);
            Some(IncomingEntry {
                path: bytes_to_path(&path[1..]),
                gitlink: meta.starts_with(b"160000"),
            })
        })
        .collect()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum LocationKind {
    FolderWhereFileGoes,
    Overwritten,
    FileWhereFolderGoes,
    FolderEmptied,
    LinkRemoved,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Location {
    path: PathBuf,
    kind: LocationKind,
}

fn candidate_paths(checkout: &Path, entries: &[IncomingEntry]) -> Vec<PathBuf> {
    let mut paths: Vec<PathBuf> = Vec::new();
    let mut seen: HashSet<PathBuf> = HashSet::new();
    for entry in entries {
        let mut at = PathBuf::new();
        for component in entry.path.components() {
            at.push(component);
            if std::fs::symlink_metadata(checkout.join(&at)).is_err() {
                break;
            }
            if seen.insert(at.clone()) {
                paths.push(at.clone());
            }
        }
    }
    paths
}

// Batch-checks which `paths` exist at HEAD; paths containing `\n` cannot be
// sent to `cat-file --batch-check` and are treated as untracked (fail closed).
fn tracked_at_head(
    checkout: &Path,
    paths: &[PathBuf],
) -> Result<std::collections::HashSet<PathBuf>> {
    use std::io::Write;
    use std::os::unix::ffi::OsStrExt;
    let mut tracked = std::collections::HashSet::new();
    let Some(head) = commit_id(checkout, "HEAD")? else {
        return Ok(tracked);
    };
    let asked: Vec<&PathBuf> = paths
        .iter()
        .filter(|path| !path.as_os_str().as_bytes().contains(&b'\n'))
        .collect();
    if asked.is_empty() {
        return Ok(tracked);
    }
    let mut input = Vec::new();
    for path in &asked {
        input.extend_from_slice(head.as_bytes());
        input.push(b':');
        input.extend_from_slice(path.as_os_str().as_bytes());
        input.push(b'\n');
    }
    let mut child = Command::new("git")
        .arg("-C")
        .arg(checkout)
        .args(["cat-file", "--batch-check=%(objecttype)"])
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .spawn()
        .with_context(|| format!("failed to run git cat-file in {}", checkout.display()))?;
    let mut stdin = child.stdin.take().expect("piped stdin");
    let writer = std::thread::spawn(move || stdin.write_all(&input));
    let output = child.wait_with_output()?;
    let _ = writer.join();
    if !output.status.success() {
        return Err(anyhow!(
            "dux could not ask git what {} tracks",
            crate::home_path::shorten_home(checkout)
        ));
    }
    // One answer line per question, in order: a type, or `<object> missing`.
    for (path, answer) in asked.iter().zip(output.stdout.split(|b| *b == b'\n')) {
        if matches!(answer, b"blob" | b"commit") {
            tracked.insert((*path).clone());
        }
    }
    Ok(tracked)
}

fn locations_git_would_replace(
    checkout: &Path,
    entries: &[IncomingEntry],
    tracked: &dyn Fn(&Path) -> bool,
) -> Vec<Location> {
    let mut found: Vec<Location> = Vec::new();
    let mut seen: HashSet<PathBuf> = HashSet::new();
    for entry in entries {
        let components: Vec<_> = entry.path.components().collect();
        let mut relative = PathBuf::new();
        for (index, component) in components.iter().enumerate() {
            relative.push(component);
            let at = checkout.join(&relative);
            let Ok(meta) = std::fs::symlink_metadata(&at) else {
                break;
            };
            let last = index + 1 == components.len();
            let kind = if meta.is_dir() && !meta.file_type().is_symlink() {
                if !last {
                    continue;
                }
                // Git keeps an existing directory at a submodule path.
                (!entry.gitlink).then_some(LocationKind::FolderWhereFileGoes)
            } else if tracked(&relative) && !meta.file_type().is_symlink() {
                // Tracked symlinks are not skipped: replacing one can break a recorded agent/project path.
                None
            } else if !last {
                Some(LocationKind::FileWhereFolderGoes)
            } else {
                Some(LocationKind::Overwritten)
            };
            if let Some(kind) = kind
                && seen.insert(at.clone())
            {
                found.push(Location { path: at, kind });
            }
            break;
        }
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_read_from_disk_match_git_paths_under_the_case_rule() {
        let tmp = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(tmp.path().join("Docs")).unwrap();
        std::fs::write(tmp.path().join("Docs/Guide.md"), "g").unwrap();
        let deleted: std::collections::HashSet<PathBuf> = [Path::new("docs/guide.md")]
            .iter()
            .map(|path| {
                crate::worktree_ops::case_key_with(path, crate::worktree_ops::CaseRule::Folded)
            })
            .collect();
        assert!(
            only_deleted_paths_in(
                tmp.path(),
                Path::new("Docs"),
                &deleted,
                crate::worktree_ops::CaseRule::Folded
            ),
            "a case-folding filesystem: git's docs/guide.md is the Docs/Guide.md on disk"
        );
        let exact: std::collections::HashSet<PathBuf> =
            [PathBuf::from("docs/guide.md")].into_iter().collect();
        assert!(
            !only_deleted_paths_in(
                tmp.path(),
                Path::new("Docs"),
                &exact,
                crate::worktree_ops::CaseRule::Exact
            ),
            "a case-sensitive one: they are different files"
        );
        assert_eq!(
            crate::worktree_ops::case_key_with(
                Path::new("A/B"),
                crate::worktree_ops::CaseRule::Folded
            ),
            crate::worktree_ops::case_key_with(
                Path::new("a/b"),
                crate::worktree_ops::CaseRule::Folded
            )
        );
        assert_ne!(
            crate::worktree_ops::case_key_with(
                Path::new("A/B"),
                crate::worktree_ops::CaseRule::Exact
            ),
            crate::worktree_ops::case_key_with(
                Path::new("a/b"),
                crate::worktree_ops::CaseRule::Exact
            )
        );
    }

    #[test]
    fn a_tracked_link_is_never_an_ordinary_update() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("root");
        std::fs::create_dir_all(&root).unwrap();
        std::os::unix::fs::symlink(tmp.path(), root.join("work")).unwrap();
        std::fs::write(root.join("plain"), "x").unwrap();
        let entries = vec![
            IncomingEntry {
                path: "work".into(),
                gitlink: false,
            },
            IncomingEntry {
                path: "plain".into(),
                gitlink: false,
            },
        ];
        let found = locations_git_would_replace(&root, &entries, &|_| true);
        assert_eq!(
            found
                .into_iter()
                .map(|location| (location.path, location.kind))
                .collect::<Vec<_>>(),
            vec![(root.join("work"), LocationKind::Overwritten)],
            "the tracked link is judged; the tracked file is an ordinary update"
        );
    }

    fn places(root: &Path, entries: &[IncomingEntry]) -> Vec<(PathBuf, LocationKind)> {
        locations_git_would_replace(root, entries, &|_| false)
            .into_iter()
            .map(|location| (location.path, location.kind))
            .collect()
    }

    #[test]
    fn a_folder_where_a_file_goes_is_removed_and_one_on_the_way_is_not() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        std::fs::create_dir_all(root.join("scratch/inner")).unwrap();
        std::fs::create_dir_all(root.join("vendor/lib")).unwrap();
        std::fs::write(root.join("plain"), "file").unwrap();
        let entries = vec![
            IncomingEntry {
                path: "scratch".into(),
                gitlink: false,
            },
            IncomingEntry {
                path: "vendor/README".into(),
                gitlink: false,
            },
            IncomingEntry {
                path: "plain".into(),
                gitlink: false,
            },
            IncomingEntry {
                path: "new/dir/file".into(),
                gitlink: false,
            },
        ];
        assert_eq!(
            places(root, &entries),
            vec![
                (root.join("scratch"), LocationKind::FolderWhereFileGoes),
                (root.join("plain"), LocationKind::Overwritten),
            ]
        );
        // A path HEAD tracks is an ordinary update.
        let tracked =
            locations_git_would_replace(root, &entries, &|path| path == Path::new("plain"));
        assert_eq!(tracked.len(), 1);
    }

    #[test]
    fn a_submodule_entry_removes_nothing() {
        let tmp = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(tmp.path().join("sub")).unwrap();
        let entries = vec![IncomingEntry {
            path: "sub".into(),
            gitlink: true,
        }];
        assert_eq!(
            places(tmp.path(), &entries),
            Vec::<(PathBuf, LocationKind)>::new()
        );
    }

    #[test]
    fn a_link_at_a_submodule_path_is_removed() {
        let tmp = tempfile::tempdir().unwrap();
        let elsewhere = tmp.path().join("elsewhere");
        std::fs::create_dir_all(&elsewhere).unwrap();
        let root = tmp.path().join("root");
        std::fs::create_dir_all(&root).unwrap();
        std::os::unix::fs::symlink(&elsewhere, root.join("sub")).unwrap();
        let entries = vec![IncomingEntry {
            path: "sub".into(),
            gitlink: true,
        }];
        assert_eq!(
            places(&root, &entries),
            vec![(root.join("sub"), LocationKind::Overwritten)]
        );
    }

    #[test]
    fn a_link_on_the_way_to_a_submodule_is_removed() {
        let tmp = tempfile::tempdir().unwrap();
        let elsewhere = tmp.path().join("elsewhere");
        std::fs::create_dir_all(elsewhere.join("sub")).unwrap();
        let root = tmp.path().join("root");
        std::fs::create_dir_all(&root).unwrap();
        std::os::unix::fs::symlink(&elsewhere, root.join("libs")).unwrap();
        let entries = vec![IncomingEntry {
            path: "libs/sub".into(),
            gitlink: true,
        }];
        assert_eq!(
            places(&root, &entries),
            vec![(root.join("libs"), LocationKind::FileWhereFolderGoes)]
        );
    }

    #[test]
    fn a_link_on_the_way_is_removed() {
        let tmp = tempfile::tempdir().unwrap();
        let elsewhere = tmp.path().join("elsewhere");
        std::fs::create_dir_all(&elsewhere).unwrap();
        let root = tmp.path().join("root");
        std::fs::create_dir_all(&root).unwrap();
        std::os::unix::fs::symlink(&elsewhere, root.join("link")).unwrap();
        let entries = vec![IncomingEntry {
            path: "link/file".into(),
            gitlink: false,
        }];
        assert_eq!(
            places(&root, &entries),
            vec![(root.join("link"), LocationKind::FileWhereFolderGoes)]
        );
    }

    #[test]
    fn raw_diff_and_ls_tree_paths_are_read_byte_for_byte() {
        let raw = b":000000 100644 0000 1111 A\0odd name\nwith newline\0:100644 160000 1111 2222 T\0sub\0";
        assert_eq!(
            parse_raw_diff(raw).entries,
            vec![
                IncomingEntry {
                    path: "odd name\nwith newline".into(),
                    gitlink: false
                },
                IncomingEntry {
                    path: "sub".into(),
                    gitlink: true
                },
            ]
        );
        let deleting = b":100644 000000 1111 0000 D\0docs/guide.md\0";
        let changes = parse_raw_diff(deleting);
        assert_eq!(changes.entries, Vec::<IncomingEntry>::new());
        assert_eq!(changes.deleted, vec![PathBuf::from("docs/guide.md")]);
        let tree = b"100644 blob 1111\tscratch\x00160000 commit 2222\tsub\x00";
        assert_eq!(
            parse_ls_tree(tree),
            vec![
                IncomingEntry {
                    path: "scratch".into(),
                    gitlink: false
                },
                IncomingEntry {
                    path: "sub".into(),
                    gitlink: true
                },
            ]
        );
    }
}
