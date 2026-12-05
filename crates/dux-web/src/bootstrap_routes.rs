//! `GET /api/v1/bootstrap`: the build- and config-static snapshot a web client needs
//! once on load, refetched when a `config.changed` event fires.

use axum::{
    Json, Router,
    extract::State,
    http::StatusCode,
    response::{IntoResponse, Response},
    routing::get,
};

use crate::server::AppState;

/// The bootstrap read route.
pub fn routes() -> Router<AppState> {
    Router::new().route("/api/v1/bootstrap", get(get_bootstrap))
}

async fn get_bootstrap(State(state): State<AppState>) -> Response {
    match state.engine.bootstrap().await {
        Some(mut view) => {
            // Web-server state, not engine state: the engine's projection leaves this
            // `None`, so a browser arriving after launch still gets the first-load screen.
            view.pending_first_load = state.first_load.pending();
            // `--no-tailscale` belongs to the process that parsed the command line,
            // not to the engine's config, so it is injected here.
            view.tailscale_forced_no =
                state.tailscale_forced_no == crate::serve_legs::NoTailscaleFlag::Given;
            Json(view).into_response()
        }
        None => (
            StatusCode::SERVICE_UNAVAILABLE,
            "the engine is unavailable; retry shortly",
        )
            .into_response(),
    }
}
