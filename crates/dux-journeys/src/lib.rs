//! The container journey harness: the real `dux` binary in Docker, driven the
//! way a person drives it, over HTTP, `WebSockets` and a real browser.
//!
//! Every journey starts its own containers and removes them when it ends, and
//! nothing here touches the host's dux: the binary is mounted read-only into a
//! container whose config, sessions and repos live inside it.
#![cfg(all(target_os = "linux", feature = "journeys"))]

pub mod api;
pub mod browser;
pub mod client;
pub mod container;
pub mod dux;
pub mod image;
pub mod processes;
pub mod run;
pub mod sidecars;
pub mod util;
pub mod ws;

pub use client::{Client, Response};
pub use dux::{Bind, Dux, DuxOptions, Launch};
pub use util::{eventually, journey};

/// The port dux listens on inside every journey container: fixed, because each
/// container has its own network namespace, and the host sees the published port.
pub const DUX_PORT: u16 = 3890;

/// The stand-in Tailscale's address, obviously fake and inside Tailscale's
/// CGNAT range, which it also gives the container's loopback.
pub const TAILNET_IP: &str = "100.101.102.103";

/// The stand-in's tailnet peer: a second loopback address the tailnet relay
/// connects from, so dux sees a tailnet connection that is not its own.
pub const TAILNET_PEER_IP: &str = "100.101.102.104";

/// This machine's tailnet name in the stand-in's answers (obviously fake).
pub const TAILNET_NAME: &str = "journey-box.example-tailnet.ts.net";

/// A password every journey that sets one uses: long and random-looking enough
/// to clear the default minimum length and strength score.
pub const STRONG_PASSWORD: &str = "orbit-velvet-quarry-71-lantern";

/// A second strong password, for the journeys that change it.
pub const OTHER_STRONG_PASSWORD: &str = "harbor-cinnamon-glacier-38-tundra";
