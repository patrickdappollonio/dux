//! The terminal UI's ownership facts, relayed as the `pty.owner` and grid
//! broadcasts a browser's own claim would produce. They cross the crate seam as
//! [`dux_core::background_serve::PtyOwnershipEvent`] data.

use std::sync::Arc;

use dux_core::background_serve::PtyOwnershipEvent;

use crate::event_bus::EventBus;
use crate::pty_sizes::PtyGridBus;

/// The two buses one serve announces ownership on, built inside `build_app` and
/// published into a slot the caller passes down.
#[derive(Clone)]
pub(crate) struct OwnershipPublisher {
    bus: Arc<EventBus>,
    grid: Arc<PtyGridBus>,
}

impl OwnershipPublisher {
    pub(crate) fn new(bus: Arc<EventBus>, grid: Arc<PtyGridBus>) -> Self {
        Self { bus, grid }
    }

    /// Announce one batch of ownership facts in batch order, which is claim order:
    /// a release before the claim that replaced it would be discarded as stale.
    pub(crate) fn publish(&self, events: &[PtyOwnershipEvent]) {
        for event in events {
            match event {
                PtyOwnershipEvent::Claimed {
                    pty_id,
                    conn_id,
                    epoch,
                    device,
                } => {
                    self.bus.emit(crate::server::pty_owner_event(
                        pty_id,
                        *conn_id,
                        *epoch,
                        Some(device.as_str()),
                    ));
                }
                PtyOwnershipEvent::Released { pty_id, epoch } => {
                    self.bus
                        .emit(crate::server::pty_owner_cleared_event(pty_id, *epoch));
                }
                PtyOwnershipEvent::GridApplied {
                    pty_id,
                    rows,
                    cols,
                    seq,
                } => {
                    self.grid.publish(pty_id, *rows, *cols, *seq);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The relay must produce the SAME wire shapes a browser's own claim does,
    /// because the clients that receive them cannot tell (and must not care)
    /// which surface claimed. A regression here is silent: the browser simply
    /// never learns the terminal UI took over.
    #[tokio::test]
    async fn a_tui_claim_reaches_the_event_bus_as_an_ordinary_pty_owner_handover() {
        let bus = Arc::new(EventBus::new());
        let grid = Arc::new(PtyGridBus::default());
        let publisher = OwnershipPublisher::new(Arc::clone(&bus), Arc::clone(&grid));
        let mut events = bus.subscribe();
        let mut grids = grid.subscribe();

        publisher.publish(&[
            PtyOwnershipEvent::Claimed {
                pty_id: "s1".to_string(),
                conn_id: 7,
                epoch: 3,
                device: dux_core::background_serve::TUI_DEVICE_LABEL.to_string(),
            },
            PtyOwnershipEvent::GridApplied {
                pty_id: "s1".to_string(),
                rows: 24,
                cols: 80,
                seq: 5,
            },
            PtyOwnershipEvent::Released {
                pty_id: "s1".to_string(),
                epoch: 4,
            },
        ]);

        let crate::event_bus::Event::Resource {
            event,
            id,
            owner,
            epoch,
            device,
            ..
        } = events.recv().await.expect("the handover was emitted");
        assert_eq!(event, "pty.owner");
        assert_eq!(id.as_deref(), Some("s1"));
        assert_eq!(owner.as_deref(), Some("7"));
        assert_eq!(epoch, Some(3));
        assert_eq!(
            device.as_deref(),
            Some(dux_core::background_serve::TUI_DEVICE_LABEL),
            "a watching browser names the driving device from this field, and for \
             this participant that is the terminal UI"
        );

        let change = grids.recv().await.expect("the grid change was published");
        assert_eq!(change.pty_id, "s1");
        assert_eq!((change.rows, change.cols, change.seq), (24, 80, 5));

        let crate::event_bus::Event::Resource {
            event,
            owner,
            epoch,
            ..
        } = events.recv().await.expect("the release was emitted");
        assert_eq!(event, "pty.owner");
        assert_eq!(
            owner, None,
            "an owner-cleared handover names nobody, which is what retires the \
             watcher's take-over card"
        );
        assert_eq!(epoch, Some(4));
    }
}
