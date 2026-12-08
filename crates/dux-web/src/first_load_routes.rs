//! The first-load screens (first-run welcome, post-upgrade what's-new) on the
//! server side: the startup gate, the pending screen held in memory, dismissal,
//! and the on-demand release-notes read. This is the per-launch gate, not access
//! control.
//!
//! `dux_core::first_load::plan` runs once, in a task spawned at
//! [`crate::server::build_app`] time, so every browser sees one decision, and the
//! blocking what's-new fetch stays off the request path. The version is stamped as
//! seen on dismissal, not when the plan is computed, so a browser connecting later
//! still finds its screen.
//!
//! Resolving the plan or dismissing it emits `config.changed`, which is what
//! refetches an already-connected client's bootstrap.

use std::sync::{Arc, Mutex};

use axum::{
    Json, Router,
    extract::State,
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
    routing::{get, post},
};

use dux_core::answer::{Reason, Subject};
use dux_core::first_load::{self, FirstLoad};
use dux_core::prose::Prose;
use dux_core::release_notes::{self};
use dux_core::viewmodel::PendingFirstLoadView;
use dux_core::wire::WireStatus;

use crate::answer::{self, Answer};
use crate::engine_actor::EngineHandle;
use crate::event_bus::EventBus;
use crate::rest_common::scope_from_headers;
use crate::server::AppState;

/// The status key for the on-demand release-notes fetch; its `Busy` and final share
/// the key, so the toast is replaced rather than stacked.
const RELEASE_NOTES_STATUS_KEY: &str = "release-notes-fetch";

/// The pending first-load screen for this launch and the release-notes API base the
/// on-demand read uses; `None` until the resolver finishes and after a dismissal.
pub(crate) struct FirstLoadState {
    pending: Mutex<Option<PendingFirstLoadView>>,
    /// Where release-notes fetches point: [`dux_core::urls::GITHUB_API_BASE`] in
    /// production, a local server in tests.
    api_base: String,
}

impl FirstLoadState {
    pub(crate) fn new(api_base: impl Into<String>) -> Self {
        Self {
            pending: Mutex::new(None),
            api_base: api_base.into(),
        }
    }

    /// The screen to show, for injection into the bootstrap document. A cheap
    /// clone under a short lock that does not cross an `.await`.
    pub(crate) fn pending(&self) -> Option<PendingFirstLoadView> {
        self.pending
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    fn set_pending(&self, screen: Option<PendingFirstLoadView>) {
        *self
            .pending
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = screen;
    }
}

/// The first-load routes.
pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/v1/first-load/dismiss", post(dismiss_first_load))
        .route("/api/v1/release-notes", get(get_release_notes))
}

/// Run the first-load gate for this launch, off the request path; spawned once from
/// `build_app`. Requires a tokio runtime context, which every `build_app` caller provides.
pub(crate) fn spawn_first_load_resolver(
    engine: EngineHandle,
    bus: Arc<EventBus>,
    state: Arc<FirstLoadState>,
) {
    tokio::spawn(async move {
        // No engine means no stored version and no config: show nothing and stamp nothing.
        let Ok(inputs) = engine.first_load_inputs().await else {
            return;
        };
        let plan = first_load::plan(
            inputs.last_seen.as_deref(),
            &inputs.running,
            first_load::AutomaticScreens {
                disable_welcome: inputs.disable_welcome,
                disable_release_notes: inputs.disable_release_notes,
            },
        );

        match plan.screen {
            FirstLoad::Nothing => {
                // Nothing to dismiss, so this is the one path that stamps now.
                if plan.mark_seen {
                    mark_seen_logging_failure(&engine, &inputs.running).await;
                }
            }
            FirstLoad::Welcome => {
                // No network involved: the copy rides the bootstrap document.
                state.set_pending(Some(PendingFirstLoadView::welcome()));
                bus.emit(crate::server::config_changed_event());
            }
            FirstLoad::WhatsNew => {
                let api_base = state.api_base.clone();
                let root = inputs.state_root.clone();
                let running = inputs.running.clone();
                // The fetch BLOCKS; keep it off the async runtime's worker.
                let fetched = tokio::task::spawn_blocking(move || {
                    release_notes::load_release_notes_from(&api_base, &root, &running)
                })
                .await;
                // A panicked/cancelled blocking task is treated as a transient
                // failure: show nothing, stamp nothing, try again next launch.
                let fetched = match fetched {
                    Ok(result) => result,
                    Err(err) => {
                        dux_core::logger::warn(&format!(
                            "[server] the release-notes fetch task failed: {err}"
                        ));
                        return;
                    }
                };
                let outcome = release_notes::outcome_of(&fetched);
                let plan = first_load::after_fetch(plan, outcome);
                match (plan.screen, fetched) {
                    (FirstLoad::WhatsNew, Ok(notes)) => {
                        state.set_pending(Some(PendingFirstLoadView::whats_new(notes)));
                        bus.emit(crate::server::config_changed_event());
                    }
                    (_, result) => {
                        if let Err(err) = &result {
                            // A log line, not a toast: nobody asked for this. Severity
                            // follows `is_definitive()`, so only a transient failure
                            // reaches the warn stream.
                            let message =
                                format!("[server] no what's-new screen this launch: {err}");
                            if resolver_failure_is_actionable(err) {
                                dux_core::logger::warn(&message);
                            } else {
                                dux_core::logger::info(&message);
                            }
                        }
                        if plan.mark_seen {
                            mark_seen_logging_failure(&engine, &inputs.running).await;
                        }
                    }
                }
            }
        }
    });
}

/// Whether a startup-resolver fetch failure is worth an operator's attention as a
/// `warn`: a definitive failure (GitHub has no release for this tag) is routine, and
/// only a transient one is actionable.
fn resolver_failure_is_actionable(err: &release_notes::FetchError) -> bool {
    !err.is_definitive()
}

/// Stamp the version, logging (never toasting) a failure. Called only from the
/// startup resolver, where no user is waiting on an answer.
async fn mark_seen_logging_failure(engine: &EngineHandle, version: &str) {
    if let Err(err) = engine.mark_version_seen(version.to_string()).await {
        dux_core::logger::warn(&format!(
            "[server] could not record {version} as seen; the first-load screen may \
             reappear next launch: {err}"
        ));
    }
}

/// `POST /api/v1/first-load/dismiss`. Records the running version as seen and drops
/// the pending screen. The write makes dismissal shared: `last_seen_version` is one
/// SQLite row the TUI reads too. On failure the screen stays pending and the answer
/// is `500` (`503` when the engine never took or answered it), so disk and memory
/// cannot disagree.
async fn dismiss_first_load(State(state): State<AppState>) -> Response {
    let version = dux_core::display_version().to_string();
    match state.engine.mark_version_seen(version).await {
        Ok(()) => {
            state.first_load.set_pending(None);
            // `config.changed` is the only event that refetches a bootstrap; without
            // it a second tab keeps its dialog open.
            state.event_bus.emit(crate::server::config_changed_event());
            StatusCode::OK.into_response()
        }
        Err(crate::engine_actor::NotDone::Said(err)) => {
            dux_core::logger::warn(&format!(
                "[server] could not record first-load dismissal: {err}"
            ));
            crate::answer::Answer::new(
                dux_core::answer::Reason::Failed,
                "Could not record that this screen was dismissed, so it stays open. Dismiss it \
                 again; dux's log has the details.",
            )
            .into_response()
        }
        Err(crate::engine_actor::NotDone::NotSent) => crate::answer::not_sent().into_response(),
        Err(crate::engine_actor::NotDone::NoAnswer) => crate::answer::no_answer().into_response(),
    }
}

/// `GET /api/v1/release-notes`. Independent of the gate: it works under
/// `ui.disable_release_notes` and stamps no version, since viewing is not dismissal.
/// Answers `404 unknown` (`release-notes`) when GitHub has no release for this tag,
/// `503 unavailable` for anything retryable, and `500 failed` for dux's own failure.
async fn get_release_notes(State(state): State<AppState>, headers: HeaderMap) -> Response {
    let scope = scope_from_headers(&headers, &state.connections);
    let inputs = match state.engine.first_load_inputs().await {
        Ok(inputs) => inputs,
        Err(unanswered) => return unanswered.into_response(),
    };

    state.engine.emit_status(
        WireStatus::new("busy", "Fetching the release notes from GitHub...")
            .with_key(RELEASE_NOTES_STATUS_KEY)
            .with_scope(scope.clone()),
    );

    // EVERY path below must post a final on the same key, or the client strands a
    // Busy toast at Infinity. Declared before the permit wait so the bail-out
    // path below can resolve the Busy too.
    let final_status = |tone: &str, message: String| {
        state.engine.emit_status(
            WireStatus::new(tone, message)
                .with_key(RELEASE_NOTES_STATUS_KEY)
                .with_scope(scope.clone()),
        );
    };

    // Every tab can trigger the blocking fetch, so the semaphore caps a burst. A
    // request past the limit waits rather than being rejected. `None` means the
    // config value is 0, unlimited.
    let _permit = match &state.release_notes_semaphore {
        Some(sem) => {
            if let Ok(permit) = Arc::clone(sem).acquire_owned().await {
                Some(permit)
            } else {
                let message = "Could not fetch the release notes because the concurrency limiter \
                               closed unexpectedly. Try again; if it keeps happening, restart dux.";
                final_status("error", message.to_string());
                return Answer::new(Reason::Failed, message).into_response();
            }
        }
        None => None,
    };

    let api_base = state.first_load.api_base.clone();
    let root = inputs.state_root.clone();
    let running = inputs.running.clone();
    let fetched = tokio::task::spawn_blocking(move || {
        release_notes::load_release_notes_from(&api_base, &root, &running)
    })
    .await;

    match fetched {
        Ok(Ok(notes)) => {
            // Clear, not an info: the rendered notes are the success signal, and a
            // toast narrating what is already on screen is noise.
            state.engine.clear_status(RELEASE_NOTES_STATUS_KEY);
            Json(notes).into_response()
        }
        Ok(Err(release_notes::FetchError::NoSuchRelease { tag })) => {
            let prose = Prose::new()
                .text("GitHub has no published release for tag ")
                .name(&tag)
                .text(", so there are no release notes to show.");
            final_status("error", prose.plain());
            Answer::prose(Reason::Unknown, prose)
                .subject(Subject::ReleaseNotes)
                .into_response()
        }
        Ok(Err(release_notes::FetchError::Transient(err))) => {
            dux_core::logger::warn(&format!("[server] could not fetch release notes: {err:#}"));
            let message = "Could not fetch the release notes right now. Check your network \
                           connection and try again; dux's log has the details.";
            final_status("error", message.to_string());
            Answer::new(Reason::Unavailable, message).into_response()
        }
        Err(err) => {
            final_status(
                "error",
                "Could not fetch the release notes because background work stopped unexpectedly. \
                 Try again; if it keeps happening, dux's log has the details."
                    .to_string(),
            );
            answer::task_failed("fetch the release notes", &err).into_response()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A dismissal the engine could not record is answered as dux's failure,
    /// in a sentence that says what came of it and what to do.
    #[tokio::test]
    async fn a_dismissal_that_cannot_be_recorded_answers_failed_with_a_sentence() {
        use tower::ServiceExt as _;
        let (tmp, app) = crate::test_support::router_no_auth();
        rusqlite::Connection::open(tmp.path().join("sessions.sqlite3"))
            .unwrap()
            .execute("DROP TABLE app_state", [])
            .unwrap();

        let response = app
            .oneshot(
                axum::http::Request::post("/api/v1/first-load/dismiss")
                    .body(axum::body::Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();

        assert_eq!(response.status(), StatusCode::INTERNAL_SERVER_ERROR);
        assert_eq!(response.headers()["x-dux-reason"], "failed");
        let body: serde_json::Value = serde_json::from_slice(
            &axum::body::to_bytes(response.into_body(), usize::MAX)
                .await
                .unwrap(),
        )
        .unwrap();
        assert_eq!(body["error"], "failed");
        let message = body["message"].as_str().unwrap_or_default();
        assert!(
            message.chars().next().is_some_and(char::is_uppercase)
                && message.starts_with("Could not record that this screen was dismissed"),
            "{message}"
        );
        assert!(
            !message.contains("no such table"),
            "must not embed raw SQLite error: {message}"
        );
        assert!(message.ends_with('.'), "{message}");
    }

    #[tokio::test]
    async fn a_transient_release_notes_failure_answers_unavailable_without_raw_error() {
        use tower::ServiceExt as _;
        let tmp = dux_core::test_scratch::ScratchDir::new();
        let engine = crate::test_support::test_engine_handle(tmp.path());
        let app = crate::server::build_app(
            engine,
            axum::Router::new(),
            crate::server::RouterParams::plain_http()
                .with_release_notes_api_base("http://127.0.0.1:1"),
        );

        let response = app
            .oneshot(
                axum::http::Request::get("/api/v1/release-notes")
                    .body(axum::body::Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();

        assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(response.headers()["x-dux-reason"], "unavailable");
        let body: serde_json::Value = serde_json::from_slice(
            &axum::body::to_bytes(response.into_body(), usize::MAX)
                .await
                .unwrap(),
        )
        .unwrap();
        let message = body["message"].as_str().unwrap_or_default();
        assert!(
            message.chars().next().is_some_and(char::is_uppercase),
            "must start with a capital: {message}"
        );
        assert!(
            !message.contains("127.0.0.1") && !message.contains("refused"),
            "must not embed raw network error: {message}"
        );
        assert!(message.ends_with('.'), "{message}");
    }

    #[test]
    fn a_fresh_state_has_no_pending_screen() {
        let state = FirstLoadState::new("http://127.0.0.1:1");
        assert!(state.pending().is_none());
    }

    #[test]
    fn the_pending_screen_round_trips_and_clears() {
        let state = FirstLoadState::new("http://127.0.0.1:1");
        state.set_pending(Some(PendingFirstLoadView::welcome()));
        assert_eq!(
            state.pending().map(|p| p.screen),
            Some(PendingFirstLoadView::WELCOME.to_string())
        );
        // Dismissal drops it, so a later bootstrap in the same launch is clean.
        state.set_pending(None);
        assert!(state.pending().is_none());
    }

    /// The resolver's failure log must not cry wolf: a definitive "GitHub has no
    /// release for this tag" is the routine shape of a locally built tagged
    /// binary and is unactionable, so it is an info. A transient failure is the
    /// only one an operator might act on, so it stays a warning, which is what
    /// keeps the warn stream meaning "look at this".
    #[test]
    fn only_a_transient_resolver_failure_is_worth_a_warning() {
        let definitive = release_notes::FetchError::NoSuchRelease {
            tag: "v9.9.9".to_string(),
        };
        assert!(
            !resolver_failure_is_actionable(&definitive),
            "an unpublished tag is expected and unactionable: it must log as info"
        );

        let transient = release_notes::FetchError::Transient(anyhow::anyhow!("connection refused"));
        assert!(
            resolver_failure_is_actionable(&transient),
            "offline/timeout/rate-limit is retryable and worth an operator's eye"
        );
    }

    /// The dev-build fallback is the one behavioural branch in `load_notes`. It
    /// must ask for the NEWEST release (there is no tag to ask for), while a real
    /// version asks for its own tag. Proven without a network by pointing at a
    /// closed port and reading which URL the failure names.
    #[test]
    fn a_development_build_asks_for_the_newest_release_and_a_real_version_for_its_tag() {
        let tmp = tempfile::tempdir().unwrap();
        // Port 1 refuses immediately, so this is a fast, offline transient error.
        let base = "http://127.0.0.1:1";

        let err = release_notes::load_release_notes_from(
            base,
            tmp.path(),
            first_load::DEVELOPMENT_VERSION,
        )
        .expect_err("a closed port cannot serve notes");
        assert!(
            err.to_string().contains("/releases/latest"),
            "a dev build has no tag, so it must ask for the newest release: {err}"
        );
        assert!(!err.is_definitive(), "a refused connection is retryable");

        let err = release_notes::load_release_notes_from(base, tmp.path(), "v0.6.0")
            .expect_err("a closed port cannot serve notes");
        assert!(
            err.to_string().contains("/releases/tags/v0.6.0"),
            "a real build must ask for ITS OWN tag: {err}"
        );
    }
}
