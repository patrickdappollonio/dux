//! Address admission: the blocklist check and the failed-check counter that slow and ban
//! addresses before anything else, with or without a password. Failures count against a
//! verified address (and its /64), or an unverified request's claimed address and a bucket
//! shared by every request that came the same way.

use std::collections::HashMap;
use std::net::IpAddr;
use std::time::{Duration, Instant};

use dux_core::config::{AddressBlock, ServerAuthConfig};

use super::provenance::{Classification, ClientClass, Via};

/// What failures are counted against. A verified address and a claimed one are separate
/// key spaces, so an outsider's claim cannot slow or ban the device at that address.
#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
enum TrackKey {
    /// An address dux verified, always the single address: the only key a
    /// ban is attributed to.
    Verified(IpAddr),
    /// The /64 of a verified IPv6 address on the network: it governs the slow-down, and
    /// its combined count bans the whole /64 as one range.
    Prefix(std::net::Ipv6Addr),
    /// An address an unverified request claimed: slowed, never banned.
    Claimed(IpAddr),
    /// The one bucket every unverified request that came the same way shares.
    Unverified(Via),
}

impl TrackKey {
    /// Every key a client's failures count against: its verified address (and, for a
    /// network IPv6 one, its /64), or the address it claims and the shared bucket.
    fn of(c: &Classification) -> Vec<Self> {
        // This machine's own user over the control socket names no address,
        // so there is nothing to count its failures against.
        if c.via == Via::ControlSocket {
            return Vec::new();
        }
        let canonical = dux_core::config_auth::canonical;
        if let Some(ip) = c.verified_ip {
            let ip = canonical(ip);
            return std::iter::once(Self::Verified(ip))
                .chain(prefix_counted(c, ip).map(Self::Prefix))
                .collect();
        }
        c.claimed_ip
            .map(|ip| Self::Claimed(canonical(ip)))
            .into_iter()
            .chain(std::iter::once(Self::Unverified(c.via)))
            .collect()
    }
}

/// The /64 an IPv6 address belongs to, as its network address, or `None` for
/// IPv4 (an IPv4-mapped address is canonical IPv4 by now).
fn ipv6_prefix(ip: IpAddr) -> Option<std::net::Ipv6Addr> {
    match ip {
        IpAddr::V6(v6) => {
            let bits = u128::from(v6) & !((1u128 << 64) - 1);
            Some(std::net::Ipv6Addr::from(bits))
        }
        IpAddr::V4(_) => None,
    }
}

/// The /64 a verified network client's failures are also counted under, for the slow-down;
/// never the tailnet, Tailscale's ranges, dux's own network, loopback's all-zero /64 or link-local.
fn prefix_counted(c: &Classification, ip: IpAddr) -> Option<std::net::Ipv6Addr> {
    let network = Level::of(c) == Level::Network;
    let link_local = matches!(ip, IpAddr::V6(v6) if v6.is_unicast_link_local());
    ipv6_prefix(ip).filter(|prefix| {
        network
            && blockable(ip)
            && !prefix.is_unspecified()
            && !link_local
            && !c.own_network
            && !super::provenance::is_tailscale(ip)
    })
}

/// What a ban writes and holds: the client's address, and the
/// `blocked_addresses` entry that covers it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Ban {
    /// The address whose failure reached the limit.
    pub(crate) ip: IpAddr,
    /// The entry written: the address itself, or, when several addresses of
    /// one network IPv6 /64 reached the limit together, that /64 as a range.
    pub(crate) entry: String,
}

impl Ban {
    /// A ban of one address.
    fn of(ip: IpAddr) -> Self {
        let ip = dux_core::config_auth::canonical(ip);
        Self {
            ip,
            entry: ip.to_string(),
        }
    }

    /// A ban of `ip`'s whole /64.
    fn of_prefix(ip: IpAddr, prefix: std::net::Ipv6Addr) -> Self {
        Self {
            ip: dux_core::config_auth::canonical(ip),
            entry: format!("{prefix}/64"),
        }
    }
}

/// Why an attempt must wait, and for how long.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Limited {
    pub(crate) seconds: u64,
    /// Whose failures it is waiting out.
    pub(crate) held_by: HeldBy,
}

/// Whose failures an attempt is waiting out; a shared count never says "from this
/// address", which would send the owner looking at their own device.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum HeldBy {
    /// This address's own failures.
    ThisAddress,
    /// The failures of this address's IPv6 /64, which it may share.
    ThisPrefix,
    /// Unverified requests that came the same way.
    Route(Via),
    /// The verified network's per-minute limit.
    Network,
}

impl HeldBy {
    /// The words for it, after "Too many sign-in attempts".
    pub(crate) fn words(self) -> &'static str {
        match self {
            Self::ThisAddress => "from this address",
            Self::ThisPrefix => "from this address's network (its IPv6 /64)",
            Self::Route(Via::Forwarded) => "through proxies and the internet",
            Self::Route(Via::PlainLoopback) => "over loopback",
            Self::Route(Via::OwnAddress) => "from this machine's own addresses",
            Self::Route(Via::Direct) => "from addresses dux cannot verify",
            Self::Route(Via::ControlSocket) => "over the control socket",
            Self::Network => "from the network",
        }
    }
}

impl TrackKey {
    fn held_by(self) -> HeldBy {
        match self {
            Self::Prefix(_) => HeldBy::ThisPrefix,
            Self::Verified(_) | Self::Claimed(_) => HeldBy::ThisAddress,
            Self::Unverified(via) => HeldBy::Route(via),
        }
    }
}

/// How far dux trusts a client, which decides the global limit it shares: unverified
/// forwards and the internet share one, verified network clients another, the rest none.
#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
enum Level {
    /// No address dux can verify, by the route it took: an unproven forward
    /// or the internet, plain loopback, or this machine's own address.
    Unverified(Via),
    /// A verified address on the network.
    Network,
    /// A verified tailnet device: per address only.
    Tailnet,
    /// This machine: per address only, and never blocked.
    ThisMachine,
}

impl Level {
    /// Whose failures fill this level's per-minute limit.
    fn held_by(self) -> HeldBy {
        match self {
            Self::Unverified(via) => HeldBy::Route(via),
            Self::Network | Self::Tailnet | Self::ThisMachine => HeldBy::Network,
        }
    }

    /// Whether this level shares a global per-minute limit.
    fn has_global_limit(self) -> bool {
        match self {
            Self::Unverified(_) | Self::Network => true,
            Self::Tailnet | Self::ThisMachine => false,
        }
    }

    fn of(c: &Classification) -> Self {
        match (c.class, c.verified_ip) {
            (ClientClass::ThisMachine, _) => Self::ThisMachine,
            (_, None) => Self::Unverified(c.via),
            (ClientClass::Tailnet, Some(_)) => Self::Tailnet,
            (ClientClass::Network | ClientClass::Internet, Some(_)) => Self::Network,
        }
    }
}

/// What one failure led to.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Strike {
    /// Nothing beyond the count and the wait.
    Counted,
    /// A verified address reached `max_failed_logins`: block it. Its count is
    /// forgotten, so a lifted block starts over.
    Block(Ban),
    /// An unverified address reached `max_failed_logins`, said once per run up: it
    /// is not written anywhere and stays slowed.
    UnverifiedLimit(IpAddr),
}

#[derive(Clone, Copy, Debug)]
struct Failures {
    count: u32,
    last: Instant,
    next_allowed: Instant,
}

#[derive(Default)]
struct Inner {
    tracked: HashMap<TrackKey, Failures>,
    /// The current minute of each level's global limit: when it began and
    /// how many failures it has seen.
    minutes: HashMap<Level, (Instant, u32)>,
    /// Bans that hold for this run only: their write to `config.toml` failed,
    /// or `blocked_addresses` was already at `max_blocked_addresses`.
    runtime_bans: HashMap<String, AddressBlock>,
    /// Checks admitted and still running, per key and per level: each counts as a
    /// failure that may yet land in the next attempt's wait and limits.
    pending: HashMap<TrackKey, u32>,
    pending_minutes: HashMap<Level, u32>,
}

/// The admission state of one serve.
#[derive(Default)]
pub(crate) struct Admission {
    inner: std::sync::Arc<std::sync::Mutex<Inner>>,
}

/// An admitted check, reserved under its keys until dropped; while held it counts as a
/// pending failure, so an attempt sent at once waits as if this one had failed.
pub(crate) struct Reservation {
    inner: std::sync::Arc<std::sync::Mutex<Inner>>,
    keys: Vec<TrackKey>,
    level: Level,
}

impl Drop for Reservation {
    fn drop(&mut self) {
        let mut inner = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        for key in &self.keys {
            if let Some(n) = inner.pending.get_mut(key) {
                *n = n.saturating_sub(1);
                if *n == 0 {
                    inner.pending.remove(key);
                }
            }
        }
        if let Some(n) = inner.pending_minutes.get_mut(&self.level) {
            *n = n.saturating_sub(1);
            if *n == 0 {
                inner.pending_minutes.remove(&self.level);
            }
        }
    }
}

/// Whether an address may be blocked at all.
pub(crate) fn blockable(ip: IpAddr) -> bool {
    let ip = dux_core::config_auth::canonical(ip);
    !ip.is_loopback() && !ip.is_unspecified()
}

fn ceil_secs(wait: Duration) -> u64 {
    let secs = wait.as_secs() + u64::from(wait.subsec_nanos() > 0);
    secs.max(1)
}

impl Admission {
    fn lock(&self) -> std::sync::MutexGuard<'_, Inner> {
        self.inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Whether any address this client names is inside a configured `blocked_addresses`
    /// entry or a run-only ban; this machine and its own addresses never match.
    pub(crate) fn is_blocked(
        &self,
        blocks: &[AddressBlock],
        c: &Classification,
        own: &[IpAddr],
    ) -> bool {
        if c.verified_this_machine() {
            return false;
        }
        // Loopback and this machine's own addresses never match: `tailscale serve` relays
        // every tailnet device from loopback, and the owner's browser connects from an own address.
        let named = || {
            c.named
                .iter()
                .copied()
                .map(dux_core::config_auth::canonical)
                .filter(|ip| !ip.is_loopback() && !own.contains(ip))
        };
        if named().any(|ip| blocks.iter().any(|block| block.contains(ip))) {
            return true;
        }
        let inner = self.lock();
        named().any(|ip| inner.runtime_bans.values().any(|block| block.contains(ip)))
    }

    /// Whether a password check may run now, reserving it atomically when it may; `Err`
    /// is the whole seconds it must wait. Every check shares the same waits and limits.
    pub(crate) fn check_attempt(
        &self,
        cfg: &ServerAuthConfig,
        c: &Classification,
        now: Instant,
    ) -> Result<Reservation, Limited> {
        let window = Duration::from_secs(u64::from(cfg.failed_login_window_seconds));
        let keys = TrackKey::of(c);
        let mut inner = self.lock();
        let wait = keys
            .iter()
            .filter_map(|key| {
                let held_by = key.held_by();
                let live = inner
                    .tracked
                    .get(key)
                    .filter(|failures| now.saturating_duration_since(failures.last) <= window);
                let pending = inner.pending.get(key).copied().unwrap_or(0);
                // The wait its last failure set, and the one its running
                // checks would set if they all failed now.
                let set = live
                    .filter(|failures| now < failures.next_allowed)
                    .map(|failures| failures.next_allowed - now);
                let after_pending = (pending > 0).then(|| {
                    let count = live.map_or(0, |failures| failures.count);
                    delay_after(cfg, count.saturating_add(pending))
                });
                set.into_iter()
                    .chain(after_pending)
                    .filter(|wait| !wait.is_zero())
                    .max()
                    .map(|wait| (wait, held_by))
            })
            .max_by_key(|(wait, _)| *wait);
        if let Some((wait, held_by)) = wait {
            return Err(Limited {
                seconds: ceil_secs(wait),
                held_by,
            });
        }
        inner.prune_minutes(now);
        let level = Level::of(c);
        if cfg.max_failed_logins_per_minute > 0 && level.has_global_limit() {
            let pending = inner.pending_minutes.get(&level).copied().unwrap_or(0);
            let (count, left) = match inner.minutes.get(&level).copied() {
                // `prune_minutes` above kept only windows younger than a
                // minute, so the subtraction cannot reach below zero.
                Some((start, count)) => (
                    count,
                    MINUTE.saturating_sub(now.saturating_duration_since(start)),
                ),
                None => (0, MINUTE),
            };
            if count.saturating_add(pending) >= cfg.max_failed_logins_per_minute {
                return Err(Limited {
                    seconds: ceil_secs(left),
                    held_by: level.held_by(),
                });
            }
        }
        for key in &keys {
            *inner.pending.entry(*key).or_insert(0) += 1;
        }
        *inner.pending_minutes.entry(level).or_insert(0) += 1;
        Ok(Reservation {
            inner: std::sync::Arc::clone(&self.inner),
            keys,
            level,
        })
    }

    /// Count a failed check against every key the client's failures count
    /// against, and say what it led to.
    pub(crate) fn record_failure(
        &self,
        cfg: &ServerAuthConfig,
        c: &Classification,
        now: Instant,
    ) -> Strike {
        let keys = TrackKey::of(c);
        let window = Duration::from_secs(u64::from(cfg.failed_login_window_seconds));
        let mut inner = self.lock();
        inner.prune_minutes(now);
        let level = Level::of(c);
        if level.has_global_limit() {
            let minute = inner.minutes.entry(level).or_insert((now, 0));
            minute.1 = minute.1.saturating_add(1);
        }

        let mut strike = Strike::Counted;
        let mut banned_alone: Option<(IpAddr, u32)> = None;
        for key in keys {
            let count = inner.count(cfg, key, window, now);
            if cfg.max_failed_logins == 0
                || c.verified_this_machine()
                || count < cfg.max_failed_logins
            {
                continue;
            }
            match key {
                // A single address is banned only when it alone reached the limit;
                // only its own count is forgotten, so the /64's wait still stands.
                TrackKey::Verified(ip) if blockable(ip) => {
                    inner.tracked.remove(&key);
                    banned_alone = Some((ip, count));
                    strike = Strike::Block(Ban::of(ip));
                }
                // The /64's combined count reached the limit with no single address
                // there on its own: one range entry bans the whole /64.
                TrackKey::Prefix(prefix) if !matches!(strike, Strike::Block(_)) => {
                    if let Some(ip) = c.verified_ip {
                        inner.tracked.remove(&key);
                        strike = Strike::Block(Ban::of_prefix(ip, prefix));
                    }
                }
                TrackKey::Claimed(ip) if blockable(ip) && count == cfg.max_failed_logins => {
                    strike = Strike::UnverifiedLimit(ip);
                }
                TrackKey::Verified(_)
                | TrackKey::Prefix(_)
                | TrackKey::Claimed(_)
                | TrackKey::Unverified(_) => {}
            }
        }
        // Each failure counts toward one ban only: an address banned on its own
        // takes its failures off its /64's count, so they cannot ban the range too.
        if let Some((ip, count)) = banned_alone
            && let Some(prefix) = prefix_counted(c, ip)
            && let Some(failures) = inner.tracked.get_mut(&TrackKey::Prefix(prefix))
        {
            failures.count = failures.count.saturating_sub(count);
        }
        strike
    }

    /// Forget a client's own failures after a successful check; its /64's and its route's
    /// are kept, since one success says nothing about whoever else is guessing beside it.
    pub(crate) fn record_success(&self, c: &Classification) {
        let mut inner = self.lock();
        for key in TrackKey::of(c) {
            if matches!(key, TrackKey::Verified(_) | TrackKey::Claimed(_)) {
                inner.tracked.remove(&key);
            }
        }
    }

    /// Hold a ban for the rest of this run.
    pub(crate) fn ban_for_this_run(&self, ban: &Ban) {
        if let Ok(block) = AddressBlock::parse(&ban.entry) {
            self.lock().runtime_bans.insert(ban.entry.clone(), block);
        }
    }

    /// Stop holding a ban for this run: `blocked_addresses` holds it now.
    pub(crate) fn lift_ban_for_this_run(&self, ban: &Ban) {
        self.lock().runtime_bans.remove(&ban.entry);
    }

    /// How many addresses the failure tracker remembers right now.
    #[cfg(test)]
    fn tracked(&self) -> usize {
        self.lock().tracked.len()
    }
}

const MINUTE: Duration = Duration::from_secs(60);

impl Inner {
    /// Count one failure under `key`, set its next wait, and answer its count in the
    /// window; past `max_tracked_addresses` the one whose last failure is oldest is forgotten.
    fn count(
        &mut self,
        cfg: &ServerAuthConfig,
        key: TrackKey,
        window: Duration,
        now: Instant,
    ) -> u32 {
        if !self.tracked.contains_key(&key) {
            let cap = crate::rest_common::usize_from_u32(cfg.max_tracked_addresses.max(1));
            while self.tracked.len() >= cap {
                let oldest = self
                    .tracked
                    .iter()
                    .filter(|(key, _)| !matches!(key, TrackKey::Unverified(_)))
                    .min_by_key(|(_, failures)| failures.last)
                    .map(|(key, _)| *key);
                match oldest {
                    Some(oldest) => {
                        self.tracked.remove(&oldest);
                    }
                    None => break,
                }
            }
        }
        let failures = self.tracked.entry(key).or_insert(Failures {
            count: 0,
            last: now,
            next_allowed: now,
        });
        if now.saturating_duration_since(failures.last) > window {
            failures.count = 0;
        }
        failures.count = failures.count.saturating_add(1);
        failures.last = now;
        failures.next_allowed = now + delay_after(cfg, failures.count);
        failures.count
    }

    /// Start a new minute for each level whose current one is over.
    fn prune_minutes(&mut self, now: Instant) {
        self.minutes
            .retain(|_, (start, _)| now.saturating_duration_since(*start) < MINUTE);
    }
}

/// The wait after the `count`th failure in the window: the configured delay,
/// doubled for each failure after the first, up to the maximum.
fn delay_after(cfg: &ServerAuthConfig, count: u32) -> Duration {
    let base = u64::from(cfg.failed_login_delay_seconds);
    if base == 0 {
        return Duration::ZERO;
    }
    let doublings = count.saturating_sub(1).min(32);
    let wait = base
        .saturating_mul(1u64 << doublings)
        .min(u64::from(cfg.failed_login_max_delay_seconds).max(base));
    Duration::from_secs(wait)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::auth::provenance::ClientClass;

    /// A client whose address dux verified (the direct peer).
    fn from(class: ClientClass, ip: &str) -> Classification {
        let ip: Option<IpAddr> = ip.parse().ok();
        Classification {
            class,
            named: ip.into_iter().collect(),
            verified_ip: ip,
            claimed_ip: None,
            transport_encrypted: false,
            https_serve_route: false,
            unvouched_proxy: false,
            loopback_distrusted: None,
            via: Via::Direct,
            own_network: false,
        }
    }

    impl Admission {
        /// [`Admission::check_attempt`] with the reservation given straight
        /// back, for tests about waits and limits only.
        fn check(
            &self,
            cfg: &ServerAuthConfig,
            c: &Classification,
            now: Instant,
        ) -> Result<(), u64> {
            self.check_attempt(cfg, c, now)
                .map(drop)
                .map_err(|limited| limited.seconds)
        }
    }

    #[test]
    fn a_running_check_makes_the_next_attempt_wait_until_it_is_settled() {
        let a = Admission::default();
        let c = cfg();
        let t0 = Instant::now();
        let first = a
            .check_attempt(&c, &net("198.51.100.1"), t0)
            .expect("first");
        assert_eq!(
            a.check(&c, &net("198.51.100.1"), t0),
            Err(1),
            "waits as if the running one had failed"
        );
        assert_eq!(
            a.check(&c, &net("198.51.100.2"), t0),
            Ok(()),
            "only that address"
        );
        drop(first);
        assert_eq!(a.check(&c, &net("198.51.100.1"), t0), Ok(()), "settled");
        // A running check also counts toward a level's per-minute cap.
        let capped = ServerAuthConfig {
            failed_login_delay_seconds: 0,
            max_failed_logins_per_minute: 1,
            ..cfg()
        };
        let held = a
            .check_attempt(&capped, &net("198.51.100.3"), t0)
            .expect("held");
        assert!(a.check(&capped, &net("198.51.100.4"), t0).is_err());
        drop(held);
        assert_eq!(a.check(&capped, &net("198.51.100.4"), t0), Ok(()));
    }

    /// An unverified request that came by `via`.
    fn unverified(via: Via) -> Classification {
        Classification {
            via,
            ..claiming("203.0.113.1")
        }
    }

    #[test]
    fn unverified_requests_are_slowed_apart_by_the_route_they_took() {
        let a = Admission::default();
        let c = ServerAuthConfig {
            max_failed_logins_per_minute: 1,
            ..cfg()
        };
        let t0 = Instant::now();
        let funnel = Classification {
            claimed_ip: Some("203.0.113.50".parse().unwrap()),
            ..unverified(Via::Forwarded)
        };
        a.record_failure(&c, &funnel, t0);
        assert!(a.check(&c, &unverified(Via::Forwarded), t0).is_err());
        let owner = Classification {
            claimed_ip: None,
            ..unverified(Via::PlainLoopback)
        };
        assert_eq!(a.check(&c, &owner, t0), Ok(()), "plain loopback");
        let own = Classification {
            claimed_ip: None,
            ..unverified(Via::OwnAddress)
        };
        assert_eq!(a.check(&c, &own, t0), Ok(()), "own address");
    }

    #[test]
    fn a_wrong_current_password_waits_like_a_failed_login() {
        let a = Admission::default();
        let c = ServerAuthConfig {
            max_failed_logins: 0,
            ..cfg()
        };
        let t0 = Instant::now();
        let tailnet = from(ClientClass::Tailnet, "100.101.102.104");
        a.record_failure(&c, &tailnet, t0);
        assert!(a.check(&c, &tailnet, t0).is_err(), "slowed");
    }

    /// A forwarded request dux cannot verify, claiming `ip`.
    fn claiming(ip: &str) -> Classification {
        let ip: IpAddr = ip.parse().unwrap();
        Classification {
            class: ClientClass::Network,
            named: vec!["127.0.0.1".parse().unwrap(), ip],
            verified_ip: None,
            claimed_ip: Some(ip),
            transport_encrypted: false,
            https_serve_route: false,
            unvouched_proxy: false,
            loopback_distrusted: None,
            via: Via::Forwarded,
            own_network: false,
        }
    }

    #[test]
    fn a_claimed_address_is_slowed_and_reported_but_never_blocked() {
        let a = Admission::default();
        let c = ServerAuthConfig {
            failed_login_delay_seconds: 0,
            max_failed_logins: 2,
            ..cfg()
        };
        let t0 = Instant::now();
        let claimed = claiming("203.0.113.9");
        assert_eq!(a.record_failure(&c, &claimed, t0), Strike::Counted);
        assert_eq!(
            a.record_failure(&c, &claimed, t0),
            Strike::UnverifiedLimit("203.0.113.9".parse().unwrap()),
            "said once, at the limit"
        );
        assert_eq!(
            a.record_failure(&c, &claimed, t0),
            Strike::Counted,
            "and not again on every failure after it"
        );
        assert!(!a.is_blocked(&[], &claimed, &[]), "nothing was banned");
    }

    #[test]
    fn a_claim_never_counts_against_the_verified_device_at_that_address() {
        let a = Admission::default();
        let c = ServerAuthConfig {
            max_failed_logins: 2,
            max_failed_logins_per_minute: 0,
            ..cfg()
        };
        let t0 = Instant::now();
        for _ in 0..3 {
            a.record_failure(&c, &claiming("198.51.100.7"), t0);
        }
        assert_eq!(
            a.check(&c, &net("198.51.100.7"), t0),
            Ok(()),
            "the claims did not make the verified device wait"
        );
        assert_eq!(
            a.record_failure(&c, &net("198.51.100.7"), t0),
            Strike::Counted,
            "its first own failure is its first"
        );
        assert_eq!(
            a.record_failure(&c, &net("198.51.100.7"), t0 + Duration::from_secs(60)),
            Strike::Block(Ban::of("198.51.100.7".parse().unwrap()))
        );
    }

    #[test]
    fn rotating_the_claimed_address_meets_one_shared_wait() {
        let a = Admission::default();
        let t0 = Instant::now();
        a.record_failure(&cfg(), &claiming("203.0.113.1"), t0);
        a.record_failure(&cfg(), &claiming("203.0.113.2"), t0);
        assert_eq!(
            a.check(&cfg(), &claiming("203.0.113.3"), t0),
            Err(2),
            "a fresh claim still waits out the shared, doubled wait"
        );
        assert_eq!(
            a.check(&cfg(), &net("198.51.100.1"), t0),
            Ok(()),
            "a verified client is not held by unverified traffic"
        );
    }

    #[test]
    fn the_blocklist_matches_any_address_a_request_names() {
        let a = Admission::default();
        let blocks = vec![AddressBlock::parse("203.0.113.9").unwrap()];
        assert!(a.is_blocked(&blocks, &claiming("203.0.113.9"), &[]));
        let mut leftmost = claiming("198.51.100.1");
        leftmost.named.push("203.0.113.9".parse().unwrap());
        assert!(a.is_blocked(&blocks, &leftmost, &[]));
        let own: Vec<IpAddr> = vec!["203.0.113.9".parse().unwrap()];
        assert!(
            !a.is_blocked(&blocks, &claiming("203.0.113.9"), &own),
            "this machine's own address never matches"
        );
    }

    fn net(ip: &str) -> Classification {
        from(ClientClass::Network, ip)
    }

    fn cfg() -> ServerAuthConfig {
        ServerAuthConfig::default()
    }

    #[test]
    fn the_wait_doubles_with_each_failure_up_to_the_maximum_and_zero_turns_it_off() {
        let c = cfg();
        let waits: Vec<u64> = (1..=7).map(|n| delay_after(&c, n).as_secs()).collect();
        assert_eq!(waits, vec![1, 2, 4, 8, 16, 30, 30]);
        let off = ServerAuthConfig {
            failed_login_delay_seconds: 0,
            ..cfg()
        };
        assert_eq!(delay_after(&off, 5), Duration::ZERO);
    }

    #[test]
    fn a_failure_makes_that_address_wait_and_only_that_address() {
        let a = Admission::default();
        let t0 = Instant::now();
        assert_eq!(a.check(&cfg(), &net("198.51.100.1"), t0), Ok(()));
        assert_eq!(
            a.record_failure(&cfg(), &net("198.51.100.1"), t0),
            Strike::Counted
        );
        assert_eq!(a.check(&cfg(), &net("198.51.100.1"), t0), Err(1));
        assert_eq!(a.check(&cfg(), &net("198.51.100.2"), t0), Ok(()));
        let later = t0 + Duration::from_millis(1001);
        assert_eq!(a.check(&cfg(), &net("198.51.100.1"), later), Ok(()));
        a.record_failure(&cfg(), &net("198.51.100.1"), later);
        assert_eq!(
            a.check(&cfg(), &net("198.51.100.1"), later),
            Err(2),
            "doubled"
        );
    }

    #[test]
    fn the_count_starts_over_after_the_window_and_on_a_success() {
        let a = Admission::default();
        let c = ServerAuthConfig {
            failed_login_delay_seconds: 0,
            max_failed_logins: 3,
            failed_login_window_seconds: 10,
            ..cfg()
        };
        let ip = net("198.51.100.3");
        let t0 = Instant::now();
        a.record_failure(&c, &ip, t0);
        a.record_failure(&c, &ip, t0);
        // Past the window: the third failure is the first of a new count.
        let late = t0 + Duration::from_secs(11);
        assert_eq!(a.record_failure(&c, &ip, late), Strike::Counted);
        assert_eq!(a.record_failure(&c, &ip, late), Strike::Counted);
        a.record_success(&ip);
        assert_eq!(a.record_failure(&c, &ip, late), Strike::Counted);
        assert_eq!(a.record_failure(&c, &ip, late), Strike::Counted);
        assert_eq!(
            a.record_failure(&c, &ip, late),
            Strike::Block(Ban::of("198.51.100.3".parse().unwrap())),
            "three in the window blocks"
        );
        assert_eq!(a.tracked(), 0, "a blocked address's count is forgotten");
    }

    /// `max_failed_logins = 0` (the setting for a proxy many people share an
    /// address behind) never blocks anyone automatically, and the slow-down
    /// still applies.
    #[test]
    fn zero_max_failed_logins_never_blocks_but_still_slows() {
        let a = Admission::default();
        let c = ServerAuthConfig {
            max_failed_logins: 0,
            ..cfg()
        };
        let ip = net("198.51.100.40");
        let mut now = Instant::now();
        for _ in 0..50 {
            assert_eq!(a.record_failure(&c, &ip, now), Strike::Counted);
            assert!(a.check(&c, &ip, now).is_err(), "slowed");
            now += Duration::from_secs(31);
        }
    }

    #[test]
    fn loopback_is_slowed_but_never_blocked_and_the_control_socket_is_never_slowed() {
        let a = Admission::default();
        let c = ServerAuthConfig {
            failed_login_delay_seconds: 0,
            max_failed_logins: 1,
            ..cfg()
        };
        let t0 = Instant::now();
        let machine = from(ClientClass::ThisMachine, "127.0.0.1");
        assert_eq!(a.record_failure(&c, &machine, t0), Strike::Counted);
        // Loopback dux cannot vouch for (a forward onto it) is not blocked either.
        assert_eq!(a.record_failure(&c, &net("127.0.0.1"), t0), Strike::Counted);
        assert_eq!(a.record_failure(&c, &net("::1"), t0), Strike::Counted);
        assert_eq!(
            a.record_failure(&c, &net("::ffff:198.51.100.4"), t0),
            Strike::Block(Ban::of("198.51.100.4".parse().unwrap())),
            "a mapped address is blocked as the IPv4 address it carries"
        );
        let slowed = cfg();
        a.record_failure(&slowed, &machine, t0);
        assert!(
            a.check(&slowed, &machine, t0).is_err(),
            "this machine waits too"
        );
        // Nothing to block for a forwarded request with no readable address.
        let unknown = from(ClientClass::Network, "garbage");
        assert_eq!(a.record_failure(&c, &unknown, t0), Strike::Counted);
        // This machine's own user over the control socket names no address.
        let socket = Classification {
            via: Via::ControlSocket,
            ..from(ClientClass::ThisMachine, "none")
        };
        for _ in 0..5 {
            assert_eq!(a.record_failure(&slowed, &socket, t0), Strike::Counted);
        }
        assert_eq!(a.check(&slowed, &socket, t0), Ok(()), "never waits");
    }

    #[test]
    fn the_global_limit_stops_everyone_but_this_machine_until_the_minute_ends() {
        let a = Admission::default();
        let c = ServerAuthConfig {
            failed_login_delay_seconds: 0,
            max_failed_logins: 0,
            max_failed_logins_per_minute: 3,
            ..cfg()
        };
        let t0 = Instant::now();
        for n in 0..3 {
            a.record_failure(&c, &net(&format!("198.51.100.{n}")), t0);
        }
        let fresh = net("203.0.113.50");
        assert_eq!(a.check(&c, &fresh, t0 + Duration::from_secs(10)), Err(50));
        assert_eq!(
            a.check(&c, &from(ClientClass::ThisMachine, "127.0.0.1"), t0),
            Ok(())
        );
        assert_eq!(a.check(&c, &fresh, t0 + Duration::from_secs(60)), Ok(()));
        let off = ServerAuthConfig {
            max_failed_logins_per_minute: 0,
            ..c
        };
        assert_eq!(a.check(&off, &fresh, t0), Ok(()));
    }

    #[test]
    fn the_tracker_forgets_the_oldest_address_past_its_bound() {
        let a = Admission::default();
        let c = ServerAuthConfig {
            max_tracked_addresses: 2,
            failed_login_delay_seconds: 5,
            ..cfg()
        };
        let t0 = Instant::now();
        a.record_failure(&c, &net("198.51.100.1"), t0);
        a.record_failure(&c, &net("198.51.100.2"), t0 + Duration::from_millis(1));
        a.record_failure(&c, &net("198.51.100.3"), t0 + Duration::from_millis(2));
        assert_eq!(a.tracked(), 2);
        assert_eq!(
            a.check(&c, &net("198.51.100.1"), t0 + Duration::from_millis(3)),
            Ok(()),
            "the oldest was forgotten"
        );
        assert!(a.check(&c, &net("198.51.100.3"), t0).is_err());
    }

    #[test]
    fn blocks_match_ranges_and_bans_held_for_this_run() {
        let a = Admission::default();
        let blocks = vec![AddressBlock::parse("203.0.113.0/24").unwrap()];
        assert!(a.is_blocked(&blocks, &net("203.0.113.9"), &[]));
        assert!(a.is_blocked(&blocks, &net("::ffff:203.0.113.9"), &[]));
        assert!(!a.is_blocked(&blocks, &net("198.51.100.9"), &[]));
        a.ban_for_this_run(&Ban::of("198.51.100.9".parse().unwrap()));
        assert!(a.is_blocked(&blocks, &net("198.51.100.9"), &[]));
        let everything = vec![AddressBlock::parse("0.0.0.0/0").unwrap()];
        assert!(
            !a.is_blocked(
                &everything,
                &from(ClientClass::ThisMachine, "127.0.0.1"),
                &[]
            ),
            "this machine is never refused"
        );
    }

    // ── IPv6 prefixes and the tailnet ─────────────────────────────────────────

    /// Every Tailscale node's IPv6 address lies in one /64 (the ULA
    /// `fd7a:115c:a1e0:ab12:4843:cd96::/96`, or `fd7a:115c:a1e0::/96` on newer
    /// tailnets), so counting verified IPv6 failures per /64 puts the WHOLE
    /// tailnet in one bucket: one tailnet device's guesses slow every other
    /// tailnet device, and the owner's single typo after them writes the
    /// OWNER's address to `blocked_addresses`. Tailnet devices are meant to be
    /// limited per address only.
    #[test]
    fn one_tailnet_device_cannot_slow_or_ban_another_over_ipv6() {
        let a = Admission::default();
        let c = cfg();
        let t0 = Instant::now();
        let guesser = from(
            ClientClass::Tailnet,
            "fd7a:115c:a1e0:ab12:4843:cd96:6258:b240",
        );
        let owner = from(
            ClientClass::Tailnet,
            "fd7a:115c:a1e0:ab12:4843:cd96:626b:430b",
        );
        for n in 0..4u64 {
            a.record_failure(&c, &guesser, t0 + Duration::from_secs(n * 100));
        }
        let later = t0 + Duration::from_secs(301);
        let waited = a.check(&c, &owner, later);
        let typo = a.record_failure(&c, &owner, later + Duration::from_secs(10));
        assert_eq!(
            (waited, typo),
            (Ok(()), Strike::Counted),
            "another tailnet device is held by the guesser's failures, and the owner's \
             first typo bans the owner"
        );
    }

    /// A verified IPv6 client is slowed per /64, but reaching the ban forgets
    /// the whole /64's count and wait while the ban names only one address,
    /// so the next address in the same /64 starts with no wait at all: each
    /// ban hands the prefix a fresh run of quick guesses.
    #[test]
    fn a_ban_does_not_lift_the_slowdown_of_the_rest_of_the_prefix() {
        let a = Admission::default();
        let c = cfg();
        let t0 = Instant::now();
        let mut now = t0;
        let mut strike = Strike::Counted;
        for n in 0..c.max_failed_logins {
            now = t0 + Duration::from_secs(u64::from(n) * 40);
            strike = a.record_failure(&c, &net("2001:db8:1:2::1"), now);
        }
        assert!(matches!(strike, Strike::Block(_)), "{strike:?}");
        assert!(
            a.check(&c, &net("2001:db8:1:2::2"), now).is_err(),
            "the next address of the same /64 must still wait out the /64's slow-down"
        );
    }

    /// A success clears only that address's own count: the owner signing in
    /// from the same /64 does not reset a guesser's slow-down there.
    #[test]
    fn a_success_never_resets_the_prefix_slowdown() {
        let a = Admission::default();
        let c = cfg();
        let t0 = Instant::now();
        a.record_failure(&c, &net("2001:db8:1:2::1"), t0);
        a.record_failure(&c, &net("2001:db8:1:2::1"), t0 + Duration::from_secs(5));
        a.record_success(&net("2001:db8:1:2::2"));
        assert!(
            a.check(&c, &net("2001:db8:1:2::3"), t0 + Duration::from_secs(5))
                .is_err(),
            "the /64 still waits"
        );
        // Over the tailnet's ranges, nothing is grouped.
        let tailnet = |ip: &str| from(ClientClass::Network, ip);
        a.record_failure(&c, &tailnet("fd7a:115c:a1e0::1"), t0);
        assert_eq!(a.check(&c, &tailnet("fd7a:115c:a1e0::2"), t0), Ok(()));
    }

    /// Several addresses of one network /64 reaching the limit together ban
    /// the /64 as one range; the tailnet's addresses and IPv4 never group.
    #[test]
    fn a_rotating_guesser_bans_its_slash64_but_never_the_tailnet_or_ipv4() {
        let c = ServerAuthConfig {
            failed_login_delay_seconds: 0,
            max_failed_logins: 3,
            ..cfg()
        };
        let t0 = Instant::now();
        let a = Admission::default();
        let mut last = Strike::Counted;
        for n in 1..=3 {
            last = a.record_failure(&c, &net(&format!("2001:db8:1:2::{n}")), t0);
        }
        assert_eq!(
            last,
            Strike::Block(Ban {
                ip: "2001:db8:1:2::3".parse().unwrap(),
                entry: "2001:db8:1:2::/64".into(),
            })
        );
        for (what, ips) in [
            (
                "tailnet",
                [
                    "fd7a:115c:a1e0::1",
                    "fd7a:115c:a1e0::2",
                    "fd7a:115c:a1e0::3",
                ],
            ),
            ("IPv4", ["198.51.100.1", "198.51.100.2", "198.51.100.3"]),
        ] {
            let a = Admission::default();
            for ip in ips {
                assert_eq!(
                    a.record_failure(&c, &net(ip), t0),
                    Strike::Counted,
                    "{what}: {ip}"
                );
            }
        }
        let a = Admission::default();
        for n in 1..=3 {
            let tailnet = from(ClientClass::Tailnet, &format!("2001:db8:5:5::{n}"));
            assert_eq!(a.record_failure(&c, &tailnet, t0), Strike::Counted);
        }
    }

    /// The failures that banned one address come off its /64's count, so they
    /// cannot ban the range as well; and dux's own network and link-local are
    /// never grouped at all.
    #[test]
    fn one_failure_counts_toward_one_ban_and_some_networks_never_group() {
        let c = ServerAuthConfig {
            failed_login_delay_seconds: 0,
            max_failed_logins: 3,
            ..cfg()
        };
        let t0 = Instant::now();
        let a = Admission::default();
        for _ in 0..2 {
            assert_eq!(
                a.record_failure(&c, &net("2001:db8:1:2::b"), t0),
                Strike::Counted
            );
        }
        assert_eq!(
            a.record_failure(&c, &net("2001:db8:1:2::b"), t0),
            Strike::Block(Ban::of("2001:db8:1:2::b".parse().unwrap()))
        );
        // Two more from neighbours: the /64 holds only those two.
        for n in ["2001:db8:1:2::c", "2001:db8:1:2::d"] {
            assert_eq!(a.record_failure(&c, &net(n), t0), Strike::Counted, "{n}");
        }
        assert!(matches!(
            a.record_failure(&c, &net("2001:db8:1:2::e"), t0),
            Strike::Block(Ban { entry, .. }) if entry == "2001:db8:1:2::/64"
        ));

        let own: fn(&str) -> Classification = |ip| Classification {
            own_network: true,
            ..net(ip)
        };
        for (what, at) in [("dux's own network", own), ("link-local", net)] {
            let a = Admission::default();
            let base = if what == "link-local" {
                "fe80::"
            } else {
                "2001:db8:7:7::"
            };
            for n in 1..=3 {
                assert_eq!(
                    a.record_failure(&c, &at(&format!("{base}{n}")), t0),
                    Strike::Counted,
                    "{what}"
                );
            }
        }
    }
}
