//! Who is attached to what: the one registry every destructive change asks
//! before it cuts somebody's terminal off.
//!
//! A **connection** is one client: a browser tab (its events socket, or a
//! terminal socket that could not be linked to one), or the terminal UI. An
//! **attachment** is that connection streaming one agent tab or terminal. A
//! browser tab's terminal sockets name the tab's events connection when they
//! open, so a tab and every terminal it shows are one connection here.
//!
//! A change that would end terminals (deleting or stopping an agent, a forced
//! restart, closing a tab, closing a terminal, removing a project) asks
//! [`Attachments::reserve`] in one locked step: it either answers who is in
//! the way, or installs a **reservation** that refuses every new attachment to
//! what it covers until the change has finished. An attach and a reservation
//! take the same lock, so of an attach and a reservation racing, exactly one
//! wins. A change is judged against everybody in the way of any part of the
//! row ([`Attachments::reserve_judging`]) and reserves only the tab or terminal
//! it ends. A forced change (`force_connected` on the web's routes) skips the
//! refusal and still installs the reservation.
//!
//! A connection is in the way when it can see or type into what it is attached
//! to, or could a moment ago: when it drives the row, or when it lost its
//! connection while looking at it (below). Every surface covers a row it does
//! not drive with the take-over card, so an attachment that does not drive has
//! nothing of the row on screen and is in nobody's way; it still counts as a
//! browser in [`Attachments::remote_viewers`] and
//! [`Attachments::browsers_attached`].
//!
//! Only the asker's own attachments are exempt: the terminal UI deleting what
//! it shows, or the browser tab that sent the request, together with every
//! terminal socket of the page the request names, linked to its events
//! connection or not, and what that tab's or page's lost sockets left behind.
//! Driving is read from the PTY ownership record, never from a client.
//!
//! One thing keeps a terminal counted after its socket is gone, and one thing
//! stops counting a driving socket that is still there:
//!
//! - A terminal socket that was LOST (reaped, timed out, cut off by the
//!   network) while it drove its row and its page was being looked at (its
//!   last beat said so) keeps counting for the presence grace from that beat,
//!   whether or not the tab's events connection is still up: a phone in a
//!   pocket for minutes still protects the agent its owner is working in.
//!   Whether it drove is the ownership record's answer, so a client that
//!   claims to be looked at gains nothing by it. It counts only while the
//!   tab has no socket attached anywhere, so a tab that is still connected is
//!   never listed as lost, and only while nobody else has driven the row
//!   since, so once another device takes the row over it stops counting for
//!   good, even after that device lets go. It ends at once when the tab
//!   attaches anything again, on any row: from then on the tab counts by what
//!   its sockets do, so a tab back on the row is in the way only once its new
//!   socket drives, and one lost again counts only if it was driving again,
//!   superseding what it left before on that row.
//!   It ends too on a deliberate end of the tab or of its part of the row
//!   ([`Ending::Deliberate`]: a clean close, a sign-out), and on a change
//!   forced over it. The tab is known by the events connection its sockets
//!   named, linked or not, or by the page they name, so a socket that comes
//!   back unlinked, under a connection of its own, is still the tab. A tab
//!   whose events connection was lost names the old one when it reconnects,
//!   and its new connection inherits what the old one still counted
//!   ([`Attachments::inherit`]).
//! - An attachment whose peer has sent nothing for [`QUIET_DEADLINE`], and
//!   whose page was not being looked at, is not counted, whatever its socket
//!   task is doing, so a socket stuck on a send to a dead peer stops blocking
//!   once the deadline passes (its socket's quiet watchdog then ends it as
//!   lost).
//!
//! In memory only: a restart loses every connection, so it loses every
//! attachment too, and a stored one would block deletes after a crash.

use std::collections::{BTreeSet, HashMap};
use std::net::IpAddr;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

use crate::operations::RecordWatch;
use crate::pty_owners::{PageId, PtySizeOwners, RowKey};

/// How long a peer may send nothing, not even a pong, before its connection
/// stops counting: two missed 30-second pings and some slack.
pub const QUIET_DEADLINE: Duration = Duration::from_secs(75);

/// The terminal UI's connection id. One per process: this process is one
/// device.
pub const TERMINAL_UI_CONNECTION: &str = "terminal-ui";

/// Which kind of client a connection is.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Surface {
    /// A browser tab's socket.
    Browser,
    /// This process's terminal UI.
    TerminalUi,
}

/// What an attachment streams.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TargetKind {
    /// An agent's tab (its first tab included).
    Tab,
    /// A terminal: an agent's, a project's or a standalone one.
    Terminal,
}

/// One agent tab or terminal, with the agent it belongs to when it belongs to
/// one.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Target {
    /// Whether it is a tab or a terminal.
    pub kind: TargetKind,
    /// The PTY's id: the tab id or the terminal id.
    pub id: String,
    /// The agent it belongs to, when it belongs to one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub agent: Option<String>,
}

/// The random id a browser profile keeps for itself and presents on its
/// events and terminal sockets, so its tabs count as one browser.
///
/// Untrusted and DISPLAY-ONLY: it feeds the browser counts and the listing's
/// grouping and nothing else. No ownership, exemption, auth, presence-grace or
/// destructive-change decision reads it, because any client can claim any id.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct BrowserId(String);

impl BrowserId {
    /// The id when `raw` is 16 to 64 ASCII letters, digits, `-` or `_`;
    /// anything else is no id, and its connection counts as a browser of its
    /// own.
    pub fn parse(raw: &str) -> Option<Self> {
        let shaped = (16..=64).contains(&raw.len())
            && raw
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_');
        shaped.then(|| Self(raw.to_string()))
    }

    /// The id as presented.
    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// The first eight characters, enough to tell a handful of browsers apart
    /// in a listing.
    pub fn short(&self) -> &str {
        self.0.get(..8).unwrap_or(&self.0)
    }
}

/// Who a connection is, as it presented itself when it connected.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConnectionFacts {
    /// Which kind of client it is.
    pub surface: Surface,
    /// The raw `User-Agent` a browser sent (length-bounded by the web layer),
    /// or the terminal UI's fixed label.
    pub device: Option<String>,
    /// The client's address: the verified one when the auth layer could
    /// verify it, otherwise the peer's.
    pub address: Option<IpAddr>,
    /// Whether `address` is one the auth layer verified.
    pub verified: bool,
    /// Whether this is a browser tab's events connection, the only kind a
    /// terminal socket may link itself to.
    pub events: bool,
    /// The browser profile it says it belongs to, for counting only (see
    /// [`BrowserId`]). A terminal socket linked to a tab carries the tab's.
    pub browser: Option<BrowserId>,
}

impl ConnectionFacts {
    /// What a browser count counts this connection under: its browser, or the
    /// connection itself when it named none.
    fn browser_key(&self, connection: &str) -> String {
        match &self.browser {
            Some(browser) => format!("browser:{}", browser.as_str()),
            None => format!("connection:{connection}"),
        }
    }
}

/// When a peer was last heard from, shared with the socket that hears it so the
/// registry sees silence without waiting for that socket's loop.
#[derive(Clone, Debug)]
pub struct Heard(Arc<Mutex<Instant>>);

impl Heard {
    /// A peer heard from just now.
    pub fn now() -> Self {
        Self::at(Instant::now())
    }

    /// A peer last heard from at `at`.
    pub fn at(at: Instant) -> Self {
        Self(Arc::new(Mutex::new(at)))
    }

    /// The peer just sent something.
    pub fn touch(&self) {
        *self.lock() = Instant::now();
    }

    /// How long the peer has been silent at `now`.
    pub fn quiet_for(&self, now: Instant) -> Duration {
        now.saturating_duration_since(*self.lock())
    }

    fn quiet(&self, now: Instant) -> bool {
        self.quiet_for(now) > QUIET_DEADLINE
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Instant> {
        self.0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }
}

/// What a destructive change would cut off: these PTYs, and anything attached
/// to these agents or to these rows of terminals.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Scope {
    /// The PTYs, by id.
    pub ptys: BTreeSet<String>,
    /// The agents, by session id; anything attached to one of them is covered.
    pub agents: BTreeSet<String>,
    /// The rows of project or standalone terminals, by row id; anything
    /// attached to a pty placed in one of them is covered, a tab that has
    /// closed since included ([`PtySizeOwners::placed_row`]).
    pub terminal_rows: BTreeSet<String>,
}

impl Scope {
    /// Everything `other` covers too.
    pub fn extend(&mut self, other: Scope) {
        self.ptys.extend(other.ptys);
        self.agents.extend(other.agents);
        self.terminal_rows.extend(other.terminal_rows);
    }

    /// Whether the scope covers nothing.
    pub fn is_empty(&self) -> bool {
        self.ptys.is_empty() && self.agents.is_empty() && self.terminal_rows.is_empty()
    }

    fn covers(&self, target: &Target) -> bool {
        self.ptys.contains(&target.id)
            || target
                .agent
                .as_ref()
                .is_some_and(|agent| self.agents.contains(agent))
    }
}

/// Who is asking for a destructive change, and whether they said to go ahead
/// over everybody attached.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Policy {
    /// The asking connection, whose own attachments never block it. `None`
    /// for a client with no connection here (the command line).
    pub requester: Option<String>,
    /// Skip the refusal. The reservation is still installed.
    pub force: bool,
    /// With `force`: go ahead only over these blockers ([`Blocker::key`]); anybody
    /// else in the way refuses the change. `None` goes ahead over everybody.
    pub accepted: Option<BTreeSet<String>>,
    /// Who a change to a driven row is judged as ([`Attachments::row_driver`]).
    pub asker: Asker,
}

/// Who asks to change a row a device may be driving.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum Asker {
    /// A client that proves nothing about itself: the command line, a direct call.
    #[default]
    Nobody,
    /// The terminal UI, known by the seat it holds on the ownership record
    /// ([`PtySizeOwners::terminal_ui_seat`]).
    TerminalUi,
    /// A browser request naming these pages: its own, and the page that opened
    /// it when it is an editor tab.
    Pages(Vec<PageId>),
}

impl Asker {
    /// The pages a browser request names; none for anybody else.
    fn pages(&self) -> &[PageId] {
        match self {
            Self::Pages(pages) => pages,
            Self::Nobody | Self::TerminalUi => &[],
        }
    }
}

/// Who drives a row, as seen by one asker.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RowDriver {
    /// Nobody drives the row, or no ownership record is in use.
    Nobody,
    /// The asker drives it.
    Asker,
    /// Somebody else drives it.
    Another {
        /// What the driver said it is: a browser's raw `User-Agent`, or the
        /// terminal UI's fixed label. `None` when it sent none.
        device: Option<String>,
    },
}

/// How long a reservation lasts.
#[derive(Clone, Debug)]
pub enum Life {
    /// Until this operation record finishes.
    Record(RecordWatch),
    /// Until [`Attachments::release`].
    Released,
    /// Until a final lands under this status key ([`Attachments::finish_key`]),
    /// or `until`, whichever comes first.
    Key {
        /// The status key whose final ends the reservation.
        key: String,
        /// When the reservation ends if no final has landed by then.
        until: Instant,
    },
}

/// One connection in the way of a change. Read back from a refusal by the
/// command line, which prints it the way the engine words it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Blocker {
    /// Which kind of client it is.
    pub surface: Surface,
    /// The device it said it is, or the terminal UI's fixed label.
    pub device: Option<String>,
    /// The address it connected from.
    pub address: Option<String>,
    /// Whether `address` is one the auth layer verified.
    pub verified: bool,
    /// Whether it is driving the PTY now, rather than having lost its
    /// connection while looking at it.
    pub driving: bool,
    /// The tab or terminal it is attached to.
    pub target: Target,
}

impl Blocker {
    /// Who this is and whether it drives: a digest of what the blocker already
    /// shows, so a client learns nothing new from it. A device accepted while
    /// it had lost its connection is another key once it drives again.
    pub fn key(&self) -> String {
        use sha2::{Digest, Sha256};
        let identity = serde_json::json!([
            self.surface,
            self.device,
            self.address,
            self.verified,
            self.driving,
            self.target,
        ]);
        let digest = Sha256::digest(identity.to_string().as_bytes());
        crate::text::hex_lower(&digest[..8])
    }

    /// One blocker in words: who, from where, doing what, to which tab or
    /// terminal.
    pub fn describe(&self) -> String {
        let who = self
            .device
            .as_deref()
            .and_then(crate::device_label::short_device_label)
            .unwrap_or_else(|| match self.surface {
                Surface::Browser => "a browser".to_string(),
                Surface::TerminalUi => crate::background_serve::TUI_DEVICE_LABEL.to_string(),
            });
        let place = match &self.address {
            Some(address) if self.verified => format!(" at {address}"),
            Some(address) => format!(" at {address} (unverified)"),
            None => String::new(),
        };
        let doing = if self.driving {
            "typing in"
        } else {
            "lost its connection while in"
        };
        let what = match self.target.kind {
            TargetKind::Tab => "tab",
            TargetKind::Terminal => "terminal",
        };
        format!("{who}{place}, {doing} {what} {}", self.target.id)
    }
}

/// The opening words of a refusal over `blockers`, true of every one listed:
/// typing in it now, lost their connection while using it a moment ago, or
/// some of each.
pub fn in_the_way_lead(blockers: &[Blocker]) -> &'static str {
    match in_the_way_kinds(blockers) {
        (true, false) => "Someone else is using this right now",
        (false, true) => "Someone was using this until their connection dropped a moment ago",
        _ => {
            "Someone else is using this right now, or was until their connection dropped a moment ago"
        }
    }
}

/// Where a refused change was asked from, which decides what the asker can do.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AskedFrom {
    /// A browser or the terminal UI, which can take a row over.
    Device,
    /// The command line, which cannot.
    CommandLine,
}

/// What the asker can do short of going ahead over `blockers`, true of every
/// one listed. A device that lost its connection stops counting once anyone
/// else drives its row, so an asker at a device is told to take it over.
pub fn in_the_way_advice(blockers: &[Blocker], from: AskedFrom) -> &'static str {
    match in_the_way_kinds(blockers) {
        (true, false) => "Ask them to close it first",
        (false, true) if from == AskedFrom::Device => {
            "Take it over on this device, or wait for them to come back and close it or for \
             the presence grace to run out"
        }
        (false, true) => {
            "Wait for them to come back and close it, or for the presence grace to run out"
        }
        _ => {
            "Ask whoever is typing to close it first, and wait for the others to come back and \
             close it or for the presence grace to run out"
        }
    }
}

/// Whether any of `blockers` is typing, and whether any lost its connection.
fn in_the_way_kinds(blockers: &[Blocker]) -> (bool, bool) {
    (
        blockers.iter().any(|blocker| blocker.driving),
        blockers.iter().any(|blocker| !blocker.driving),
    )
}

/// One connection as the listing shows it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConnectionView {
    /// The registry's id for it.
    pub id: String,
    /// Which kind of client it is.
    pub surface: Surface,
    /// The short form of the browser it says it belongs to ([`BrowserId::short`]),
    /// so the rows of one browser's tabs read as one browser.
    #[serde(default)]
    pub browser: Option<String>,
    /// The device it said it is, or the terminal UI's fixed label.
    pub device: Option<String>,
    /// The address it connected from.
    pub address: Option<String>,
    /// Whether `address` is one the auth layer verified; otherwise it is the
    /// peer's, which a proxy in between may be.
    pub verified: bool,
    /// When it connected, as RFC 3339 UTC to the second.
    pub since: String,
    /// Whether it drives any of what it is attached to.
    pub driving: bool,
    /// The tabs and terminals it is streaming.
    pub attachments: Vec<AttachmentView>,
}

/// One tab or terminal a listed connection is streaming.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AttachmentView {
    /// The tab or terminal.
    #[serde(flatten)]
    pub target: Target,
    /// Whether this connection drives it.
    pub driving: bool,
}

/// How a connection or an attachment ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Ending {
    /// The client meant it: a clean close (the tab closed or went elsewhere),
    /// a sign-out, or the thing it streamed being gone. Nothing lingers.
    Deliberate,
    /// The connection was lost (reaped, timed out, cut off). A terminal its
    /// page was looking at keeps counting for the grace.
    Lost,
}

/// A terminal socket as [`Attachments::attach_terminal`] attaches it.
#[derive(Clone, Debug)]
pub struct TerminalSocket {
    /// When its peer was last heard from.
    pub heard: Heard,
    /// Its driver id in the PTY ownership record.
    pub pty_conn: u64,
    /// The page it named, which outlives every socket and events connection
    /// the page opens.
    pub page: Option<PageId>,
}

/// A new attachment refused because a change is ending what it would attach
/// to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Reserved;

struct Connection {
    facts: ConnectionFacts,
    heard: Option<Heard>,
    /// When it connected, by the wall clock, for the listing.
    since: chrono::DateTime<chrono::Utc>,
}

struct Attachment {
    connection: String,
    /// The connection as it presented itself when this attached, kept here so
    /// the attachment still says who it is after its connection record goes.
    facts: Option<ConnectionFacts>,
    target: Target,
    heard: Option<Heard>,
    /// This attachment's id in the PTY ownership record, when it has one.
    pty_conn: Option<u64>,
    /// The page its terminal socket named, which outlives every socket and
    /// events connection the page opens.
    page: Option<PageId>,
    /// The events connection its terminal socket named, whether or not the
    /// socket could be linked to it.
    link: Option<String>,
    /// When the last beat on it said its page was being looked at; `None`
    /// when the last beat said it was not, or there was none.
    viewed_at: Option<Instant>,
    /// Its page or tab attached `target` again on a newer socket, whose ending
    /// says from then on whether the page left or was lost.
    superseded: bool,
}

/// A terminal whose socket was lost while it drove and its page was being
/// looked at, counted until `until` while [`State::still_lost`] holds.
struct Presence {
    /// The browser tab the lost socket was part of ([`Attachment::tab`]).
    connection: String,
    /// The page the lost socket named, so the page is known again when it
    /// comes back under another connection.
    page: Option<PageId>,
    facts: ConnectionFacts,
    target: Target,
    /// The lost socket's id in the PTY ownership record.
    seat: u64,
    until: Instant,
}

impl Attachment {
    /// The browser tab this is part of: the events connection its socket
    /// named, or its own connection when it named none.
    fn tab(&self) -> &str {
        self.link.as_deref().unwrap_or(&self.connection)
    }
}

impl Presence {
    /// Whether this was left by the browser tab `tab`, or by `page` when it
    /// names one.
    fn left_by(&self, tab: &str, page: Option<&PageId>) -> bool {
        self.connection == tab || page.is_some_and(|page| self.page.as_ref() == Some(page))
    }
}

struct Reservation {
    scope: Scope,
    life: Life,
}

impl Reservation {
    fn live(&self) -> bool {
        match &self.life {
            Life::Record(watch) => watch.is_open(),
            Life::Released => true,
            Life::Key { until, .. } => Instant::now() < *until,
        }
    }
}

#[derive(Default)]
struct State {
    connections: HashMap<String, Connection>,
    attachments: HashMap<u64, Attachment>,
    presences: Vec<Presence>,
    reservations: HashMap<u64, Reservation>,
    next: u64,
    owners: Option<Arc<PtySizeOwners>>,
}

/// The registry. Cheaply cloned; every clone is the same registry.
#[derive(Clone, Default)]
pub struct Attachments(Arc<Mutex<State>>);

impl std::fmt::Debug for Attachments {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_tuple("Attachments").finish()
    }
}

impl Attachments {
    fn with<T>(&self, f: impl FnOnce(&mut State) -> T) -> T {
        let mut guard = self
            .0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        f(&mut guard)
    }

    /// The PTY ownership record driving is read from. Set by each serve, whose
    /// record it is.
    pub fn use_owners(&self, owners: Arc<PtySizeOwners>) {
        self.with(|state| state.owners = Some(owners));
    }

    /// Record a connection. `heard` is `None` for one that never goes quiet
    /// (the terminal UI).
    pub fn register(&self, id: &str, facts: ConnectionFacts, heard: Option<Heard>) {
        self.with(|state| {
            state.connections.insert(
                id.to_string(),
                Connection {
                    facts,
                    heard,
                    since: chrono::Utc::now(),
                },
            );
        });
    }

    /// Forget a connection; its live terminal sockets stay attached. Ended on
    /// purpose, its lost terminals end with it; lost, they keep their grace.
    pub fn deregister(&self, id: &str, ending: Ending) {
        self.with(|state| {
            state.connections.remove(id);
            if ending == Ending::Deliberate {
                state.presences.retain(|presence| presence.connection != id);
            }
        });
    }

    /// Whether a terminal socket from `address` may count as part of the live
    /// events connection `id` from the same address.
    pub fn linkable(&self, id: &str, address: Option<IpAddr>, now: Instant) -> bool {
        self.with(|state| state.linkable(id, address, now))
    }

    /// Attach `connection` to `target`, refused while a change that covers it
    /// holds a reservation. The token is what [`Self::detach`] takes.
    ///
    /// # Errors
    ///
    /// Fails with [`Reserved`] when a change that covers `target` holds a reservation.
    pub fn attach(
        &self,
        connection: &str,
        target: Target,
        heard: Option<Heard>,
        pty_conn: Option<u64>,
    ) -> Result<u64, Reserved> {
        self.with(|state| state.attach(connection, target, heard, pty_conn, None, None))
    }

    /// Attach a terminal socket to `target`: as part of the events connection
    /// `link` names when that one is live now from the socket's own
    /// address in `own_facts` (see [`Self::linkable`]), otherwise as a
    /// connection of its own, registered here under `own_id` with `own_facts`. Judged and attached in one step,
    /// so the events connection cannot go in between and leave an attachment
    /// with no facts, which no count would ever see. The connection registered
    /// for the socket comes back with the token, for the caller to deregister
    /// when the socket ends.
    ///
    /// # Errors
    ///
    /// Fails with [`Reserved`] when a change that covers `target` holds a
    /// reservation; nothing is registered then.
    pub fn attach_terminal(
        &self,
        link: Option<&str>,
        own_id: &str,
        own_facts: ConnectionFacts,
        target: Target,
        socket: TerminalSocket,
    ) -> Result<(u64, Option<String>), Reserved> {
        let TerminalSocket {
            heard,
            pty_conn,
            page,
        } = socket;
        self.with(|state| {
            state.prune_reservations();
            if state.reserved(&target) {
                return Err(Reserved);
            }
            let now = Instant::now();
            let linked = link.filter(|events| state.linkable(events, own_facts.address, now));
            let (connection, own) = if let Some(events) = linked {
                (events.to_string(), None)
            } else {
                state.connections.insert(
                    own_id.to_string(),
                    Connection {
                        facts: own_facts,
                        heard: Some(heard.clone()),
                        since: chrono::Utc::now(),
                    },
                );
                (own_id.to_string(), Some(own_id.to_string()))
            };
            let token = state.attach(
                &connection,
                target,
                Some(heard),
                Some(pty_conn),
                page,
                link.map(str::to_string),
            )?;
            Ok((token, own))
        })
    }

    /// The last beat on attachment `token`, at `now`, said its page is being
    /// looked at.
    pub fn note_viewed(&self, token: u64, now: Instant) {
        self.with(|state| {
            if let Some(attachment) = state.attachments.get_mut(&token) {
                attachment.viewed_at = Some(now);
            }
        });
    }

    /// The last beat on attachment `token` said its page is not being looked
    /// at.
    pub fn note_unviewed(&self, token: u64) {
        self.with(|state| {
            if let Some(attachment) = state.attachments.get_mut(&token) {
                attachment.viewed_at = None;
            }
        });
    }

    /// The attachment ended. Lost while it drove and its page was looked at, and
    /// not attached again since by its page, it counts until `grace` after its
    /// last viewed beat while its tab is gone and nobody else has driven the row
    /// since; ended deliberately, nothing of its row is left.
    pub fn detach(&self, token: u64, ending: Ending, now: Instant, grace: Duration) {
        self.with(|state| {
            let Some(attachment) = state.attachments.remove(&token) else {
                return;
            };
            if ending == Ending::Deliberate {
                let owners = state.owners.clone();
                let row = row_of(owners.as_deref(), &attachment.target);
                state.presences.retain(|presence| {
                    !presence.left_by(attachment.tab(), attachment.page.as_ref())
                        || row_of(owners.as_deref(), &presence.target) != row
                });
            } else if let (Some(viewed_at), Some(facts), Some(seat)) = (
                attachment.viewed_at,
                attachment.facts.clone(),
                attachment.pty_conn,
            ) && viewed_at + grace > now
                && !attachment.superseded
                && state.drove(&attachment)
            {
                // One record per tab and row: a later loss supersedes an
                // earlier one, so a page lost twice is listed once.
                let owners = state.owners.clone();
                let row = row_of(owners.as_deref(), &attachment.target);
                state.presences.retain(|presence| {
                    !presence.left_by(attachment.tab(), attachment.page.as_ref())
                        || row_of(owners.as_deref(), &presence.target) != row
                });
                state.presences.push(Presence {
                    connection: attachment.tab().to_string(),
                    page: attachment.page,
                    facts,
                    target: attachment.target,
                    seat,
                    until: viewed_at + grace,
                });
            }
            state.presences.retain(|presence| presence.until > now);
        });
    }

    /// A tab's new events connection `new` takes over what its lost one `old`
    /// still counts, the terminal sockets that stayed open across the reconnect
    /// as well as the ones lost with it, so the tab is not in its own way; a
    /// live `old` keeps it.
    pub fn inherit(&self, old: &str, new: &str) {
        self.with(|state| {
            if state.connections.contains_key(old) {
                return;
            }
            for attachment in state.attachments.values_mut() {
                if attachment.connection == old {
                    attachment.connection = new.to_string();
                }
                if attachment.link.as_deref() == Some(old) {
                    attachment.link = Some(new.to_string());
                }
            }
            for presence in &mut state.presences {
                if presence.connection == old {
                    presence.connection = new.to_string();
                }
            }
        });
    }

    /// Replace everything the terminal UI is attached to with `targets`, skipping
    /// any a change is ending; `pty_conn` is its id in the PTY ownership record.
    pub fn set_terminal_ui(&self, targets: Vec<Target>, pty_conn: Option<u64>) {
        self.with(|state| {
            state
                .attachments
                .retain(|_, attachment| attachment.connection != TERMINAL_UI_CONNECTION);
            state.prune_reservations();
            for target in targets {
                if state.reserved(&target) {
                    continue;
                }
                state.next += 1;
                let token = state.next;
                let facts = state
                    .connections
                    .get(TERMINAL_UI_CONNECTION)
                    .map(|known| known.facts.clone());
                state.attachments.insert(
                    token,
                    Attachment {
                        connection: TERMINAL_UI_CONNECTION.to_string(),
                        facts,
                        target,
                        heard: None,
                        pty_conn,
                        page: None,
                        link: None,
                        viewed_at: None,
                        superseded: false,
                    },
                );
            }
        });
    }

    /// Who drives `row`, judged for `asker`. A page drives it when the driver
    /// is the seat its own terminal sockets share on the row; the terminal UI,
    /// when the driver is its seat on the record, whatever it has drawn.
    pub fn row_driver(&self, row: &RowKey, asker: &Asker) -> RowDriver {
        self.with(|state| {
            let pages = asker.pages();
            let Some(owners) = state.owners.as_ref() else {
                return RowDriver::Nobody;
            };
            let Some((owner, seated)) = owners.driver_of(row, pages) else {
                return RowDriver::Nobody;
            };
            let drives = match asker {
                Asker::Nobody => false,
                Asker::Pages(_) => seated,
                Asker::TerminalUi => owners.terminal_ui_seat() == Some(owner.conn_id),
            };
            if drives {
                RowDriver::Asker
            } else {
                RowDriver::Another {
                    device: owner.device,
                }
            }
        })
    }

    /// The connections that are up, oldest first, with what each is attached to;
    /// one quiet past [`QUIET_DEADLINE`] is left out.
    pub fn connections(&self, now: Instant) -> Vec<ConnectionView> {
        self.with(|state| state.connections(now))
    }

    /// Who is in the way of a change to `scope`, leaving out `exempt`: those
    /// that drive it, and those that lost their connection while looking at it.
    pub fn blockers(&self, scope: &Scope, exempt: Option<&str>, now: Instant) -> Vec<Blocker> {
        self.with(|state| state.blockers(scope, exempt, &BTreeSet::new(), &[], now))
    }

    /// How many browsers a change to `scope` would cut off at `now`, graced
    /// presences included: every tab of one browser profile counted once (see
    /// [`BrowserId`]), a connection that named no browser counted on its own.
    pub fn remote_viewers(&self, scope: &Scope, now: Instant) -> usize {
        self.with(|state| state.browsers(scope, now, Counting::WithGraced))
    }

    /// How many browsers have a socket open on something in `scope` right now,
    /// counted like [`Self::remote_viewers`] but without the graced presences of
    /// sockets already lost: what the terminal UI's rows and caption show.
    pub fn browsers_attached(&self, scope: &Scope, now: Instant) -> usize {
        self.with(|state| state.browsers(scope, now, Counting::OpenSocketsOnly))
    }

    /// In one locked step, reserve `scope` against new attachments for `life`,
    /// ending the lost terminals still counted there; the id is what [`Self::release`] takes.
    ///
    /// # Errors
    ///
    /// The connections in the way, unless there are none or the policy forces it.
    pub fn reserve(
        &self,
        scope: Scope,
        policy: &Policy,
        life: Life,
        now: Instant,
    ) -> Result<u64, Vec<Blocker>> {
        self.reserve_judging(&scope.clone(), scope, policy, life, now)
    }

    /// [`Self::reserve`] for a change judged against more than it ends: it is
    /// refused over anybody attached to `judged`, and reserves only `scope`.
    /// Closing one of an agent's terminals is the case: somebody with any part
    /// of the agent's row open is in the way, but the agent's own tabs stay
    /// open to new attaches while the terminal closes.
    ///
    /// # Errors
    ///
    /// The connections in the way, unless there are none or the policy forces it.
    pub fn reserve_judging(
        &self,
        judged: &Scope,
        scope: Scope,
        policy: &Policy,
        life: Life,
        now: Instant,
    ) -> Result<u64, Vec<Blocker>> {
        self.with(|state| {
            let seats = state.seats_of(&policy.asker);
            let blockers = state.blockers(
                judged,
                policy.requester.as_deref(),
                &seats,
                policy.asker.pages(),
                now,
            );
            let refused = match (&policy.accepted, policy.force) {
                _ if blockers.is_empty() => false,
                (_, false) => true,
                (None, true) => false,
                (Some(accepted), true) => blockers
                    .iter()
                    .any(|blocker| !accepted.contains(&blocker.key())),
            };
            if refused {
                return Err(blockers);
            }
            let owners = state.owners.clone();
            state
                .presences
                .retain(|presence| !covers(&scope, owners.as_deref(), &presence.target));
            Ok(state.install(scope, life))
        })
    }

    /// [`Self::reserve`] for a change agreed to over `accepted`: refused, with
    /// everybody in the way, only when somebody outside `accepted` is in the way.
    pub(crate) fn reserve_accepting(
        &self,
        scope: Scope,
        requester: Option<&str>,
        accepted: &[Blocker],
        life: Life,
        now: Instant,
    ) -> Result<u64, Vec<Blocker>> {
        self.with(|state| {
            let blockers = state.blockers(&scope, requester, &BTreeSet::new(), &[], now);
            if blockers.iter().any(|blocker| !accepted.contains(blocker)) {
                return Err(blockers);
            }
            Ok(state.install(scope, life))
        })
    }

    /// Keep reservation `id` until a final lands under `key`, or `until`.
    pub(crate) fn hand_to_key(&self, id: u64, key: &str, until: Instant) {
        self.with(|state| {
            if let Some(reservation) = state.reservations.get_mut(&id) {
                reservation.life = Life::Key {
                    key: key.to_string(),
                    until,
                };
            }
        });
    }

    /// A final landed under `key`: the reservations waiting on it end.
    pub fn finish_key(&self, key: &str) {
        self.with(|state| {
            state.reservations.retain(|_, reservation| {
                !matches!(&reservation.life, Life::Key { key: waiting, .. } if waiting == key)
            });
        });
    }

    /// End a reservation.
    pub fn release(&self, id: u64) {
        self.with(|state| {
            state.reservations.remove(&id);
        });
    }
}

#[cfg(any(test, feature = "test-support"))]
impl Attachments {
    /// `connection` drives `target`'s row, its page looked at, until its
    /// socket is lost at `now` with its seat already let go of, as a page
    /// whose network dropped: in the way of a change to the row for `grace`.
    /// Uses the ownership record in use; with none, a fresh one stands in for
    /// the loss alone, so the registry is left without one as it was found.
    ///
    /// # Panics
    ///
    /// Panics when a change has reserved `target`.
    pub fn lose_a_driver(&self, connection: &str, target: Target, now: Instant, grace: Duration) {
        let (owners, borrowed) = self.with(|state| {
            let borrowed = state.owners.is_none();
            let owners = state
                .owners
                .get_or_insert_with(|| Arc::new(PtySizeOwners::default()));
            (Arc::clone(owners), borrowed)
        });
        let seat = owners.next_conn_id();
        let pty = target.id.clone();
        owners.join_row(&pty, row_of(Some(&*owners), &target));
        let token = self
            .attach(connection, target, None, Some(seat))
            .expect("nothing reserves what a test loses");
        owners.claim(&pty, seat);
        self.note_viewed(token, now);
        owners.release(&pty, seat);
        self.detach(token, Ending::Lost, now, grace);
        if borrowed {
            self.with(|state| state.owners = None);
        }
    }
}

fn connection_live(connection: &Connection, now: Instant) -> bool {
    connection
        .heard
        .as_ref()
        .is_none_or(|heard| !heard.quiet(now))
}

impl State {
    /// See [`Attachments::linkable`].
    fn linkable(&self, id: &str, address: Option<IpAddr>, now: Instant) -> bool {
        self.connections.get(id).is_some_and(|connection| {
            connection.facts.events
                && connection.facts.address == address
                && connection_live(connection, now)
        })
    }

    /// See [`Attachments::attach`].
    fn attach(
        &mut self,
        connection: &str,
        target: Target,
        heard: Option<Heard>,
        pty_conn: Option<u64>,
        page: Option<PageId>,
        link: Option<String>,
    ) -> Result<u64, Reserved> {
        self.prune_reservations();
        if self.reserved(&target) {
            return Err(Reserved);
        }
        // The tab is back: from here on it counts by what its sockets do, so
        // whatever it was still counted as attached to after losing a socket
        // is over, on any row.
        let tab = link.as_deref().unwrap_or(connection);
        self.presences
            .retain(|presence| !presence.left_by(tab, page.as_ref()));
        for earlier in self.attachments.values_mut() {
            if earlier.target == target
                && (earlier.tab() == tab || (page.is_some() && earlier.page == page))
            {
                earlier.superseded = true;
            }
        }
        self.next += 1;
        let token = self.next;
        let facts = self
            .connections
            .get(connection)
            .map(|known| known.facts.clone());
        self.attachments.insert(
            token,
            Attachment {
                connection: connection.to_string(),
                facts,
                target,
                heard,
                pty_conn,
                page,
                link,
                viewed_at: None,
                superseded: false,
            },
        );
        Ok(token)
    }

    /// Install a reservation, answering its id.
    fn install(&mut self, scope: Scope, life: Life) -> u64 {
        self.prune_reservations();
        self.next += 1;
        let id = self.next;
        self.reservations.insert(id, Reservation { scope, life });
        id
    }

    fn prune_reservations(&mut self) {
        self.reservations
            .retain(|_, reservation| reservation.live());
    }

    fn reserved(&self, target: &Target) -> bool {
        self.reservations
            .values()
            .any(|reservation| covers(&reservation.scope, self.owners.as_deref(), target))
    }

    fn blockers(
        &self,
        scope: &Scope,
        exempt: Option<&str>,
        seats: &BTreeSet<u64>,
        pages: &[PageId],
        now: Instant,
    ) -> Vec<Blocker> {
        self.in_scope(scope, exempt, seats, pages, now)
            .into_iter()
            // An attachment that does not drive is under the take-over card on
            // every surface: it has nothing of the row on screen to lose.
            .filter(|found| found.graced || found.blocker.driving)
            .map(|found| found.blocker)
            .collect()
    }

    fn browsers(&self, scope: &Scope, now: Instant, counting: Counting) -> usize {
        let browsers: BTreeSet<String> = self
            .in_scope(scope, None, &BTreeSet::new(), &[], now)
            .into_iter()
            .filter(|found| found.blocker.surface == Surface::Browser)
            .filter(|found| counting == Counting::WithGraced || !found.graced)
            .map(|found| found.browser)
            .collect();
        browsers.len()
    }

    /// Every attachment and kept presence in `scope` that counts at `now`,
    /// leaving out `exempt`, the sockets that act as one of `seats`, and what
    /// `pages` left behind.
    fn in_scope(
        &self,
        scope: &Scope,
        exempt: Option<&str>,
        seats: &BTreeSet<u64>,
        pages: &[PageId],
        now: Instant,
    ) -> Vec<InScope> {
        let exempted = |id: &str| Some(id) == exempt;
        let mut attached: Vec<(&u64, &Attachment)> = self.attachments.iter().collect();
        attached.sort_by_key(|(token, _)| **token);
        let mut blockers = Vec::new();
        for (_, attachment) in attached {
            let Some(facts) = &attachment.facts else {
                continue;
            };
            if !covers(scope, self.owners.as_deref(), &attachment.target)
                || exempted(&attachment.connection)
                || attachment.pty_conn.is_some_and(|seat| seats.contains(&seat))
                // Quiet and not looked at is a dead peer; a looked-at one keeps
                // counting until its socket's watchdog ends it as lost.
                || (attachment.viewed_at.is_none()
                    && attachment
                        .heard
                        .as_ref()
                        .is_some_and(|heard| heard.quiet(now)))
            {
                continue;
            }
            blockers.push(InScope {
                browser: facts.browser_key(&attachment.connection),
                graced: false,
                blocker: Blocker {
                    driving: self.drives(facts, attachment),
                    ..blocker(facts, &attachment.target)
                },
            });
        }
        for presence in &self.presences {
            if presence.until <= now
                || !covers(scope, self.owners.as_deref(), &presence.target)
                || exempted(&presence.connection)
                || presence
                    .page
                    .as_ref()
                    .is_some_and(|page| pages.contains(page))
                || !self.still_lost(presence)
            {
                continue;
            }
            blockers.push(InScope {
                browser: presence.facts.browser_key(&presence.connection),
                graced: true,
                blocker: blocker(&presence.facts, &presence.target),
            });
        }
        blockers
    }

    fn connections(&self, now: Instant) -> Vec<ConnectionView> {
        let mut listed: Vec<(chrono::DateTime<chrono::Utc>, ConnectionView)> = self
            .connections
            .iter()
            .filter(|(_, connection)| connection_live(connection, now))
            .map(|(id, connection)| {
                let mut attached: Vec<(&u64, &Attachment)> = self
                    .attachments
                    .iter()
                    .filter(|(_, attachment)| {
                        attachment.connection == *id
                            && (attachment.viewed_at.is_some()
                                || !attachment.heard.as_ref().is_some_and(|h| h.quiet(now)))
                    })
                    .collect();
                attached.sort_by_key(|(token, _)| **token);
                let attachments: Vec<AttachmentView> = attached
                    .into_iter()
                    .map(|(_, attachment)| AttachmentView {
                        target: attachment.target.clone(),
                        driving: self.drives(&connection.facts, attachment),
                    })
                    .collect();
                let view = ConnectionView {
                    id: id.clone(),
                    surface: connection.facts.surface,
                    browser: connection
                        .facts
                        .browser
                        .as_ref()
                        .map(|browser| browser.short().to_string()),
                    device: connection.facts.device.clone(),
                    address: connection.facts.address.map(|a| a.to_string()),
                    verified: connection.facts.verified,
                    since: connection
                        .since
                        .to_rfc3339_opts(chrono::SecondsFormat::Secs, true),
                    driving: attachments.iter().any(|a| a.driving),
                    attachments,
                };
                (connection.since, view)
            })
            .collect();
        listed.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.id.cmp(&b.1.id)));
        listed.into_iter().map(|(_, view)| view).collect()
    }

    /// Whether `attachment` drove its row when it ended: it drives it still,
    /// or its seat was the last to let go of it.
    fn drove(&self, attachment: &Attachment) -> bool {
        match (attachment.pty_conn, &self.owners) {
            (Some(id), Some(owners)) => owners.drives_or_last_drove(&attachment.target.id, id),
            _ => false,
        }
    }

    /// Whether `presence` still stands for a lost driver: its tab has no socket
    /// attached anywhere, and nobody else has driven its row since it let go.
    fn still_lost(&self, presence: &Presence) -> bool {
        let connected = self
            .attachments
            .values()
            .any(|attachment| presence.left_by(attachment.tab(), attachment.page.as_ref()));
        let taken_over = self
            .owners
            .as_ref()
            .is_some_and(|owners| owners.driven_by_another(&presence.target.id, presence.seat));
        !connected && !taken_over
    }

    /// The driver ids the pages `asker` names act as.
    fn seats_of(&self, asker: &Asker) -> BTreeSet<u64> {
        match (asker, &self.owners) {
            (Asker::Pages(pages), Some(owners)) => owners.seats_of(pages),
            _ => BTreeSet::new(),
        }
    }

    fn drives(&self, facts: &ConnectionFacts, attachment: &Attachment) -> bool {
        match (attachment.pty_conn, &self.owners) {
            (Some(id), Some(owners)) => owners.current_owner(&attachment.target.id).0 == Some(id),
            (Some(_), None) => false,
            // The terminal UI without a seat in an ownership record is the only
            // thing that can type into what it draws.
            (None, _) => facts.surface == Surface::TerminalUi,
        }
    }
}

/// Which browsers a count counts.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Counting {
    /// Those with a socket open now and those whose socket was lost within
    /// the grace.
    WithGraced,
    /// Only those with a socket open now.
    OpenSocketsOnly,
}

/// One attachment or kept presence a scope covers.
struct InScope {
    /// What a browser count counts it under ([`ConnectionFacts::browser_key`]).
    browser: String,
    /// A presence kept for the grace after its socket was lost.
    graced: bool,
    blocker: Blocker,
}

/// The row `target` is part of: the one its pty was placed in, which is how
/// a project or standalone terminal is known to be a tab of its terminal row,
/// else the one its agent names.
fn row_of(owners: Option<&PtySizeOwners>, target: &Target) -> RowKey {
    owners
        .and_then(|owners| owners.placed_row(&target.id))
        .unwrap_or_else(|| RowKey::of(&target.id, target.agent.as_deref(), None))
}

/// Whether `scope` covers `target`: by its pty or its agent, or by the row of
/// terminals `owners` placed its pty in.
fn covers(scope: &Scope, owners: Option<&PtySizeOwners>, target: &Target) -> bool {
    if scope.covers(target) {
        return true;
    }
    if scope.terminal_rows.is_empty() {
        return false;
    }
    match row_of(owners, target) {
        RowKey::Terminal(row) => scope.terminal_rows.contains(&row),
        RowKey::Agent(_) => false,
    }
}

/// The blocker `facts` make of `target`, as one that is not driving it.
fn blocker(facts: &ConnectionFacts, target: &Target) -> Blocker {
    Blocker {
        surface: facts.surface,
        device: facts.device.clone(),
        address: facts.address.map(|address| address.to_string()),
        verified: facts.verified,
        driving: false,
        target: target.clone(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::operations::{OperationKind, OperationPolicy, Operations};
    use crate::pty_owners::Seat;

    fn browser(address: &str, device: &str) -> ConnectionFacts {
        ConnectionFacts {
            surface: Surface::Browser,
            device: Some(device.to_string()),
            address: Some(address.parse().unwrap()),
            verified: false,
            events: true,
            browser: None,
        }
    }

    fn tab(id: &str, agent: &str) -> Target {
        Target {
            kind: TargetKind::Tab,
            id: id.to_string(),
            agent: Some(agent.to_string()),
        }
    }

    fn agent_scope(agent: &str) -> Scope {
        Scope {
            agents: [agent.to_string()].into(),
            ..Scope::default()
        }
    }

    fn cli() -> Policy {
        Policy::default()
    }

    /// A terminal socket heard from at `now`, driving as `seat`, naming `page`.
    fn socket_of(now: Instant, seat: u64, page: Option<&PageId>) -> TerminalSocket {
        TerminalSocket {
            heard: Heard::at(now),
            pty_conn: seat,
            page: page.cloned(),
        }
    }

    /// A registry reading driving from its own ownership record.
    fn with_owners() -> (Attachments, Arc<PtySizeOwners>) {
        let attachments = Attachments::default();
        let owners = Arc::new(PtySizeOwners::default());
        attachments.use_owners(Arc::clone(&owners));
        (attachments, owners)
    }

    /// The driver deletes its agent while a second browser and the terminal
    /// UI have the same row open under the take-over card: neither can see or
    /// type into it, so the delete goes ahead and names nobody.
    #[test]
    fn the_driver_deletes_over_devices_that_only_show_the_take_over_card() {
        let (attachments, owners) = with_owners();
        let now = Instant::now();
        attachments.register("driver", browser("10.0.0.2", "Chrome"), None);
        attachments.register("covered", browser("10.0.0.3", "Safari"), None);
        attachments.register(
            TERMINAL_UI_CONNECTION,
            ConnectionFacts {
                surface: Surface::TerminalUi,
                device: Some("the dux TUI".to_string()),
                address: None,
                verified: true,
                events: false,
                browser: None,
            },
            None,
        );
        attachments
            .attach(
                "driver",
                tab("s1-slot", "s1"),
                Some(Heard::at(now)),
                Some(41),
            )
            .unwrap();
        attachments
            .attach(
                "covered",
                tab("s1-slot", "s1"),
                Some(Heard::at(now)),
                Some(42),
            )
            .unwrap();
        attachments.set_terminal_ui(vec![tab("s1-slot", "s1")], Some(43));
        owners.claim("s1-slot", 41);

        let driver = Policy {
            requester: Some("driver".to_string()),
            ..Policy::default()
        };
        assert_eq!(
            attachments.blockers(&agent_scope("s1"), driver.requester.as_deref(), now),
            Vec::<Blocker>::new()
        );
        let id = attachments
            .reserve(agent_scope("s1"), &driver, Life::Released, now)
            .expect("nobody else can see or type into the row");
        attachments.release(id);

        // Anybody else asking is in the way of the driver alone.
        let in_the_way = attachments.blockers(&agent_scope("s1"), None, now);
        assert_eq!(in_the_way.len(), 1, "{in_the_way:?}");
        assert_eq!(in_the_way[0].device.as_deref(), Some("Chrome"));

        // With nobody driving, every surface shows the card: nobody is in the way.
        owners.release("s1-slot", 41);
        assert_eq!(
            attachments.blockers(&agent_scope("s1"), None, now),
            Vec::<Blocker>::new()
        );
    }

    /// Only a driver lost while looked at stays in the way: a device that
    /// never drove leaves nothing behind when its socket is lost, whatever its
    /// client said about being looked at, and neither does a driver that was
    /// taken over before it was lost. A driver's seat may let go of the row
    /// before its attachment ends, and it still counts.
    #[test]
    fn only_a_driver_lost_while_looked_at_stays_in_the_way() {
        // The phone attaches as `seat` while seat 41 drives, says it is looked
        // at, and is lost after `before_loss`.
        let lost_at = |seat: u64, before_loss: fn(&PtySizeOwners)| {
            let (attachments, owners) = with_owners();
            let now = Instant::now();
            attachments.register("phone", browser("100.64.0.9", "Safari"), None);
            let token = attachments
                .attach("phone", tab("s1-slot", "s1"), None, Some(seat))
                .unwrap();
            owners.claim("s1-slot", 41);
            attachments.note_viewed(token, now);
            before_loss(&owners);
            lose(&attachments, token, now);
            attachments.deregister("phone", Ending::Lost);
            attachments.blockers(&agent_scope("s1"), None, now)
        };

        let covered = lost_at(42, |_| {});
        assert_eq!(covered, Vec::<Blocker>::new(), "a device that never drove");

        let driver = lost_at(41, |_| {});
        assert_eq!(
            driver.len(),
            1,
            "the driver, lost while driving: {driver:?}"
        );
        assert!(!driver[0].driving);

        let released_first = lost_at(41, |owners| {
            owners.release("s1-slot", 41);
        });
        assert_eq!(
            released_first.len(),
            1,
            "the driver whose seat let go before its attachment ended: {released_first:?}"
        );

        let taken_over = lost_at(41, |owners| {
            owners.release("s1-slot", 41);
            owners.claim("s1-slot", 43);
        });
        assert_eq!(
            taken_over,
            Vec::<Blocker>::new(),
            "a driver taken over before it was lost"
        );

        // With no seat on the ownership record, a browser cannot have driven.
        let attachments = Attachments::default();
        attachments.use_owners(Arc::new(PtySizeOwners::default()));
        let now = Instant::now();
        attachments.register("phone", browser("100.64.0.9", "Safari"), None);
        let token = attachments
            .attach("phone", tab("s1-slot", "s1"), None, None)
            .unwrap();
        attachments.note_viewed(token, now);
        lose(&attachments, token, now);
        assert_eq!(
            attachments.blockers(&agent_scope("s1"), None, now),
            Vec::<Blocker>::new()
        );
    }

    /// Going ahead over a device shown as having lost its connection does not
    /// go ahead over it once it is back and driving: neither the terminal UI's
    /// quit nor a change that names the blockers it accepts.
    #[test]
    fn an_accepted_lost_driver_that_comes_back_driving_is_in_the_way_again() {
        let (attachments, owners) = with_owners();
        let now = Instant::now();
        attachments.register("phone", browser("100.64.0.9", "Safari"), None);
        let token = attachments
            .attach("phone", tab("s1-slot", "s1"), None, Some(9))
            .unwrap();
        owners.claim("s1-slot", 9);
        attachments.note_viewed(token, now);
        owners.release("s1-slot", 9);
        lose(&attachments, token, now);
        let shown = attachments.blockers(&agent_scope("s1"), None, now);
        assert_eq!(shown.len(), 1, "{shown:?}");
        assert!(!shown[0].driving);

        attachments
            .attach("phone", tab("s1-slot", "s1"), None, Some(10))
            .unwrap();
        owners.claim("s1-slot", 10);

        assert!(
            attachments
                .reserve_accepting(agent_scope("s1"), None, &shown, Life::Released, now)
                .is_err(),
            "the quit"
        );
        let over_shown = Policy {
            requester: None,
            force: true,
            accepted: Some(shown.iter().map(Blocker::key).collect()),
            asker: Asker::Nobody,
        };
        assert!(
            attachments
                .reserve(agent_scope("s1"), &over_shown, Life::Released, now)
                .is_err(),
            "a change over the keys shown"
        );
    }

    /// A page's terminal socket that could not be linked to the page's events
    /// connection is still that page's: the page's own change is not refused
    /// by it, and another page's is.
    #[test]
    fn a_page_is_not_in_its_own_way_through_a_socket_it_could_not_link() {
        let (attachments, owners) = with_owners();
        let now = Instant::now();
        let page = PageId::parse(&"p".repeat(32)).unwrap();
        let other = PageId::parse(&"q".repeat(32)).unwrap();
        owners.join_row("s1-slot", RowKey::Agent("s1".to_string()));
        let seat = owners.take_seat(Some(&page), "s1-slot");
        owners.claim("s1-slot", seat.id());
        attachments
            .attach_terminal(
                None,
                "socket",
                ConnectionFacts {
                    events: false,
                    ..browser("10.0.0.2", "Chrome")
                },
                tab("s1-slot", "s1"),
                socket_of(now, seat.id(), Some(&page)),
            )
            .unwrap();

        let asking = |pages: Vec<PageId>| Policy {
            asker: Asker::Pages(pages),
            ..Policy::default()
        };
        let id = attachments
            .reserve(agent_scope("s1"), &asking(vec![page]), Life::Released, now)
            .expect("the page drives the row itself");
        attachments.release(id);
        assert!(
            attachments
                .reserve(agent_scope("s1"), &asking(vec![other]), Life::Released, now)
                .is_err()
        );
    }

    /// A driving page drops off the network while looked at: its events
    /// connection comes back succeeding the lost one, and its terminal socket
    /// comes back unlinked, under a connection of its own, and drives. The page
    /// is listed once, as driving; once another device takes the row over, it
    /// is connected under the take-over card and listed nowhere.
    #[test]
    fn a_page_back_under_another_connection_is_listed_once() {
        let (attachments, owners) = with_owners();
        let now = Instant::now();
        let page = PageId::parse(&"p".repeat(32)).unwrap();
        let socket = ConnectionFacts {
            events: false,
            ..browser("10.0.0.2", "Safari")
        };
        owners.join_row("s1-slot", RowKey::Agent("s1".to_string()));
        attachments.register("e1", browser("10.0.0.2", "Safari"), Some(Heard::at(now)));
        let seat = owners.take_seat(Some(&page), "s1-slot");
        let (token, _) = attachments
            .attach_terminal(
                Some("e1"),
                "p1",
                socket.clone(),
                tab("s1-slot", "s1"),
                socket_of(now, seat.id(), Some(&page)),
            )
            .unwrap();
        owners.claim("s1-slot", seat.id());
        attachments.note_viewed(token, now);
        owners.leave_seat(&seat);
        lose(&attachments, token, now);
        attachments.deregister("e1", Ending::Lost);
        attachments.register("e2", browser("10.0.0.2", "Safari"), Some(Heard::at(now)));
        attachments.inherit("e1", "e2");

        let back = owners.take_seat(Some(&page), "s1-slot");
        attachments
            .attach_terminal(
                None,
                "p2",
                socket,
                tab("s1-slot", "s1"),
                socket_of(now, back.id(), Some(&page)),
            )
            .unwrap();
        owners.claim("s1-slot", back.id());
        let listed = attachments.blockers(&agent_scope("s1"), Some(TERMINAL_UI_CONNECTION), now);
        assert_eq!(listed.len(), 1, "{listed:?}");
        assert!(listed[0].driving);

        owners.claim("s1-slot", 99);
        assert_eq!(
            attachments.blockers(&agent_scope("s1"), None, now),
            Vec::<Blocker>::new()
        );
    }

    /// A page's driving socket is seated on `owners` and attached as `id`,
    /// looked at, for `target`.
    fn seat_and_attach(
        attachments: &Attachments,
        owners: &PtySizeOwners,
        page: &PageId,
        id: &str,
        target: Target,
        now: Instant,
    ) -> (Seat, u64) {
        let seat = owners.take_seat(Some(page), &target.id);
        let (token, _) = attachments
            .attach_terminal(
                Some("e1"),
                id,
                browser("10.0.0.2", "Safari"),
                target,
                socket_of(now, seat.id(), Some(page)),
            )
            .unwrap();
        attachments.note_viewed(token, now);
        (seat, token)
    }

    /// A driving page changes network: its new socket shares the seat its old
    /// one still holds, and the old one is reaped afterwards, its seat let go
    /// of only after. The page is connected and driving, so it is listed once,
    /// as typing; once lost for real, once, as lost.
    #[test]
    fn a_page_back_before_its_old_socket_is_reaped_is_not_listed_as_lost() {
        let (attachments, owners) = with_owners();
        let now = Instant::now();
        let page = PageId::parse(&"p".repeat(32)).unwrap();
        owners.join_row("s1-slot", RowKey::Agent("s1".to_string()));
        attachments.register("e1", browser("10.0.0.2", "Safari"), Some(Heard::at(now)));
        let (old_seat, old) = seat_and_attach(
            &attachments,
            &owners,
            &page,
            "p1",
            tab("s1-slot", "s1"),
            now,
        );
        owners.claim("s1-slot", old_seat.id());
        let (new_seat, new) = seat_and_attach(
            &attachments,
            &owners,
            &page,
            "p2",
            tab("s1-slot", "s1"),
            now,
        );

        lose(&attachments, old, now);
        owners.leave_seat(&old_seat);
        let listed = attachments.blockers(&agent_scope("s1"), Some(TERMINAL_UI_CONNECTION), now);
        assert_eq!(listed.len(), 1, "{listed:?}");
        assert!(listed[0].driving, "{listed:?}");

        lose(&attachments, new, now);
        owners.leave_seat(&new_seat);
        let listed = attachments.blockers(&agent_scope("s1"), Some(TERMINAL_UI_CONNECTION), now);
        assert_eq!(listed.len(), 1, "{listed:?}");
        assert!(!listed[0].driving, "{listed:?}");
    }

    /// A driving page changes network and comes back on a new socket that
    /// shares its old one's seat, then the user leaves the agent on purpose:
    /// whether the old socket is reaped before or after the new one ends, the
    /// page left on purpose, so nobody is in the way.
    #[test]
    fn a_page_back_and_gone_on_purpose_is_not_listed_as_lost_whenever_its_old_socket_is_reaped() {
        for old_reaped_first in [false, true] {
            let (attachments, owners) = with_owners();
            let now = Instant::now();
            let page = PageId::parse(&"p".repeat(32)).unwrap();
            owners.join_row("s1-slot", RowKey::Agent("s1".to_string()));
            attachments.register("e1", browser("10.0.0.2", "Safari"), Some(Heard::at(now)));
            let (old_seat, old) = seat_and_attach(
                &attachments,
                &owners,
                &page,
                "p1",
                tab("s1-slot", "s1"),
                now,
            );
            owners.claim("s1-slot", old_seat.id());
            let (new_seat, new) = seat_and_attach(
                &attachments,
                &owners,
                &page,
                "p2",
                tab("s1-slot", "s1"),
                now,
            );

            if old_reaped_first {
                lose(&attachments, old, now);
                owners.leave_seat(&old_seat);
            }
            attachments.detach(new, Ending::Deliberate, now, GRACE);
            owners.leave_seat(&new_seat);
            if !old_reaped_first {
                lose(&attachments, old, now);
                owners.leave_seat(&old_seat);
            }

            assert_eq!(
                attachments.blockers(&agent_scope("s1"), Some(TERMINAL_UI_CONNECTION), now),
                Vec::<Blocker>::new(),
                "old socket reaped first: {old_reaped_first}"
            );
        }
    }

    /// A page drives an agent and the terminal docked under it, one seat, two
    /// sockets, and the docked terminal's socket alone is lost: the page still
    /// drives through the other, so it is listed once, as typing.
    #[test]
    fn a_page_that_loses_one_of_its_two_sockets_is_not_listed_as_lost() {
        let (attachments, owners) = with_owners();
        let now = Instant::now();
        let page = PageId::parse(&"p".repeat(32)).unwrap();
        let docked = Target {
            kind: TargetKind::Terminal,
            id: "term-1".to_string(),
            agent: Some("s1".to_string()),
        };
        for pty in ["s1-slot", "term-1"] {
            owners.join_row(pty, RowKey::Agent("s1".to_string()));
        }
        attachments.register("e1", browser("10.0.0.2", "Safari"), Some(Heard::at(now)));
        let (agent_seat, _) = seat_and_attach(
            &attachments,
            &owners,
            &page,
            "p1",
            tab("s1-slot", "s1"),
            now,
        );
        owners.claim("s1-slot", agent_seat.id());
        let (dock_seat, dock) = seat_and_attach(&attachments, &owners, &page, "p2", docked, now);

        lose(&attachments, dock, now);
        owners.leave_seat(&dock_seat);
        let listed = attachments.blockers(&agent_scope("s1"), Some(TERMINAL_UI_CONNECTION), now);
        assert_eq!(listed.len(), 1, "{listed:?}");
        assert!(listed[0].driving, "{listed:?}");
    }

    /// A driver lost while looked at is in the way only while nobody drives
    /// the row: once another device takes it over it is listed nowhere, and
    /// it stays that way after that device lets go.
    #[test]
    fn a_lost_driver_stops_counting_once_anybody_drives_the_row() {
        let (attachments, owners) = with_owners();
        let now = Instant::now();
        attachments.register("phone", browser("100.64.0.9", "Safari"), None);
        let token = attachments
            .attach("phone", tab("s1-slot", "s1"), None, Some(9))
            .unwrap();
        owners.claim("s1-slot", 9);
        attachments.note_viewed(token, now);
        owners.release("s1-slot", 9);
        lose(&attachments, token, now);
        assert_eq!(
            attachments.blockers(&agent_scope("s1"), None, now).len(),
            1,
            "while nobody drives"
        );

        owners.claim("s1-slot", 20);
        assert_eq!(
            attachments.blockers(&agent_scope("s1"), None, now),
            Vec::<Blocker>::new(),
            "once another device drives"
        );
        assert_eq!(attachments.remote_viewers(&agent_scope("s1"), now), 0);

        owners.release("s1-slot", 20);
        assert_eq!(
            attachments.blockers(&agent_scope("s1"), None, now),
            Vec::<Blocker>::new(),
            "after that device lets go"
        );
    }

    /// A driving page whose terminal socket is lost and comes straight back is
    /// judged by whether its new socket drives: in nobody's way until its
    /// claim on the row lands, and listed once, as driving, when it has.
    #[test]
    fn a_driver_back_on_its_row_counts_only_once_it_drives() {
        let (attachments, owners) = with_owners();
        let now = Instant::now();
        attachments.register("phone", browser("100.64.0.9", "Safari"), None);
        let token = attachments
            .attach("phone", tab("s1-slot", "s1"), None, Some(9))
            .unwrap();
        owners.claim("s1-slot", 9);
        attachments.note_viewed(token, now);
        owners.release("s1-slot", 9);
        lose(&attachments, token, now);

        attachments
            .attach("phone", tab("s1-slot", "s1"), None, Some(10))
            .unwrap();
        let in_the_way =
            |attachments: &Attachments| attachments.blockers(&agent_scope("s1"), None, now);
        assert_eq!(
            in_the_way(&attachments),
            Vec::<Blocker>::new(),
            "before the claim lands"
        );

        owners.claim("s1-slot", 10);
        let claimed = in_the_way(&attachments);
        assert_eq!(claimed.len(), 1, "{claimed:?}");
        assert!(claimed[0].driving);
    }

    /// A phone drives, drops while looked at, and a laptop takes the row over.
    /// The phone comes back under the take-over card and is lost again: it was
    /// not driving that time, so it is not in the laptop's way.
    #[test]
    fn a_device_back_under_the_card_and_lost_again_is_not_in_the_way() {
        let (attachments, owners) = with_owners();
        let now = Instant::now();
        attachments.register("phone", browser("100.64.0.9", "Safari"), None);
        attachments.register("laptop", browser("10.0.0.2", "Firefox"), None);
        let token = attachments
            .attach("phone", tab("s1-slot", "s1"), None, Some(9))
            .unwrap();
        owners.claim("s1-slot", 9);
        attachments.note_viewed(token, now);
        owners.release("s1-slot", 9);
        lose(&attachments, token, now);
        attachments
            .attach("laptop", tab("s1-slot", "s1"), None, Some(20))
            .unwrap();
        owners.claim("s1-slot", 20);

        let back = attachments
            .attach("phone", tab("s1-slot", "s1"), None, Some(10))
            .unwrap();
        attachments.note_viewed(back, now);
        lose(&attachments, back, now);

        assert_eq!(
            attachments.blockers(&agent_scope("s1"), Some("laptop"), now),
            Vec::<Blocker>::new()
        );
    }

    /// A driver drops while looked at, comes back and drives, and drops again
    /// while driving: it is listed once.
    #[test]
    fn a_driver_lost_twice_is_listed_once() {
        let (attachments, owners) = with_owners();
        let now = Instant::now();
        attachments.register("phone", browser("100.64.0.9", "Safari"), None);
        for seat in [9, 10] {
            let token = attachments
                .attach("phone", tab("s1-slot", "s1"), None, Some(seat))
                .unwrap();
            owners.claim("s1-slot", seat);
            attachments.note_viewed(token, now);
            owners.release("s1-slot", seat);
            lose(&attachments, token, now);
        }

        let listed = attachments.blockers(&agent_scope("s1"), None, now);
        assert_eq!(listed.len(), 1, "{listed:?}");
    }

    /// A driver whose terminal socket could not be linked to its tab's events
    /// connection drops while looked at: what it left behind is the tab's, so
    /// the tab's own change is not refused by it, and the tab's sign-out ends
    /// it.
    #[test]
    fn a_lost_unlinked_socket_belongs_to_the_tab_it_named() {
        let (attachments, owners) = with_owners();
        let now = Instant::now();
        let page = PageId::parse(&"p".repeat(32)).unwrap();
        owners.join_row("s1-slot", RowKey::Agent("s1".to_string()));
        attachments.register("e1", browser("10.0.0.2", "Safari"), Some(Heard::at(now)));
        let seat = owners.take_seat(Some(&page), "s1-slot");
        let (token, own) = attachments
            .attach_terminal(
                Some("e1"),
                "p1",
                browser("10.0.0.9", "Safari"),
                tab("s1-slot", "s1"),
                socket_of(now, seat.id(), Some(&page)),
            )
            .unwrap();
        assert_eq!(own.as_deref(), Some("p1"), "linked from another address");
        owners.claim("s1-slot", seat.id());
        attachments.note_viewed(token, now);
        owners.leave_seat(&seat);
        lose(&attachments, token, now);
        attachments.deregister("p1", Ending::Lost);

        assert_eq!(
            attachments.blockers(&agent_scope("s1"), Some("e1"), now),
            Vec::<Blocker>::new(),
            "the tab is not in its own way"
        );
        assert_eq!(attachments.blockers(&agent_scope("s1"), None, now).len(), 1);

        attachments.deregister("e1", Ending::Deliberate);
        assert_eq!(
            attachments.blockers(&agent_scope("s1"), None, now),
            Vec::<Blocker>::new()
        );
    }

    /// A page whose terminal socket named no events connection drops while
    /// driving and looked at: a request naming that page is not refused by
    /// what it left behind, whichever connection sends it, and one naming
    /// another page is.
    #[test]
    fn a_page_is_not_in_its_own_way_through_a_socket_it_lost() {
        let (attachments, owners) = with_owners();
        let now = Instant::now();
        let page = PageId::parse(&"p".repeat(32)).unwrap();
        let other = PageId::parse(&"q".repeat(32)).unwrap();
        owners.join_row("s1-slot", RowKey::Agent("s1".to_string()));
        attachments.register("e1", browser("10.0.0.2", "Safari"), Some(Heard::at(now)));
        let seat = owners.take_seat(Some(&page), "s1-slot");
        let (token, _) = attachments
            .attach_terminal(
                None,
                "p1",
                browser("10.0.0.2", "Safari"),
                tab("s1-slot", "s1"),
                socket_of(now, seat.id(), Some(&page)),
            )
            .unwrap();
        owners.claim("s1-slot", seat.id());
        attachments.note_viewed(token, now);
        owners.leave_seat(&seat);
        lose(&attachments, token, now);
        attachments.deregister("p1", Ending::Lost);

        let asking = |pages: Vec<PageId>| Policy {
            requester: Some("e1".to_string()),
            asker: Asker::Pages(pages),
            ..Policy::default()
        };
        assert!(
            attachments
                .reserve(agent_scope("s1"), &asking(vec![other]), Life::Released, now)
                .is_err()
        );
        attachments
            .reserve(agent_scope("s1"), &asking(vec![page]), Life::Released, now)
            .expect("the page is not in its own way");
    }

    /// A change to an agent a browser drives is refused with that browser,
    /// as it presented itself; forced, it goes ahead and reserves the agent,
    /// so the browser cannot attach again while the change runs.
    #[test]
    fn a_change_is_refused_with_who_is_attached_and_a_forced_one_reserves() {
        let (attachments, owners) = with_owners();
        let now = Instant::now();
        attachments.register(
            "e1",
            browser("192.168.1.5", "Firefox"),
            Some(Heard::at(now)),
        );
        attachments
            .attach("e1", tab("s1-slot", "s1"), Some(Heard::at(now)), Some(7))
            .unwrap();
        owners.claim("s1-slot", 7);

        let refused = attachments
            .reserve(agent_scope("s1"), &cli(), Life::Released, now)
            .unwrap_err();
        assert_eq!(
            refused,
            vec![Blocker {
                surface: Surface::Browser,
                device: Some("Firefox".to_string()),
                address: Some("192.168.1.5".to_string()),
                verified: false,
                driving: true,
                target: tab("s1-slot", "s1"),
            }]
        );
        assert!(
            attachments
                .reserve(agent_scope("s2"), &cli(), Life::Released, now)
                .is_ok(),
            "another agent has nobody attached"
        );

        // Going ahead over only who was shown: refused, with everybody, once
        // somebody nobody was shown is in the way since. The newcomer is the
        // terminal UI, which drives what it draws when it holds no seat.
        let shown: BTreeSet<String> = refused.iter().map(Blocker::key).collect();
        attachments.register(
            TERMINAL_UI_CONNECTION,
            ConnectionFacts {
                surface: Surface::TerminalUi,
                device: Some("the dux TUI".to_string()),
                address: None,
                verified: true,
                events: false,
                browser: None,
            },
            None,
        );
        attachments.set_terminal_ui(vec![tab("s1-slot", "s1")], None);
        let over_shown = Policy {
            requester: None,
            force: true,
            accepted: Some(shown),
            asker: Asker::Nobody,
        };
        let again = attachments
            .reserve(agent_scope("s1"), &over_shown, Life::Released, now)
            .unwrap_err();
        assert_eq!(again.len(), 2, "{again:?}");
        let over_both = Policy {
            accepted: Some(again.iter().map(Blocker::key).collect()),
            asker: Asker::Nobody,
            ..over_shown
        };
        let id = attachments
            .reserve(agent_scope("s1"), &over_both, Life::Released, now)
            .expect("everybody in the way was shown");
        attachments.release(id);

        let forced = Policy {
            requester: None,
            force: true,
            accepted: None,
            asker: Asker::Nobody,
        };
        let id = attachments
            .reserve(agent_scope("s1"), &forced, Life::Released, now)
            .expect("forced");
        assert_eq!(
            attachments.attach("e2", tab("s1-tab2", "s1"), None, None),
            Err(Reserved)
        );
        attachments.release(id);
        assert!(
            attachments
                .attach("e2", tab("s1-tab2", "s1"), None, None)
                .is_ok()
        );
    }

    /// Driving is whatever the ownership record says about this attachment's
    /// own id there, for a blocker and for the connection listing alike; a
    /// connection with nothing attached is listed too, with its address marked
    /// verified or not.
    #[test]
    fn driving_is_read_from_the_ownership_record_for_blockers_and_connections() {
        let attachments = Attachments::default();
        let owners = Arc::new(PtySizeOwners::default());
        attachments.use_owners(Arc::clone(&owners));
        let now = Instant::now();
        let before = chrono::Utc::now().timestamp();
        attachments.register("e1", browser("10.0.0.2", "Chrome"), None);
        attachments.register(
            "e2",
            ConnectionFacts {
                verified: true,
                ..browser("10.0.0.3", "Safari")
            },
            None,
        );
        attachments
            .attach("e1", tab("s1-slot", "s1"), None, Some(41))
            .unwrap();
        owners.claim("s1-slot", 41);

        let blockers = attachments.blockers(&agent_scope("s1"), None, now);
        assert_eq!(blockers.len(), 1);
        assert!(blockers[0].driving);

        let listed = attachments.connections(now);
        assert_eq!(listed.len(), 2);
        let first = listed.iter().find(|c| c.id == "e1").unwrap();
        assert_eq!(first.surface, Surface::Browser);
        assert_eq!(first.device.as_deref(), Some("Chrome"));
        assert_eq!(first.address.as_deref(), Some("10.0.0.2"));
        assert!(!first.verified);
        assert!(first.driving);
        assert_eq!(first.attachments.len(), 1);
        assert_eq!(first.attachments[0].target, tab("s1-slot", "s1"));
        assert!(first.attachments[0].driving);
        let since = chrono::DateTime::parse_from_rfc3339(&first.since).unwrap();
        assert!(since.timestamp() >= before && since.timestamp() <= chrono::Utc::now().timestamp());
        let second = listed.iter().find(|c| c.id == "e2").unwrap();
        assert!(second.verified);
        assert!(!second.driving);
        assert_eq!(second.attachments, Vec::<AttachmentView>::new());
    }

    /// Only the asking connection is exempt: the asking tab is not in its own
    /// way, while a second browser tab on the same machine, with the same
    /// address and the same `User-Agent`, that drove the agent and lost its
    /// connection while looking at it, with nobody driving since, is.
    #[test]
    fn only_the_requesting_connection_is_exempt() {
        let (attachments, owners) = with_owners();
        let now = Instant::now();
        let mut tokens = Vec::new();
        for (id, seat) in [("e1", 1), ("e2", 2)] {
            attachments.register(id, browser("127.0.0.1", "Safari"), None);
            tokens.push(
                attachments
                    .attach(id, tab("s1-slot", "s1"), None, Some(seat))
                    .unwrap(),
            );
        }
        owners.claim("s1-slot", 2);
        attachments.note_viewed(tokens[1], now);
        lose(&attachments, tokens[1], now);
        owners.release("s1-slot", 2);
        let own = Policy {
            requester: Some("e1".to_string()),
            force: false,
            accepted: None,
            asker: Asker::Nobody,
        };
        let refused = attachments
            .reserve(agent_scope("s1"), &own, Life::Released, now)
            .unwrap_err();
        assert_eq!(refused.len(), 1, "{refused:?}");
        assert!(!refused[0].driving, "only the other tab: {refused:?}");

        attachments.deregister("e2", Ending::Deliberate);
        assert!(
            attachments
                .reserve(agent_scope("s1"), &own, Life::Released, now)
                .is_ok()
        );
    }

    /// A terminal socket may link itself only to a live events connection
    /// from its own address.
    #[test]
    fn a_terminal_socket_links_only_to_a_live_events_connection_from_its_own_address() {
        let attachments = Attachments::default();
        let now = Instant::now();
        attachments.register("e1", browser("10.0.0.2", "Chrome"), Some(Heard::at(now)));
        let mut pty_only = browser("10.0.0.2", "Chrome");
        pty_only.events = false;
        attachments.register("p1", pty_only, None);

        assert!(attachments.linkable("e1", Some("10.0.0.2".parse().unwrap()), now));
        assert!(!attachments.linkable("e1", Some("10.0.0.3".parse().unwrap()), now));
        assert!(!attachments.linkable("p1", Some("10.0.0.2".parse().unwrap()), now));
        assert!(!attachments.linkable("nobody", Some("10.0.0.2".parse().unwrap()), now));
        assert!(
            !attachments.linkable(
                "e1",
                Some("10.0.0.2".parse().unwrap()),
                now + QUIET_DEADLINE + Duration::from_secs(1)
            ),
            "a quiet events connection is no longer live"
        );
    }

    const GRACE: Duration = Duration::from_secs(300);

    fn lose(attachments: &Attachments, token: u64, at: Instant) {
        attachments.detach(token, Ending::Lost, at, GRACE);
    }

    /// A terminal whose socket was lost (reaped, timed out, cut off) while it
    /// drove and its page was being looked at keeps counting for the grace,
    /// even once the tab's own events connection is lost too. Only a
    /// deliberate end releases it at once: a clean close, a sign-out, the tab
    /// attaching anything again (also under the id its next events connection
    /// inherits), or a change forced over it.
    #[test]
    fn a_terminal_that_was_being_looked_at_counts_for_the_grace_until_ended_deliberately() {
        type Ends = fn(&Attachments, u64, Instant);
        let cases: [(&str, Ends, bool); 9] = [
            ("its socket lost", |a, t, at| lose(a, t, at), true),
            (
                "its events connection closed while its own socket still streams",
                |a, _, _| a.deregister("phone", Ending::Deliberate),
                true,
            ),
            (
                "its socket and its events connection lost",
                |a, t, at| {
                    lose(a, t, at);
                    a.deregister("phone", Ending::Lost);
                },
                true,
            ),
            (
                "its last beat not looked at",
                |a, t, at| {
                    a.note_unviewed(t);
                    lose(a, t, at);
                },
                false,
            ),
            (
                "its socket closed cleanly",
                |a, t, at| {
                    a.detach(t, Ending::Deliberate, at, GRACE);
                },
                false,
            ),
            (
                "signed out after its socket was lost",
                |a, t, at| {
                    lose(a, t, at);
                    a.deregister("phone", Ending::Deliberate);
                },
                false,
            ),
            (
                "the tab attached elsewhere",
                |a, t, at| {
                    lose(a, t, at);
                    a.attach("phone", tab("s9-slot", "s9"), None, None).unwrap();
                },
                false,
            ),
            (
                "the tab attached elsewhere from its next events connection",
                |a, t, at| {
                    lose(a, t, at);
                    a.deregister("phone", Ending::Lost);
                    a.register("phone-again", browser("100.64.0.9", "Safari"), None);
                    a.inherit("phone", "phone-again");
                    a.attach("phone-again", tab("s9-slot", "s9"), None, None)
                        .unwrap();
                },
                false,
            ),
            (
                "a change forced over it",
                |a, t, at| {
                    lose(a, t, at);
                    let forced = Policy {
                        requester: None,
                        force: true,
                        accepted: None,
                        asker: Asker::Nobody,
                    };
                    let id = a
                        .reserve(agent_scope("s1"), &forced, Life::Released, at)
                        .unwrap();
                    a.release(id);
                },
                false,
            ),
        ];
        let beat = Instant::now();
        for (case, end, blocks) in cases {
            let (attachments, owners) = with_owners();
            attachments.register(
                "phone",
                browser("100.64.0.9", "Safari"),
                Some(Heard::at(beat)),
            );
            let token = attachments
                .attach("phone", tab("s1-slot", "s1"), None, Some(9))
                .unwrap();
            owners.claim("s1-slot", 9);
            attachments.note_viewed(token, beat);
            end(&attachments, token, beat + Duration::from_secs(10));
            let blockers =
                attachments.blockers(&agent_scope("s1"), None, beat + Duration::from_secs(60));
            assert_eq!(!blockers.is_empty(), blocks, "{case}: {blockers:?}");
            // A presence the grace keeps is a remote viewer for as long.
            assert_eq!(
                attachments.remote_viewers(&agent_scope("s1"), beat + Duration::from_secs(60)),
                usize::from(blocks),
                "{case}"
            );
        }
    }

    /// A page showing one part of a row and keeping the other mounted off
    /// screen has one attachment looked at and one not. Losing both sockets
    /// keeps the whole row protected for the grace through the looked-at one,
    /// the hidden part's terminal included, because attachment is judged per
    /// row.
    #[test]
    fn a_row_stays_protected_through_its_looked_at_part_when_both_sockets_are_lost() {
        let beat = Instant::now();
        let (attachments, owners) = with_owners();
        for pty in ["s1-slot", "term-1"] {
            owners.join_row(pty, RowKey::Agent("s1".to_string()));
        }
        owners.claim("term-1", 5);
        attachments.register(
            "phone",
            browser("100.64.0.9", "Safari"),
            Some(Heard::at(beat)),
        );
        let shown = attachments
            .attach("phone", tab("s1-slot", "s1"), None, Some(5))
            .unwrap();
        let hidden = attachments
            .attach(
                "phone",
                Target {
                    kind: TargetKind::Terminal,
                    id: "term-1".to_string(),
                    agent: Some("s1".to_string()),
                },
                None,
                Some(5),
            )
            .unwrap();
        attachments.note_viewed(shown, beat);
        attachments.note_unviewed(hidden);
        let lost_at = beat + Duration::from_secs(10);
        lose(&attachments, hidden, lost_at);
        lose(&attachments, shown, lost_at);
        let closing_the_terminal = Scope {
            ptys: ["term-1".to_string()].into(),
            agents: ["s1".to_string()].into(),
            ..Scope::default()
        };
        assert!(
            !attachments
                .blockers(&closing_the_terminal, None, beat + Duration::from_secs(60))
                .is_empty(),
            "the row is still somebody's for the grace"
        );
    }

    /// Remote viewers are browser connections, not attachments: one tab
    /// streaming two of an agent's terminals is one viewer, and the terminal
    /// UI drawing the agent is none.
    #[test]
    fn remote_viewers_count_each_browser_connection_once() {
        let attachments = Attachments::default();
        let now = Instant::now();
        attachments.register(
            "e1",
            browser("192.168.1.5", "Firefox"),
            Some(Heard::at(now)),
        );
        for pty in ["s1-slot", "t2"] {
            attachments
                .attach("e1", tab(pty, "s1"), Some(Heard::at(now)), None)
                .unwrap();
        }
        attachments.register(
            TERMINAL_UI_CONNECTION,
            ConnectionFacts {
                surface: Surface::TerminalUi,
                device: None,
                address: None,
                verified: true,
                events: false,
                browser: None,
            },
            None,
        );
        attachments.set_terminal_ui(vec![tab("s1-slot", "s1")], None);
        assert_eq!(attachments.remote_viewers(&agent_scope("s1"), now), 1);

        attachments.register("e2", browser("192.168.1.6", "Safari"), Some(Heard::at(now)));
        attachments
            .attach("e2", tab("t2", "s1"), Some(Heard::at(now)), None)
            .unwrap();
        assert_eq!(attachments.remote_viewers(&agent_scope("s1"), now), 2);
        assert_eq!(attachments.remote_viewers(&agent_scope("s9"), now), 0);
    }

    /// A terminal socket counts under the live events connection it links to,
    /// and on its own when the link names one that has gone.
    #[test]
    fn a_terminal_socket_counts_whether_or_not_its_link_is_still_there() {
        let (attachments, owners) = with_owners();
        owners.claim("t1", 1);
        owners.claim("t2", 2);
        let now = Instant::now();
        let socket = ConnectionFacts {
            events: false,
            ..browser("10.0.0.2", "Chrome")
        };
        attachments.register("e1", browser("10.0.0.2", "Chrome"), Some(Heard::at(now)));
        let (_, own) = attachments
            .attach_terminal(
                Some("e1"),
                "p1",
                socket.clone(),
                tab("t1", "s1"),
                socket_of(now, 1, None),
            )
            .unwrap();
        assert_eq!(own, None);
        assert_eq!(
            attachments.blockers(&agent_scope("s1"), Some("e1"), now),
            []
        );

        attachments.deregister("e1", Ending::Deliberate);
        let (_, own) = attachments
            .attach_terminal(
                Some("e1"),
                "p2",
                socket,
                tab("t2", "s2"),
                socket_of(now, 2, None),
            )
            .unwrap();
        assert_eq!(own.as_deref(), Some("p2"));
        assert_eq!(attachments.blockers(&agent_scope("s2"), None, now).len(), 1);
    }

    fn from_browser(facts: ConnectionFacts, id: &str) -> ConnectionFacts {
        ConnectionFacts {
            browser: Some(BrowserId::parse(id).unwrap()),
            ..facts
        }
    }

    const LAPTOP: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
    const PHONE: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";

    /// The counts are browsers: two tabs of one browser profile are one, a
    /// second browser is another, a connection that named no browser counts on
    /// its own, and the browser leaves the count with its last tab. The graced
    /// presence of a lost socket counts for `remote_viewers` only.
    #[test]
    fn browser_counts_count_each_browser_profile_once() {
        let (attachments, owners) = with_owners();
        owners.claim("t2", 5);
        let now = Instant::now();
        let mut tokens = Vec::new();
        for (id, facts) in [
            ("e1", from_browser(browser("10.0.0.2", "Chrome"), LAPTOP)),
            ("e2", from_browser(browser("10.0.0.2", "Chrome"), LAPTOP)),
        ] {
            attachments.register(id, facts, Some(Heard::at(now)));
            tokens.push(
                attachments
                    .attach(id, tab("s1-slot", "s1"), Some(Heard::at(now)), None)
                    .unwrap(),
            );
        }
        assert_eq!(attachments.remote_viewers(&agent_scope("s1"), now), 1);
        assert_eq!(attachments.browsers_attached(&agent_scope("s1"), now), 1);

        attachments.register(
            "e3",
            from_browser(browser("10.0.0.3", "Safari"), PHONE),
            Some(Heard::at(now)),
        );
        let phone = attachments
            .attach("e3", tab("t2", "s1"), Some(Heard::at(now)), Some(5))
            .unwrap();
        attachments.register("e4", browser("10.0.0.4", "Firefox"), Some(Heard::at(now)));
        attachments
            .attach("e4", tab("t2", "s1"), Some(Heard::at(now)), None)
            .unwrap();
        assert_eq!(
            attachments.browsers_attached(&agent_scope("s1"), now),
            3,
            "laptop, phone, and a tab that named no browser"
        );

        attachments.detach(tokens[0], Ending::Deliberate, now, Duration::ZERO);
        assert_eq!(
            attachments.browsers_attached(&agent_scope("s1"), now),
            3,
            "the laptop still has a tab open"
        );
        attachments.detach(tokens[1], Ending::Deliberate, now, Duration::ZERO);
        assert_eq!(attachments.browsers_attached(&agent_scope("s1"), now), 2);

        // The phone's socket is lost while it drove and its page was looked at.
        attachments.note_viewed(phone, now);
        attachments.detach(phone, Ending::Lost, now, Duration::from_secs(60));
        assert_eq!(
            attachments.remote_viewers(&agent_scope("s1"), now),
            2,
            "a change would still cut the phone off for the grace"
        );
        assert_eq!(
            attachments.browsers_attached(&agent_scope("s1"), now),
            1,
            "but it has no socket open"
        );
    }

    /// The browser id is display-only: two connections claiming the same browser
    /// get exactly the blockers, refusals and exemptions they would get without
    /// it, so a client that lies about its id gains nothing.
    #[test]
    fn decisions_ignore_the_browser_id() {
        let now = Instant::now();
        let decide = |with_ids: bool| {
            let (attachments, owners) = with_owners();
            let facts = |address: &str, device: &str| {
                let plain = browser(address, device);
                if with_ids {
                    from_browser(plain, LAPTOP)
                } else {
                    plain
                }
            };
            attachments.register("e1", facts("10.0.0.2", "Chrome"), Some(Heard::at(now)));
            attachments.register("e2", facts("10.0.0.3", "Safari"), Some(Heard::at(now)));
            let tokens: Vec<u64> = [("e1", 1), ("e2", 2)]
                .into_iter()
                .map(|(id, seat)| {
                    attachments
                        .attach(id, tab("s1-slot", "s1"), Some(Heard::at(now)), Some(seat))
                        .unwrap()
                })
                .collect();
            // e2 drove and was lost while looked at; nobody drives since.
            owners.claim("s1-slot", 2);
            attachments.note_viewed(tokens[1], now);
            lose(&attachments, tokens[1], now);
            owners.release("s1-slot", 2);
            let blockers = attachments.blockers(&agent_scope("s1"), Some("e1"), now);
            let requested = Policy {
                requester: Some("e1".to_string()),
                ..Policy::default()
            };
            let refused = attachments
                .reserve(agent_scope("s1"), &requested, Life::Released, now)
                .map(|_| ())
                .map_err(|blockers| blockers.iter().map(Blocker::key).collect::<Vec<_>>());
            (blockers, refused, attachments.connections(now).len())
        };
        let (blockers, refused, listed) = decide(true);
        assert_eq!(
            (blockers.clone(), refused.clone(), listed),
            decide(false),
            "the id changed a decision"
        );
        assert_eq!(
            blockers.len(),
            1,
            "e2 shares e1's browser id and is still in e1's way, and e1 is not: {blockers:?}"
        );
        assert!(!blockers[0].driving, "{blockers:?}");
        assert!(refused.is_err(), "and still refuses e1's change");
    }

    /// Only a well-shaped id is one; anything else is no id at all.
    #[test]
    fn a_browser_id_is_parsed_strictly() {
        assert!(BrowserId::parse(LAPTOP).is_some());
        assert_eq!(BrowserId::parse(LAPTOP).unwrap().short(), "aaaaaaaa");
        assert!(BrowserId::parse("0123456789abcdef-_ABCDEF").is_some());
        for bad in [
            "",
            "short",
            &"a".repeat(65),
            "aaaaaaaaaaaaaaaa aaaa",
            "aaaaaaaaaaaaaaaa/../",
            "ääääääääääääääää",
        ] {
            assert!(BrowserId::parse(bad).is_none(), "{bad:?}");
        }
    }

    /// The grace runs from the socket's last viewed beat, not from when the
    /// socket was lost, and a tab's next events connection that inherits it is
    /// not in its own way.
    #[test]
    fn the_grace_runs_from_the_last_viewed_beat() {
        let (attachments, owners) = with_owners();
        owners.claim("s1-slot", 9);
        let beat = Instant::now();
        attachments.register("phone", browser("100.64.0.9", "Safari"), None);
        let token = attachments
            .attach("phone", tab("s1-slot", "s1"), None, Some(9))
            .unwrap();
        attachments.note_viewed(token, beat);
        lose(&attachments, token, beat + Duration::from_secs(100));
        let at = |offset: u64| beat + Duration::from_secs(offset);
        assert_eq!(
            attachments
                .blockers(&agent_scope("s1"), None, at(299))
                .len(),
            1
        );
        assert_eq!(
            attachments.blockers(&agent_scope("s1"), None, at(301)),
            Vec::<Blocker>::new()
        );

        attachments.deregister("phone", Ending::Lost);
        attachments.inherit("phone", "phone-again");
        assert_eq!(
            attachments.blockers(&agent_scope("s1"), Some("phone-again"), at(60)),
            Vec::<Blocker>::new()
        );
    }

    /// A terminal socket that stayed open across its tab's events reconnect is
    /// the tab's own too, so it does not block a change the tab asks for.
    #[test]
    fn a_live_terminal_socket_follows_its_tab_to_the_new_events_connection() {
        let (attachments, owners) = with_owners();
        owners.claim("s1-slot", 1);
        let now = Instant::now();
        attachments.register("phone", browser("100.64.0.9", "Safari"), None);
        attachments
            .attach("phone", tab("s1-slot", "s1"), None, Some(1))
            .unwrap();
        attachments.deregister("phone", Ending::Lost);
        attachments.register("phone-again", browser("100.64.0.9", "Safari"), None);
        attachments.inherit("phone", "phone-again");
        assert_eq!(
            attachments.blockers(&agent_scope("s1"), Some("phone-again"), now),
            Vec::<Blocker>::new()
        );
        assert_eq!(
            attachments.blockers(&agent_scope("s1"), None, now).len(),
            1,
            "the socket still counts for everybody else"
        );
    }

    /// A driving attachment whose peer went quiet stops blocking at the
    /// deadline on its own, whatever its socket is stuck doing.
    #[test]
    fn a_quiet_attachment_stops_blocking_at_the_deadline() {
        let (attachments, owners) = with_owners();
        owners.claim("s1-slot", 1);
        let now = Instant::now();
        attachments.register("e1", browser("10.0.0.2", "Chrome"), None);
        let heard = Heard::at(now);
        attachments
            .attach("e1", tab("s1-slot", "s1"), Some(heard), Some(1))
            .unwrap();
        assert_eq!(
            attachments
                .blockers(&agent_scope("s1"), None, now + Duration::from_secs(74))
                .len(),
            1
        );
        assert_eq!(
            attachments.blockers(&agent_scope("s1"), None, now + Duration::from_secs(76)),
            Vec::<Blocker>::new()
        );
    }

    /// Of an attach and a reservation racing for the same agent, exactly one
    /// wins: either the attach lands and the change is refused with it, or
    /// the change reserves and the attach is refused.
    #[test]
    fn of_an_attach_and_a_reserve_racing_exactly_one_wins() {
        for _ in 0..200 {
            let (attachments, owners) = with_owners();
            owners.claim("s1-slot", 1);
            attachments.register("e1", browser("10.0.0.2", "Chrome"), None);
            let gate = Arc::new(std::sync::Barrier::new(2));
            let attach = {
                let attachments = attachments.clone();
                let gate = Arc::clone(&gate);
                std::thread::spawn(move || {
                    gate.wait();
                    attachments.attach("e1", tab("s1-slot", "s1"), None, Some(1))
                })
            };
            let reserve = {
                let attachments = attachments.clone();
                let gate = Arc::clone(&gate);
                std::thread::spawn(move || {
                    gate.wait();
                    attachments.reserve(agent_scope("s1"), &cli(), Life::Released, Instant::now())
                })
            };
            let attached = attach.join().unwrap().is_ok();
            let reserved = reserve.join().unwrap().is_ok();
            assert!(
                attached != reserved,
                "attached {attached}, reserved {reserved}"
            );
        }
    }

    /// A reservation tied to an operation record lasts exactly as long as the
    /// record is open, even when the record moves to another id.
    #[test]
    fn a_reservation_tied_to_a_record_ends_when_the_record_finishes() {
        let operations = Operations::default();
        let now = Instant::now();
        operations.open(
            "op-1",
            OperationKind::AgentDelete,
            OperationPolicy::from_server(&crate::config::ServerConfig::default()),
            now,
        );
        let watch = operations.watch("op-1").expect("open record");
        operations.rekey("op-1", "op-2");
        let attachments = Attachments::default();
        attachments
            .reserve(agent_scope("s1"), &cli(), Life::Record(watch), now)
            .unwrap();
        assert_eq!(
            attachments.attach("e1", tab("s1-slot", "s1"), None, None),
            Err(Reserved)
        );
        operations.finish(
            "op-2",
            crate::statusline::StatusTone::Info,
            "done",
            None,
            now,
        );
        assert!(
            attachments
                .attach("e1", tab("s1-slot", "s1"), None, None)
                .is_ok()
        );

        // One handed to a status key instead lasts until that key's final
        // lands, or, if none ever does, until its ceiling.
        let keyed = attachments
            .reserve(agent_scope("s2"), &cli(), Life::Released, now)
            .unwrap();
        attachments.hand_to_key(keyed, "op-stop", now + Duration::from_secs(60));
        assert_eq!(
            attachments.attach("e1", tab("s2-slot", "s2"), None, None),
            Err(Reserved)
        );
        attachments.finish_key("op-stop");
        assert!(
            attachments
                .attach("e1", tab("s2-slot", "s2"), None, None)
                .is_ok()
        );
        let stranded = attachments
            .reserve(agent_scope("s3"), &cli(), Life::Released, now)
            .unwrap();
        attachments.hand_to_key(stranded, "op-never", now);
        assert!(
            attachments
                .attach("e1", tab("s3-slot", "s3"), None, None)
                .is_ok(),
            "past its ceiling"
        );
    }

    /// The terminal UI's attachments are exactly the panes it last drew, and
    /// with no ownership seat it drives them.
    #[test]
    fn the_terminal_ui_is_attached_to_exactly_what_it_last_drew() {
        let attachments = Attachments::default();
        let now = Instant::now();
        attachments.register(
            TERMINAL_UI_CONNECTION,
            ConnectionFacts {
                surface: Surface::TerminalUi,
                device: Some("the dux TUI".to_string()),
                address: None,
                verified: true,
                events: false,
                browser: None,
            },
            None,
        );
        attachments.set_terminal_ui(vec![tab("s1-slot", "s1")], None);
        let blockers = attachments.blockers(&agent_scope("s1"), None, now);
        assert_eq!(blockers.len(), 1);
        assert!(blockers[0].driving);
        assert_eq!(blockers[0].surface, Surface::TerminalUi);

        attachments.set_terminal_ui(vec![tab("s2-slot", "s2")], None);
        assert_eq!(
            attachments.blockers(&agent_scope("s1"), None, now),
            Vec::<Blocker>::new()
        );
        assert!(
            attachments
                .blockers(&agent_scope("s2"), Some(TERMINAL_UI_CONNECTION), now)
                .is_empty(),
            "the terminal UI never blocks itself"
        );
    }
}
