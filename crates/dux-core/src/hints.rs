//! The web's teaching hints: toasts that only teach a gesture. Each is shown at
//! most `ui.hint_toast_limit` times in all, counted in SQLite so the count holds
//! across reloads, browsers and devices.

use anyhow::Result;
use serde::{Deserialize, Serialize};

use crate::answer::enum_with_all;
use crate::storage::SessionStore;

/// Default `ui.hint_toast_limit`.
pub const DEFAULT_HINT_TOAST_LIMIT: u32 = 12;

/// Ceiling on `ui.hint_toast_limit` that the settings PATCH clamps to.
pub const MAX_HINT_TOAST_LIMIT: u32 = 1_000;

/// The `app_state` key prefix of every hint's count.
const COUNT_KEY_PREFIX: &str = "hint_shows:";

enum_with_all! {
/// A toast that only teaches a gesture, named on the wire in snake case;
/// `tests/fixtures/teaching_hints.json` lists the same names for the browser.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum TeachingHint {
    /// Hold a modifier and drag to select while a program uses the mouse.
    MouseCapture,
    /// Hold the hatch chord and click to send a link click to the program.
    LinkForward,
    /// Drag the theater pill's grip to move it.
    TheaterPillGrip,
}
}

impl TeachingHint {
    /// The hint's name in its count's key.
    const fn as_str(self) -> &'static str {
        match self {
            Self::MouseCapture => "mouse_capture",
            Self::LinkForward => "link_forward",
            Self::TheaterPillGrip => "theater_pill_grip",
        }
    }

    /// How many times this hint may show however high the setting is: the grip
    /// hint teaches one move, so once is enough.
    const fn own_ceiling(self) -> u32 {
        match self {
            Self::MouseCapture | Self::LinkForward => u32::MAX,
            Self::TheaterPillGrip => 1,
        }
    }

    fn count_key(self) -> String {
        format!("{COUNT_KEY_PREFIX}{}", self.as_str())
    }
}

/// Whether `hint` may show now under `limit` (`ui.hint_toast_limit`); a yes is
/// counted as a showing.
///
/// # Errors
///
/// Fails when the database read or write fails.
pub fn claim_showing(store: &SessionStore, hint: TeachingHint, limit: u32) -> Result<bool> {
    store.bump_app_counter_below(&hint.count_key(), limit.min(hint.own_ceiling()))
}

/// Forget every hint's count, so each shows again from the start.
///
/// # Errors
///
/// Fails when the database write fails.
pub fn reset_showings(store: &SessionStore) -> Result<()> {
    store.remove_app_states_with_prefix(COUNT_KEY_PREFIX)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn store() -> SessionStore {
        SessionStore::open(std::path::Path::new(":memory:")).unwrap()
    }

    fn showings(store: &SessionStore, hint: TeachingHint, limit: u32, tries: u32) -> u32 {
        (0..tries)
            .map(|_| u32::from(claim_showing(store, hint, limit).unwrap()))
            .sum()
    }

    #[derive(serde::Deserialize)]
    struct Fixture {
        hints: Vec<String>,
    }

    #[test]
    fn the_names_match_the_browsers_list_both_ways() {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures/teaching_hints.json");
        let fixture: Fixture =
            serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
        let mut named: Vec<String> = TeachingHint::ALL
            .into_iter()
            .map(|hint| {
                let wire = serde_json::to_value(hint).unwrap();
                assert_eq!(
                    wire.as_str(),
                    Some(hint.as_str()),
                    "{hint:?}: wire name and count key agree"
                );
                wire.as_str().unwrap().to_owned()
            })
            .collect();
        named.sort();
        let mut listed = fixture.hints;
        listed.sort();
        assert_eq!(named, listed);
    }

    #[test]
    fn a_hint_shows_up_to_the_limit_and_then_never() {
        let store = store();
        assert_eq!(showings(&store, TeachingHint::LinkForward, 3, 10), 3);
        assert!(!claim_showing(&store, TeachingHint::LinkForward, 3).unwrap());
    }

    #[test]
    fn each_hint_has_its_own_count() {
        let store = store();
        assert_eq!(showings(&store, TeachingHint::LinkForward, 2, 5), 2);
        assert_eq!(showings(&store, TeachingHint::MouseCapture, 2, 5), 2);
    }

    #[test]
    fn a_limit_of_zero_never_shows() {
        let store = store();
        assert_eq!(showings(&store, TeachingHint::MouseCapture, 0, 5), 0);
    }

    #[test]
    fn raising_the_limit_lets_a_spent_hint_show_again() {
        let store = store();
        assert_eq!(showings(&store, TeachingHint::LinkForward, 2, 5), 2);
        assert_eq!(showings(&store, TeachingHint::LinkForward, 4, 5), 2);
    }

    #[test]
    fn the_grip_hint_shows_once_however_high_the_limit() {
        let store = store();
        assert_eq!(showings(&store, TeachingHint::TheaterPillGrip, 12, 5), 1);
    }

    #[test]
    fn a_reset_lets_every_hint_show_again_and_keeps_other_state() {
        let store = store();
        store.set_app_state("last_seen_version", "1.0.0").unwrap();
        showings(&store, TeachingHint::LinkForward, 2, 5);
        showings(&store, TeachingHint::TheaterPillGrip, 12, 5);
        reset_showings(&store).unwrap();
        assert_eq!(showings(&store, TeachingHint::LinkForward, 2, 5), 2);
        assert_eq!(showings(&store, TeachingHint::TheaterPillGrip, 12, 5), 1);
        assert_eq!(
            store.app_state("last_seen_version").unwrap().as_deref(),
            Some("1.0.0")
        );
    }

    #[test]
    fn the_count_holds_across_connections() {
        let tmp = tempfile::tempdir().unwrap();
        let db = tmp.path().join("sessions.sqlite3");
        assert_eq!(
            showings(
                &SessionStore::open(&db).unwrap(),
                TeachingHint::LinkForward,
                3,
                2
            ),
            2
        );
        assert_eq!(
            showings(
                &SessionStore::open(&db).unwrap(),
                TeachingHint::LinkForward,
                3,
                5
            ),
            1
        );
    }
}
