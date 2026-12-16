//! Where dux learns what is at a folder, which may sit on a drive that never
//! answers: every look runs on a thread of its own, one for each folder at a
//! time, and what it finds is kept for the threads that may not ask.

use std::cell::Cell;
use std::collections::HashMap;
use std::hash::Hash;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

/// How long a start or a reload waits, in all, for what it asks of the folders
/// it knows before it goes on without the answers still missing.
pub const START_WAIT: Duration = Duration::from_secs(2);

/// How long a folder goes without any answer before dux calls it silent.
pub const SILENT_AFTER: Duration = Duration::from_secs(10);

/// How often work that may hang on a folder checks that the folder still answers.
const CHECK_EVERY: Duration = Duration::from_secs(5);

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

thread_local! {
    static ASKS_NOTHING: Cell<bool> = const { Cell::new(false) };
}

/// While this lives, its thread compares folders by what dux last learned and
/// asks the disk nothing; see [`ask_nothing`].
#[derive(Debug)]
pub struct AsksNothing {
    previous: bool,
    // The mark is the thread's, so it cannot be dropped on another one.
    _thread: std::marker::PhantomData<*const ()>,
}

/// Mark this thread as one that asks no folder anything: the engine's and the
/// interface's, and any that holds a lock those take.
#[must_use = "the thread asks nothing only while the mark lives"]
pub fn ask_nothing() -> AsksNothing {
    AsksNothing {
        previous: ASKS_NOTHING.replace(true),
        _thread: std::marker::PhantomData,
    }
}

impl Drop for AsksNothing {
    fn drop(&mut self) {
        ASKS_NOTHING.set(self.previous);
    }
}

/// A mutex the engine's thread takes too, locked: whoever holds it asks no
/// folder anything, so a drive that does not answer never holds the lock.
pub(crate) struct LockedQuietly<'a, T> {
    guard: MutexGuard<'a, T>,
    mark: AsksNothing,
}

impl<'a, T> LockedQuietly<'a, T> {
    pub(crate) fn lock(mutex: &'a Mutex<T>) -> Self {
        let mark = ask_nothing();
        Self {
            guard: lock(mutex),
            mark,
        }
    }

    /// Let the lock go until `changed` is notified or `timeout` passes.
    pub(crate) fn wait_timeout(self, changed: &Condvar, timeout: Duration) -> Self {
        let Self { guard, mark } = self;
        Self {
            guard: changed
                .wait_timeout(guard, timeout)
                .unwrap_or_else(PoisonError::into_inner)
                .0,
            mark,
        }
    }
}

impl<T> std::ops::Deref for LockedQuietly<'_, T> {
    type Target = T;

    fn deref(&self) -> &T {
        &self.guard
    }
}

impl<T> std::ops::DerefMut for LockedQuietly<'_, T> {
    fn deref_mut(&mut self) -> &mut T {
        &mut self.guard
    }
}

/// Where a question about `path` reaches the disk. Test builds panic when the
/// thread is marked by [`ask_nothing`], and wait while a test holds the folder silent.
pub fn reach_disk(path: &Path) {
    #[cfg(any(test, feature = "test-support"))]
    {
        may_reach_disk(&path.display().to_string());
        silent::reach_disk(path);
    }
    #[cfg(not(any(test, feature = "test-support")))]
    let _ = path;
}

/// [`reach_disk`] for a program whose folder is not known here. `what` names it.
pub(crate) fn may_reach_disk(what: &str) {
    #[cfg(any(test, feature = "test-support"))]
    assert!(
        !ASKS_NOTHING.get(),
        "{what} was asked on a thread that asks no folder anything"
    );
    #[cfg(not(any(test, feature = "test-support")))]
    let _ = what;
}

/// Where a [`Look`] stands.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Late<T> {
    /// The folder answered.
    Answered(T),
    /// The folder has not answered yet.
    Waiting,
    /// No answer will ever come: the question could not be asked, or it panicked.
    Never,
}

#[derive(Debug)]
struct LookState<T> {
    started: Instant,
    found: Late<T>,
}

#[derive(Debug)]
struct LookSlot<T> {
    state: Mutex<LookState<T>>,
    changed: Condvar,
}

/// One question about a folder, asked on a thread of its own, and its answer.
#[derive(Debug)]
pub struct Look<T>(Arc<LookSlot<T>>);

impl<T> Clone for Look<T> {
    fn clone(&self) -> Self {
        Self(Arc::clone(&self.0))
    }
}

impl<T: Clone> Look<T> {
    fn new(found: Late<T>) -> Self {
        Self(Arc::new(LookSlot {
            state: Mutex::new(LookState {
                started: Instant::now(),
                found,
            }),
            changed: Condvar::new(),
        }))
    }

    /// A look that will never answer, as when it could not start.
    #[cfg(test)]
    pub(crate) fn never() -> Self {
        Self::new(Late::Never)
    }

    /// Where the look stands. Never blocks.
    pub fn take(&self) -> Late<T> {
        lock(&self.0.state).found.clone()
    }

    /// Wait for the answer until `deadline`.
    pub fn wait_until(&self, deadline: Instant) -> Late<T> {
        self.wait_while_before(|_| deadline)
    }

    /// Wait for the answer until the look is `limit` old, whoever began it.
    pub fn wait_within(&self, limit: Duration) -> Late<T> {
        self.wait_while_before(|started| started + limit)
    }

    /// Wait for the answer however long it takes.
    pub fn wait(&self) -> Late<T> {
        let mut state = lock(&self.0.state);
        while matches!(state.found, Late::Waiting) {
            state = self
                .0
                .changed
                .wait(state)
                .unwrap_or_else(PoisonError::into_inner);
        }
        state.found.clone()
    }

    fn wait_while_before(&self, deadline: impl Fn(Instant) -> Instant) -> Late<T> {
        let mut state = lock(&self.0.state);
        loop {
            let left = deadline(state.started).saturating_duration_since(Instant::now());
            if !matches!(state.found, Late::Waiting) || left.is_zero() {
                return state.found.clone();
            }
            state = self
                .0
                .changed
                .wait_timeout(state, left)
                .unwrap_or_else(PoisonError::into_inner)
                .0;
        }
    }

    /// Whether the folder has gone [`SILENT_AFTER`] without answering.
    pub fn is_silent(&self) -> bool {
        self.waits_for(SILENT_AFTER)
    }

    /// Whether the look has gone `long` without an answer.
    pub(crate) fn waits_for(&self, long: Duration) -> bool {
        let state = lock(&self.0.state);
        matches!(state.found, Late::Waiting) && state.started.elapsed() >= long
    }

    fn finish(&self, found: Late<T>) {
        lock(&self.0.state).found = found;
        self.0.changed.notify_all();
    }

    #[cfg(any(test, feature = "test-support"))]
    fn age(&self, by: Duration) {
        {
            let mut state = lock(&self.0.state);
            state.started = state.started.checked_sub(by).expect("an earlier instant");
        }
        self.0.changed.notify_all();
    }
}

/// The looks of one kind under way, one for each key: whoever asks about a key
/// that is being looked at joins that look.
#[derive(Debug)]
pub(crate) struct Looks<K, T>(Mutex<Option<HashMap<K, Look<T>>>>);

impl<K, T> Looks<K, T>
where
    K: Clone + Eq + Hash + Send + 'static,
    T: Clone + Send + 'static,
{
    pub(crate) const fn new() -> Self {
        Self(Mutex::new(None))
    }

    /// The look at `key` under way, or a new one that asks `question`.
    pub(crate) fn ask(
        &'static self,
        key: &K,
        question: impl FnOnce() -> T + Send + 'static,
    ) -> Look<T> {
        let mut under_way = lock(&self.0);
        let under_way = under_way.get_or_insert_with(HashMap::new);
        if let Some(look) = under_way.get(key) {
            return look.clone();
        }
        let look = Look::new(Late::Waiting);
        under_way.insert(key.clone(), look.clone());
        let (thread_key, thread_look) = (key.clone(), look.clone());
        let spawned = std::thread::Builder::new()
            .name("dux-folder-look".to_string())
            .spawn(move || {
                let found = std::panic::catch_unwind(std::panic::AssertUnwindSafe(question));
                self.end(&thread_key);
                thread_look.finish(found.map_or(Late::Never, Late::Answered));
            });
        if let Err(err) = spawned {
            crate::logger::error(&format!("could not start a look at a folder: {err}"));
            under_way.remove(key);
            look.finish(Late::Never);
        }
        look
    }

    fn end(&self, key: &K) {
        if let Some(under_way) = lock(&self.0).as_mut() {
            under_way.remove(key);
        }
    }

    /// The look at `key` under way, if any.
    #[cfg(test)]
    pub(crate) fn under_way(&self, wanted: impl Fn(&K) -> bool) -> Vec<Look<T>> {
        lock(&self.0)
            .iter()
            .flatten()
            .filter(|(key, _)| wanted(key))
            .map(|(_, look)| look.clone())
            .collect()
    }
}

/// What a look found about where a folder, as it is written, leads.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FolderLead {
    /// The real folder it names.
    Real(PathBuf),
    /// Nothing is there.
    NoSuchFolder,
    /// The look could not read it, for the reason given.
    Unreadable(String),
}

/// What is at a path, as one look found it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Place {
    /// Where the path leads.
    pub lead: FolderLead,
    /// The path with every link in it followed: its nearest existing ancestor
    /// resolved, and the rest as written.
    pub real: PathBuf,
    /// The path with the links above it followed and its own name kept, so a
    /// link names itself and not its target.
    pub lexical: PathBuf,
    /// Whether the path itself is a symbolic link.
    pub link: bool,
}

impl Place {
    /// Read `path` from disk. Blocks for as long as the drive takes.
    fn find(path: &Path) -> Self {
        reach_disk(path);
        let lead = match path.canonicalize() {
            Ok(real) => FolderLead::Real(real),
            Err(err) => match err.kind() {
                std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory => {
                    FolderLead::NoSuchFolder
                }
                _ => FolderLead::Unreadable(err.to_string()),
            },
        };
        let (real, existing) = resolve(path);
        // NFS and sshfs answer a stat from their cache; only this reaches the server.
        let _ = rustix::fs::statvfs(&existing);
        let lexical = match (path.parent(), path.file_name()) {
            (Some(parent), Some(name)) if !parent.as_os_str().is_empty() => {
                resolve(parent).0.join(name)
            }
            _ => real.clone(),
        };
        Self {
            lead,
            real,
            lexical,
            link: std::fs::symlink_metadata(path).is_ok_and(|meta| meta.is_symlink()),
        }
    }

    /// Whether nothing is at the path.
    pub fn is_gone(&self) -> bool {
        self.lead == FolderLead::NoSuchFolder
    }
}

/// `path` with its nearest existing ancestor resolved, and that ancestor.
fn resolve(path: &Path) -> (PathBuf, PathBuf) {
    let mut rest: Vec<&std::ffi::OsStr> = Vec::new();
    let mut existing = path;
    loop {
        if let Ok(canonical) = existing.canonicalize() {
            let mut real = canonical.clone();
            real.extend(rest.iter().rev());
            return (real, canonical);
        }
        match (existing.parent(), existing.file_name()) {
            (Some(parent), Some(name)) => {
                rest.push(name);
                existing = parent;
            }
            _ => return (path.to_path_buf(), path.to_path_buf()),
        }
    }
}

static PLACES: Looks<PathBuf, Place> = Looks::new();

/// What a look found, and when.
#[derive(Clone, Debug)]
struct Kept {
    place: Place,
    found: Instant,
}

impl Kept {
    fn now(place: Place) -> Self {
        Self {
            place,
            found: Instant::now(),
        }
    }
}

/// What the last look at each path found.
static KNOWN: Mutex<Option<HashMap<PathBuf, Kept>>> = Mutex::new(None);

fn written(path: &Path) -> PathBuf {
    path.components().collect()
}

/// Look at `path` on a thread of its own, or join the look under way.
pub fn look(path: &Path) -> Look<Place> {
    let path = written(path);
    let asked = path.clone();
    PLACES.ask(&asked, move || {
        let place = Place::find(&path);
        let mut known = lock(&KNOWN);
        let known = known.get_or_insert_with(HashMap::new);
        // A path that could not be read keeps what an earlier look found.
        match known.get_mut(&path) {
            Some(kept) if matches!(place.lead, FolderLead::Unreadable(_)) => {
                kept.found = Instant::now();
            }
            _ => {
                known.insert(path, Kept::now(place.clone()));
            }
        }
        place
    })
}

/// Look at `path` again when the last look found it more than `long` ago.
/// Never blocks.
pub(crate) fn look_again_after(path: &Path, long: Duration) {
    let path = written(path);
    let found = lock(&KNOWN)
        .as_ref()
        .and_then(|known| known.get(&path).map(|kept| kept.found));
    if found.is_none_or(|found| found.elapsed() >= long) {
        look(&path);
    }
}

/// What is at `path` now, or `None` when it does not answer. Blocking, for at
/// most [`SILENT_AFTER`].
pub fn place_now(path: &Path) -> Option<Place> {
    if silent_folder_holding(path).is_some() {
        return None;
    }
    match look(path).wait_within(SILENT_AFTER) {
        Late::Answered(place) => Some(place),
        Late::Waiting | Late::Never => None,
    }
}

/// The real folder `path` names now, or `None` when there is none to be had.
/// Blocking, as [`place_now`] is.
pub(crate) fn real_now(path: &Path) -> Option<PathBuf> {
    match place_now(path)?.lead {
        FolderLead::Real(real) => Some(real),
        FolderLead::NoSuchFolder | FolderLead::Unreadable(_) => None,
    }
}

/// Look at all of `paths` at once, and answer those that do not answer.
/// Blocking, for at most [`SILENT_AFTER`] in all.
pub fn unanswered_among<'a>(paths: impl IntoIterator<Item = &'a Path>) -> Vec<PathBuf> {
    let looks: Vec<(PathBuf, Option<Look<Place>>)> = paths
        .into_iter()
        .filter(|path| !path.as_os_str().is_empty())
        .map(|path| {
            let silent = silent_folder_holding(path).is_some();
            (path.to_path_buf(), (!silent).then(|| look(path)))
        })
        .collect();
    looks
        .into_iter()
        .filter(|(_, look)| {
            !look
                .as_ref()
                .is_some_and(|look| matches!(look.wait_within(SILENT_AFTER), Late::Answered(_)))
        })
        .map(|(path, _)| path)
        .collect()
}

/// Those of `paths` a look finds gone; one that does not answer is not. Blocking.
pub(crate) fn gone_among(paths: Vec<PathBuf>) -> Vec<PathBuf> {
    let unanswered = unanswered_among(paths.iter().map(PathBuf::as_path));
    paths
        .into_iter()
        .filter(|path| !unanswered.contains(path) && known_gone(path))
        .collect()
}

/// What the last look at `path` found. Reads nothing from disk.
pub fn known(path: &Path) -> Option<Place> {
    Some(lock(&KNOWN).as_ref()?.get(&written(path))?.place.clone())
}

/// Whether the last look at `path` found nothing there. Reads nothing from disk.
pub fn known_gone(path: &Path) -> bool {
    known(path).is_some_and(|place| place.is_gone())
}

/// `path` with the links dux last learned followed: its own, else those of the
/// nearest folder above it dux knows. Reads nothing from disk.
pub(crate) fn known_real(path: &Path) -> PathBuf {
    let path = written(path);
    let known = lock(&KNOWN);
    let Some(known) = known.as_ref() else {
        return path;
    };
    path.ancestors()
        .find_map(|above| {
            let real = &known.get(above)?.place.real;
            let rest = path.strip_prefix(above).ok()?;
            Some(if rest.as_os_str().is_empty() {
                real.clone()
            } else {
                real.join(rest)
            })
        })
        .unwrap_or(path)
}

fn known_lexical(path: &Path) -> PathBuf {
    if let Some(place) = known(path) {
        return place.lexical;
    }
    let path = written(path);
    match (path.parent(), path.file_name()) {
        (Some(parent), Some(name)) if !parent.as_os_str().is_empty() => {
            known_real(parent).join(name)
        }
        _ => known_real(&path),
    }
}

/// `path` with its own last link kept, and with every link followed: as a look finds them
/// now, or as the last one did, on a thread that asks nothing or for a silent folder.
pub(crate) fn lexical_and_real(path: &Path) -> (PathBuf, PathBuf) {
    if !ASKS_NOTHING.get()
        && let Some(place) = place_now(path)
    {
        return (place.lexical, place.real);
    }
    (known_lexical(path), known_real(path))
}

/// Whether `path` itself is a symbolic link, asked as [`lexical_and_real`] asks.
pub(crate) fn is_link(path: &Path) -> bool {
    let place = if ASKS_NOTHING.get() {
        known(path)
    } else {
        place_now(path).or_else(|| known(path))
    };
    place.is_some_and(|place| place.link)
}

/// Keep that `path` led to `real`, as an earlier run of dux learned, unless
/// this run has looked already.
pub(crate) fn remember(path: &Path, real: PathBuf) {
    let path = written(path);
    let lexical = known_lexical(&path);
    lock(&KNOWN)
        .get_or_insert_with(HashMap::new)
        .entry(path)
        .or_insert_with(|| {
            Kept::now(Place {
                link: lexical != real,
                lead: FolderLead::Real(real.clone()),
                lexical,
                real,
            })
        });
}

/// Keep that nothing is at `path`, found by a question asked elsewhere.
pub(crate) fn note_gone(path: &Path) {
    let (lexical, path) = (known_lexical(path), written(path));
    lock(&KNOWN).get_or_insert_with(HashMap::new).insert(
        path,
        Kept::now(Place {
            lead: FolderLead::NoSuchFolder,
            real: lexical.clone(),
            lexical,
            link: false,
        }),
    );
}

/// The folder that is `path` or holds it whose look has gone [`SILENT_AFTER`]
/// without an answer, compared as written. Reads nothing from disk.
pub fn silent_folder_holding(path: &Path) -> Option<PathBuf> {
    let path = written(path);
    lock(&PLACES.0)
        .iter()
        .flatten()
        .find(|(folder, look)| path.starts_with(folder) && look.is_silent())
        .map(|(folder, _)| folder.clone())
}

/// Run `work`, which may hang in `folders`, on a thread of its own and answer
/// what it answered, or the folder that went silent meanwhile, which leaves
/// `work` waiting on it and hands `late` its answer when it comes. Blocking.
///
/// # Panics
///
/// When `work` does.
pub(crate) fn unless_silent<T: Send + 'static>(
    folders: &[PathBuf],
    work: impl FnOnce() -> T + Send + 'static,
    late: impl FnOnce(T) + Send + 'static,
) -> Result<T, PathBuf> {
    let (tx, rx) = std::sync::mpsc::channel();
    let worker = std::thread::Builder::new()
        .name("dux-folder-work".to_string())
        .spawn(move || {
            let answer = std::panic::catch_unwind(std::panic::AssertUnwindSafe(work));
            if let Err(std::sync::mpsc::SendError(Ok(answer))) = tx.send(answer) {
                late(answer);
            }
        });
    if let Err(err) = worker {
        crate::logger::error(&format!("could not start work on a folder: {err}"));
        return Err(folders.first().cloned().unwrap_or_default());
    }
    let mut checks: Vec<(Instant, Option<Look<Place>>)> =
        folders.iter().map(|_| (Instant::now(), None)).collect();
    loop {
        match rx.recv_timeout(Duration::from_millis(250)) {
            Ok(Ok(answer)) => return Ok(answer),
            Ok(Err(panic)) => std::panic::resume_unwind(panic),
            Err(_) => {}
        }
        for (folder, (asked, check)) in folders.iter().zip(&mut checks) {
            match check {
                Some(check) if check.is_silent() => return Err(folder.clone()),
                Some(check) if matches!(check.take(), Late::Waiting) => {}
                _ if asked.elapsed() >= check_every() => {
                    *asked = Instant::now();
                    *check = Some(look(folder));
                }
                _ => {}
            }
        }
    }
}

/// The sentence for the folder at `kept` that stays because `silent`, itself or
/// the folder of its project, does not answer.
pub(crate) fn kept_because_silent(kept: &Path, silent: &Path) -> crate::prose::Prose {
    crate::prose::Prose::new()
        .text("The folder ")
        .name(crate::home_path::shorten_home(silent))
        .text(" did not answer, so dux deleted nothing at ")
        .name(crate::home_path::shorten_home(kept))
        .text(". Check that the drive or network share it is on is connected, then try again.")
}

/// The sentence for a deletion at `removing` dux no longer waits for because
/// `silent`, itself or the folder of its project, stopped answering.
pub(crate) fn gave_up_removing(removing: &Path, silent: &Path) -> crate::prose::Prose {
    crate::prose::Prose::new()
        .text("The folder ")
        .name(crate::home_path::shorten_home(silent))
        .text(" stopped answering while dux was deleting ")
        .name(crate::home_path::shorten_home(removing))
        .text(
            ", so part of it may already be gone. Check that the drive or network share it is \
             on is connected; dux goes on once the folder answers.",
        )
}

fn check_every() -> Duration {
    if cfg!(any(test, feature = "test-support")) {
        Duration::from_millis(200)
    } else {
        CHECK_EVERY
    }
}

#[cfg(any(test, feature = "test-support"))]
mod silent {
    use super::lock;
    use std::path::{Path, PathBuf};
    use std::sync::{Condvar, Mutex, PoisonError};

    /// The folders made silent, each as it was given and as it really is.
    static HELD: Mutex<Vec<(PathBuf, PathBuf)>> = Mutex::new(Vec::new());
    static SPOKE: Condvar = Condvar::new();

    pub(super) fn reach_disk(path: &Path) {
        if lock(&HELD).is_empty() {
            return;
        }
        // A link to a dead drive hangs as the drive does.
        let real = super::resolve(path).0;
        let mut held = lock(&HELD);
        while held
            .iter()
            .any(|(given, dead)| path.starts_with(given) || real.starts_with(dead))
        {
            held = SPOKE.wait(held).unwrap_or_else(PoisonError::into_inner);
        }
    }

    /// Stands in for a drive that stopped answering at `folder`: every
    /// [`super::reach_disk`] at it, inside it or through a link to it waits
    /// until the guard drops.
    #[must_use]
    pub fn silence(folder: &Path) -> Silenced {
        let held = (folder.to_path_buf(), super::resolve(folder).0);
        lock(&HELD).push(held);
        Silenced(folder.to_path_buf())
    }

    /// A folder made silent by [`silence`]; it answers again when this drops.
    #[derive(Debug)]
    pub struct Silenced(PathBuf);

    impl Silenced {
        /// Let [`super::SILENT_AFTER`] pass for every look at the folder that
        /// is waiting now.
        pub fn pass_the_wait(&self) {
            let dead = super::resolve(&self.0).0;
            for (folder, look) in lock(&super::PLACES.0).iter().flatten() {
                if super::resolve(folder).0.starts_with(&dead) {
                    look.age(super::SILENT_AFTER);
                }
            }
        }
    }

    impl Drop for Silenced {
        fn drop(&mut self) {
            let mut held = lock(&HELD);
            if let Some(at) = held.iter().position(|(given, _)| *given == self.0) {
                held.remove(at);
            }
            SPOKE.notify_all();
        }
    }
}

#[cfg(any(test, feature = "test-support"))]
pub use silent::{Silenced, silence};

/// A repository where git hangs though the folder answers at once, as on a
/// network drive whose stats come from a cache: its config is a pipe nobody
/// writes to, so a real git blocks opening it. It answers again when this drops.
#[cfg(test)]
pub(crate) struct GitHangs {
    config: PathBuf,
    text: Vec<u8>,
}

#[cfg(test)]
impl GitHangs {
    pub(crate) fn at(repo: &Path) -> Self {
        let config = repo.join(".git").join("config");
        let text = std::fs::read(&config).expect("the config");
        std::fs::remove_file(&config).expect("moved aside");
        let made = std::process::Command::new("mkfifo")
            .arg(&config)
            .status()
            .expect("mkfifo");
        assert!(made.success());
        Self { config, text }
    }
}

#[cfg(test)]
impl Drop for GitHangs {
    fn drop(&mut self) {
        use std::io::Write as _;
        use std::os::unix::fs::OpenOptionsExt as _;
        // Opened for both, a pipe lets every waiting reader go on.
        let pipe = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .custom_flags(rustix::fs::OFlags::NONBLOCK.bits().cast_signed())
            .open(&self.config);
        let aside = self.config.with_extension("kept");
        let _ = std::fs::write(&aside, &self.text);
        let _ = std::fs::rename(&aside, &self.config);
        if let Ok(mut pipe) = pipe {
            let _ = pipe.write_all(&self.text);
            // Held until the readers have opened it; closing it ends their read.
            std::thread::sleep(Duration::from_millis(200));
        }
    }
}

/// How many looks at `folder` or inside it are waiting for an answer.
#[cfg(test)]
pub(crate) fn looks_waiting_at(folder: &Path) -> usize {
    PLACES.under_way(|path| path.starts_with(folder)).len()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_scratch::ScratchDir;

    fn folder(root: &ScratchDir, name: &str) -> PathBuf {
        let folder = root.path().join(name);
        std::fs::create_dir_all(&folder).expect("a folder");
        folder
    }

    /// Looks at one silent folder, however many ask, are one question waiting
    /// on it, and whoever asked gets the answer when the folder speaks.
    #[test]
    fn everyone_who_asks_about_a_silent_folder_waits_on_one_look() {
        let root = ScratchDir::new();
        let dead = folder(&root, "dead");
        let silenced = silence(&dead);
        let looks: Vec<Look<Place>> = (0..5).map(|_| look(&dead)).collect();
        assert_eq!(looks_waiting_at(&dead), 1);
        assert_eq!(looks[0].take(), Late::Waiting);
        assert!(silent_folder_holding(&dead).is_none(), "not silent yet");
        silenced.pass_the_wait();
        assert_eq!(
            silent_folder_holding(&dead.join("inside")),
            Some(dead.clone())
        );
        assert_eq!(place_now(&dead.join("inside")), None);
        drop(silenced);
        for look in looks {
            assert!(matches!(look.wait(), Late::Answered(place) if !place.is_gone()));
        }
        assert!(silent_folder_holding(&dead).is_none());
    }

    /// On a thread that asks nothing, folders compare by what earlier looks
    /// learned, a link and a path inside it included, and a direct question
    /// panics so a test finds it.
    #[test]
    fn a_thread_that_asks_nothing_compares_by_what_dux_learned() {
        let root = ScratchDir::new();
        let real = folder(&root, "real");
        let link = root.path().join("link");
        std::os::unix::fs::symlink(&real, &link).expect("link");
        let same = || crate::worktree_ops::folder_contains(&real, &link.join("inside"));
        {
            let _quiet = ask_nothing();
            assert!(!same(), "nothing learned yet");
        }
        for path in [&real, &link] {
            assert!(place_now(path).is_some());
        }
        let _quiet = ask_nothing();
        assert!(same());
        assert!(is_link(&link));
        let asked = std::panic::catch_unwind(|| crate::git::is_git_repo(&real));
        assert!(asked.is_err(), "git ran on a thread that asks nothing");
    }
}
