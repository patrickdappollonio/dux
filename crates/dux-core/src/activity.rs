//! Bounded, thread-safe tail of web server [`LogLine`]s and connected-browser
//! count, with pinned startup lines that eviction does not drop.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};

use crate::serve_log::LogLine;

/// Point-in-time copy of the activity ring's state and retained log lines.
#[derive(Clone, Debug)]
pub struct ActivitySnapshot {
    /// How many lines were ever pushed, dropped ones included.
    pub generation: u64,
    /// How many browsers were connected.
    pub browsers: usize,
    /// Every line, the pinned startup lines first, then the rest oldest first.
    pub lines: Vec<LogLine>,
}

#[derive(Default)]
struct Held {
    pinned: Vec<LogLine>,
    lines: VecDeque<LogLine>,
}

struct ActivityInner {
    held: Mutex<Held>,
    capacity: usize,
    browsers: Arc<AtomicUsize>,
    generation: AtomicU64,
    pin_version: AtomicU64,
    serve_urls: Mutex<Vec<String>>,
    urls_version: AtomicU64,
}

/// A cheap-to-clone (`Arc`) shared handle to the line buffer.
#[derive(Clone)]
pub struct ActivityRing(Arc<ActivityInner>);

impl std::fmt::Debug for ActivityRing {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ActivityRing")
            .field("generation", &self.generation())
            .field("browsers", &self.browsers())
            .finish_non_exhaustive()
    }
}

impl Default for ActivityRing {
    fn default() -> Self {
        Self::new(crate::config::DEFAULT_LOG_VIEWER_LINES)
    }
}

impl ActivityRing {
    /// Creates a ring retaining at most `capacity` unpinned lines, clamped to
    /// `1..=`[`crate::config::LOG_VIEWER_LINES_MAX`].
    pub fn new(capacity: usize) -> Self {
        let capacity = crate::config::effective_log_viewer_lines(capacity);
        Self(Arc::new(ActivityInner {
            held: Mutex::new(Held {
                pinned: Vec::new(),
                lines: VecDeque::with_capacity(capacity.min(4096)),
            }),
            capacity,
            browsers: Arc::new(AtomicUsize::new(0)),
            generation: AtomicU64::new(0),
            pin_version: AtomicU64::new(0),
            serve_urls: Mutex::new(Vec::new()),
            urls_version: AtomicU64::new(0),
        }))
    }

    /// The most lines this ring keeps past the pinned ones.
    pub fn capacity(&self) -> usize {
        self.0.capacity
    }

    // Recover poisoned locks: this buffer is lossy and display-only.
    fn held(&self) -> MutexGuard<'_, Held> {
        self.0
            .held
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Appends a line, dropping the oldest unpinned line when full, and advances
    /// the generation under the lock so readers never see a line without its bump.
    pub fn push(&self, line: LogLine) {
        let mut held = self.held();
        held.lines.push_back(line);
        while held.lines.len() > self.0.capacity {
            held.lines.pop_front();
        }
        self.0.generation.fetch_add(1, Ordering::Relaxed);
    }

    /// Pins every line pushed so far followed by `banner` so eviction does not drop them.
    pub fn pin_startup(&self, banner: Vec<LogLine>) {
        let mut held = self.held();
        let earlier: Vec<LogLine> = held.lines.drain(..).collect();
        held.pinned.extend(earlier);
        held.pinned.extend(banner);
        self.0.pin_version.fetch_add(1, Ordering::Relaxed);
    }

    /// The pinned startup lines.
    pub fn pinned(&self) -> Vec<LogLine> {
        self.held().pinned.clone()
    }

    /// Changes whenever the pinned lines do.
    pub fn pin_version(&self) -> u64 {
        self.0.pin_version.load(Ordering::Relaxed)
    }

    /// Returns the current generation and every still-retained unpinned line
    /// pushed after `since`, oldest first.
    pub fn lines_since(&self, since: u64) -> (u64, Vec<LogLine>) {
        let held = self.held();
        let generation = self.0.generation.load(Ordering::Relaxed);
        let arrived = usize::try_from(generation.saturating_sub(since))
            .unwrap_or(usize::MAX)
            .min(held.lines.len());
        let start = held.lines.len() - arrived;
        (generation, held.lines.range(start..).cloned().collect())
    }

    /// Replace the serve's live URL list. The same list again is no change.
    pub fn set_serve_urls(&self, urls: Vec<String>) {
        let mut slot = self
            .0
            .serve_urls
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if *slot != urls {
            *slot = urls;
            self.0.urls_version.fetch_add(1, Ordering::Relaxed);
        }
    }

    /// The serve's live URL list, empty until the serve has published one.
    pub fn serve_urls(&self) -> Vec<String> {
        self.0
            .serve_urls
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    /// Moves whenever [`Self::serve_urls`] changes.
    pub fn urls_version(&self) -> u64 {
        self.0.urls_version.load(Ordering::Relaxed)
    }

    /// The counter the serve's connection registry keeps the live browser count
    /// in, which [`Self::browsers`] reads.
    pub fn browsers_gauge(&self) -> Arc<AtomicUsize> {
        Arc::clone(&self.0.browsers)
    }

    /// How many lines were ever pushed, dropped ones included.
    pub fn generation(&self) -> u64 {
        self.0.generation.load(Ordering::Relaxed)
    }

    /// How many browsers are connected right now.
    pub fn browsers(&self) -> usize {
        self.0.browsers.load(Ordering::Relaxed)
    }

    /// Copies the entire log (pinned lines first); prefer [`Self::lines_since`]
    /// on hot paths.
    pub fn snapshot(&self) -> ActivitySnapshot {
        let held = self.held();
        ActivitySnapshot {
            generation: self.0.generation.load(Ordering::Relaxed),
            browsers: self.0.browsers.load(Ordering::Relaxed),
            lines: held
                .pinned
                .iter()
                .chain(held.lines.iter())
                .cloned()
                .collect(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::serve_log::LogTone;

    fn line(msg: &str) -> LogLine {
        LogLine::event("00:00:00", LogTone::Info, msg)
    }

    fn texts_of(lines: &[LogLine]) -> Vec<String> {
        lines
            .iter()
            .map(|l| {
                l.text()
                    .trim_start_matches("00:00:00 \u{279c} ")
                    .to_string()
            })
            .collect()
    }

    fn texts(snap: &ActivitySnapshot) -> Vec<String> {
        snap.lines
            .iter()
            .map(|l| {
                l.text()
                    .trim_start_matches("00:00:00 \u{279c} ")
                    .to_string()
            })
            .collect()
    }

    #[test]
    fn ring_starts_empty_with_no_browsers() {
        let ring = ActivityRing::new(10);
        let snap = ring.snapshot();
        assert_eq!(snap.lines, Vec::<LogLine>::new());
        assert_eq!(snap.browsers, 0);
        assert_eq!(snap.generation, 0);
    }

    #[test]
    fn the_live_url_list_has_its_own_version_and_never_moves_the_line_count() {
        let ring = ActivityRing::new(10);
        assert_eq!(ring.serve_urls(), Vec::<String>::new());
        let before = (ring.generation(), ring.urls_version());
        let urls = vec!["http://127.0.0.1:3890".to_string()];
        ring.set_serve_urls(urls.clone());
        assert_eq!(ring.serve_urls(), urls);
        assert_eq!(
            ring.generation(),
            before.0,
            "lines_since counts lines by it"
        );
        assert_eq!(ring.urls_version(), before.1 + 1);
        ring.set_serve_urls(urls);
        assert_eq!(
            ring.urls_version(),
            before.1 + 1,
            "the same list is no change"
        );
    }

    #[test]
    fn push_appends_and_bumps_generation() {
        let ring = ActivityRing::new(10);
        ring.push(line("a"));
        ring.push(line("b"));
        let snap = ring.snapshot();
        assert_eq!(snap.generation, 2);
        assert_eq!(texts(&snap), vec!["a", "b"], "lines keep insertion order");
    }

    #[test]
    fn ring_keeps_its_configured_capacity_dropping_oldest() {
        let ring = ActivityRing::new(5);
        for n in 0..8 {
            ring.push(line(&format!("line{n}")));
        }
        let snap = ring.snapshot();
        assert_eq!(
            texts(&snap),
            vec!["line3", "line4", "line5", "line6", "line7"]
        );
        assert_eq!(snap.generation, 8, "generation counts dropped pushes too");
    }

    #[test]
    fn a_capacity_below_one_is_read_as_one() {
        let ring = ActivityRing::new(0);
        ring.push(line("a"));
        ring.push(line("b"));
        assert_eq!(ring.capacity(), 1);
        assert_eq!(texts(&ring.snapshot()), vec!["b"]);
    }

    #[test]
    fn pinned_startup_lines_survive_a_full_buffer() {
        let ring = ActivityRing::new(3);
        ring.push(line("startup warning"));
        ring.pin_startup(vec![line("banner")]);
        for n in 0..10 {
            ring.push(line(&format!("event{n}")));
        }
        assert_eq!(texts_of(&ring.pinned()), vec!["startup warning", "banner"]);
        assert_eq!(
            texts(&ring.snapshot()),
            vec!["startup warning", "banner", "event7", "event8", "event9"],
            "a snapshot is the whole log in order: pinned lines, then the rest"
        );
    }

    #[test]
    fn lines_since_hands_over_only_what_arrived() {
        let ring = ActivityRing::new(10);
        ring.push(line("a"));
        let seen = ring.generation();
        ring.push(line("b"));
        ring.push(line("c"));
        let (generation, new) = ring.lines_since(seen);
        assert_eq!(generation, 3);
        assert_eq!(texts_of(&new), vec!["b", "c"]);
        assert_eq!(ring.lines_since(generation).1, Vec::<LogLine>::new());
    }

    #[test]
    fn lines_since_hands_over_only_what_is_still_held() {
        let ring = ActivityRing::new(2);
        for n in 0..5 {
            ring.push(line(&format!("l{n}")));
        }
        let (_, new) = ring.lines_since(0);
        assert_eq!(texts_of(&new), vec!["l3", "l4"]);
    }

    #[test]
    fn a_capacity_above_the_maximum_is_read_as_the_maximum() {
        let ring = ActivityRing::new(usize::MAX);
        assert_eq!(ring.capacity(), crate::config::LOG_VIEWER_LINES_MAX);
    }

    #[test]
    fn the_default_ring_holds_the_default_viewer_lines() {
        assert_eq!(
            ActivityRing::default().capacity(),
            crate::config::DEFAULT_LOG_VIEWER_LINES
        );
    }

    #[test]
    fn the_browser_count_reads_what_the_gauge_holds() {
        let ring = ActivityRing::new(10);
        ring.browsers_gauge().store(2, Ordering::Relaxed);
        assert_eq!(ring.browsers(), 2);
        assert_eq!(ring.snapshot().browsers, 2);
    }

    #[test]
    fn concurrent_pushes_and_snapshots_stay_consistent() {
        use std::thread;

        const CAP: usize = 50;
        const THREADS: usize = 8;
        const PER_THREAD: usize = 1000;
        let ring = Arc::new(ActivityRing::new(CAP));

        let reader = {
            let ring = Arc::clone(&ring);
            thread::spawn(move || {
                for _ in 0..5000 {
                    let snap = ring.snapshot();
                    assert!(snap.lines.len() <= CAP);
                    assert!(crate::numeric::usize_to_u64(snap.lines.len()) <= snap.generation);
                }
            })
        };

        let mut producers = Vec::new();
        for t in 0..THREADS {
            let ring = Arc::clone(&ring);
            producers.push(thread::spawn(move || {
                for n in 0..PER_THREAD {
                    ring.push(line(&format!("t{t}-{n}")));
                }
            }));
        }
        for p in producers {
            p.join().unwrap();
        }
        reader.join().unwrap();

        let snap = ring.snapshot();
        assert_eq!(snap.lines.len(), CAP, "ring stays capped");
        assert_eq!(
            snap.generation,
            crate::numeric::usize_to_u64(THREADS * PER_THREAD)
        );
    }
}
