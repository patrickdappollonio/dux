//! What dux knows about how far beyond its own listeners it is published: a
//! Tailscale Funnel, a raw TCP forward onto its port, and the `tailscale serve`
//! routes that end at it. This does not decide whether dux serves; it feeds
//! request classification (`crate::auth::provenance`): while loopback may carry a
//! stream nobody on this machine sent, a loopback request with no trustworthy
//! origin is classed as the NETWORK, and a forwarded one counts as the tailnet
//! only through a confirmed, non-Funnel route whose name and port its `Host`
//! matches.
//!
//! The serve loop is the only writer of an [`ExposureCell`]; the Host guard, the
//! auth layer and every open socket read it. It is a watch channel so a socket
//! that classified its client when it opened is told the moment the answer may
//! have changed.

use std::sync::Arc;

use dux_core::tailscale::{ServeRoute, TailscaleIdentity};

/// What dux knows about a Tailscale Funnel to its port. Every state but
/// [`FunnelState::Open`] means loopback may be public, so loopback is not taken for this machine.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FunnelState {
    /// No Funnel forwards to dux, as far as the last look could tell.
    Open,
    /// dux does not consult Tailscale (`[server] tailscale = "no"` or
    /// `--no-tailscale`), so a Funnel or forward onto its port cannot be ruled out.
    Unchecked,
    /// The serve has started and its first look at Tailscale has not answered
    /// yet. Unknown is not clear.
    Checking,
    /// The Tailscale CLI is there but failed or did not answer, so nobody knows
    /// whether a Funnel publishes dux.
    Unconfirmed,
    /// Tailscale is evidently on this machine but its CLI is not where dux
    /// looks, so nobody knows whether a Funnel publishes dux.
    CliNotFound,
    /// A Funnel forwards to dux's port.
    Funnel,
    /// The node is down, but its saved configuration Funnels dux's port, which
    /// comes back the moment it is brought up.
    FunnelSaved,
}

/// What one successful look at Tailscale says about the ways in, kept beside
/// the [`FunnelState`].
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct IdentityFacts {
    /// A Funnel is on for anything on this machine, whatever it forwards to.
    pub funnel_any: bool,
    /// A raw TCP forward (Funnel or not) names dux's port.
    pub forward_to_dux: bool,
    /// The `tailscale serve` web routes that end at dux.
    pub routes: Vec<ServeRoute>,
    /// This machine's own Tailscale addresses. A connection from one of them is
    /// this machine, possibly a relay on it, and not the tailnet.
    pub own_ips: Vec<std::net::IpAddr>,
}

impl IdentityFacts {
    /// The facts a look's identity carries.
    pub fn of(identity: &TailscaleIdentity) -> Self {
        Self {
            funnel_any: identity.funnel,
            forward_to_dux: identity.forward_to_dux,
            routes: identity.serve.clone(),
            own_ips: identity.status.tailscale_ips.clone(),
        }
    }
}

/// Everything the serve knows about its exposure right now.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Exposure {
    /// What dux knows about a Tailscale Funnel or forward onto its port.
    pub funnel: FunnelState,
    /// The last successful look's facts, or `None` when no look is current (none
    /// has landed, the last one failed, or dux does not consult Tailscale).
    pub identity: Option<IdentityFacts>,
}

impl Default for Exposure {
    /// A serve that does not consult Tailscale, or no serve at all (a test
    /// router): nothing known that publishes dux.
    fn default() -> Self {
        Self {
            funnel: FunnelState::Open,
            identity: None,
        }
    }
}

impl Exposure {
    /// Whether a loopback request with no trustworthy origin may have come from
    /// somewhere other than this machine.
    pub fn loopback_possibly_public(&self) -> bool {
        self.funnel != FunnelState::Open
            || self
                .identity
                .as_ref()
                .is_some_and(|facts| facts.forward_to_dux)
    }

    /// Why no request may be taken for this machine or the tailnet right now, or
    /// `None` when the gate is open: a raw TCP forward onto the port, or any state
    /// in which dux cannot see what reaches it. A Funnel over HTTP does not close
    /// it, because Tailscale marks every such request.
    pub fn trust_gate(&self) -> Option<&'static str> {
        // A reason marks its names in backticks for the sign-in page's inline-code
        // chips (`required_reason`); `auth::warnings::marked` turns each into a chip.
        if self.forward_known() {
            // backtick-ok: names marked for the chips, as above.
            return Some("a `tailscale serve` TCP forward reaches dux's port");
        }
        match self.funnel {
            FunnelState::Open | FunnelState::Funnel | FunnelState::FunnelSaved => None,
            // backtick-ok: names marked for the chips, as above.
            FunnelState::Unchecked => Some(
                "`[server] tailscale` is `no` (or dux runs with `--no-tailscale`), so dux cannot \
                 check for a Tailscale Funnel or forward",
            ),
            FunnelState::Checking => Some("dux has not finished its first look at Tailscale"),
            FunnelState::Unconfirmed | FunnelState::CliNotFound => {
                Some("dux cannot confirm with Tailscale that no Funnel reaches its port")
            }
        }
    }

    /// Why a loopback request with no forwarding header is not taken for this
    /// machine, in words for the person on it, or `None` when it is: the exposure
    /// gate, or a Funnel whose marker something stripped on the way.
    pub fn loopback_distrust_reason(&self) -> Option<&'static str> {
        self.trust_gate().or(match self.funnel {
            FunnelState::Funnel | FunnelState::FunnelSaved => {
                Some("a Tailscale Funnel reaches dux's port from the public internet")
            }
            _ => None,
        })
    }

    /// Whether dux knows it is published beyond this machine and its own listeners:
    /// a Funnel to it (live or saved) or a raw forward onto its port.
    pub fn known_published(&self) -> bool {
        matches!(self.funnel, FunnelState::Funnel | FunnelState::FunnelSaved)
            || self
                .identity
                .as_ref()
                .is_some_and(|facts| facts.forward_to_dux)
    }

    /// Whether dux knows of a raw TCP forward onto its port; it may be aimed at the
    /// Tailscale listener as well as loopback, so neither is trusted while it stands.
    pub fn forward_known(&self) -> bool {
        self.identity
            .as_ref()
            .is_some_and(|facts| facts.forward_to_dux)
    }

    /// Whether `ip` is one of this machine's own Tailscale addresses, as the
    /// last successful look reported them.
    pub fn own_tailscale_ip(&self, ip: std::net::IpAddr) -> bool {
        self.identity.as_ref().is_some_and(|facts| {
            facts
                .own_ips
                .iter()
                .any(|own| dux_core::config_auth::canonical(*own) == ip)
        })
    }

    /// Whether a Funnel is on for anything on this machine.
    pub fn funnel_any(&self) -> bool {
        self.identity.as_ref().is_some_and(|facts| facts.funnel_any)
    }

    /// The confirmed, non-Funnel `tailscale serve` route this `Host` came through:
    /// its name and its port (the scheme's default when absent) must match.
    pub fn confirmed_route(&self, host_header: &str) -> Option<&ServeRoute> {
        let facts = self.identity.as_ref()?;
        let (host, port) = split_host(host_header)?;
        facts.routes.iter().find(|route| {
            !route.funnel
                && route.host_port().is_some_and(|(name, route_port)| {
                    name == host && port.unwrap_or(default_port(route)) == route_port
                })
        })
    }
}

fn default_port(route: &ServeRoute) -> u16 {
    if route.is_https() { 443 } else { 80 }
}

/// A `Host` header as a lowercased name (one trailing dot dropped) and its port, if
/// any. `None` for an IP literal or a malformed value: a serve route is always a name.
fn split_host(header: &str) -> Option<(String, Option<u16>)> {
    let header = header.trim();
    if header.starts_with('[') {
        return None;
    }
    let (name, port) = match header.rsplit_once(':') {
        Some((name, port)) => (name, Some(port.parse::<u16>().ok()?)),
        None => (header, None),
    };
    let name = name.strip_suffix('.').unwrap_or(name).to_ascii_lowercase();
    if name.is_empty() || name.parse::<std::net::IpAddr>().is_ok() {
        return None;
    }
    Some((name, port))
}

/// The exposure a serve's loop writes and everything else reads. Cloning
/// shares it.
#[derive(Clone, Debug)]
pub struct ExposureCell(Arc<tokio::sync::watch::Sender<Exposure>>);

impl ExposureCell {
    /// A cell starting at `funnel` with no identity facts.
    pub fn new(funnel: FunnelState) -> Self {
        Self(Arc::new(tokio::sync::watch::Sender::new(Exposure {
            funnel,
            identity: None,
        })))
    }

    /// The exposure right now.
    pub fn get(&self) -> Exposure {
        self.0.borrow().clone()
    }

    /// The Funnel state right now.
    pub fn funnel(&self) -> FunnelState {
        self.0.borrow().funnel
    }

    /// Set the Funnel state, answering with the one it replaced.
    pub fn set_funnel(&self, funnel: FunnelState) -> FunnelState {
        let mut before = funnel;
        self.0.send_if_modified(|exposure| {
            before = exposure.funnel;
            exposure.funnel = funnel;
            before != funnel
        });
        before
    }

    /// Hold the facts of the current look, or forget them.
    pub fn set_identity(&self, identity: Option<IdentityFacts>) {
        self.0.send_if_modified(|exposure| {
            let changed = exposure.identity != identity;
            exposure.identity = identity;
            changed
        });
    }

    /// A receiver that wakes whenever the exposure changes.
    pub fn subscribe(&self) -> tokio::sync::watch::Receiver<Exposure> {
        self.0.subscribe()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A `tailscale serve` route at `url`, not funneled.
    fn route(url: &str) -> ServeRoute {
        ServeRoute {
            url: url.to_string(),
            funnel: false,
        }
    }

    /// A `tailscale serve` route at `url` funneled to the internet.
    fn funnel_route(url: &str) -> ServeRoute {
        ServeRoute {
            url: url.to_string(),
            funnel: true,
        }
    }

    fn with_routes(routes: Vec<ServeRoute>) -> Exposure {
        Exposure {
            funnel: FunnelState::Open,
            identity: Some(IdentityFacts {
                routes,
                ..IdentityFacts::default()
            }),
        }
    }

    #[test]
    fn loopback_is_trusted_only_while_nothing_can_reach_it_from_elsewhere() {
        assert!(!Exposure::default().loopback_possibly_public());
        for state in [
            FunnelState::Checking,
            FunnelState::Unconfirmed,
            FunnelState::CliNotFound,
            FunnelState::Funnel,
            FunnelState::FunnelSaved,
        ] {
            let exposure = Exposure {
                funnel: state,
                identity: None,
            };
            assert!(exposure.loopback_possibly_public(), "{state:?}");
        }
        let forward = Exposure {
            funnel: FunnelState::Open,
            identity: Some(IdentityFacts {
                forward_to_dux: true,
                ..IdentityFacts::default()
            }),
        };
        assert!(forward.loopback_possibly_public());
        assert!(forward.known_published());
        let checking = Exposure {
            funnel: FunnelState::Checking,
            identity: None,
        };
        assert!(
            !checking.known_published(),
            "unknown is not a fact to warn about"
        );
    }

    #[test]
    fn a_route_is_confirmed_by_its_name_and_port_and_never_through_funnel() {
        let exposure = with_routes(vec![
            route("https://box.tail.ts.net"),
            funnel_route("https://box.tail.ts.net:8443"),
            route("http://box.tail.ts.net:8080"),
        ]);
        assert!(exposure.confirmed_route("box.tail.ts.net").is_some());
        assert!(exposure.confirmed_route("BOX.tail.ts.net.:443").is_some());
        assert!(
            exposure.confirmed_route("box.tail.ts.net:8443").is_none(),
            "a Funnel route is the internet, not the tailnet"
        );
        assert!(exposure.confirmed_route("box.tail.ts.net:8080").is_some());
        assert!(exposure.confirmed_route("box.tail.ts.net:9999").is_none());
        assert!(exposure.confirmed_route("other.tail.ts.net").is_none());
        assert!(exposure.confirmed_route("127.0.0.1").is_none());
        assert!(exposure.confirmed_route("[::1]:443").is_none());
        assert!(
            Exposure::default()
                .confirmed_route("box.tail.ts.net")
                .is_none(),
            "no look, no route"
        );
    }

    #[tokio::test]
    async fn the_cell_wakes_its_readers_only_on_a_change() {
        let cell = ExposureCell::new(FunnelState::Checking);
        let mut rx = cell.subscribe();
        rx.borrow_and_update();
        assert_eq!(cell.set_funnel(FunnelState::Open), FunnelState::Checking);
        assert!(rx.has_changed().unwrap());
        rx.borrow_and_update();
        assert_eq!(cell.set_funnel(FunnelState::Open), FunnelState::Open);
        assert!(!rx.has_changed().unwrap(), "the same state is no news");
        cell.set_identity(Some(IdentityFacts::default()));
        assert!(rx.has_changed().unwrap());
        rx.borrow_and_update();
        cell.set_identity(Some(IdentityFacts::default()));
        assert!(!rx.has_changed().unwrap());
    }
}
