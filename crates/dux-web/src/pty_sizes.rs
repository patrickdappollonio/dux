//! The per-PTY grid-change broadcast: every socket attached to one PTY learns
//! that its grid moved. The owner's grid is authoritative, and delivering the
//! change here keeps it ordered against that socket's own `connected` handshake.

/// One applied grid change: the PTY whose grid moved and what it moved to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct PtyGridChange {
    pub(crate) pty_id: String,
    pub(crate) rows: u16,
    pub(crate) cols: u16,
    /// Apply-order sequence stamped by `claim_for_resize` under the owners
    /// lock; a receiver drops a change whose seq is at or below the newest seen.
    pub(crate) seq: u64,
}

/// Grid changes a slow socket may fall behind before its receiver is told it
/// lagged; a lagged receiver resyncs on the next change, which carries the geometry.
const PTY_GRID_CHANNEL_CAPACITY: usize = 64;

/// The process-wide grid-change bus, shared by every PTY socket through
/// `AppState`.
pub(crate) struct PtyGridBus {
    tx: tokio::sync::broadcast::Sender<PtyGridChange>,
}

impl Default for PtyGridBus {
    fn default() -> Self {
        let (tx, _rx) = tokio::sync::broadcast::channel(PTY_GRID_CHANNEL_CAPACITY);
        Self { tx }
    }
}

impl PtyGridBus {
    /// Subscribe before the socket's loop starts: a receiver created after a send
    /// does not see it, so each socket reads its starting grid off the handshake.
    pub(crate) fn subscribe(&self) -> tokio::sync::broadcast::Receiver<PtyGridChange> {
        self.tx.subscribe()
    }

    /// Publish after the owners lock is released, and only when the child really
    /// resized. `seq` is the apply-order stamp the claim took; no receiver is fine.
    pub(crate) fn publish(&self, pty_id: &str, rows: u16, cols: u16, seq: u64) {
        let _ = self.tx.send(PtyGridChange {
            pty_id: pty_id.to_string(),
            rows,
            cols,
            seq,
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn a_published_change_reaches_every_subscriber() {
        let bus = PtyGridBus::default();
        let mut a = bus.subscribe();
        let mut b = bus.subscribe();
        bus.publish("s1", 30, 100, 7);
        let expected = PtyGridChange {
            pty_id: "s1".to_string(),
            rows: 30,
            cols: 100,
            seq: 7,
        };
        assert_eq!(a.recv().await.expect("subscriber a"), expected);
        assert_eq!(
            b.recv().await.expect("subscriber b"),
            expected,
            "every socket attached to the pty must hear the change, not just \
             the first one to subscribe"
        );
    }

    #[tokio::test]
    async fn publishing_with_nobody_attached_is_not_an_error() {
        // Every resize publishes, including the ones nobody is watching. A
        // `send` with no receivers returns `Err`, and treating that as a
        // failure would mean the last socket to detach breaks the next resize.
        let bus = PtyGridBus::default();
        bus.publish("s1", 24, 80, 1);
    }

    /// The inversion the seq exists for: the applies serialized under the
    /// owners lock (seq order), but each socket publishes after releasing it,
    /// so the newer geometry can reach the bus first and the stale one after
    /// it. A receiver keeping a last-seen high-water mark per pty forwards the
    /// newer change and drops the stale one, so the stale geometry can never
    /// become a viewer's last word.
    #[tokio::test]
    async fn a_stale_publish_arriving_after_a_newer_one_is_droppable_by_seq() {
        let bus = PtyGridBus::default();
        let mut rx = bus.subscribe();
        // B's take-over (seq 3) publishes before A's earlier apply (seq 2).
        bus.publish("s1", 30, 100, 3);
        bus.publish("s1", 24, 80, 2);

        let mut last_seen = 0u64;
        let mut forwarded = Vec::new();
        for _ in 0..2 {
            let change = rx.recv().await.expect("both publishes arrive");
            if change.seq <= last_seen {
                continue;
            }
            last_seen = change.seq;
            forwarded.push((change.rows, change.cols));
        }
        assert_eq!(
            forwarded,
            vec![(30, 100)],
            "only the newest geometry survives the filter; the stale publish \
             must not overwrite it just because it arrived last"
        );
    }
}
