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

/// How long the engine's or the interface's thread waits for a fresh look at a
/// folder before it goes on without the answer. Tests wait longer, so a loaded
/// machine does not make a healthy folder late.
pub(crate) fn short_wait() -> Duration {
    if cfg!(any(test, feature = "test-support")) {
        Duration::from_secs(2)
    } else {
        Duration::from_millis(200)
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

thread_local! {
    /// How many marks from [`ask_nothing`] live on this thread.
    static ASKS_NOTHING: Cell<usize> = const { Cell::new(0) };
}

/// Whether this thread is marked by [`ask_nothing`].
fn asks_nothing() -> bool {
    ASKS_NOTHING.get() > 0
}

/// While this lives, its thread compares folders by what dux last learned and
/// asks the disk nothing; see [`ask_nothing`].
#[derive(Debug)]
pub struct AsksNothing {
    // The mark is the thread's, so it cannot be dropped on another one.
    _thread: std::marker::PhantomData<*const ()>,
}

/// Mark this thread as one that asks no folder anything: the engine's and the
/// interface's, and any that holds a lock those take.
#[must_use = "the thread asks nothing only while the mark lives"]
pub fn ask_nothing() -> AsksNothing {
    ASKS_NOTHING.set(ASKS_NOTHING.get() + 1);
    AsksNothing {
        _thread: std::marker::PhantomData,
    }
}

impl Drop for AsksNothing {
    fn drop(&mut self) {
        ASKS_NOTHING.set(ASKS_NOTHING.get().saturating_sub(1));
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
        !asks_nothing(),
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

    /// Wait for the answer however long it takes. Test builds panic on a
    /// thread marked by [`ask_nothing`].
    pub fn wait(&self) -> Late<T> {
        may_reach_disk("a wait for a folder's answer without end");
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

    /// When the look began, whoever began it.
    pub(crate) fn started(&self) -> Instant {
        lock(&self.0.state).started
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

    /// Whether the folder answered with an error, which says nothing of where
    /// it leads: dux could not hear it.
    pub fn is_unheard(&self) -> bool {
        matches!(self.lead, FolderLead::Unreadable(_))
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
        // A path that could not be read keeps what an earlier look found, and
        // teaches nothing where no look found anything.
        match known.get_mut(&path) {
            Some(kept) if place.is_unheard() => kept.found = Instant::now(),
            None if place.is_unheard() => {}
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
/// most [`SILENT_AFTER`]; test builds panic on a thread marked by [`ask_nothing`].
pub fn place_now(path: &Path) -> Option<Place> {
    place_now_and_when(path).map(|(place, _)| place)
}

/// [`place_now`], with when the look that found it began: a look already under
/// way when this was asked began before it.
pub(crate) fn place_now_and_when(path: &Path) -> Option<(Place, Instant)> {
    may_reach_disk(&path.display().to_string());
    if silent_folder_holding(path).is_some() {
        return None;
    }
    let look = look(path);
    match look.wait_within(SILENT_AFTER) {
        Late::Answered(place) => Some((place, look.started())),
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

/// Look at all of `paths` at once, and answer those that do not answer or
/// answer with an error. Blocking, for at most [`SILENT_AFTER`] in all; test
/// builds panic on a thread marked by [`ask_nothing`].
pub fn unanswered_among<'a>(paths: impl IntoIterator<Item = &'a Path>) -> Vec<PathBuf> {
    may_reach_disk("the folders of agents and projects");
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
                .is_some_and(|look| match look.wait_within(SILENT_AFTER) {
                    Late::Answered(place) => !place.is_unheard(),
                    Late::Waiting | Late::Never => false,
                })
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
    if let Some(place) = heard_now(path) {
        return (place.lexical, place.real);
    }
    (known_lexical(path), known_real(path))
}

/// Whether `path` itself is a symbolic link, asked as [`lexical_and_real`] asks.
pub(crate) fn is_link(path: &Path) -> bool {
    heard_now(path)
        .or_else(|| known(path))
        .is_some_and(|place| place.link)
}

/// What a look finds at `path` now, off a thread that asks nothing, when the
/// folder answers without an error.
fn heard_now(path: &Path) -> Option<Place> {
    if asks_nothing() {
        return None;
    }
    place_now(path).filter(|place| !place.is_unheard())
}

/// Keep that `path` led to `real`, as an earlier run of dux learned, unless
/// this run has looked already. Whether `path` itself is a link waits for a
/// look: a plain folder below a linked parent leads elsewhere too, and taking
/// it for a link would narrow what a deletion's claim covers.
pub(crate) fn remember(path: &Path, real: PathBuf) {
    let path = written(path);
    let lexical = known_lexical(&path);
    lock(&KNOWN)
        .get_or_insert_with(HashMap::new)
        .entry(path)
        .or_insert_with(|| {
            Kept::now(Place {
                link: false,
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
/// `work` waiting on it and hands `late` how it ended when it does. Work that
/// hears the silence itself has [`HEARD_SILENCE_GRACE`] to answer first, so
/// only work stuck on the drive is given up on. Blocking.
///
/// # Errors
///
/// The folder that went silent, or that `work` never ran because its thread
/// could not start.
///
/// # Panics
///
/// When `work` does before dux gives up on it.
pub(crate) fn unless_silent<T: Send + 'static>(
    folders: &[PathBuf],
    work: impl FnOnce() -> T + Send + 'static,
    late: impl FnOnce(Result<T, Panicked>) + Send + 'static,
) -> Result<T, NoAnswer> {
    let hand_off = Arc::new(HandOff::<T> {
        slot: Mutex::new(Handed::Waiting),
        changed: Condvar::new(),
    });
    let worker = std::thread::Builder::new()
        .name("dux-folder-work".to_string())
        .spawn({
            let hand_off = Arc::clone(&hand_off);
            move || {
                let answer = std::panic::catch_unwind(std::panic::AssertUnwindSafe(work));
                let mut slot = lock(&hand_off.slot);
                match (&*slot, answer) {
                    (Handed::GaveUp, answer) => {
                        drop(slot);
                        late(answer.map_err(|_| Panicked));
                    }
                    (_, answer) => {
                        *slot = Handed::Answered(answer);
                        hand_off.changed.notify_all();
                    }
                }
            }
        });
    if let Err(err) = worker {
        crate::logger::error(&format!("could not start work on a folder: {err}"));
        return Err(NoAnswer::NotStarted(err.to_string()));
    }
    let mut checks: Vec<(Instant, Option<Look<Place>>)> =
        folders.iter().map(|_| (Instant::now(), None)).collect();
    loop {
        if let Some(answer) = hand_off.wait_for(Duration::from_millis(250)) {
            return Ok(answer);
        }
        let silent = folders
            .iter()
            .zip(&mut checks)
            .find_map(|(folder, (asked, check))| {
                match check {
                    Some(check) if check.is_silent() => return Some(folder),
                    Some(check) if matches!(check.take(), Late::Waiting) => {}
                    _ if asked.elapsed() >= check_every() => {
                        *asked = Instant::now();
                        *check = Some(look(folder));
                    }
                    _ => {}
                }
                None
            });
        if let Some(silent) = silent {
            // The work may be waiting on the same look and end with it.
            if let Some(answer) = hand_off.wait_for(HEARD_SILENCE_GRACE) {
                return Ok(answer);
            }
            let mut slot = lock(&hand_off.slot);
            return match std::mem::replace(&mut *slot, Handed::GaveUp) {
                Handed::Answered(Ok(answer)) => Ok(answer),
                Handed::Answered(Err(panic)) => std::panic::resume_unwind(panic),
                Handed::Waiting | Handed::GaveUp => Err(NoAnswer::Silent(silent.clone())),
            };
        }
    }
}

/// Why [`unless_silent`] answered in the place of its work.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum NoAnswer {
    /// This folder stopped answering while the work ran; the work goes on.
    Silent(PathBuf),
    /// The work's thread could not start, for the reason given: nothing ran.
    NotStarted(String),
}

/// Work [`unless_silent`] stopped waiting for panicked later.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Panicked;

/// Where the work of [`unless_silent`] leaves its answer, or learns that
/// nobody waits for it any more.
struct HandOff<T> {
    slot: Mutex<Handed<T>>,
    changed: Condvar,
}

enum Handed<T> {
    Waiting,
    Answered(std::thread::Result<T>),
    GaveUp,
}

impl<T> HandOff<T> {
    /// The work's answer, when it comes within `limit`.
    ///
    /// # Panics
    ///
    /// When the work did.
    fn wait_for(&self, limit: Duration) -> Option<T> {
        let deadline = Instant::now() + limit;
        let mut slot = lock(&self.slot);
        loop {
            if matches!(*slot, Handed::Answered(_)) {
                return match std::mem::replace(&mut *slot, Handed::Waiting) {
                    Handed::Answered(Ok(answer)) => Some(answer),
                    Handed::Answered(Err(panic)) => std::panic::resume_unwind(panic),
                    Handed::Waiting | Handed::GaveUp => None,
                };
            }
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return None;
            }
            slot = self
                .changed
                .wait_timeout(slot, left)
                .unwrap_or_else(PoisonError::into_inner)
                .0;
        }
    }
}

/// Say through `tx` how work dux stopped waiting for ended: `status`, under
/// `key` when it replaces the final the work answered with.
pub(crate) fn say_how_it_ended(
    tx: &std::sync::mpsc::Sender<crate::worker::WorkerEvent>,
    key: Option<String>,
    status: crate::engine::StatusUpdate,
) {
    let status = match key {
        Some(key) => status.with_key(key),
        None => status,
    };
    let _ = tx.send(crate::worker::WorkerEvent::PollerStatus(status));
}

/// How long work that waits on a folder gets to answer after the folder is
/// called silent, before [`unless_silent`] answers in its place.
const HEARD_SILENCE_GRACE: Duration = Duration::from_secs(1);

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

/// What dux was doing at a folder that stopped answering.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Doing {
    /// Deleting it.
    Deleting,
    /// Moving it.
    Moving,
    /// Discarding the changes to it.
    Discarding,
}

impl Doing {
    /// The operation under way, before the path it acts on.
    pub(crate) fn ongoing(self) -> &'static str {
        match self {
            Self::Deleting => "deleting",
            Self::Moving => "moving",
            Self::Discarding => "discarding the changes to",
        }
    }

    fn noun(self) -> &'static str {
        match self {
            Self::Deleting => "deletion",
            Self::Moving => "move",
            Self::Discarding => "discard",
        }
    }

    fn nothing_done(self) -> &'static str {
        match self {
            Self::Deleting => "nothing was deleted",
            Self::Moving => "nothing was moved",
            Self::Discarding => "nothing was discarded",
        }
    }

    fn maybe_done(self) -> &'static str {
        match self {
            Self::Deleting => "part of it may already be gone",
            Self::Moving => "part of it may already have moved",
            Self::Discarding => "part of the change may already be undone",
        }
    }
}

/// The sentence for the operation `doing` at `at` that dux does not wait for,
/// for the reason `why`.
pub(crate) fn gave_up(doing: Doing, at: &Path, why: &NoAnswer) -> crate::prose::Prose {
    match why {
        NoAnswer::Silent(silent) => stopped_answering(doing, at, silent),
        NoAnswer::NotStarted(err) => crate::prose::Prose::new()
            .text(format!("dux could not start {} ", doing.ongoing()))
            .name(crate::home_path::shorten_home(at))
            .text(format!(
                " because the system refused it a thread ({err}), so {}. Close programs you \
                 do not need to free memory, then try again.",
                doing.nothing_done()
            )),
    }
}

/// The sentence for the operation `doing` at `at` dux no longer waits for
/// because `silent`, itself or the folder of its project, stopped answering.
fn stopped_answering(doing: Doing, at: &Path, silent: &Path) -> crate::prose::Prose {
    crate::prose::Prose::new()
        .text("The folder ")
        .name(crate::home_path::shorten_home(silent))
        .text(format!(
            " stopped answering while dux was {} ",
            doing.ongoing()
        ))
        .name(crate::home_path::shorten_home(at))
        .text(format!(
            ", so {}. Check that the drive or network share it is on is connected; dux says \
             here how the {} ended once the folder answers.",
            doing.maybe_done(),
            doing.noun()
        ))
}

/// The sentence for the operation `doing` at `at` that dux stopped waiting for
/// and that then panicked.
pub(crate) fn panicked_after_giving_up(doing: Doing, at: &Path) -> crate::prose::Prose {
    crate::prose::Prose::new()
        .text(format!("The {} of ", doing.noun()))
        .name(crate::home_path::shorten_home(at))
        .text(format!(
            ", which dux stopped waiting for, failed inside dux, so {}. Look at what is there \
             now; ",
            doing.maybe_done()
        ))
        .name("dux.log")
        .text(" says what went wrong.")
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
    /// Another name for the pipe, so it can be opened after the config is real.
    pipe: PathBuf,
    text: Vec<u8>,
    /// The pipe held open to write once a git has opened it, so that git waits
    /// on its read until the drop.
    held: Option<std::fs::File>,
}

#[cfg(test)]
impl GitHangs {
    /// How long after the drop a git that is late to open the pipe still goes on.
    const LATE_GIT: Duration = Duration::from_secs(30);
    /// How long the pipe is held to write while the text waits to be read.
    const TAKE: Duration = Duration::from_secs(5);
    /// How long a git that has read the text has to see the pipe's end.
    const READ_TO_THE_END: Duration = Duration::from_millis(500);

    pub(crate) fn at(repo: &Path) -> Self {
        let config = repo.join(".git").join("config");
        let text = std::fs::read(&config).expect("the config");
        std::fs::remove_file(&config).expect("moved aside");
        let made = std::process::Command::new("mkfifo")
            .arg(&config)
            .status()
            .expect("mkfifo");
        assert!(made.success());
        let pipe = config.with_extension("hung");
        std::fs::hard_link(&config, &pipe).expect("a second name for the pipe");
        Self {
            config,
            pipe,
            text,
            held: None,
        }
    }

    /// Wait until a git has opened the config and hangs on it.
    ///
    /// # Panics
    ///
    /// When no git opens it within ten seconds.
    pub(crate) fn wait_for_git(&mut self) {
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            match Self::reader_at(&self.pipe) {
                Reader::There(held) => {
                    self.held = Some(held);
                    return;
                }
                Reader::Nobody => {}
                Reader::PipeGone => panic!("the pipe is gone"),
            }
            assert!(Instant::now() < deadline, "no git opened the config");
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    /// Whether a git has the config open or waits to open it now. A git found
    /// there is handed the end of the pipe and reads an empty config.
    pub(crate) fn git_has_it_open(&self) -> bool {
        matches!(Self::reader_at(&self.pipe), Reader::There(_))
    }

    /// Hand the text to whoever has the pipe open, through `writer`, an open of
    /// the pipe to write that a reader allowed. The text is written only when
    /// nothing written before is still unread, and `writer` is held until all
    /// of it is read or `longest` has passed; a git still reads what is in the
    /// pipe after that, and then sees its end. Answers false when the pipe
    /// cannot be opened to read.
    fn serve(pipe: &Path, writer: std::fs::File, text: &[u8], longest: Duration) -> bool {
        use std::io::Write as _;
        use std::os::unix::fs::OpenOptionsExt as _;
        // Only a descriptor open just to read tells how much is unread.
        let Ok(reader) = std::fs::OpenOptions::new()
            .read(true)
            .custom_flags(rustix::fs::OFlags::NONBLOCK.bits().cast_signed())
            .open(pipe)
        else {
            return false;
        };
        if Self::unread(&reader) == 0 {
            let _ = (&writer).write_all(text);
        }
        let until = Instant::now() + longest;
        while Instant::now() < until && Self::unread(&reader) > 0 {
            std::thread::sleep(Duration::from_millis(5));
        }
        // Closing it ends the read of whoever has taken the text.
        drop(writer);
        true
    }

    /// How much written to the pipe is still unread, as macOS answers on every
    /// system: asked through a descriptor open to write, macOS answers for the
    /// writing end, which holds nothing, so only a read-only descriptor can tell.
    fn unread(pipe: &std::fs::File) -> u64 {
        let read_only = rustix::fs::fcntl_getfl(pipe)
            .is_ok_and(|mode| (mode & rustix::fs::OFlags::RWMODE).is_empty());
        if !read_only {
            return 0;
        }
        rustix::io::ioctl_fionread(pipe).unwrap_or(0)
    }

    /// Whether a reader has the pipe open or waits to open it, asked by
    /// opening it to write without waiting: the open stays held while the
    /// answer is used, so a reader it wakes is not left with an empty pipe.
    fn reader_at(pipe: &Path) -> Reader {
        use std::os::unix::fs::OpenOptionsExt as _;
        match std::fs::OpenOptions::new()
            .write(true)
            .custom_flags(rustix::fs::OFlags::NONBLOCK.bits().cast_signed())
            .open(pipe)
        {
            Ok(held) => Reader::There(held),
            Err(err) if err.raw_os_error() == Some(rustix::io::Errno::NXIO.raw_os_error()) => {
                Reader::Nobody
            }
            Err(_) => Reader::PipeGone,
        }
    }
}

/// What [`GitHangs::reader_at`] found at the pipe.
#[cfg(test)]
enum Reader {
    /// A reader, with the pipe held open to write.
    There(std::fs::File),
    /// No reader has it open.
    Nobody,
    /// The pipe cannot be opened any more.
    PipeGone,
}

#[cfg(test)]
impl Drop for GitHangs {
    fn drop(&mut self) {
        let aside = self.config.with_extension("kept");
        let _ = std::fs::write(&aside, &self.text);
        let _ = std::fs::rename(&aside, &self.config);
        let mut waiting = self.held.take().map(Reader::There);
        let (pipe, text) = (self.pipe.clone(), std::mem::take(&mut self.text));
        // Detached: a git that never turns up must not hold the test back.
        std::thread::spawn(move || {
            let until = Instant::now() + Self::LATE_GIT;
            loop {
                let left = until.saturating_duration_since(Instant::now());
                if left.is_zero() {
                    break;
                }
                match waiting.take().unwrap_or_else(|| Self::reader_at(&pipe)) {
                    Reader::There(writer) => {
                        if !Self::serve(&pipe, writer, &text, left.min(Self::TAKE)) {
                            return;
                        }
                        // Opening the pipe to write before the git that took
                        // the text has read its end would hand it the text again.
                        std::thread::sleep(Self::READ_TO_THE_END);
                    }
                    Reader::Nobody => std::thread::sleep(Duration::from_millis(50)),
                    Reader::PipeGone => return,
                }
            }
            let _ = std::fs::remove_file(&pipe);
        });
    }
}

/// Forget what looks learned of `folder` and everything inside it, as a new
/// process of dux starts knowing nothing; the rest of the test process keeps
/// what it learned.
#[cfg(test)]
pub(crate) fn forget_learned_under(folder: &Path) {
    let folder = written(folder);
    if let Some(known) = lock(&KNOWN).as_mut() {
        known.retain(|path, _| !path.starts_with(&folder));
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

    /// Two marks on one thread let it ask again once both are gone, whichever
    /// goes first.
    #[test]
    fn a_thread_asks_again_once_its_marks_are_gone_in_any_order() {
        let first = ask_nothing();
        let second = ask_nothing();
        drop(first);
        assert!(
            std::panic::catch_unwind(|| may_reach_disk("a folder")).is_err(),
            "the second mark still holds"
        );
        drop(second);
        may_reach_disk("a folder");
    }

    /// An agent's folder an earlier run learned, a plain folder below a linked
    /// parent as /home is on Fedora Atomic, is not a link before a look answers.
    #[test]
    fn a_plain_folder_below_a_linked_parent_is_no_link_before_a_look() {
        let root = ScratchDir::new();
        let real = folder(&root, "real");
        let inner = real.join("agent");
        std::fs::create_dir_all(&inner).expect("inner");
        let link = root.path().join("link");
        std::os::unix::fs::symlink(&real, &link).expect("link");
        let via = link.join("agent");
        remember(&via, inner.canonicalize().expect("real"));
        let _quiet = ask_nothing();
        assert!(!is_link(&via));
    }

    /// A question that waits for a folder, by name.
    type Wait<'a> = (&'static str, Box<dyn Fn() + 'a>);

    /// Every question that waits for a folder's answer panics in a test on a
    /// thread that asks nothing, as a direct question does.
    #[test]
    fn a_wait_for_a_folder_panics_on_a_thread_that_asks_nothing() {
        let root = ScratchDir::new();
        let here = folder(&root, "here");
        let answered = look(&here);
        let _ = answered.wait();
        let _quiet = ask_nothing();
        let waits: [Wait<'_>; 5] = [
            ("place_now", Box::new(|| drop(place_now(&here)))),
            ("real_now", Box::new(|| drop(real_now(&here)))),
            (
                "unanswered_among",
                Box::new(|| drop(unanswered_among([here.as_path()]))),
            ),
            (
                "gone_among",
                Box::new(|| drop(gone_among(vec![here.clone()]))),
            ),
            ("Look::wait", Box::new(|| drop(answered.wait()))),
        ];
        for (name, wait) in waits {
            let asked = std::panic::catch_unwind(std::panic::AssertUnwindSafe(wait));
            assert!(asked.is_err(), "{name} did not panic");
        }
    }

    /// Work that waits on the same folder as its watch ends with its own
    /// answer when the folder goes silent, a moment after the watch sees it;
    /// nothing comes later in its place.
    #[test]
    fn work_that_hears_the_silence_itself_answers_instead_of_the_watch() {
        let root = ScratchDir::new();
        let dead = folder(&root, "dead");
        let silenced = silence(&dead);
        let (late_tx, late_rx) = std::sync::mpsc::channel();
        let watched = {
            let (dead, asked) = (dead.clone(), dead.clone());
            std::thread::spawn(move || {
                unless_silent(
                    std::slice::from_ref(&dead),
                    move || {
                        let heard = place_now(&asked).is_some();
                        // What the work still does once it has its answer.
                        std::thread::sleep(Duration::from_millis(300));
                        heard
                    },
                    move |heard| {
                        let _ = late_tx.send(heard);
                    },
                )
            })
        };
        std::thread::sleep(check_every() * 3);
        silenced.pass_the_wait();
        let answer = watched.join().expect("the watch ends");
        drop(silenced);
        assert_eq!(answer, Ok(false), "the watch answered in the work's place");
        assert!(late_rx.recv_timeout(Duration::from_millis(500)).is_err());
    }

    /// A folder that answers with an error is one dux could not hear: its
    /// place is what dux last learned, never the nearest readable folder above.
    #[test]
    fn a_folder_that_answers_with_an_error_is_unheard() {
        use std::os::unix::fs::PermissionsExt as _;
        let root = ScratchDir::new();
        let locked = folder(&root, "locked");
        let inside = locked.join("agent");
        std::fs::create_dir_all(&inside).expect("inside");
        std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o000)).expect("locked");
        let unreadable = matches!(
            look(&inside).wait(),
            Late::Answered(Place {
                lead: FolderLead::Unreadable(_),
                ..
            })
        );
        let unanswered = unanswered_among([inside.as_path()]);
        let learned = known(&inside);
        std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o755)).expect("open");
        if !unreadable {
            // Running as root, the folder answers whatever its mode.
            return;
        }
        assert_eq!(unanswered, std::slice::from_ref(&inside));
        assert_eq!(learned, None, "an error was kept as learned");
    }

    /// A git that looked the pipe up before the drop and opens it only after
    /// goes on too, however late it runs, and reads the config once, however
    /// slowly it reads.
    #[test]
    fn git_hangs_lets_a_reader_that_comes_late_go_on() {
        let root = ScratchDir::new();
        let repo = root.path().join("repo");
        std::fs::create_dir_all(repo.join(".git")).expect("a repository");
        std::fs::write(repo.join(".git").join("config"), "text\n").expect("a config");
        let hangs = GitHangs::at(&repo);
        // Another name for the pipe stands for a path looked up before the drop.
        let looked_up = repo.join("looked-up");
        std::fs::hard_link(repo.join(".git").join("config"), &looked_up).expect("a link");
        drop(hangs);
        std::thread::sleep(Duration::from_millis(500));
        let (sent, got) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            use std::io::Read as _;
            let read = std::fs::File::open(&looked_up).and_then(|mut pipe| {
                let mut first = [0_u8; 1];
                pipe.read_exact(&mut first)?;
                // A reader slowed down by a loaded machine.
                std::thread::sleep(Duration::from_millis(300));
                let mut rest = first.to_vec();
                pipe.read_to_end(&mut rest)?;
                Ok(rest)
            });
            let _ = sent.send(read);
        });
        let read = got
            .recv_timeout(Duration::from_secs(10))
            .expect("the late reader is still waiting on the pipe")
            .expect("the pipe read");
        assert_eq!(read, b"text\n");
    }

    /// A git that opens the pipe right after the drop, before anything has
    /// served it, reads the config rather than an empty file.
    #[test]
    fn git_hangs_gives_a_reader_that_opens_right_after_the_drop_the_config() {
        let root = ScratchDir::new();
        let repo = root.path().join("repo");
        std::fs::create_dir_all(repo.join(".git")).expect("a repository");
        std::fs::write(repo.join(".git").join("config"), "text\n").expect("a config");
        let hangs = GitHangs::at(&repo);
        let looked_up = repo.join("looked-up");
        std::fs::hard_link(repo.join(".git").join("config"), &looked_up).expect("a link");
        drop(hangs);
        let (sent, got) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let _ = sent.send(std::fs::read(&looked_up));
        });
        let read = got
            .recv_timeout(Duration::from_secs(10))
            .expect("the reader is still waiting on the pipe")
            .expect("the pipe read");
        assert_eq!(String::from_utf8_lossy(&read), "text\n");
    }

    /// A git that waits on the pipe at the drop but is slow to read reads the
    /// config once.
    #[test]
    fn git_hangs_gives_a_waiting_reader_that_reads_late_the_config_once() {
        let root = ScratchDir::new();
        let repo = root.path().join("repo");
        std::fs::create_dir_all(repo.join(".git")).expect("a repository");
        std::fs::write(repo.join(".git").join("config"), "text\n").expect("a config");
        let mut hangs = GitHangs::at(&repo);
        let config = repo.join(".git").join("config");
        let (sent, got) = std::sync::mpsc::channel();
        let (dropped, told) = std::sync::mpsc::channel::<()>();
        std::thread::spawn(move || {
            use std::io::Read as _;
            let read = std::fs::File::open(&config).and_then(|mut pipe| {
                let _ = told.recv();
                // A reader slowed down by a loaded machine.
                std::thread::sleep(Duration::from_millis(400));
                let mut all = Vec::new();
                pipe.read_to_end(&mut all)?;
                Ok(all)
            });
            let _ = sent.send(read);
        });
        hangs.wait_for_git();
        drop(hangs);
        dropped.send(()).expect("the reader");
        let read = got
            .recv_timeout(Duration::from_secs(10))
            .expect("the reader is still waiting on the pipe")
            .expect("the pipe read");
        assert_eq!(String::from_utf8_lossy(&read), "text\n");
    }

    /// A git that opens the pipe late, after the git waiting at the drop has
    /// read it, reads the config too.
    #[test]
    fn git_hangs_gives_a_reader_after_the_waiting_one_the_config() {
        let root = ScratchDir::new();
        let repo = root.path().join("repo");
        std::fs::create_dir_all(repo.join(".git")).expect("a repository");
        std::fs::write(repo.join(".git").join("config"), "text\n").expect("a config");
        let mut hangs = GitHangs::at(&repo);
        let looked_up = repo.join("looked-up");
        std::fs::hard_link(repo.join(".git").join("config"), &looked_up).expect("a link");
        let config = repo.join(".git").join("config");
        let first = std::thread::spawn(move || std::fs::read(&config));
        hangs.wait_for_git();
        drop(hangs);
        let first = first.join().expect("the first reader").expect("its read");
        assert_eq!(String::from_utf8_lossy(&first), "text\n");
        let (sent, got) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let _ = sent.send(std::fs::read(&looked_up));
        });
        let read = got
            .recv_timeout(Duration::from_secs(10))
            .expect("the late reader is still waiting on the pipe")
            .expect("the pipe read");
        assert_eq!(String::from_utf8_lossy(&read), "text\n");
    }

    /// Whoever joins a look already under way is told when that look began,
    /// not when it joined.
    #[test]
    fn a_place_found_by_a_look_joined_under_way_carries_that_looks_start() {
        let root = ScratchDir::new();
        let slow = folder(&root, "slow");
        let silenced = silence(&slow);
        let under_way = look(&slow);
        let began = under_way.started();
        std::thread::sleep(Duration::from_millis(20));
        let speaks = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(500));
            drop(silenced);
        });

        let joined = place_now_and_when(&slow);
        speaks.join().expect("the folder speaks");

        let (_, looked) = joined.expect("an answer");
        assert_eq!(looked, began);
    }
}
