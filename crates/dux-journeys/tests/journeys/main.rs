//! dux's container journeys: the real binary in Docker, driven like a person.
//!
//! Every journey's doc comment is written STAR: the Situation it starts from,
//! the Task the person has, the Action they take, and the Result they must see.
//! A journey starts its own containers and removes them when it ends.
//!
//! Run them (Docker required, Linux only):
//!
//! ```text
//! cargo build --profile journeys --bin dux
//! cargo test -p dux-journeys --features journeys -- --test-threads=2
//! cargo test -p dux-journeys --features journeys -- --test-threads=2 smoke   # one journey
//! cargo test -p dux-journeys --features auth -- --test-threads=2            # the login journeys too
//! ```
//!
//! `DUX_JOURNEY_IMAGE=dux-preview DUX_JOURNEY_BIN=target/release/dux` runs them on
//! the preview image instead of building one, with no registry, for the journeys
//! that need neither Chromium, socat nor a proxy (`continuation`, for one).
//!
//! The journeys about the web password login run only with `--features auth`.
//! Without it they compile and are listed as ignored with the reason. They were
//! written before the login was built, as its definition of done.
#![cfg(target_os = "linux")]

mod auth_browser;
mod auth_cli;
mod auth_lifecycle;
mod auth_login;
mod auth_network;
mod auth_proxies;
mod cli;
mod continuation;
mod external_worktree;
mod smoke;
mod unrecorded_worktree;
