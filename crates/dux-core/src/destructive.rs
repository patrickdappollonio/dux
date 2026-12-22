//! The one gate in front of every destructive file operation dux performs on a
//! folder. The types enforce the order: claim every target, ask the engine, then
//! clear it against the whole occupancy rule for a [`Cleared`] that names its paths.

use std::path::{Path, PathBuf};

use crate::process_sessions::{AgentProcessRegistry, ProcessIdentity, ProcessSession};

/// The kind of thing that stopped a destructive operation, so a caller can tell
/// the person what to do about it without reading the refusal's text.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Blocker {
    /// A running agent, terminal or other program is in the way.
    Occupied,
    /// A nested worktree or another project's repository stands there.
    Nested,
    /// Another dux operation holds the place.
    Claimed,
    /// Something dux is still starting there.
    Starting,
    /// A standalone agent's folder stands there, whether or not anything runs in it.
    Standalone,
    /// A worktree the person made, with an agent in it, stands there.
    PersonsWorktree,
    /// What stands there could not be read, so nobody can say what it is.
    Unreadable,
}

/// What stands in the way of deleting or moving one path and everything under
/// it, as the engine saw it, plus what still has to be looked at off the engine thread.
#[derive(Clone, Debug)]
struct CheckedTarget {
    path: PathBuf,
    occupant: Option<crate::prose::Prose>,
    /// What kind of thing `occupant` is.
    blocker: Blocker,
    sessions: Vec<ProcessSession>,
    known: Vec<ProcessIdentity>,
}

/// Built on the engine thread by `Engine::destructive_check`; cleared off it.
#[derive(Clone)]
pub struct DestructiveCheck {
    targets: Vec<CheckedTarget>,
    registry: AgentProcessRegistry,
    /// The session database and the path registry, for asking the occupancy
    /// rule again at the moment of clearing.
    db_path: PathBuf,
    ops: crate::worktree_ops::WorktreeOps,
    /// Where an operation that outlived its silent folder says how it ended.
    told: Option<std::sync::mpsc::Sender<crate::worker::WorkerEvent>>,
}

impl std::fmt::Debug for DestructiveCheck {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DestructiveCheck")
            .field("targets", &self.targets)
            .finish_non_exhaustive()
    }
}

impl DestructiveCheck {
    pub(crate) fn new(
        path: &Path,
        occupant: Option<crate::prose::Prose>,
        sessions: Vec<ProcessSession>,
        known: Vec<ProcessIdentity>,
        registry: AgentProcessRegistry,
        db_path: PathBuf,
        ops: crate::worktree_ops::WorktreeOps,
    ) -> Self {
        Self {
            targets: vec![CheckedTarget {
                path: path.to_path_buf(),
                occupant,
                blocker: Blocker::Occupied,
                sessions,
                known,
            }],
            registry,
            db_path,
            ops,
            told: None,
        }
    }

    /// Says on the surfaces through `told` how an operation that outlived its
    /// silent folder ended.
    #[must_use]
    pub(crate) fn telling(
        mut self,
        told: std::sync::mpsc::Sender<crate::worker::WorkerEvent>,
    ) -> Self {
        self.told = Some(told);
        self
    }

    /// Run `work`, the operation this check guards, as
    /// [`crate::folder_wait::unless_silent`] runs it: what it answered, or, when a
    /// target's folder stopped answering meanwhile, the sentence that says so. The
    /// surfaces hear how it ended once the folder answers, under `key`, the key of
    /// the final that sentence went out as, so it is replaced. Blocking: call it
    /// off the engine thread.
    ///
    /// # Errors
    ///
    /// The sentence naming the folder that stopped answering and what to do.
    ///
    /// # Panics
    ///
    /// When `work` does.
    pub fn unless_silent<T, E>(
        &self,
        doing: crate::folder_wait::Doing,
        key: Option<String>,
        work: impl FnOnce() -> Result<T, E> + Send + 'static,
    ) -> Result<Result<T, E>, crate::prose::Prose>
    where
        T: Send + 'static,
        E: std::fmt::Display + Send + 'static,
    {
        let folders: Vec<PathBuf> = self.targets.iter().map(|t| t.path.clone()).collect();
        let Some(target) = folders.first().cloned() else {
            return Ok(work());
        };
        let told = self.told.clone();
        let shown = crate::home_path::shorten_home(&target);
        let late_target = target.clone();
        let late = move |ended: Result<Result<T, E>, crate::folder_wait::Panicked>| {
            let status = match ended {
                Err(crate::folder_wait::Panicked) => crate::engine::StatusUpdate::warning(
                    crate::folder_wait::panicked_after_giving_up(doing, &late_target),
                ),
                Ok(Ok(_)) => crate::engine::StatusUpdate::info(
                    crate::prose::Prose::new()
                        .text(format!("dux finished {} ", doing.ongoing()))
                        .name(shown)
                        .text(" once its folder answered again."),
                ),
                Ok(Err(why)) => crate::engine::StatusUpdate::warning(
                    crate::prose::Prose::new()
                        .text(format!("dux did not finish {} ", doing.ongoing()))
                        .name(shown)
                        .text(" once its folder answered again. ")
                        .then(crate::prose::Prose::from(why.to_string()).into_sentence())
                        .text(" Look at the changes again to see what is left."),
                ),
            };
            match told {
                Some(told) => crate::folder_wait::say_how_it_ended(&told, key, status),
                None => crate::logger::warn(&status.message),
            }
        };
        crate::folder_wait::unless_silent(&folders, work, late)
            .map_err(|why| crate::folder_wait::gave_up(doing, &target, &why))
    }

    /// Says what kind of thing the occupant given to [`Self::new`] is.
    #[must_use]
    pub(crate) fn occupied_by(mut self, blocker: Blocker) -> Self {
        for target in &mut self.targets {
            target.blocker = blocker;
        }
        self
    }

    /// One check covering the paths of both (both ends of a move).
    #[must_use]
    pub fn and(mut self, other: DestructiveCheck) -> Self {
        self.targets.extend(other.targets);
        self
    }

    /// The refusal the engine's own state already gives, with no blocking read,
    /// so a caller on the engine thread can refuse at once. `None` says only that
    /// [`Self::clear`] has more to look at.
    pub(crate) fn refused_now_prose(&self, what: &str) -> Option<crate::prose::Prose> {
        self.targets.iter().find_map(|target| {
            target.occupant.as_ref().map(|reason| {
                crate::prose::Prose::new()
                    .text(format!("dux did not {what} "))
                    .name(crate::home_path::shorten_home(&target.path))
                    .text(": ")
                    .then(reason.clone())
                    .text(".")
            })
        })
    }

    /// Clear the operation, or refuse it with the sentence naming what is in the
    /// way. `what` is the verb ("delete", "move"). Blocking: call it off the engine
    /// thread, and every target must be held by one of `claims`.
    ///
    /// # Errors
    ///
    /// A [`Refused`] naming the path and why it may not go.
    pub fn clear<'a>(
        &self,
        claims: &[&'a crate::worktree_ops::DestructiveClaim],
        what: &str,
    ) -> Result<Cleared<'a>, Refused> {
        self.clear_prose(claims, what)
            .map_err(|prose| Refused(prose.plain()))
    }

    /// [`Self::clear`], returning the refusal as [`crate::prose::Prose`] so every
    /// named path and occupant renders as a name chip on both surfaces.
    ///
    /// # Errors
    ///
    /// A [`crate::prose::Prose`] naming the path and occupant as chips and why it may not go.
    pub fn clear_prose<'a>(
        &self,
        claims: &[&'a crate::worktree_ops::DestructiveClaim],
        what: &str,
    ) -> Result<Cleared<'a>, crate::prose::Prose> {
        self.clear_or_say_why_prose(claims)
            .map_err(|(path, _, reason)| {
                crate::prose::Prose::new()
                    .text(format!("dux did not {what} "))
                    .name(crate::home_path::shorten_home(&path))
                    .text(": ")
                    .then(reason)
                    .text(".")
            })
    }

    /// [`Self::clear`], answering a refusal with the path and the bare reason
    /// (a phrase), for a caller that words the sentence itself.
    pub(crate) fn clear_or_say_why<'a>(
        &self,
        claims: &[&'a crate::worktree_ops::DestructiveClaim],
    ) -> Result<Cleared<'a>, (PathBuf, Blocker, String)> {
        self.clear_or_say_why_prose(claims)
            .map_err(|(path, blocker, reason)| (path, blocker, reason.plain()))
    }

    fn clear_or_say_why_prose<'a>(
        &self,
        claims: &[&'a crate::worktree_ops::DestructiveClaim],
    ) -> Result<Cleared<'a>, (PathBuf, Blocker, crate::prose::Prose)> {
        crate::engine::destructive_guard::assert_off_engine_thread(
            "clearing a destructive operation",
        );
        for target in &self.targets {
            let refused = |blocker: Blocker, reason: crate::prose::Prose| {
                (target.path.clone(), blocker, reason)
            };
            if !claims.iter().any(|claim| claim.covers(&target.path)) {
                return Err(refused(
                    Blocker::Claimed,
                    crate::prose::Prose::from(
                        "it was not claimed first, so something could still start in it",
                    ),
                ));
            }
            // Asked of the disk here; an error from a link's target says nothing of the link.
            let place = crate::folder_wait::place_now(&target.path);
            if place.is_none_or(|place| place.is_unheard() && !place.link) {
                return Err(refused(
                    Blocker::Unreadable,
                    crate::prose::Prose::from("it did not answer").text(crate::engine::RECONNECT),
                ));
            }
            // A spawn that began before the claim registers its session in a
            // moment; the look below must see it.
            if !self
                .registry
                .wait_for_spawns(&target.path, crate::process_sessions::SPAWN_WAIT)
            {
                return Err(refused(
                    Blocker::Starting,
                    crate::prose::Prose::from(
                        "something dux is starting in it has not finished starting",
                    ),
                ));
            }
            let reason = target
                .occupant
                .clone()
                .map(|reason| (target.blocker, reason))
                .or_else(|| {
                    // The whole rule again: an agent or project created since the
                    // engine was asked is already in the database.
                    match crate::engine::stored_occupant(
                        &self.db_path,
                        &self.ops,
                        &target.path,
                        None,
                    ) {
                        Ok(occupant) => occupant.map(|occupant| {
                            (occupant.blocker(), occupant.prose_for(Some(&target.path)))
                        }),
                        Err(message) => {
                            Some((Blocker::Occupied, crate::prose::Prose::new().text(message)))
                        }
                    }
                })
                .or_else(|| {
                    let mut sessions = target.sessions.clone();
                    if !crate::engine::is_symlink(&target.path) {
                        sessions.extend(self.registry.sessions_in(&target.path));
                        sessions.extend(self.registry.standalone_sessions_in(&target.path));
                        sessions.sort_by_key(|session| (session.sid, session.started_at));
                        sessions.dedup();
                    }
                    if sessions.is_empty() {
                        return None;
                    }
                    match self.registry.running_members(&sessions, &target.known) {
                        Ok(running) => (!running.is_empty()).then(|| {
                            (
                                Blocker::Occupied,
                                crate::prose::Prose::new().text(format!(
                                    "something dux started there is still running ({})",
                                    crate::process_sessions::describe(&running)
                                )),
                            )
                        }),
                        Err(reason) => {
                            Some((Blocker::Unreadable, crate::prose::Prose::new().text(reason)))
                        }
                    }
                })
                .or_else(|| {
                    // A link's removal leaves its target, and whoever works
                    // in it, where they are.
                    if crate::engine::is_symlink(&target.path) {
                        return None;
                    }
                    self.registry
                        .cwd_occupant(&target.path, &[])
                        .map(|reason| (Blocker::Occupied, reason))
                });
            if let Some((blocker, reason)) = reason {
                return Err(refused(blocker, reason));
            }
        }
        Ok(Cleared {
            keys: self
                .targets
                .iter()
                .map(|target| crate::worktree_ops::lexical_key(&target.path))
                .collect(),
            _claims: std::marker::PhantomData,
            #[cfg(test)]
            any: false,
        })
    }
}

/// Proof that the paths it names were cleared for a destructive operation a
/// moment ago, while claimed. Only [`DestructiveCheck::clear`] makes one.
#[derive(Debug)]
pub struct Cleared<'a> {
    keys: Vec<PathBuf>,
    _claims: std::marker::PhantomData<&'a crate::worktree_ops::DestructiveClaim>,
    #[cfg(test)]
    any: bool,
}

impl Cleared<'_> {
    /// Refuse unless `path` is one of the paths this clearance was granted
    /// for: a clearance for one folder never licenses another.
    ///
    /// # Errors
    ///
    /// Fails when `path` is not one of the paths this clearance was granted for.
    pub fn require(&self, path: &Path) -> anyhow::Result<()> {
        #[cfg(test)]
        if self.any {
            return Ok(());
        }
        let key = crate::worktree_ops::lexical_key(path);
        if self
            .keys
            .iter()
            .any(|cleared| crate::worktree_ops::spelled_same(cleared, &key))
        {
            Ok(())
        } else {
            Err(anyhow::anyhow!(
                "dux did not touch {}: it was not the folder that was checked for anything \
                 living in it",
                crate::home_path::shorten_home(path)
            ))
        }
    }

    /// A clearance for any path, for unit tests of the file operations
    /// themselves (which have no engine to ask).
    #[cfg(test)]
    pub(crate) fn any_for_tests() -> Cleared<'static> {
        Cleared {
            keys: Vec::new(),
            _claims: std::marker::PhantomData,
            any: true,
        }
    }
}

/// A destructive operation refused because something lives where it would
/// delete or move. Surfaces answer it as a conflict, with this sentence.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Refused(pub String);

impl std::fmt::Display for Refused {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for Refused {}

#[cfg(test)]
mod tests {
    use super::*;

    fn check(path: &Path, occupant: Option<String>, db: &Path) -> DestructiveCheck {
        DestructiveCheck::new(
            path,
            occupant.map(|reason| crate::prose::Prose::new().text(reason)),
            Vec::new(),
            Vec::new(),
            AgentProcessRegistry::default(),
            db.to_path_buf(),
            crate::worktree_ops::WorktreeOps::new(),
        )
    }

    #[test]
    fn a_clearance_covers_only_the_paths_it_was_granted_for() {
        let tmp = tempfile::tempdir().unwrap();
        let db = tmp.path().join("sessions.sqlite3");
        crate::storage::SessionStore::open(&db).unwrap();
        let a = tmp.path().join("a");
        let b = tmp.path().join("b");
        std::fs::create_dir_all(&a).unwrap();
        std::fs::create_dir_all(&b).unwrap();
        let ops = crate::worktree_ops::WorktreeOps::new();
        let claim = ops.claim_for_destructive(&a).unwrap();
        let cleared = check(&a, None, &db).clear(&[&claim], "delete").unwrap();
        cleared.require(&a).unwrap();
        assert!(cleared.require(&b).is_err());
        assert!(cleared.require(&a.join("inside")).is_err());
    }

    #[test]
    fn a_check_without_a_claim_on_its_target_is_refused() {
        let tmp = tempfile::tempdir().unwrap();
        let db = tmp.path().join("sessions.sqlite3");
        let a = tmp.path().join("a");
        let b = tmp.path().join("b");
        let ops = crate::worktree_ops::WorktreeOps::new();
        let claim_on_b = ops.claim_for_destructive(&b).unwrap();
        let refused = check(&a, None, &db)
            .clear(&[&claim_on_b], "delete")
            .unwrap_err();
        assert!(refused.0.contains("not claimed first"), "{refused}");
    }

    #[test]
    fn an_occupant_refuses_with_its_reason() {
        let tmp = tempfile::tempdir().unwrap();
        let db = tmp.path().join("sessions.sqlite3");
        let ops = crate::worktree_ops::WorktreeOps::new();
        let claim = ops.claim_for_destructive(tmp.path()).unwrap();
        let refused = check(
            tmp.path(),
            Some("project \"p\" has its repository at it".to_string()),
            &db,
        )
        .clear(&[&claim], "move")
        .unwrap_err();
        assert!(refused.0.starts_with("dux did not move "), "{refused}");
        assert!(refused.0.contains("project \"p\""), "{refused}");
    }

    /// A project written to the database after the engine was asked is
    /// found when clearing: the whole rule is asked again.
    #[test]
    fn a_project_added_after_the_check_refuses_the_clearance() {
        let tmp = tempfile::tempdir().unwrap();
        let db = tmp.path().join("sessions.sqlite3");
        let target = tmp.path().join("vendor");
        std::fs::create_dir_all(&target).unwrap();
        let ops = crate::worktree_ops::WorktreeOps::new();
        let claim = ops.claim_for_destructive(&target).unwrap();
        let pending = check(&target, None, &db);
        crate::storage::SessionStore::open(&db)
            .unwrap()
            .upsert_project(&crate::config::ProjectConfig {
                id: "p".to_string(),
                path: target.to_string_lossy().into_owned(),
                name: Some("vendor".to_string()),
                default_provider: None,
                leading_branch: None,
                auto_reopen_agents: None,
                startup_command: None,
                env: std::collections::BTreeMap::default(),
            })
            .unwrap();
        let refused = pending.clear(&[&claim], "delete").unwrap_err();
        assert!(refused.0.contains("project \"vendor\""), "{refused}");
        let short = crate::home_path::shorten_home(&target);
        assert_eq!(
            refused.0.matches(&short).count(),
            1,
            "same-folder project occupant must name the folder once: {refused}"
        );
    }

    /// The folder being deleted answers with an error (EACCES here, as a
    /// failing network share answers EIO): dux could not hear it, so nothing
    /// is deleted and the person gets the sentence about the drive.
    #[test]
    fn a_folder_that_answers_with_an_error_is_not_deleted() {
        use std::os::unix::fs::PermissionsExt as _;
        let tmp = tempfile::tempdir().unwrap();
        let db = tmp.path().join("sessions.sqlite3");
        crate::storage::SessionStore::open(&db).unwrap();
        let share = tmp.path().join("share");
        let target = share.join("scratch");
        std::fs::create_dir_all(&target).unwrap();
        let ops = crate::worktree_ops::WorktreeOps::new();
        let claim = ops.claim_for_destructive(&target).unwrap();
        std::fs::set_permissions(&share, std::fs::Permissions::from_mode(0o000)).unwrap();
        let unreadable = crate::folder_wait::place_now(&target).is_some_and(|p| p.is_unheard());
        let cleared = check(&target, None, &db).clear_prose(&[&claim], "delete");
        let stored = crate::engine::stored_occupant(&db, &ops, &target, None);
        std::fs::set_permissions(&share, std::fs::Permissions::from_mode(0o755)).unwrap();
        if !unreadable {
            // Running as root, the folder answers whatever its mode.
            return;
        }
        let refused = cleared
            .expect_err("an unheard folder is not cleared")
            .plain();
        assert!(refused.contains("did not answer"), "{refused}");
        assert!(refused.contains("network share"), "{refused}");
        assert_eq!(stored, Ok(Some(crate::engine::Occupant::NoAnswer)));
        assert!(target.exists());
    }

    #[test]
    fn same_folder_agent_occupant_names_the_folder_once() {
        let (mut engine, _tmp) = crate::engine::test_support::test_engine();
        let target = tempfile::tempdir().unwrap();
        let target_str = target.path().to_string_lossy().into_owned();
        let short = crate::home_path::shorten_home(target.path());

        let mut managed = crate::engine::test_support::sample_session("s1", "p1", "a");
        managed
            .workspace
            .as_managed_mut()
            .expect("managed")
            .worktree_path = target_str.clone();
        engine.sessions.push(managed);

        let claim = engine
            .worktree_ops()
            .claim_for_destructive(target.path())
            .unwrap();
        let refused_now = engine
            .destructive_check(target.path())
            .refused_now_prose("delete")
            .expect("managed agent refuses")
            .plain();
        assert_eq!(
            refused_now.matches(&short).count(),
            1,
            "managed agent occupant must name the folder once: {refused_now}"
        );
        let refused_clear_prose = engine
            .destructive_check(target.path())
            .clear_prose(&[&claim], "delete")
            .unwrap_err();
        assert!(
            refused_clear_prose
                .segments()
                .contains(&crate::prose::ProseSegment::Name {
                    name: short.clone(),
                    quoted: false,
                })
                && refused_clear_prose
                    .segments()
                    .contains(&crate::prose::ProseSegment::Name {
                        name: "s1-title".into(),
                        quoted: true,
                    }),
            "clear_prose must carry folder and occupant name as chips: {:?}",
            refused_clear_prose.segments()
        );
        let refused_clear = refused_clear_prose.plain();
        assert_eq!(
            refused_clear.matches(&short).count(),
            1,
            "clear_prose for managed agent occupant must name the folder once: {refused_clear}"
        );

        engine.sessions.clear();
        let mut standalone =
            crate::engine::test_support::sample_standalone_session("s2", &target_str);
        standalone.title = Some("solo".to_string());
        engine.sessions.push(standalone);
        let refused_solo_prose = engine
            .destructive_check(target.path())
            .clear_prose(&[&claim], "delete")
            .unwrap_err();
        assert!(
            refused_solo_prose
                .segments()
                .contains(&crate::prose::ProseSegment::Name {
                    name: short.clone(),
                    quoted: false,
                })
                && refused_solo_prose
                    .segments()
                    .contains(&crate::prose::ProseSegment::Name {
                        name: "solo".into(),
                        quoted: true,
                    }),
            "clear_prose must carry folder and standalone occupant name as chips: {:?}",
            refused_solo_prose.segments()
        );
        let refused_solo = refused_solo_prose.plain();
        assert_eq!(
            refused_solo.matches(&short).count(),
            1,
            "standalone agent occupant must name the folder once: {refused_solo}"
        );
    }
}
