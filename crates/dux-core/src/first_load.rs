//! The first-load gate: which first-load screen a launch should show, and
//! whether that launch should record the running version as seen.
//!
//! Both surfaces call [`plan`] at startup and [`after_fetch`] once the
//! release-notes worker returns; neither reimplements the rules. The last-seen
//! version is one shared SQLite row, so dismissing a screen on either surface
//! settles it for both.
//!
//! [`FirstLoadPlan::mark_seen`] says whether to write the version, not when:
//! stamp on dismissal while a screen is showing, otherwise stamp immediately.

/// The literal `DUX_DISPLAY_VERSION` of any build without `DUX_RELEASE_BUILD=1`.
pub const DEVELOPMENT_VERSION: &str = "development";

/// Which first-load screen to show.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FirstLoad {
    /// Show neither screen.
    Nothing,
    /// First ever launch: no version has been recorded.
    Welcome,
    /// The recorded version differs from the running one.
    WhatsNew,
}

/// What a launch should do: the screen, plus whether to stamp the running
/// version as seen.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FirstLoadPlan {
    /// The screen to show.
    pub screen: FirstLoad,
    /// Whether the running version should be written to `last_seen_version`:
    /// true when a screen shows or config suppressed it, false when nothing
    /// changed or the notes fetch failed transiently.
    pub mark_seen: bool,
}

/// How the release-notes fetch ended. The outcomes differ because "no release
/// exists for this tag" and "dux could not reach GitHub" mark the version
/// differently.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NotesOutcome {
    /// The notes are in hand.
    Fetched,
    /// GitHub answered definitively that there is no release for this tag (404),
    /// so this marks the version seen rather than asking again every launch.
    NoSuchRelease,
    /// Something that might work later: offline, timeout, 5xx, or a rate limit.
    /// Does not mark the version seen, so the notes get another chance.
    TemporarilyUnavailable,
}

impl FirstLoadPlan {
    const NOTHING: Self = Self {
        screen: FirstLoad::Nothing,
        mark_seen: false,
    };
}

/// The `[ui]` flags that each stop one first-load screen from showing.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct AutomaticScreens {
    /// `ui.disable_automated_welcome_screen`.
    pub disable_welcome: bool,
    /// `ui.disable_release_notes`.
    pub disable_release_notes: bool,
}

/// What the stored state and config say should happen, before any network call.
///
/// `last_seen` is the version recorded in SQLite (`None` on a first launch),
/// `running` the build's display version, and `disabled` the flags that suppress
/// the automatic screens.
pub fn plan(last_seen: Option<&str>, running: &str, disabled: AutomaticScreens) -> FirstLoadPlan {
    let AutomaticScreens {
        disable_welcome,
        disable_release_notes,
    } = disabled;
    let Some(last_seen) = last_seen else {
        // First ever launch: a development build also gets the welcome, and
        // stamps "development" so it does not reappear on every dev launch.
        return if disable_welcome {
            FirstLoadPlan {
                screen: FirstLoad::Nothing,
                mark_seen: true,
            }
        } else {
            FirstLoadPlan {
                screen: FirstLoad::Welcome,
                mark_seen: true,
            }
        };
    };

    if last_seen == running {
        return FirstLoadPlan::NOTHING;
    }

    // A development build never auto-shows release notes and never stamps, so a
    // dev build between two real versions cannot swallow the later notes.
    if running == DEVELOPMENT_VERSION {
        return FirstLoadPlan::NOTHING;
    }

    if disable_release_notes {
        return FirstLoadPlan {
            screen: FirstLoad::Nothing,
            mark_seen: true,
        };
    }

    FirstLoadPlan {
        screen: FirstLoad::WhatsNew,
        mark_seen: true,
    }
}

/// Fold the release-notes fetch outcome into `plan`. Only a `WhatsNew` screen
/// depends on the network.
///
/// `Fetched` keeps the screen and the stamp; `NoSuchRelease` drops the screen but
/// stamps, because the answer is definitive; `TemporarilyUnavailable` drops both,
/// so the notes get another chance.
pub fn after_fetch(plan: FirstLoadPlan, outcome: NotesOutcome) -> FirstLoadPlan {
    if plan.screen != FirstLoad::WhatsNew {
        return plan;
    }
    match outcome {
        NotesOutcome::Fetched => plan,
        NotesOutcome::NoSuchRelease => FirstLoadPlan {
            screen: FirstLoad::Nothing,
            mark_seen: true,
        },
        NotesOutcome::TemporarilyUnavailable => FirstLoadPlan::NOTHING,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const V6: &str = "v0.6.0";
    const V7: &str = "v0.7.0";

    #[test]
    fn no_stored_version_shows_the_welcome_and_stamps_it() {
        let p = plan(
            None,
            V6,
            AutomaticScreens {
                disable_welcome: false,
                disable_release_notes: false,
            },
        );
        assert_eq!(p.screen, FirstLoad::Welcome);
        assert!(p.mark_seen, "the welcome must not reappear next launch");
    }

    #[test]
    fn a_newer_running_version_shows_whats_new() {
        let p = plan(
            Some(V6),
            V7,
            AutomaticScreens {
                disable_welcome: false,
                disable_release_notes: false,
            },
        );
        assert_eq!(p.screen, FirstLoad::WhatsNew);
        assert!(p.mark_seen);
    }

    #[test]
    fn a_downgrade_also_counts_as_a_change() {
        // The rule is "differs", not "is newer": there is no version comparison
        // and only the newest release is ever fetched.
        assert_eq!(
            plan(
                Some(V7),
                V6,
                AutomaticScreens {
                    disable_welcome: false,
                    disable_release_notes: false
                }
            )
            .screen,
            FirstLoad::WhatsNew
        );
    }

    #[test]
    fn the_same_version_shows_nothing_and_writes_nothing() {
        assert_eq!(
            plan(
                Some(V6),
                V6,
                AutomaticScreens {
                    disable_welcome: false,
                    disable_release_notes: false
                }
            ),
            FirstLoadPlan::NOTHING
        );
    }

    #[test]
    fn a_development_build_never_auto_shows_release_notes() {
        let p = plan(
            Some(V6),
            DEVELOPMENT_VERSION,
            AutomaticScreens {
                disable_welcome: false,
                disable_release_notes: false,
            },
        );
        assert_eq!(p.screen, FirstLoad::Nothing);
        assert!(
            !p.mark_seen,
            "stamping 'development' over v0.6.0 would swallow a real release's notes"
        );
    }

    #[test]
    fn a_development_build_still_gets_the_first_run_welcome() {
        let p = plan(
            None,
            DEVELOPMENT_VERSION,
            AutomaticScreens {
                disable_welcome: false,
                disable_release_notes: false,
            },
        );
        assert_eq!(p.screen, FirstLoad::Welcome);
        assert!(p.mark_seen, "otherwise it reappears on every dev launch");
    }

    #[test]
    fn a_development_build_that_already_saw_the_welcome_shows_nothing() {
        assert_eq!(
            plan(
                Some(DEVELOPMENT_VERSION),
                DEVELOPMENT_VERSION,
                AutomaticScreens {
                    disable_welcome: false,
                    disable_release_notes: false
                }
            ),
            FirstLoadPlan::NOTHING
        );
    }

    #[test]
    fn disable_automated_welcome_screen_suppresses_only_the_welcome() {
        let p = plan(
            None,
            V6,
            AutomaticScreens {
                disable_welcome: true,
                disable_release_notes: false,
            },
        );
        assert_eq!(p.screen, FirstLoad::Nothing);
        assert!(
            p.mark_seen,
            "stamp anyway, so a later upgrade still gets its what's-new screen"
        );
        // Proof of that last claim: with the version now stamped, an upgrade
        // shows the notes even though the welcome stayed off.
        assert_eq!(
            plan(
                Some(V6),
                V7,
                AutomaticScreens {
                    disable_welcome: true,
                    disable_release_notes: false
                }
            )
            .screen,
            FirstLoad::WhatsNew
        );
    }

    #[test]
    fn disable_release_notes_suppresses_only_the_whats_new_screen() {
        let p = plan(
            Some(V6),
            V7,
            AutomaticScreens {
                disable_welcome: false,
                disable_release_notes: true,
            },
        );
        assert_eq!(p.screen, FirstLoad::Nothing);
        assert!(
            p.mark_seen,
            "the user opted out; do not re-decide every launch"
        );
        // The welcome is unaffected by the release-notes flag.
        assert_eq!(
            plan(
                None,
                V6,
                AutomaticScreens {
                    disable_welcome: false,
                    disable_release_notes: true
                }
            )
            .screen,
            FirstLoad::Welcome
        );
    }

    #[test]
    fn both_flags_set_shows_nothing_on_either_path() {
        assert_eq!(
            plan(
                None,
                V6,
                AutomaticScreens {
                    disable_welcome: true,
                    disable_release_notes: true
                }
            )
            .screen,
            FirstLoad::Nothing
        );
        assert_eq!(
            plan(
                Some(V6),
                V7,
                AutomaticScreens {
                    disable_welcome: true,
                    disable_release_notes: true
                }
            )
            .screen,
            FirstLoad::Nothing
        );
    }

    #[test]
    fn a_transient_fetch_failure_shows_nothing_and_leaves_the_version_unmarked() {
        // THE subtle rule: an offline launch must not consume the notes.
        let p = after_fetch(
            plan(
                Some(V6),
                V7,
                AutomaticScreens {
                    disable_welcome: false,
                    disable_release_notes: false,
                },
            ),
            NotesOutcome::TemporarilyUnavailable,
        );
        assert_eq!(p.screen, FirstLoad::Nothing);
        assert!(
            !p.mark_seen,
            "marking seen here would hide v0.7.0's notes forever"
        );
    }

    #[test]
    fn a_definitive_404_shows_nothing_but_does_mark_the_version_seen() {
        // A locally built or unpublished tagged binary has no release page.
        // Re-asking every launch is a permanent pointless request, so unlike a
        // transient failure this one settles the version.
        let p = after_fetch(
            plan(
                Some(V6),
                V7,
                AutomaticScreens {
                    disable_welcome: false,
                    disable_release_notes: false,
                },
            ),
            NotesOutcome::NoSuchRelease,
        );
        assert_eq!(p.screen, FirstLoad::Nothing);
        assert!(p.mark_seen, "a definitive answer must not be re-asked");
        // Proof it settles: the next launch decides nothing at all.
        assert_eq!(
            plan(
                Some(V7),
                V7,
                AutomaticScreens {
                    disable_welcome: false,
                    disable_release_notes: false
                }
            ),
            FirstLoadPlan::NOTHING
        );
    }

    #[test]
    fn a_successful_fetch_keeps_the_whats_new_plan() {
        let p = after_fetch(
            plan(
                Some(V6),
                V7,
                AutomaticScreens {
                    disable_welcome: false,
                    disable_release_notes: false,
                },
            ),
            NotesOutcome::Fetched,
        );
        assert_eq!(p.screen, FirstLoad::WhatsNew);
        assert!(p.mark_seen);
    }

    #[test]
    fn the_two_failure_outcomes_are_never_interchangeable() {
        // The whole reason `NotesOutcome` is not a bool.
        let base = plan(
            Some(V6),
            V7,
            AutomaticScreens {
                disable_welcome: false,
                disable_release_notes: false,
            },
        );
        assert_ne!(
            after_fetch(base, NotesOutcome::NoSuchRelease),
            after_fetch(base, NotesOutcome::TemporarilyUnavailable)
        );
    }

    #[test]
    fn after_fetch_never_alters_a_non_network_plan() {
        // The welcome needs no network, and a suppressed plan must keep its
        // stamp regardless of what the (unmade) fetch would have returned.
        for outcome in [
            NotesOutcome::Fetched,
            NotesOutcome::NoSuchRelease,
            NotesOutcome::TemporarilyUnavailable,
        ] {
            assert_eq!(
                after_fetch(
                    plan(
                        None,
                        V6,
                        AutomaticScreens {
                            disable_welcome: false,
                            disable_release_notes: false
                        }
                    ),
                    outcome
                ),
                plan(
                    None,
                    V6,
                    AutomaticScreens {
                        disable_welcome: false,
                        disable_release_notes: false
                    }
                )
            );
            assert_eq!(
                after_fetch(
                    plan(
                        None,
                        V6,
                        AutomaticScreens {
                            disable_welcome: true,
                            disable_release_notes: false
                        }
                    ),
                    outcome
                ),
                plan(
                    None,
                    V6,
                    AutomaticScreens {
                        disable_welcome: true,
                        disable_release_notes: false
                    }
                )
            );
            assert_eq!(
                after_fetch(
                    plan(
                        Some(V6),
                        V7,
                        AutomaticScreens {
                            disable_welcome: false,
                            disable_release_notes: true
                        }
                    ),
                    outcome
                ),
                plan(
                    Some(V6),
                    V7,
                    AutomaticScreens {
                        disable_welcome: false,
                        disable_release_notes: true
                    }
                )
            );
            assert_eq!(
                after_fetch(
                    plan(
                        Some(V6),
                        V6,
                        AutomaticScreens {
                            disable_welcome: false,
                            disable_release_notes: false
                        }
                    ),
                    outcome
                ),
                FirstLoadPlan::NOTHING
            );
        }
    }

    /// Every combination of the inputs, so no case is left undecided.
    #[test]
    fn the_decision_table_is_exhaustive_and_total() {
        let versions = [None, Some(V6), Some(V7), Some(DEVELOPMENT_VERSION)];
        let running = [V6, V7, DEVELOPMENT_VERSION];
        for last in versions {
            for run in running {
                for dw in [false, true] {
                    for drn in [false, true] {
                        let p = plan(
                            last,
                            run,
                            AutomaticScreens {
                                disable_welcome: dw,
                                disable_release_notes: drn,
                            },
                        );
                        // A dev build never lands on WhatsNew, whatever the inputs.
                        if run == DEVELOPMENT_VERSION {
                            assert_ne!(
                                p.screen,
                                FirstLoad::WhatsNew,
                                "dev build showed release notes for {last:?}/{run}"
                            );
                        }
                        // A screen that is shown always stamps, or it would loop.
                        if p.screen != FirstLoad::Nothing {
                            assert!(p.mark_seen, "{last:?}/{run}/{dw}/{drn} would loop");
                        }
                        // Nothing-to-do never writes.
                        if last == Some(run) {
                            assert_eq!(p, FirstLoadPlan::NOTHING);
                        }
                    }
                }
            }
        }
    }
}
