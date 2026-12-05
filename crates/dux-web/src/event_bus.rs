//! The web-layer event bus: a `tokio::sync::broadcast` fan-out plus a global
//! per-topic interest refcount, held in [`crate::server::AppState`].
//!
//! It carries resource-change signals only ([`Event::Resource`]): an event names
//! what changed and its monotonic `rev`, not the value, so the client decides
//! whether to GET. The workspace document rides a dedicated `watch`, which
//! coalesces so a slow connection gets the latest document, and a lagged
//! connection synthesizes its own catch-up frames rather than resyncing the
//! broadcast for everyone. The interest refcount makes the changed-files poller
//! do git work only for sessions a client is showing.

use std::collections::HashMap;
use std::sync::Mutex;

use tokio::sync::broadcast;

/// Capacity of the broadcast channel: large enough that a briefly-slow connection
/// rarely lags, and a lagged one synthesizes its own catch-up (see `server.rs`).
pub const EVENT_BUS_CAPACITY: usize = 1024;

/// A server -> client change signal carrying resource-change events only.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Event {
    /// A named resource changed. `id` scopes it to one resource instance and `rev`
    /// carries the monotonic revision where the client orders or deduplicates.
    Resource {
        /// The event's name, such as `session.changes`.
        event: String,
        /// The one resource the event is about, or `None` for a collection.
        id: Option<String>,
        /// The resource's revision, for an event a client orders or deduplicates.
        rev: Option<u64>,
        /// The claiming connection's `PtySizeOwners` id for a `pty.owner` handover,
        /// `None` for any other event; a viewer matches it to tell its own claim from a takeover.
        owner: Option<String>,
        /// The monotonic ownership epoch for a `pty.owner` handover, `None` for any
        /// other event; broadcasts can be reordered, so a client keeps the highest per pty.
        epoch: Option<u64>,
        /// The claiming connection's raw `User-Agent` for a `pty.owner` handover,
        /// captured at its PTY upgrade; a viewer parses it into the take-over label.
        device: Option<String>,
    },
}

/// The fine topic a session's changed-files signal is delivered on.
pub fn changes_topic(session_id: &str) -> String {
    format!("session:{session_id}:changes")
}

/// Extract the session id from a `session:<id>:changes` topic. `<id>` may itself
/// contain colons, so the fixed prefix and suffix are stripped, not split.
pub fn session_id_from_changes_topic(topic: &str) -> Option<&str> {
    topic
        .strip_prefix("session:")
        .and_then(|rest| rest.strip_suffix(":changes"))
        .filter(|id| !id.is_empty())
}

/// The broadcast fan-out plus the global per-topic interest refcount.
#[derive(Debug)]
pub struct EventBus {
    tx: broadcast::Sender<Event>,
    interest: Mutex<HashMap<String, usize>>,
}

impl EventBus {
    /// A bus with no subscriber and no interest counted.
    pub fn new() -> Self {
        let (tx, _rx) = broadcast::channel(EVENT_BUS_CAPACITY);
        Self {
            tx,
            interest: Mutex::new(HashMap::new()),
        }
    }

    /// A fresh receiver for one connection's event-forwarder loop.
    pub fn subscribe(&self) -> broadcast::Receiver<Event> {
        self.tx.subscribe()
    }

    /// Publish an event to every subscriber; a send error means nobody is
    /// connected and is ignored.
    pub fn emit(&self, ev: Event) {
        let _ = self.tx.send(ev);
    }

    /// Increment the interest refcount for `topic`.
    pub fn add_interest(&self, topic: &str) {
        let mut map = self
            .interest
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        *map.entry(topic.to_string()).or_insert(0) += 1;
    }

    /// Decrement the interest refcount for `topic`, removing it at zero. An
    /// underflow is a bookkeeping bug: saturating, and logged rather than panicking.
    pub fn drop_interest(&self, topic: &str) {
        let mut map = self
            .interest
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        match map.get_mut(topic) {
            Some(count) => {
                *count = count.saturating_sub(1);
                if *count == 0 {
                    map.remove(topic);
                }
            }
            None => {
                dux_core::logger::warn(&format!(
                    "EventBus::drop_interest underflow for topic {topic:?} (no live interest)"
                ));
            }
        }
    }

    /// The session ids with at least one `:changes` subscriber; the changed-files
    /// poller does no git work for a session without one.
    pub fn interested_sessions(&self) -> Vec<String> {
        let map = self
            .interest
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        map.keys()
            .filter_map(|topic| session_id_from_changes_topic(topic))
            .map(std::string::ToString::to_string)
            .collect()
    }

    /// Whether any connection currently holds interest in `topic`. Used by the
    /// poller's grace-eviction to decide a session's cache can be dropped.
    pub fn has_interest(&self, topic: &str) -> bool {
        self.interest
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .contains_key(topic)
    }
}

impl Default for EventBus {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn changes_topic_round_trips() {
        let t = changes_topic("s1");
        assert_eq!(t, "session:s1:changes");
        assert_eq!(session_id_from_changes_topic(&t), Some("s1"));
    }

    #[test]
    fn session_id_parser_rejects_non_changes_topics() {
        assert_eq!(session_id_from_changes_topic("sessions"), None);
        assert_eq!(session_id_from_changes_topic("projects"), None);
        assert_eq!(session_id_from_changes_topic("session::changes"), None);
        assert_eq!(
            session_id_from_changes_topic("session:s1:working"),
            None,
            "a working topic is not a changes topic"
        );
        // An id containing a colon is preserved (we strip prefix/suffix, not split).
        assert_eq!(
            session_id_from_changes_topic("session:a:b:changes"),
            Some("a:b")
        );
    }

    #[test]
    fn a_panic_while_holding_the_interest_lock_does_not_take_the_bus_down() {
        let bus = EventBus::new();
        let topic = changes_topic("s1");
        bus.add_interest(&topic);
        std::thread::scope(|scope| {
            let poisoner = scope.spawn(|| {
                let _held = bus.interest.lock();
                panic!("a panic while the interest lock is held");
            });
            assert!(poisoner.join().is_err());
        });
        assert!(bus.interest.is_poisoned());
        assert!(bus.has_interest(&topic));
        bus.drop_interest(&topic);
        assert_eq!(bus.interested_sessions(), Vec::<String>::new());
    }

    #[test]
    fn interest_refcount_is_exact_under_duplicates() {
        let bus = EventBus::new();
        let topic = changes_topic("s1");
        bus.add_interest(&topic);
        bus.add_interest(&topic);
        assert_eq!(bus.interested_sessions(), vec!["s1".to_string()]);
        // First drop leaves one holder; the session is still interested.
        bus.drop_interest(&topic);
        assert_eq!(bus.interested_sessions(), vec!["s1".to_string()]);
        // Second drop returns the refcount to zero; the topic is removed entirely.
        bus.drop_interest(&topic);
        assert_eq!(bus.interested_sessions(), Vec::<String>::new());
        assert!(!bus.has_interest(&topic));
    }

    #[test]
    fn drop_interest_underflow_is_saturating() {
        let bus = EventBus::new();
        // Dropping with no prior interest must not panic and must stay at zero.
        bus.drop_interest(&changes_topic("ghost"));
        assert_eq!(bus.interested_sessions(), Vec::<String>::new());
    }

    #[tokio::test]
    async fn emit_reaches_subscribers() {
        let bus = EventBus::new();
        let mut rx = bus.subscribe();
        bus.emit(Event::Resource {
            event: "session.changes".to_string(),
            id: Some("s1".to_string()),
            rev: Some(7),
            owner: None,
            epoch: None,
            device: None,
        });
        let ev = rx.recv().await.unwrap();
        assert_eq!(
            ev,
            Event::Resource {
                event: "session.changes".to_string(),
                id: Some("s1".to_string()),
                rev: Some(7),
                owner: None,
                epoch: None,
                device: None,
            }
        );
    }
}
