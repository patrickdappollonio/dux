//! The seam the terminal UI uses to keep a web server serving in its background.
//!
//! The engine is `!Send` and the terminal UI owns it, so once per TUI loop
//! iteration, and once per drained reaction, the TUI lends it to a companion to
//! do the web layer's share of the work. The trait lives in `dux-core` because
//! both `dux-tui` and the `dux` binary see it; the binary implements it over
//! `dux-web`.
//!
//! The TUI thread services the web layer's engine turns, so a panic in either
//! surface unwinds the shared process. Background serving is opt-in.

use std::sync::Arc;

use crate::engine::{Engine, EventReaction, PrunedPty};
use crate::pty_owners::PtySizeOwners;

/// What the terminal UI calls itself when it holds a PTY's input: the copy a
/// watching browser's take-over card shows. One label for the whole terminal UI,
/// since this process is one device.
pub const TUI_DEVICE_LABEL: &str = "the dux TUI";

/// The terminal UI's seat in the PTY-ownership registry, handed to it by the
/// companion for as long as a background server is serving.
///
/// Cheap to hand out, so the terminal UI asks for it per gesture rather than
/// caching it. With nothing serving there is no seat and every gate allows.
#[derive(Clone, Debug)]
pub struct TuiOwnership {
    /// The registry this serve built; a stop/start cycle makes a new one.
    pub owners: Arc<PtySizeOwners>,
    /// The terminal UI's connection id, drawn from the counter every browser
    /// socket draws from, so ids never collide.
    pub conn_id: u64,
}

impl TuiOwnership {
    /// The terminal UI's seat on `owners`, taken on first asking
    /// ([`PtySizeOwners::seat_terminal_ui`]).
    pub fn seat(owners: Arc<PtySizeOwners>) -> Self {
        Self {
            conn_id: owners.seat_terminal_ui(),
            owners,
        }
    }

    /// Claim `pty_id`'s whole row for the terminal UI if nobody is driving it,
    /// returning the handover to announce for every pty of the row, or nothing
    /// when nothing changed hands.
    ///
    /// Never steals a row another connection holds. The pty must already have
    /// joined its row ([`PtySizeOwners::join_row`]).
    pub fn claim_if_free(&self, pty_id: &str) -> Vec<PtyOwnershipEvent> {
        let claim = self
            .owners
            .may_write(pty_id, self.conn_id, Some(TUI_DEVICE_LABEL), || {});
        let (true, Some(epoch)) = (claim.claimed_new, claim.epoch) else {
            return Vec::new();
        };
        self.owners
            .row_members(pty_id)
            .into_iter()
            .map(|pty_id| PtyOwnershipEvent::Claimed {
                pty_id,
                conn_id: self.conn_id,
                epoch,
                device: TUI_DEVICE_LABEL.to_string(),
            })
            .collect()
    }

    /// Claim every row with a running pty ([`Engine::running_pty_ids`]) that nobody
    /// drives, returning one handover per pty that changed hands, rows in the
    /// engine's stable order of their first running pty.
    ///
    /// Logs one info line: how many it took, and each pty it left alone with its
    /// holder.
    pub fn claim_every_running_pty(&self, engine: &Engine) -> Vec<PtyOwnershipEvent> {
        let running = engine.running_pty_ids();
        for pty_id in &running {
            self.owners.join_row(pty_id, engine.pty_row(pty_id));
        }
        let mut claimed: Vec<PtyOwnershipEvent> = Vec::new();
        let mut skipped = Vec::new();
        for pty_id in &running {
            let already_claimed = claimed.iter().any(|event| {
                matches!(event, PtyOwnershipEvent::Claimed { pty_id: claimed_id, .. }
                    if claimed_id == pty_id)
            });
            if already_claimed {
                continue;
            }
            let events = self.claim_if_free(pty_id);
            if events.is_empty() {
                let (holder, _, _) = self.owners.current_owner(pty_id);
                if holder != Some(self.conn_id) {
                    skipped.push((pty_id.clone(), holder));
                }
            }
            claimed.extend(events);
        }
        crate::logger::info(&bulk_claim_log_line(claimed.len(), running.len(), &skipped));
        claimed
    }
}

/// The log line for [`TuiOwnership::claim_every_running_pty`]; a holder is `None`
/// when the registry records no owner for the pty.
fn bulk_claim_log_line(
    claimed: usize,
    running: usize,
    skipped: &[(String, Option<u64>)],
) -> String {
    let mut line = format!(
        "[server] switching serving on claimed {claimed} of {running} running ptys for the \
         terminal UI"
    );
    if !skipped.is_empty() {
        let left: Vec<String> = skipped
            .iter()
            .map(|(pty_id, holder)| match holder {
                Some(conn_id) => format!("{pty_id} (held by connection {conn_id})"),
                None => format!("{pty_id} (no owner recorded)"),
            })
            .collect();
        line.push_str("; left alone: ");
        line.push_str(&left.join(", "));
    }
    line
}

/// An ownership fact the terminal UI produced, on its way to the browsers. It
/// crosses the seam as plain data because the event and grid buses are web-layer
/// types `dux-tui` never sees; the companion turns each into the broadcast a
/// browser's own claim would have produced.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PtyOwnershipEvent {
    /// The terminal UI took (or was handed) input ownership of a pty: the
    /// `pty.owner` handover a browser's claim emits, with the same epoch.
    Claimed {
        /// The pty claimed.
        pty_id: String,
        /// The terminal UI's connection id.
        conn_id: u64,
        /// The ownership epoch the claim was given.
        epoch: u64,
        /// The claimer's device label, always [`TUI_DEVICE_LABEL`]; carried so
        /// the translation across the seam stays a relay.
        device: String,
    },
    /// The terminal UI let a pty go, and nobody has taken it: the owner-cleared
    /// `pty.owner`.
    Released {
        /// The pty let go.
        pty_id: String,
        /// The ownership epoch the release was given.
        epoch: u64,
    },
    /// A resize the terminal UI owned and applied, stamped with the seq the owners
    /// lock gave it. Web watchers adopt this grid.
    GridApplied {
        /// The pty resized.
        pty_id: String,
        /// The new height, in rows.
        rows: u16,
        /// The new width, in columns.
        cols: u16,
        /// The resize sequence the owners lock stamped.
        seq: u64,
    },
}

/// The results of the shared maintenance sweeps the drainer ran this iteration.
/// While the background server is on, the terminal UI is the only runner of those
/// sweeps, so what the web layer's own maintenance would have emitted for them
/// reaches the companion this way.
#[derive(Debug, Clone, Default)]
pub struct DrainedMaintenance {
    /// The PTYs the drainer's `prune_exited_ptys` reaped this iteration.
    pub pruned: Vec<PrunedPty>,
    /// Whether the drainer's terminal-foreground refresh changed a
    /// `foreground_cmd`; a throttled or unchanged probe is `false`.
    pub foregrounds_changed: bool,
    /// Whether the drainer's reaper took a terminal or tab drawn as closing.
    pub closing_left: bool,
}

impl DrainedMaintenance {
    /// Nothing swept, so nothing has to cross the seam.
    pub fn is_empty(&self) -> bool {
        self.pruned.is_empty() && !self.foregrounds_changed && !self.closing_left
    }
}

/// What one turn of the companion's per-iteration servicing did.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ServiceOutcome {
    /// A request the companion handled this iteration can have changed shared
    /// workspace state: an agent renamed, a project reordered, a terminal closed.
    /// The terminal UI then rebuilds its sidebar and cursors.
    pub mutated: bool,
    /// The companion's request channel closed, or something asked its loop to
    /// stop. Informational: the terminal UI keeps running either way.
    pub stopped: bool,
    /// The companion retired itself this iteration: a required listener died, or
    /// its request channel closed, and it has stopped serving on its own.
    ///
    /// Carries the sentence for the status line, replacing the "serving on ..."
    /// message, because only the companion knows what died.
    pub retirement: Option<String>,
    /// The statuses a connectionless client's change (the command line) raised
    /// for every surface, in order, for the terminal UI's status line to show.
    pub statuses: Vec<crate::wire::WireStatus>,
}

impl ServiceOutcome {
    /// Fold in what a later turn did: either turn having mutated or stopped
    /// counts, the first retirement wins, and the statuses keep their order.
    pub fn absorb(&mut self, later: Self) {
        self.mutated |= later.mutated;
        self.stopped |= later.stopped;
        if self.retirement.is_none() {
            self.retirement = later.retirement;
        }
        self.statuses.extend(later.statuses);
    }
}

/// What a background serve claims for the terminal UI as it starts.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ServeClaims {
    /// Every running pty nobody drives, before any listener accepts a
    /// connection.
    UndrivenPtys,
    /// Nothing: every pty stays as it is.
    Nothing,
}

/// A web server the terminal UI services once per loop iteration, lending it the
/// engine for each call. [`Self::has_core`] decides whether the engine is lent;
/// [`Self::is_serving`] decides everything a person sees or a browser drives.
pub trait BackgroundServeCompanion {
    /// Do the companion's share of one drained reaction, before the terminal UI
    /// applies it.
    ///
    /// Pre-consume on purpose: `EventReaction` is not `Clone` and the TUI's
    /// `apply_reaction` takes it by value, so a companion running afterwards
    /// would have nothing to look at. Per-reaction rather than per-batch for the
    /// same reason.
    fn on_reaction(&mut self, engine: &mut Engine, reaction: &EventReaction);

    /// Emit the companion's share of the shared maintenance sweeps the drainer
    /// just ran: the exit and close notices, and the change gate they open.
    /// Called once per iteration while serving, after the drainer's own sweeps.
    fn note_maintenance(&mut self, maintenance: &DrainedMaintenance);

    /// Do the companion's per-iteration work, after the terminal UI has finished
    /// draining. Called once per TUI loop iteration while serving.
    fn service(&mut self, engine: &mut Engine) -> ServiceOutcome;

    /// The changes and statuses left by a core that has since stopped, from the
    /// requests its hand-over finished. [`Self::service`] reports them while a core
    /// is up; an iteration with no core takes them here.
    fn take_handed_over(&mut self) -> ServiceOutcome;

    /// Note that the terminal UI changed engine state this iteration, so the
    /// companion can open its own change-detection gate. `command_applies` is the
    /// number of commands the engine has applied in total; the companion compares
    /// it against what it saw last time.
    fn note_engine_activity(&mut self, command_applies: u64);

    /// Adopt the `[server]` section the terminal UI has just swapped in, so the
    /// settings a running listener can honor take effect.
    ///
    /// Called once the new config is in force: the apply succeeded, or it failed
    /// and the config was adopted anyway. It takes the whole config because the
    /// text it was read from tells the server whether changes it wrote itself are
    /// in that text yet.
    fn note_config_applied(&mut self, config: &crate::config::Config);

    /// Whether the web is served right now.
    fn is_serving(&self) -> bool;

    /// Whether a core is up: the web served, or the control socket alone.
    /// While one is, the engine is lent every iteration.
    fn has_core(&self) -> bool;

    /// Serve the control socket alone, the plain terminal UI's core; a no-op when
    /// a core is already up or dux runs without the socket.
    fn start_control_socket(&mut self, engine: &mut Engine);

    /// Stop every core, the control socket's included, once the requests it
    /// already accepted finish: for a quit, or the flip, whose core serves next.
    fn release(&mut self, engine: &mut Engine);

    /// The URLs currently being served, for status copy. Empty when not serving.
    fn urls(&self) -> Vec<String>;

    /// How many browsers are connected right now. Zero when not serving.
    ///
    /// Browsers, not tabs: every tab of one browser profile counts once, by the
    /// display-only id each browser keeps for itself; a private window or a
    /// second browser on the same machine counts again. Read once per rendered
    /// frame.
    fn browsers(&self) -> usize;

    /// Start serving on `listeners`, which the caller already bound so a bind
    /// failure tears nothing down. Returns the URLs, or a status-line message.
    /// `claims` says whether every undriven running pty is claimed for the
    /// terminal UI before any listener accepts a connection; `startup` opens
    /// the log's banner.
    ///
    /// # Errors
    ///
    /// Fails with a status-line message when serving cannot start.
    fn start(
        &mut self,
        engine: &mut Engine,
        listeners: Vec<std::net::TcpListener>,
        urls: Vec<String>,
        claims: ServeClaims,
        startup: crate::serve_log::StartupNotes,
    ) -> Result<Vec<String>, String>;

    /// The log file the running serve opened, which a reload of `log_path` does
    /// not move; `None` when not serving or none could be opened.
    fn server_log_path(&self) -> Option<std::path::PathBuf>;

    /// Change `[server] tailscale` on the running listener.
    ///
    /// Fire and forget: the answer arrives as a
    /// [`crate::worker::WorkerEvent::TailscaleModeApplied`] on the engine's own
    /// worker lane, since applying a mode can run a bounded address detection.
    /// Called only while serving; the config write is the caller's.
    fn set_tailscale_mode(&mut self, engine: &Engine, mode: crate::config::TailscaleMode);

    /// Stop serving the web and release what the serve owned, back to serving the
    /// control socket alone. A no-op when not serving.
    fn stop(&mut self, engine: &mut Engine);

    /// The terminal UI's seat in this serve's PTY-ownership registry, or `None`
    /// when nothing is serving: no registry is consulted and no gate applies.
    fn ownership(&self) -> Option<TuiOwnership>;

    /// Announce ownership facts the terminal UI produced: a claim, a release, an
    /// applied resize.
    ///
    /// The registry is already mutated when these arrive; this only tells the
    /// browsers. A no-op when nothing is serving, and cheap to call with an empty
    /// slice.
    fn publish_ownership_events(&mut self, events: &[PtyOwnershipEvent]);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn seat() -> TuiOwnership {
        TuiOwnership::seat(Arc::new(PtySizeOwners::default()))
    }

    /// A pty nobody drives is claimed for the terminal UI, under its device
    /// label, and the claim comes back as the one fact to announce. A second
    /// ask is a claim this surface already holds, so there is nothing to say.
    #[test]
    fn claiming_a_free_pty_records_the_tui_and_returns_one_claimed_fact() {
        let seat = seat();

        let claimed = seat.claim_if_free("s1-slot");

        let (owner, epoch, device) = seat.owners.current_owner("s1-slot");
        assert_eq!(owner, Some(seat.conn_id));
        assert_eq!(device.as_deref(), Some(TUI_DEVICE_LABEL));
        assert_eq!(
            claimed,
            vec![PtyOwnershipEvent::Claimed {
                pty_id: "s1-slot".to_string(),
                conn_id: seat.conn_id,
                epoch,
                device: TUI_DEVICE_LABEL.to_string(),
            }]
        );
        assert_eq!(seat.claim_if_free("s1-slot"), Vec::new());
    }

    /// The bulk claim leaves one line in the log saying how many of the running
    /// ptys it took, and which it left alone and who was holding each, so a
    /// report that a browser "could not type" can be traced to the moment
    /// serving came on.
    #[test]
    fn the_bulk_claim_log_line_counts_and_names_every_pty_left_alone() {
        let line = bulk_claim_log_line(
            3,
            5,
            &[
                ("term-2".to_string(), Some(7)),
                ("s1-slot".to_string(), None),
            ],
        );
        assert_eq!(
            line,
            "[server] switching serving on claimed 3 of 5 running ptys for the terminal UI; \
             left alone: term-2 (held by connection 7), s1-slot (no owner recorded)"
        );
        assert_eq!(
            bulk_claim_log_line(2, 2, &[]),
            "[server] switching serving on claimed 2 of 2 running ptys for the terminal UI"
        );
    }

    /// Never a steal: a pty another connection holds stays that connection's,
    /// and nothing is announced.
    #[test]
    fn claiming_leaves_a_pty_another_connection_drives_alone() {
        let seat = seat();
        let browser = seat.owners.next_conn_id();
        seat.owners.claim("term-1", browser).expect("claimed");

        assert_eq!(seat.claim_if_free("term-1"), Vec::new());
        assert!(seat.owners.is_owner("term-1", browser));
    }

    /// Everything running is claimed in one pass, one fact per newly claimed
    /// pty, in the engine's stable order; a pty somebody else holds and a
    /// dormant tab are skipped.
    #[test]
    fn claiming_every_running_pty_takes_the_free_ones_and_skips_the_rest() {
        let (mut engine, _tmp) = crate::engine::test_support::test_engine();
        let spawn = || {
            crate::pty::PtyClient::spawn(
                "sleep",
                &["5".to_string()],
                std::path::Path::new("."),
                10,
                10,
                100,
            )
            .expect("spawn pty")
        };
        engine
            .providers
            .insert(crate::ids::TabId::new("a-slot"), spawn());
        engine
            .providers
            .insert(crate::ids::TabId::new("b-slot"), spawn());
        // A tab row with no process behind it.
        engine.agent_tabs.insert(
            crate::ids::TabId::new("a-tab-2"),
            crate::engine::test_support::sample_tab("a-tab-2", "a", "claude", 1),
        );
        engine.config.terminal.command = "cat".to_string();
        engine.config.terminal.args = vec![];
        let (terminal, _) = engine
            .create_standalone_terminal(10, 10)
            .expect("standalone terminal");
        let seat = seat();
        let browser = seat.owners.next_conn_id();
        seat.owners.claim("b-slot", browser).expect("claimed");

        let claimed = seat.claim_every_running_pty(&engine);

        let ids: Vec<&str> = claimed
            .iter()
            .map(|event| match event {
                PtyOwnershipEvent::Claimed { pty_id, device, .. } => {
                    assert_eq!(device, TUI_DEVICE_LABEL);
                    pty_id.as_str()
                }
                other => panic!("only claims are announced: {other:?}"),
            })
            .collect();
        assert_eq!(ids, vec!["a-slot", terminal.as_str()]);
        assert!(seat.owners.is_owner("a-slot", seat.conn_id));
        assert!(seat.owners.is_owner(&terminal, seat.conn_id));
        assert!(seat.owners.is_owner("b-slot", browser));
        assert_eq!(seat.owners.current_owner("a-tab-2").0, None);
    }

    /// Switching serving on claims ROWS: two running tabs of one agent are
    /// taken together under one epoch, and an agent a browser drives through
    /// one tab keeps its other running tab out of the terminal UI's hands.
    #[test]
    fn claiming_every_running_pty_takes_whole_rows_and_never_half_of_one() {
        let (mut engine, _tmp) = crate::engine::test_support::test_engine();
        let spawn = || {
            crate::pty::PtyClient::spawn(
                "sleep",
                &["5".to_string()],
                std::path::Path::new("."),
                10,
                10,
                100,
            )
            .expect("spawn pty")
        };
        for (tab, session) in [("a-1", "a"), ("a-2", "a"), ("b-1", "b"), ("b-2", "b")] {
            engine
                .providers
                .insert(crate::ids::TabId::new(tab), spawn());
            engine.agent_tabs.insert(
                crate::ids::TabId::new(tab),
                crate::engine::test_support::sample_tab(tab, session, "claude", 1),
            );
        }
        let seat = seat();
        let browser = seat.owners.next_conn_id();
        seat.owners.join_row("b-2", engine.pty_row("b-2"));
        seat.owners.claim("b-2", browser).expect("claimed");

        let claimed = seat.claim_every_running_pty(&engine);

        let epochs: std::collections::BTreeSet<u64> = claimed
            .iter()
            .map(|event| match event {
                PtyOwnershipEvent::Claimed { epoch, .. } => *epoch,
                other => panic!("only claims are announced: {other:?}"),
            })
            .collect();
        assert_eq!(claimed.len(), 2, "{claimed:?}");
        assert_eq!(epochs.len(), 1, "one row, one epoch");
        assert!(seat.owners.is_owner("a-1", seat.conn_id));
        assert!(seat.owners.is_owner("a-2", seat.conn_id));
        assert!(
            seat.owners.is_owner("b-1", browser),
            "the browser's row stays whole"
        );
    }
}
