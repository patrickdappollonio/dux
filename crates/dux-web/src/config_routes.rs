//! REST write verbs for the config-mutating operations. Each dispatches its
//! [`WireCommand`] through [`EngineHandle::apply_wire_scoped`] with a
//! per-connection [`StatusScope`] taken from the optional `X-Connection-Id`
//! header, the same pattern as `session_actions`.
//!
//! Any client that can reach the address can rewrite `config.toml`: that follows
//! from the single-tenant trusted-access model, and the Host allowlist and
//! same-origin check are not authentication.
//!
//! A successful config change makes the engine emit `config.changed`, so clients
//! refetch `/api/v1/bootstrap`; no handler here echoes the new state, except the
//! version a macro or global environment save leaves its set at.
//!
//! The macro list and the global environment each have two ways in. The whole
//! set (`PUT /api/v1/macros`, `PUT /api/v1/global-env`) is what the browser's
//! dialogs save: they send the `macros_version` or `global_env_version` they
//! read, and a set that changed since is refused with `409 {"error":"changed",
//! "message"}`, nothing written. One entry (`PUT` and `DELETE` on
//! `/api/v1/macros/{name}` and `/api/v1/global-env/{name}`) is what a script
//! changes, leaving the rest of the set alone; an entry that is not there is a
//! `404`, and `?operation=1` answers an operation record.
//!
//! The `/api/v1/config/*` listings are what `dux providers ls`, `dux keys ls` and
//! `dux themes ls` print through a remote, built from this dux's own `config.toml` by
//! [`dux_core::config_resources`], as the command line lists them locally.

use std::collections::BTreeMap;

use axum::{
    Json, Router,
    extract::State,
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
    routing::{get, patch, post, put},
};
use serde::{Deserialize, Serialize};

use dux_core::operations::OperationKind;
use dux_core::wire::{SettingsPatch, WireCommand, WireMacroEntry, WireProviderEntry};

use crate::rest_common::{
    DuxJson, DuxPath as Path, DuxQuery, OperationQuery, error_outcome, operation_accepted, refusal,
    scope_from_headers,
};
use crate::server::AppState;

/// The config-mutation routes.
pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/v1/macros", put(update_macros))
        .route("/api/v1/macros/{name}", put(set_macro).delete(remove_macro))
        .route("/api/v1/providers", get(get_providers).put(save_providers))
        .route("/api/v1/global-env", put(persist_global_env))
        .route(
            "/api/v1/global-env/{name}",
            put(set_global_env_var).delete(remove_global_env_var),
        )
        .route("/api/v1/ui/changes-pane", put(set_changes_pane))
        .route("/api/v1/config/reload", post(reload_config))
        .route("/api/v1/config/providers", get(list_providers))
        .route("/api/v1/config/keys", get(list_keys))
        .route("/api/v1/config/themes", get(list_themes))
        .route(
            "/api/v1/defaults/toggle-randomized-pet-name",
            post(toggle_randomized_pet_name_default),
        )
        .route(
            "/api/v1/ui/toggle-pr-banner-position",
            post(toggle_pr_banner_position),
        )
        .route("/api/v1/ui/agent-sort", post(set_agent_sort))
        .route(
            "/api/v1/ui/toggle-github-integration",
            post(toggle_github_integration),
        )
        .route("/api/v1/github/recheck", post(recheck_github))
        .route(
            "/api/v1/ui/toggle-copy-on-select",
            post(toggle_copy_on_select),
        )
        .route(
            "/api/v1/ui/toggle-always-show-tab-strip",
            post(toggle_always_show_tab_strip),
        )
        .route(
            "/api/v1/ui/toggle-hide-finished-pull-requests",
            post(toggle_hide_finished_pull_requests),
        )
        .route(
            "/api/v1/config/instance-identity",
            post(set_instance_identity),
        )
        .route("/api/v1/config/settings", patch(set_settings))
        .route("/api/v1/server/tailscale-mode", post(set_tailscale_mode))
        .route(
            "/api/v1/config/raw",
            // A config.toml is a few KB; 256 KB is generous, and the cap stops a client from
            // streaming a multi-MB body the engine thread would then parse and fsync.
            get(read_raw_config)
                .put(write_raw_config)
                .layer(axum::extract::DefaultBodyLimit::max(256 * 1024)),
        )
}

// ── Macros ───────────────────────────────────────────────────────────────────

#[derive(Deserialize)]
struct UpdateMacrosBody {
    /// The whole macro set, in order; `WireMacroEntry` is `{name, text, surface}`,
    /// matching the frontend's `MacroView`. The engine validates the set wholesale.
    entries: Vec<WireMacroEntry>,
    /// The bootstrap's `macros_version` the edit started from; absent, the save
    /// replaces whatever is there.
    #[serde(default)]
    version: Option<String>,
}

/// `PUT /api/v1/macros`: replace the whole list. `200 {"version"}` with the
/// version the list is at now, for the editor's next save.
async fn update_macros(
    State(state): State<AppState>,
    headers: HeaderMap,
    DuxJson(body): DuxJson<UpdateMacrosBody>,
) -> Response {
    save_whole_set(
        &state,
        &headers,
        WireCommand::UpdateMacros {
            entries: body.entries,
            version: body.version,
        },
    )
    .await
}

#[derive(Deserialize)]
struct SetMacroBody {
    text: String,
    /// `agent` | `terminal` | `both`.
    surface: String,
}

/// `PUT /api/v1/macros/{name}`: add the macro, or replace it in place. The
/// command line's `macros add`; the rest of the list is untouched.
async fn set_macro(
    State(state): State<AppState>,
    Path(name): Path<String>,
    DuxQuery(operation): DuxQuery<OperationQuery>,
    headers: HeaderMap,
    DuxJson(body): DuxJson<SetMacroBody>,
) -> Response {
    change_one_entry(
        &state,
        &headers,
        &operation,
        WireCommand::SetMacro {
            name,
            text: body.text,
            surface: body.surface,
        },
        OperationKind::MacroSet,
    )
    .await
}

/// `DELETE /api/v1/macros/{name}`: remove one macro; `404` when there is none.
async fn remove_macro(
    State(state): State<AppState>,
    Path(name): Path<String>,
    DuxQuery(operation): DuxQuery<OperationQuery>,
    headers: HeaderMap,
) -> Response {
    change_one_entry(
        &state,
        &headers,
        &operation,
        WireCommand::RemoveMacro { name },
        OperationKind::MacroRemove,
    )
    .await
}

// ── Global env ─────────────────────────────────────────────────────────────────

#[derive(Deserialize)]
struct GlobalEnvBody {
    /// The whole workspace-wide env map (replace-wholesale).
    env: BTreeMap<String, String>,
    /// The bootstrap's `global_env_version` the edit started from, with the
    /// same meaning as the macro list's.
    #[serde(default)]
    version: Option<String>,
}

/// `PUT /api/v1/global-env`: replace the whole table. Answers as
/// `PUT /api/v1/macros` does, and refuses a variable the set adds or changes
/// that dux will not take as `400 invalid` naming `env`; a variable sent back
/// as `config.toml` holds it, or one the set drops, is never refused for what
/// it is.
async fn persist_global_env(
    State(state): State<AppState>,
    headers: HeaderMap,
    DuxJson(body): DuxJson<GlobalEnvBody>,
) -> Response {
    save_whole_set(
        &state,
        &headers,
        WireCommand::PersistGlobalEnv {
            env: body.env,
            version: body.version,
        },
    )
    .await
}

#[derive(Deserialize)]
struct SetGlobalEnvVarBody {
    value: String,
}

/// `PUT /api/v1/global-env/{name}`: set one variable. The value is never
/// echoed in the answer or in any status.
async fn set_global_env_var(
    State(state): State<AppState>,
    Path(name): Path<String>,
    DuxQuery(operation): DuxQuery<OperationQuery>,
    headers: HeaderMap,
    DuxJson(body): DuxJson<SetGlobalEnvVarBody>,
) -> Response {
    change_one_entry(
        &state,
        &headers,
        &operation,
        WireCommand::SetGlobalEnvVar {
            name,
            value: body.value,
        },
        OperationKind::EnvSet,
    )
    .await
}

/// `DELETE /api/v1/global-env/{name}`: remove one variable; `404` when there
/// is none.
async fn remove_global_env_var(
    State(state): State<AppState>,
    Path(name): Path<String>,
    DuxQuery(operation): DuxQuery<OperationQuery>,
    headers: HeaderMap,
) -> Response {
    change_one_entry(
        &state,
        &headers,
        &operation,
        WireCommand::RemoveGlobalEnvVar { name },
        OperationKind::EnvRemove,
    )
    .await
}

/// The version a set is at after a change, as both kinds of save answer it.
#[derive(Serialize)]
struct SetVersion {
    #[serde(skip_serializing_if = "Option::is_none")]
    version: Option<String>,
}

/// A set's answer: `200 {"version"}`, or, while its `config.toml` write still
/// runs, [`still_writing`]'s.
fn set_answer(state: &AppState, outcome: dux_core::wire::WireCommandOutcome) -> Response {
    if outcome.still_writing {
        return still_writing(
            state.engine.operations(),
            outcome.still_writing_key.as_deref(),
        );
    }
    Json(SetVersion {
        version: outcome.version,
    })
    .into_response()
}

/// `202` with the record that follows a change's `config.toml` write still
/// running, which `key` names; [`crate::answer::accepted_without_record`] when
/// there is no such record.
fn still_writing(operations: &dux_core::operations::Operations, key: Option<&str>) -> Response {
    operation_accepted(
        key.and_then(|key| operations.peek(key, std::time::Instant::now()))
            .as_ref(),
    )
}

/// Run a whole-set save: [`set_answer`]'s answer, or [`refusal`]'s.
async fn save_whole_set(state: &AppState, headers: &HeaderMap, cmd: WireCommand) -> Response {
    match state
        .engine
        .apply_wire_scoped(cmd, scope_from_headers(headers, &state.connections))
        .await
    {
        Ok(outcome) if outcome.not_made.is_some() => error_outcome(outcome),
        Ok(outcome) => set_answer(state, outcome),
        Err(e) => refusal(e),
    }
}

/// Run a one-entry change. A followed change's record ends with its
/// `config.toml` write, which may outlast the call.
async fn change_one_entry(
    state: &AppState,
    headers: &HeaderMap,
    operation: &OperationQuery,
    cmd: WireCommand,
    kind: OperationKind,
) -> Response {
    let scope = scope_from_headers(headers, &state.connections);
    if operation.asked() {
        return match state.engine.apply_wire_asked(cmd, scope, kind).await {
            Ok(outcome) if outcome.not_made.is_some() => error_outcome(outcome),
            Ok(outcome) => operation_accepted(outcome.operation.as_deref()),
            Err(e) => refusal(e),
        };
    }
    match state.engine.apply_wire_recorded(cmd, scope, kind).await {
        Ok(outcome) if outcome.not_made.is_some() => error_outcome(outcome),
        Ok(outcome) => set_answer(state, outcome),
        Err(e) => refusal(e),
    }
}

// ── Config-file listings ─────────────────────────────────────────────────────

/// Build a listing from this dux's own `config.toml` on a blocking thread; a file
/// that cannot be read is a `500` with the reason.
async fn config_listing<T: Serialize + Send + 'static>(
    state: &AppState,
    build: impl FnOnce(&dux_core::config::DuxPaths) -> Result<T, dux_core::status_text::StatusText>
    + Send
    + 'static,
) -> Response {
    let paths = state.engine.paths();
    match tokio::task::spawn_blocking(move || build(&paths)).await {
        Ok(Ok(listing)) => Json(listing).into_response(),
        Ok(Err(error)) => {
            crate::answer::Answer::status_text(dux_core::answer::Reason::Failed, error)
                .into_response()
        }
        Err(error) => crate::answer::task_failed("read config.toml", &error).into_response(),
    }
}

/// `GET /api/v1/providers`: every configured provider in the running dux, with
/// shipped values for built-ins, current usage, and the save version token.
async fn get_providers(State(state): State<AppState>) -> Response {
    match state.engine.providers().await {
        Ok(view) => Json(view).into_response(),
        Err(unanswered) => unanswered.into_response(),
    }
}

#[derive(Deserialize)]
struct SaveProvidersBody {
    providers: Vec<WireProviderEntry>,
    #[serde(default)]
    default_provider: Option<String>,
    #[serde(default)]
    version: Option<String>,
}

#[derive(Serialize)]
struct SaveProvidersReply {
    #[serde(skip_serializing_if = "Option::is_none")]
    version: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    default_provider: Option<String>,
    message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    segments: Option<Vec<dux_core::prose::ProseSegment>>,
}

/// `PUT /api/v1/providers`: replace the whole provider set in one validated save. A save
/// the engine never answered, or never received, states so in the reply's headers.
async fn save_providers(
    State(state): State<AppState>,
    headers: HeaderMap,
    DuxJson(body): DuxJson<SaveProvidersBody>,
) -> Response {
    match state
        .engine
        .apply_wire_scoped(
            WireCommand::SaveProviders {
                providers: body.providers,
                default_provider: body.default_provider,
                version: body.version,
            },
            scope_from_headers(&headers, &state.connections),
        )
        .await
    {
        Ok(outcome) if outcome.not_made.is_some() => error_outcome(outcome),
        Ok(outcome) => {
            if outcome.still_writing {
                return still_writing(
                    state.engine.operations(),
                    outcome.still_writing_key.as_deref(),
                );
            }
            let (message, segments) = match outcome.status {
                Some(status) => (status.message, status.segments),
                None => ("Saved provider settings.".to_string(), None),
            };
            Json(SaveProvidersReply {
                version: outcome.version,
                default_provider: outcome.default_provider,
                message,
                segments,
            })
            .into_response()
        }
        Err(failure) => refusal(failure),
    }
}

/// `GET /api/v1/config/providers`: every provider, dux's own included, as
/// `dux providers ls` lists them.
async fn list_providers(State(state): State<AppState>) -> Response {
    config_listing(&state, |paths| {
        dux_core::config_resources::read(&paths.config_path)
            .map(|file| dux_core::config_resources::providers(&file))
            .map_err(dux_core::status_text::StatusText::plain)
    })
    .await
}

/// `GET /api/v1/config/keys`: every action the terminal UI binds, with its
/// keys, as `dux keys ls` lists them.
async fn list_keys(State(state): State<AppState>) -> Response {
    config_listing(&state, |paths| {
        let file = dux_core::config_resources::read(&paths.config_path)
            .map_err(dux_core::status_text::StatusText::plain)?;
        dux_core::config_resources::keys(&file.raw).map_err(dux_core::status_text::StatusText::from)
    })
    .await
}

/// `GET /api/v1/config/themes`: the themes the terminal UI's picker offers,
/// in its order, as `dux themes ls` lists them.
async fn list_themes(State(state): State<AppState>) -> Response {
    config_listing(&state, |paths| {
        let file = dux_core::config_resources::read(&paths.config_path)
            .map_err(dux_core::status_text::StatusText::plain)?;
        Ok(dux_core::config_resources::themes(
            paths,
            &file.config.ui.theme,
        ))
    })
    .await
}

// ── Changes pane ───────────────────────────────────────────────────────────────

#[derive(Deserialize)]
struct ChangesPaneBody {
    visible: bool,
}

async fn set_changes_pane(
    State(state): State<AppState>,
    headers: HeaderMap,
    DuxJson(body): DuxJson<ChangesPaneBody>,
) -> Response {
    dispatch(
        &state,
        &headers,
        WireCommand::SetChangesPaneVisible {
            visible: body.visible,
        },
    )
    .await
}

// ── Reload ─────────────────────────────────────────────────────────────────────

/// `POST /api/v1/config/reload`, no body needed: a `202` whose record ends when the reload's
/// owner says how it went, followed (`?operation=1`) or not.
async fn reload_config(
    State(state): State<AppState>,
    DuxQuery(operation): DuxQuery<OperationQuery>,
    headers: HeaderMap,
) -> Response {
    let scope = scope_from_headers(&headers, &state.connections);
    let command = WireCommand::ReloadConfig {};
    let kind = OperationKind::ConfigReload;
    let outcome = if operation.asked() {
        state.engine.apply_wire_asked(command, scope, kind).await
    } else {
        state.engine.apply_wire_recorded(command, scope, kind).await
    };
    match outcome {
        Ok(outcome) if outcome.not_made.is_some() => error_outcome(outcome),
        Ok(outcome) => operation_accepted(outcome.operation.as_deref()),
        Err(e) => refusal(e),
    }
}

// Each preference toggle below is a parameterless POST: the server owns the
// current value and flips it, so two surfaces never disagree about the next state.

/// `POST /api/v1/defaults/toggle-randomized-pet-name`. Flip the random pet-name
/// default (`defaults.enable_randomized_pet_name_by_default`).
async fn toggle_randomized_pet_name_default(
    State(state): State<AppState>,
    headers: HeaderMap,
) -> Response {
    dispatch(
        &state,
        &headers,
        WireCommand::ToggleRandomizedPetNameDefault {},
    )
    .await
}

/// `POST /api/v1/ui/toggle-pr-banner-position`. Swap the PR banner between the
/// top and bottom of the agent pane (`ui.pr_banner_position`).
async fn toggle_pr_banner_position(State(state): State<AppState>, headers: HeaderMap) -> Response {
    dispatch(&state, &headers, WireCommand::TogglePrBannerPosition {}).await
}

#[derive(Deserialize)]
struct AgentSortBody {
    sort: String,
}

/// `POST /api/v1/ui/agent-sort`. Set the web agent-list sort mode (`ui.agent_sort`)
/// to an explicit value: `200`, or with `?operation=1` a `202` whose record says what
/// the engine did. An unknown mode is `400 invalid` naming `sort`, followed or not.
async fn set_agent_sort(
    State(state): State<AppState>,
    DuxQuery(operation): DuxQuery<OperationQuery>,
    headers: HeaderMap,
    DuxJson(body): DuxJson<AgentSortBody>,
) -> Response {
    let command = WireCommand::SetAgentSort { sort: body.sort };
    if !operation.asked() {
        return dispatch(&state, &headers, command).await;
    }
    let scope = scope_from_headers(&headers, &state.connections);
    match state
        .engine
        .apply_wire_asked(command, scope, OperationKind::SidebarSort)
        .await
    {
        Ok(outcome) => operation_accepted(outcome.operation.as_deref()),
        Err(e) => refusal(e),
    }
}

/// `POST /api/v1/ui/toggle-github-integration`. Flip GitHub PR integration
/// (`ui.github_integration`) and its engine-side PR-sync side effects, answered as
/// [`dispatch`] answers; a write that failed is `500 failed` and leaves the switch as it was.
async fn toggle_github_integration(State(state): State<AppState>, headers: HeaderMap) -> Response {
    dispatch(&state, &headers, WireCommand::ToggleGithubIntegration {}).await
}

/// `POST /api/v1/github/recheck`. Ask `gh` again right now; it writes no config and
/// answers as [`dispatch`] does, `200` with no record once asked, while a change in availability separately nudges clients.
async fn recheck_github(State(state): State<AppState>, headers: HeaderMap) -> Response {
    dispatch(&state, &headers, WireCommand::RecheckGithub {}).await
}

/// `POST /api/v1/ui/toggle-copy-on-select`. Flip whether selecting text in the
/// web terminal auto-copies it (`ui.copy_on_select`).
async fn toggle_copy_on_select(State(state): State<AppState>, headers: HeaderMap) -> Response {
    dispatch(&state, &headers, WireCommand::ToggleCopyOnSelect {}).await
}

/// `POST /api/v1/ui/toggle-always-show-tab-strip`. Flip whether the agent tab
/// strip is always shown, even with a single tab (`ui.always_show_tab_strip`).
async fn toggle_always_show_tab_strip(
    State(state): State<AppState>,
    headers: HeaderMap,
) -> Response {
    dispatch(&state, &headers, WireCommand::ToggleAlwaysShowTabStrip {}).await
}

/// `POST /api/v1/ui/toggle-hide-finished-pull-requests`. Flip whether finished pull
/// requests step aside while their agent shows a live one (`ui.hide_finished_pull_requests`).
async fn toggle_hide_finished_pull_requests(
    State(state): State<AppState>,
    headers: HeaderMap,
) -> Response {
    dispatch(
        &state,
        &headers,
        WireCommand::ToggleHideFinishedPullRequests {},
    )
    .await
}

// ── Instance identity (customize-webapp dialog) ──────────────────────────────

/// The instance identity body. Both fields are `#[serde(default)]`, so a single-field
/// body or an empty one deserializes; the handler only touches the fields present.
#[derive(Deserialize, Default)]
struct InstanceIdentityBody {
    #[serde(default)]
    title: Option<String>,
    #[serde(default)]
    favicon: Option<String>,
}

/// `POST /api/v1/config/instance-identity`. Persist this instance's browser tab title
/// and favicon color: a bare `200`, or `400 invalid` naming `favicon` for an unknown color.
async fn set_instance_identity(
    State(state): State<AppState>,
    headers: HeaderMap,
    DuxJson(body): DuxJson<InstanceIdentityBody>,
) -> Response {
    dispatch(
        &state,
        &headers,
        WireCommand::SetInstanceIdentity {
            title: body.title,
            favicon: body.favicon,
        },
    )
    .await
}

// The settings-PATCH body nests typed sub-structs by config section, each with
// `Option<T>` fields: a flat map could enforce neither per-field types nor unknown-key rejection.

/// The `[ui]` half of a settings-PATCH body: every field optional, unknown fields
/// rejected (400), so a client typo or field-set drift surfaces instead of silently no-opping.
#[derive(Deserialize, Default)]
#[serde(default, deny_unknown_fields)]
struct UiSettingsPatch {
    copy_on_select: Option<bool>,
    drag_selects_text: Option<bool>,
    compose_bar: Option<String>,
    mobile_accessory_bar: Option<bool>,
    /// Whether the agent upload directory keeps a self-ignoring `.gitignore`; its
    /// companion `upload_directory` is not settable here, since the web has no directory picker.
    upload_write_gitignore: Option<bool>,
    /// How many characters a text paste onto an agent pane may run to before the web
    /// saves it as a file and pastes the path; out-of-range values are clamped engine-side.
    upload_pasted_text_chars: Option<usize>,
    auto_reopen_agents: Option<bool>,
    show_changes_pane: Option<bool>,
    always_show_tab_strip: Option<bool>,
    hide_finished_pull_requests: Option<bool>,
    tab_reaches_agent: Option<bool>,
    /// Whether the TUI asks its host terminal for extended keys (`auto`, `on` or `off`).
    /// TUI-only, carried so the Preferences dialog can change it; the engine refuses unknown values.
    extended_keys: Option<String>,
    /// Whether the TUI draws its icons from a Nerd Font. TUI-only, carried so
    /// the Preferences dialog can change it from a browser.
    nerd_font_icons: Option<bool>,
    status_clear_seconds: Option<u16>,
    attention_grace_seconds: Option<u64>,
    hint_toast_limit: Option<u32>,
    attention_indicator: Option<bool>,
    attention_on_bell: Option<bool>,
    pr_banner_position: Option<String>,
    /// Suppresses the AUTOMATIC first-run welcome screen only; the app menu's
    /// on-demand entry still opens it.
    disable_automated_welcome_screen: Option<bool>,
    /// Suppresses the AUTOMATIC what's-new screen only; the app menu's on-demand
    /// entry still opens it.
    disable_release_notes: Option<bool>,
    /// A font name installed on the viewing device, placed ahead of dux's bundled web
    /// terminal font stack; an empty string means the bundled stack only, web UI only.
    terminal_font_family: Option<String>,
    /// The web terminal's font size in pixels; out-of-range values are normalized
    /// engine-side, not rejected here.
    terminal_font_size: Option<u16>,
}

/// The `[capabilities]` half of a settings-PATCH body. Same optional/
/// unknown-field-rejecting shape as [`UiSettingsPatch`].
#[derive(Deserialize, Default)]
#[serde(default, deny_unknown_fields)]
struct CapabilitiesSettingsPatch {
    web_notifications: Option<bool>,
    hyperlinks: Option<bool>,
}

/// The `[defaults]` half of a settings-PATCH body, shaped like [`UiSettingsPatch`]:
/// `provider` is the global default for new agents, validated against the provider list.
#[derive(Deserialize, Default)]
#[serde(default, deny_unknown_fields)]
struct DefaultsSettingsPatch {
    enable_randomized_pet_name_by_default: Option<bool>,
    provider: Option<String>,
}

/// `PATCH /api/v1/config/settings` body: every group and leaf optional. `title` and
/// `favicon` have their own route, and `ui.github_integration` its endpoint for PR sync.
#[derive(Deserialize, Default)]
#[serde(default, deny_unknown_fields)]
struct SettingsBody {
    ui: UiSettingsPatch,
    capabilities: CapabilitiesSettingsPatch,
    defaults: DefaultsSettingsPatch,
    /// Suppress this request's info status: top-level because it is not a settings field,
    /// and honored only for a patch confined to the accessory-bar field.
    quiet: bool,
}

/// `PATCH /api/v1/config/settings`. Set the Settings modal's fields in one request; an omitted
/// field is untouched, an empty body a no-op `200`, and a bad body or value `400 invalid`.
async fn set_settings(
    State(state): State<AppState>,
    headers: HeaderMap,
    DuxJson(body): DuxJson<SettingsBody>,
) -> Response {
    dispatch(
        &state,
        &headers,
        // The regrouping from the body's config-section groups onto the flat patch is real
        // work, so it stays hand-written: this is the contract boundary between HTTP and wire.
        WireCommand::SetSettings(SettingsPatch {
            copy_on_select: body.ui.copy_on_select,
            drag_selects_text: body.ui.drag_selects_text,
            compose_bar: body.ui.compose_bar,
            mobile_accessory_bar: body.ui.mobile_accessory_bar,
            upload_write_gitignore: body.ui.upload_write_gitignore,
            upload_pasted_text_chars: body.ui.upload_pasted_text_chars,
            auto_reopen_agents: body.ui.auto_reopen_agents,
            show_changes_pane: body.ui.show_changes_pane,
            web_notifications: body.capabilities.web_notifications,
            always_show_tab_strip: body.ui.always_show_tab_strip,
            hide_finished_pull_requests: body.ui.hide_finished_pull_requests,
            tab_reaches_agent: body.ui.tab_reaches_agent,
            extended_keys: body.ui.extended_keys,
            nerd_font_icons: body.ui.nerd_font_icons,
            status_clear_seconds: body.ui.status_clear_seconds,
            attention_grace_seconds: body.ui.attention_grace_seconds,
            hint_toast_limit: body.ui.hint_toast_limit,
            attention_indicator: body.ui.attention_indicator,
            attention_on_bell: body.ui.attention_on_bell,
            pr_banner_position: body.ui.pr_banner_position,
            hyperlinks: body.capabilities.hyperlinks,
            enable_randomized_pet_name_by_default: body
                .defaults
                .enable_randomized_pet_name_by_default,
            default_provider: body.defaults.provider,
            disable_automated_welcome_screen: body.ui.disable_automated_welcome_screen,
            disable_release_notes: body.ui.disable_release_notes,
            terminal_font_family: body.ui.terminal_font_family,
            terminal_font_size: body.ui.terminal_font_size,
            quiet: body.quiet,
        }),
    )
    .await
}

// ── Raw config editor (Monaco) ───────────────────────────────────────────────

#[derive(Serialize)]
struct RawConfigBody {
    /// The raw `config.toml` text, verbatim from disk (or the plain render of the
    /// running config when no file exists yet).
    content: String,
    /// Proof of what was read, which the save must send back: the save is
    /// refused when the file changed since.
    token: String,
}

#[derive(Deserialize)]
struct WriteRawConfigBody {
    content: String,
    /// The token the read handed out. A save without one is refused.
    #[serde(default)]
    token: Option<String>,
}

/// `GET /api/v1/config/raw`. Return the raw `config.toml` text for the editor; a read
/// failure is a `500` and a missing engine a `503`, so the editor surfaces an error
/// instead of blank content.
async fn read_raw_config(State(state): State<AppState>) -> Response {
    match state.engine.read_raw_config().await {
        Ok(raw) => Json(RawConfigBody {
            content: raw.content,
            token: raw.token,
        })
        .into_response(),
        Err(crate::engine_actor::NotDone::Said(why)) => crate::answer::Answer::prose(
            dux_core::answer::Reason::Failed,
            dux_core::prose::Prose::new()
                .text("dux could not read ")
                .name("config.toml")
                .text(format!(
                    ": {why}. Check that the file can be read, then open the editor again."
                )),
        )
        .into_response(),
        Err(crate::engine_actor::NotDone::NotSent) => crate::answer::not_sent().into_response(),
        Err(crate::engine_actor::NotDone::NoAnswer) => {
            crate::answer::no_answer_to_question().into_response()
        }
    }
}

/// `PUT /api/v1/config/raw`. Write the raw `config.toml` verbatim over the file the editor
/// read; persists, then reload applies. A file that changed since is `409 changed`/`config-file`,
/// no token `400 invalid`, an edit dux will not make `422 refused`, another write holding the
/// file's lock throughout `409 in-the-way`, a failed write `500 failed`.
async fn write_raw_config(
    State(state): State<AppState>,
    DuxJson(body): DuxJson<WriteRawConfigBody>,
) -> Response {
    use crate::answer::Answer;
    use crate::engine_actor::RawWriteError;
    use dux_core::answer::{Reason, Subject};
    match state
        .engine
        .write_raw_config(body.content, body.token)
        .await
    {
        Ok(()) => StatusCode::OK.into_response(),
        Err(RawWriteError::Changed(message)) => Answer::new(Reason::Changed, message)
            .subject(Subject::ConfigFile)
            .into_response(),
        Err(RawWriteError::NoToken(message)) => Answer::new(Reason::Invalid, message)
            .field("token")
            .into_response(),
        Err(RawWriteError::Refused(message)) => {
            Answer::new(Reason::Refused, message).into_response()
        }
        Err(RawWriteError::InTheWay) => Answer::prose(
            Reason::InTheWay,
            crate::engine_actor::raw_config_lock_held(),
        )
        .into_response(),
        Err(RawWriteError::NotWritten(why)) => {
            let why = why.trim_end_matches('.');
            Answer::prose(
                Reason::Failed,
                dux_core::prose::Prose::new()
                    .text("dux could not write ")
                    .name("config.toml")
                    .text(format!(
                        ": {why}. Nothing was saved; check that the file and its folder can be \
                         written, then save again."
                    )),
            )
            .into_response()
        }
        Err(RawWriteError::WriterEnded) => Answer::prose(
            Reason::Failed,
            crate::engine_actor::raw_config_writer_ended(),
        )
        .into_response(),
        Err(RawWriteError::NotSent) => crate::answer::not_sent().into_response(),
        Err(RawWriteError::NoAnswer) => crate::answer::no_answer().into_response(),
    }
}

// ── The live Tailscale mode ─────────────────────────────────────────────────

#[derive(Deserialize)]
struct TailscaleModeBody {
    /// One of `auto` | `yes` | `no`. Validated by the engine, which refuses
    /// anything else rather than degrading it.
    mode: String,
}

/// What the mode change did, for the browser to raise as a toast. The sentence travels
/// rather than being rebuilt client-side, since a second copy in TypeScript would drift.
#[derive(Serialize)]
struct TailscaleModeReply {
    /// The mode that was saved, canonicalized.
    mode: String,
    /// Whether the sentence is a warning rather than plain information.
    warning: bool,
    message: String,
    /// The parts `message` was built from, in the browser's `Prose` shape, so
    /// the toast it raises draws the address as a chip. Absent for a plain one.
    #[serde(skip_serializing_if = "Option::is_none")]
    segments: Option<Vec<dux_core::prose::ProseSegment>>,
}

/// `POST /api/v1/server/tailscale-mode`. Save `[server] tailscale`, then apply it to the
/// listener; a browser choosing `no` on the Tailscale leg gets its reply before the unbind.
/// A mode saved that the listener could not follow is `500 failed` with `x-dux-done: mode`.
async fn set_tailscale_mode(
    State(state): State<AppState>,
    headers: HeaderMap,
    DuxJson(body): DuxJson<TailscaleModeBody>,
) -> Response {
    if let Err(e) = state
        .engine
        .apply_wire_scoped(
            WireCommand::SetTailscaleMode {
                mode: body.mode.clone(),
            },
            scope_from_headers(&headers, &state.connections),
        )
        .await
    {
        return refusal(e);
    }
    // Parsing again rather than threading the engine's answer back: the engine has already
    // refused anything outside the tri-state, so this cannot fail and keeps `mode` canonical.
    let mode = dux_core::config::TailscaleMode::parse(&body.mode).unwrap_or_default();
    let outcome = match state.tailscale_mode.as_ref() {
        Some(control) => control.set_mode(mode).await,
        None => dux_core::config::TailscaleModeOutcome::NotServing,
    };
    let report = outcome.report(mode);
    let (message, segments) = report.message.into_parts();
    if outcome.failed() {
        let answer = crate::answer::Answer::new(dux_core::answer::Reason::Failed, message);
        return match segments {
            Some(segments) => answer.segments(segments),
            None => answer,
        }
        .done([dux_core::answer::DonePart::Mode])
        .into_response();
    }
    Json(TailscaleModeReply {
        mode: mode.as_str().to_string(),
        warning: report.warning,
        message,
        segments,
    })
    .into_response()
}

// ── Shared dispatch ─────────────────────────────────────────────────────────────

/// Dispatch a config-mutating wire command, scoping its status toasts to the
/// originating connection: `200 OK` on success, `202` with the record of its `config.toml`
/// write while that is still running, and otherwise the refusal by its reason.
async fn dispatch(state: &AppState, headers: &HeaderMap, cmd: WireCommand) -> Response {
    match state
        .engine
        .apply_wire_scoped(cmd, scope_from_headers(headers, &state.connections))
        .await
    {
        Ok(outcome) if outcome.still_writing => still_writing(
            state.engine.operations(),
            outcome.still_writing_key.as_deref(),
        ),
        Ok(outcome) if outcome.not_made.is_some() => error_outcome(outcome),
        Ok(_) => StatusCode::OK.into_response(),
        Err(e) => refusal(e),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::http::Request;
    use tower::ServiceExt;

    use crate::test_support::router_no_auth;
    use dux_core::test_scratch::ScratchDir;

    /// A provider save that failed after part of it was saved answers with the
    /// half-saved statement and the record a program reads it by, not a bare 500.
    #[tokio::test]
    async fn a_partly_saved_provider_save_names_its_record() {
        let refusal = refusal(crate::engine_actor::WireFailure::Refused(
            crate::engine_actor::WireError::of(&anyhow::Error::new(dux_core::wire::PartlySaved {
                message: "Could not save provider settings.".to_string(),
                record: "op-9".to_string(),
            })),
        ));
        assert_eq!(refusal.status(), StatusCode::INTERNAL_SERVER_ERROR);
        let header = |name: &str| {
            refusal
                .headers()
                .get(name)
                .and_then(|value| value.to_str().ok())
                .map(str::to_string)
        };
        assert_eq!(
            header(dux_core::answer::REASON_HEADER).as_deref(),
            Some("half-saved")
        );
        assert_eq!(
            header(dux_core::client::stated::OPERATION_HEADER).as_deref(),
            Some("op-9")
        );
        let body = axum::body::to_bytes(refusal.into_body(), 1024)
            .await
            .unwrap();
        let body: serde_json::Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(
            body,
            serde_json::json!({
                "error": "half-saved",
                "message": "Could not save provider settings.",
            })
        );
    }

    /// The reason and the field an answer names in its headers.
    fn reason_and_field(resp: &Response) -> (Option<&str>, Option<&str>) {
        let header = |name: &str| {
            resp.headers()
                .get(name)
                .map(|value| value.to_str().unwrap())
        };
        (
            header(dux_core::answer::REASON_HEADER),
            header(dux_core::client::stated::FIELD_HEADER),
        )
    }

    fn json_req(method: &str, uri: &str, body: &str) -> Request<axum::body::Body> {
        Request::builder()
            .method(method)
            .uri(uri)
            .header("content-type", "application/json")
            .body(axum::body::Body::from(body.to_string()))
            .unwrap()
    }

    #[tokio::test]
    async fn the_config_listings_read_this_duxs_own_file_in_the_pickers_order() {
        let (tmp, app) = router_no_auth();
        std::fs::create_dir_all(tmp.path().join("themes")).unwrap();
        std::fs::write(tmp.path().join("themes/alpha.toml"), "").unwrap();
        std::fs::write(
            tmp.path().join("config.toml"),
            "[ui]\ntheme = \"alpha\"\n\n[providers.mytool]\ncommand = \"my-cli\"\n",
        )
        .unwrap();
        let get = |uri: &'static str| {
            let app = app.clone();
            async move {
                let resp = app
                    .oneshot(
                        Request::builder()
                            .uri(uri)
                            .body(axum::body::Body::empty())
                            .unwrap(),
                    )
                    .await
                    .unwrap();
                assert_eq!(resp.status(), StatusCode::OK, "{uri}");
                let body = axum::body::to_bytes(resp.into_body(), 1024 * 1024)
                    .await
                    .unwrap();
                serde_json::from_slice::<serde_json::Value>(&body).unwrap()
            }
        };
        let themes = get("/api/v1/config/themes").await;
        assert_eq!(
            themes.as_array().unwrap()[..3],
            [
                serde_json::json!({"name": "dux_dark", "source": "bundled", "current": false}),
                serde_json::json!({"name": "alpha", "source": "user", "current": true}),
                serde_json::json!({"name": "ayu_dark", "source": "opaline", "current": false}),
            ]
        );
        let providers = get("/api/v1/config/providers").await;
        assert_eq!(providers[0]["name"], "mytool");
        assert_eq!(providers[0]["source"], "yours");
        assert_eq!(providers[0]["settings"]["command"], "my-cli");
        assert_eq!(providers[1]["name"], "claude");
        assert_eq!(providers[1]["source"], "built in");

        std::fs::write(tmp.path().join("config.toml"), "this = = not toml\n").unwrap();
        for uri in [
            "/api/v1/config/providers",
            "/api/v1/config/keys",
            "/api/v1/config/themes",
        ] {
            let resp = app
                .clone()
                .oneshot(
                    Request::builder()
                        .uri(uri)
                        .body(axum::body::Body::empty())
                        .unwrap(),
                )
                .await
                .unwrap();
            assert_eq!(resp.status(), StatusCode::INTERNAL_SERVER_ERROR, "{uri}");
            assert_eq!(reason_and_field(&resp), (Some("failed"), None), "{uri}");
        }
    }

    /// Followed, the sort answers a record that says what the engine did; a
    /// mode the engine does not know is a malformed request, followed or not.
    #[tokio::test]
    async fn a_followed_sort_answers_what_the_engine_did() {
        let (_tmp, app) = router_no_auth();
        let sort = |uri: &'static str, mode: &'static str| {
            let app = app.clone();
            async move {
                let resp = app
                    .oneshot(json_req("POST", uri, &format!(r#"{{"sort":"{mode}"}}"#)))
                    .await
                    .unwrap();
                let status = resp.status();
                let header = |name: &str| {
                    resp.headers()
                        .get(name)
                        .and_then(|value| value.to_str().ok())
                        .map(str::to_string)
                };
                let stated = (
                    header(dux_core::answer::REASON_HEADER),
                    header(dux_core::client::stated::FIELD_HEADER),
                );
                let body = axum::body::to_bytes(resp.into_body(), 64 * 1024)
                    .await
                    .unwrap();
                (status, stated, String::from_utf8_lossy(&body).into_owned())
            }
        };

        let (status, operation, stated, record) = accepted(
            &app,
            json_req(
                "POST",
                "/api/v1/ui/agent-sort?operation=1",
                r#"{"sort":"manual"}"#,
            ),
        )
        .await;
        assert_eq!(status, StatusCode::ACCEPTED, "{record}");
        assert!(!stated, "{record}");
        assert_eq!(record["kind"], "sidebar.sort", "{record}");
        assert_eq!(record["state"], "succeeded", "{record}");
        assert_eq!(
            operation.as_deref(),
            record["id"].as_str(),
            "the record is named as every followed config change names it"
        );

        for uri in ["/api/v1/ui/agent-sort?operation=1", "/api/v1/ui/agent-sort"] {
            let (status, stated, body) = sort(uri, "mystery").await;
            assert_eq!(status, StatusCode::BAD_REQUEST, "{uri}: {body}");
            assert_eq!(
                stated,
                (Some("invalid".to_string()), Some("sort".to_string())),
                "{uri}"
            );
            let refusal: serde_json::Value = serde_json::from_str(&body).unwrap();
            assert!(
                refusal["message"]
                    .as_str()
                    .unwrap()
                    .starts_with("Unknown agent sort \"mystery\"."),
                "{uri}: {refusal}"
            );
        }
    }

    /// Removing a macro or a global variable that is not there answers that it
    /// is not there, naming which kind of thing, with the engine's sentence.
    #[tokio::test]
    async fn removing_an_entry_that_is_not_there_names_its_kind() {
        let (_tmp, app) = router_no_auth();
        for (uri, subject, message) in [
            ("/api/v1/macros/nope", "macro", "unknown macro \"nope\""),
            (
                "/api/v1/global-env/NOPE",
                "env-var",
                "unknown global environment variable \"NOPE\"",
            ),
        ] {
            let resp = app
                .clone()
                .oneshot(json_req("DELETE", uri, ""))
                .await
                .unwrap();
            assert_eq!(resp.status(), StatusCode::NOT_FOUND, "{uri}");
            assert_eq!(
                resp.headers()[dux_core::answer::REASON_HEADER],
                "unknown",
                "{uri}"
            );
            assert_eq!(
                resp.headers()[dux_core::answer::SUBJECT_HEADER],
                subject,
                "{uri}"
            );
            let bytes = axum::body::to_bytes(resp.into_body(), 64 * 1024)
                .await
                .unwrap();
            let body: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
            assert_eq!(body["message"], message, "{uri}");
        }
    }

    #[tokio::test]
    async fn setting_the_tailscale_mode_saves_it_and_says_it_applies_when_a_listener_starts() {
        // Nothing is serving behind a test router, which is the honest half of
        // the answer: the choice is saved, and the listener half happens later.
        let (_tmp, app) = router_no_auth();
        let resp = app
            .clone()
            .oneshot(json_req(
                "POST",
                "/api/v1/server/tailscale-mode",
                r#"{"mode":"no"}"#,
            ))
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        let body = axum::body::to_bytes(resp.into_body(), 64 * 1024)
            .await
            .unwrap();
        let reply: serde_json::Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(reply["mode"], "no");
        assert_eq!(reply["warning"], false);
        assert!(
            reply["message"]
                .as_str()
                .expect("a sentence")
                .contains("applies when a listener starts"),
            "{reply}"
        );

        // And the write really happened: the next bootstrap carries it.
        let boot = app
            .oneshot(
                Request::builder()
                    .method("GET")
                    .uri("/api/v1/bootstrap")
                    .body(axum::body::Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        let boot = axum::body::to_bytes(boot.into_body(), 1024 * 1024)
            .await
            .unwrap();
        let boot: serde_json::Value = serde_json::from_slice(&boot).unwrap();
        assert_eq!(boot["tailscale_mode"], "no");
        assert_eq!(
            boot["tailscale_forced_no"], false,
            "a test router is not a --no-tailscale run"
        );
    }

    /// A router with a serve behind its Tailscale route: a stub loop that
    /// records every mode it is asked for and answers each with `answer`. The
    /// real loop's decisions are covered where the loop lives; what a route test
    /// needs is that the request reaches the serve and its answer reaches the
    /// reply body.
    fn tailscale_router(
        answer: dux_core::config::TailscaleModeOutcome,
        no_tailscale: crate::serve_legs::NoTailscaleFlag,
    ) -> (
        dux_core::test_scratch::ScratchDir,
        axum::Router,
        std::sync::Arc<std::sync::Mutex<Vec<dux_core::config::TailscaleMode>>>,
    ) {
        let tmp = dux_core::test_scratch::ScratchDir::new();
        let handle = crate::test_support::test_engine_handle(&tmp);
        let (control, mut requests) = crate::serve_legs::TailscaleModeControl::new(
            tokio::runtime::Handle::current(),
            std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)),
            std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)),
        );
        let seen = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let recorder = std::sync::Arc::clone(&seen);
        tokio::spawn(async move {
            while let Some(request) = requests.recv().await {
                recorder.lock().expect("not poisoned").push(request.mode);
                let _ = request.reply.send(answer);
            }
        });
        let app = crate::server::build_app(
            handle,
            axum::Router::new(),
            crate::server::RouterParams::plain_http()
                .with_tailscale_mode_control(control, no_tailscale),
        );
        (tmp, app, seen)
    }

    async fn reply_of(app: axum::Router, mode: &str) -> serde_json::Value {
        let resp = app
            .oneshot(json_req(
                "POST",
                "/api/v1/server/tailscale-mode",
                &format!(r#"{{"mode":"{mode}"}}"#),
            ))
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        let body = axum::body::to_bytes(resp.into_body(), 64 * 1024)
            .await
            .unwrap();
        serde_json::from_slice(&body).unwrap()
    }

    /// A mode saved that the listener could not follow is dux's failure, with
    /// the mode named as done, since it was saved.
    #[tokio::test]
    async fn a_run_started_with_no_tailscale_answers_the_route_with_its_refusal() {
        // The flag outranks the config for as long as the run lasts, so the
        // reply has to say that AND that the choice is saved for the next one.
        let (_tmp, app, seen) = tailscale_router(
            dux_core::config::TailscaleModeOutcome::RefusedForcedNo,
            crate::serve_legs::NoTailscaleFlag::Given,
        );
        let resp = app
            .clone()
            .oneshot(json_req(
                "POST",
                "/api/v1/server/tailscale-mode",
                r#"{"mode":"yes"}"#,
            ))
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::INTERNAL_SERVER_ERROR);
        assert_eq!(resp.headers()[dux_core::answer::REASON_HEADER], "failed");
        assert_eq!(
            resp.headers()[dux_core::client::stated::DONE_HEADER],
            "mode"
        );
        let body = axum::body::to_bytes(resp.into_body(), 64 * 1024)
            .await
            .unwrap();
        let reply: serde_json::Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(reply["error"], "failed", "{reply}");
        let message = reply["message"].as_str().expect("a sentence");
        assert!(message.contains("--no-tailscale"), "{message}");
        assert!(
            message.contains("saved as \"yes\""),
            "the saved half is the other half of the answer: {message}"
        );
        assert_eq!(
            *seen.lock().expect("not poisoned"),
            vec![dux_core::config::TailscaleMode::Yes],
            "the serve is asked exactly once"
        );

        // The write still happened, and the bootstrap tells the browser why the
        // row it just saved cannot take effect yet.
        let boot = app
            .oneshot(
                Request::builder()
                    .method("GET")
                    .uri("/api/v1/bootstrap")
                    .body(axum::body::Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        let boot = axum::body::to_bytes(boot.into_body(), 1024 * 1024)
            .await
            .unwrap();
        let boot: serde_json::Value = serde_json::from_slice(&boot).unwrap();
        assert_eq!(boot["tailscale_mode"], "yes");
        assert_eq!(boot["tailscale_forced_no"], true);
    }

    #[tokio::test]
    async fn the_route_answers_with_what_the_serve_did_to_the_listener() {
        let leg: std::net::SocketAddr = "100.64.0.5:8080".parse().unwrap();
        let (_tmp, app, seen) = tailscale_router(
            dux_core::config::TailscaleModeOutcome::Applied { bound: Some(leg) },
            crate::serve_legs::NoTailscaleFlag::Absent,
        );

        let reply = reply_of(app, "yes").await;
        assert_eq!(reply["mode"], "yes");
        assert_eq!(reply["warning"], false, "{reply}");
        assert!(
            reply["message"]
                .as_str()
                .expect("a sentence")
                .contains("100.64.0.5:8080"),
            "the reply names the address the leg landed on: {reply}"
        );
        assert_eq!(
            *seen.lock().expect("not poisoned"),
            vec![dux_core::config::TailscaleMode::Yes]
        );
    }

    #[tokio::test]
    async fn a_tailscale_mode_outside_the_tri_state_is_refused() {
        let (_tmp, app) = router_no_auth();
        let resp = app
            .oneshot(json_req(
                "POST",
                "/api/v1/server/tailscale-mode",
                r#"{"mode":"maybe"}"#,
            ))
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::BAD_REQUEST);
        assert_eq!(
            resp.headers()[dux_core::client::stated::FIELD_HEADER],
            "mode"
        );
        let body = axum::body::to_bytes(resp.into_body(), 64 * 1024)
            .await
            .unwrap();
        let body: serde_json::Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(body["error"], "invalid", "{body}");
        let message = body["message"].as_str().unwrap_or_default().to_string();
        assert!(message.contains("maybe"), "{message}");
        assert!(
            message.contains("auto") && message.contains("yes") && message.contains("no"),
            "the refusal must list the valid values: {message}"
        );
    }

    /// Send `req` and answer its status and body, parsed as JSON when it is.
    async fn answer(
        app: &Router,
        req: Request<axum::body::Body>,
    ) -> (StatusCode, serde_json::Value) {
        let resp = app.clone().oneshot(req).await.unwrap();
        let status = resp.status();
        let bytes = axum::body::to_bytes(resp.into_body(), usize::MAX)
            .await
            .unwrap();
        let body = serde_json::from_slice(&bytes)
            .unwrap_or_else(|_| serde_json::Value::String(String::from_utf8_lossy(&bytes).into()));
        (status, body)
    }

    async fn bootstrap(app: &Router) -> serde_json::Value {
        let req = Request::builder()
            .uri("/api/v1/bootstrap")
            .body(axum::body::Body::empty())
            .unwrap();
        answer(app, req).await.1
    }

    #[tokio::test]
    async fn update_macros_accepts_a_valid_set() {
        let (_tmp, app) = router_no_auth();
        let (status, body) = answer(
            &app,
            json_req(
                "PUT",
                "/api/v1/macros",
                r#"{"entries":[{"name":"greet","text":"hi","surface":"agent"}]}"#,
            ),
        )
        .await;
        assert_eq!(status, StatusCode::OK);

        // The browser saves the list it read, and says which version that was.
        let read_at = bootstrap(&app).await["macros_version"].clone();
        assert_eq!(
            body["version"], read_at,
            "a save answers the version it left"
        );
        // The command line adds a macro in the meantime.
        let (status, _) = answer(
            &app,
            json_req(
                "PUT",
                "/api/v1/macros/deploy",
                r#"{"text":"ship it","surface":"terminal"}"#,
            ),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        let stale = serde_json::json!({
            "entries": [{"name": "greet", "text": "hello", "surface": "agent"}],
            "version": read_at,
        });
        let (status, body) =
            answer(&app, json_req("PUT", "/api/v1/macros", &stale.to_string())).await;
        assert_eq!(status, StatusCode::CONFLICT);
        assert_eq!(body["error"], "changed");
        let names: Vec<serde_json::Value> = bootstrap(&app).await["macros"]
            .as_array()
            .unwrap()
            .iter()
            .map(|m| m["name"].clone())
            .collect();
        assert_eq!(names, vec!["greet", "deploy"], "the added macro survives");
    }

    #[tokio::test]
    async fn update_macros_rejects_an_empty_name_with_400() {
        let (_tmp, app) = router_no_auth();
        let resp = app
            .oneshot(json_req(
                "PUT",
                "/api/v1/macros",
                r#"{"entries":[{"name":"","text":"hi","surface":"agent"}]}"#,
            ))
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::UNPROCESSABLE_ENTITY);
    }

    #[tokio::test]
    async fn persist_global_env_accepts_a_map() {
        let (_tmp, app) = router_no_auth();
        let (status, _) = answer(
            &app,
            json_req("PUT", "/api/v1/global-env", r#"{"env":{"FOO":"bar"}}"#),
        )
        .await;
        assert_eq!(status, StatusCode::OK);

        let read_at = bootstrap(&app).await["global_env_version"].clone();
        let (status, _) = answer(
            &app,
            json_req("PUT", "/api/v1/global-env/TOKEN", r#"{"value":"abc"}"#),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        let stale = serde_json::json!({"env": {"FOO": "baz"}, "version": read_at});
        let (status, body) = answer(
            &app,
            json_req("PUT", "/api/v1/global-env", &stale.to_string()),
        )
        .await;
        assert_eq!(status, StatusCode::CONFLICT);
        assert_eq!(body["error"], "changed");
        assert_eq!(
            bootstrap(&app).await["global_env"],
            serde_json::json!({"FOO": "bar", "TOKEN": "abc"})
        );
    }

    /// A whole-set save of the global environment is checked only for what it
    /// adds or changes: a variable `config.toml` already holds, sent back as
    /// it is, and one the set leaves out never refuse it.
    #[tokio::test]
    async fn a_global_env_save_checks_only_the_variables_it_adds_or_changes() {
        let tmp = ScratchDir::new();
        let mut engine = crate::test_support::unstarted_test_engine(tmp.path());
        for (name, value) in [("1BY_HAND", "x"), ("DROPPED-ONE", "$1"), ("OLD", "1")] {
            engine
                .config
                .env
                .insert(name.to_string(), value.to_string());
        }
        let handle = crate::test_support::spawn_test_engine(engine, &tmp);
        let app = crate::server::router(handle);
        let (status, body) = answer(
            &app,
            json_req(
                "PUT",
                "/api/v1/global-env",
                r#"{"env":{"1BY_HAND":"x","OLD":"2"}}"#,
            ),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(
            bootstrap(&app).await["global_env"],
            serde_json::json!({"1BY_HAND": "x", "OLD": "2"})
        );
        let (status, body) = answer(
            &app,
            json_req("PUT", "/api/v1/global-env", r#"{"env":{"1BY_HAND":"y"}}"#),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "a changed one is checked");
        assert_eq!(body["error"], "invalid", "{body}");
    }

    /// While a config reload is under way, a whole-set environment save that
    /// adds a variable dux will not take is refused at once, naming `env`,
    /// and one that only sends a stored variable back as it is goes through.
    #[tokio::test]
    async fn a_global_env_save_during_a_reload_is_checked_at_once() {
        let tmp = ScratchDir::new();
        let mut engine = crate::test_support::unstarted_test_engine(tmp.path());
        engine
            .config
            .env
            .insert("1BY_HAND".to_string(), "x".to_string());
        engine.reloading = true;
        let handle = crate::test_support::spawn_test_engine(engine, &tmp);
        let app = crate::server::router(handle);
        let resp = app
            .clone()
            .oneshot(json_req(
                "PUT",
                "/api/v1/global-env",
                r#"{"env":{"1BY_HAND":"x","2BAD":"y"}}"#,
            ))
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::BAD_REQUEST);
        assert_eq!(reason_and_field(&resp), (Some("invalid"), Some("env")));
        let (status, body) = answer(
            &app,
            json_req("PUT", "/api/v1/global-env", r#"{"env":{"1BY_HAND":"x"}}"#),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
    }

    /// A whole-set environment save that is both out of date and adds a
    /// variable dux will not take is refused for the variable.
    #[tokio::test]
    async fn a_stale_global_env_save_with_a_bad_variable_is_invalid() {
        let (_tmp, app) = router_no_auth();
        let resp = app
            .clone()
            .oneshot(json_req(
                "PUT",
                "/api/v1/global-env",
                r#"{"env":{"2BAD":"y"},"version":"not-the-version"}"#,
            ))
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::BAD_REQUEST);
        assert_eq!(reason_and_field(&resp), (Some("invalid"), Some("env")));
    }

    /// The per-entry routes change one macro or one variable, refuse what is
    /// not there, and answer an operation record when asked, finished inside
    /// the call.
    #[tokio::test]
    async fn the_per_entry_routes_change_one_entry_and_answer_an_operation_when_asked() {
        // A macro written by hand with spaces around its name: a change to
        // another macro leaves it exactly as it is.
        let tmp = dux_core::test_scratch::ScratchDir::new();
        let mut engine = crate::test_support::unstarted_test_engine(tmp.path());
        engine.config.macros.entries.insert(
            " padded ".to_string(),
            dux_core::config::MacroEntry {
                text: "by hand".to_string(),
                surface: dux_core::config::MacroSurface::Agent,
            },
        );
        let handle = crate::test_support::spawn_test_engine(engine, &tmp);
        let app = crate::server::router(handle);
        let (status, record) = answer(
            &app,
            json_req(
                "PUT",
                "/api/v1/macros/Review%20it?operation=1",
                r#"{"text":"review this","surface":"agent"}"#,
            ),
        )
        .await;
        assert_eq!(status, StatusCode::ACCEPTED);
        assert_eq!(record["kind"], "macro.set");
        assert_eq!(record["state"], "succeeded");
        assert!(
            record["message"].as_str().unwrap().contains("Review it"),
            "{record}"
        );

        let (status, _) = answer(
            &app,
            json_req(
                "PUT",
                "/api/v1/macros/bad",
                r#"{"text":"","surface":"agent"}"#,
            ),
        )
        .await;
        assert_eq!(
            status,
            StatusCode::UNPROCESSABLE_ENTITY,
            "a macro needs text"
        );

        let (status, record) = answer(
            &app,
            json_req("DELETE", "/api/v1/macros/Review%20it?operation=1", ""),
        )
        .await;
        assert_eq!(status, StatusCode::ACCEPTED);
        assert_eq!(record["kind"], "macro.remove");
        assert_eq!(record["state"], "succeeded");
        assert_eq!(
            bootstrap(&app).await["macros"],
            serde_json::json!([{"name": " padded ", "text": "by hand", "surface": "agent"}])
        );
        let (status, _) = answer(&app, json_req("DELETE", "/api/v1/macros/Review%20it", "")).await;
        assert_eq!(status, StatusCode::NOT_FOUND);

        global_env_routes_change_one_variable(&app).await;
    }

    /// Send `req` and answer what a client reads of an accepted change: its
    /// status, the record id `x-dux-operation` names, whether any reason
    /// header came with it, and the body.
    async fn accepted(
        app: &Router,
        req: Request<axum::body::Body>,
    ) -> (StatusCode, Option<String>, bool, serde_json::Value) {
        let resp = app.clone().oneshot(req).await.unwrap();
        let status = resp.status();
        let header = |name: &str| {
            resp.headers()
                .get(name)
                .map(|value| value.to_str().unwrap().to_string())
        };
        let operation = header(dux_core::client::stated::OPERATION_HEADER);
        let stated = header(dux_core::answer::REASON_HEADER).is_some();
        let bytes = axum::body::to_bytes(resp.into_body(), usize::MAX)
            .await
            .unwrap();
        let body = serde_json::from_slice(&bytes)
            .unwrap_or_else(|_| serde_json::Value::String(String::from_utf8_lossy(&bytes).into()));
        (status, operation, stated, body)
    }

    /// A change whose config.toml write outlasts the wait is accepted with the
    /// record that follows it, named in `x-dux-operation`: followed (a macro),
    /// its own record, which settles on how the write ended, not on the busy;
    /// unfollowed (a variable, the GitHub switch), the write's record. Never a
    /// plain 200, and never with a reason.
    #[tokio::test]
    async fn a_macro_change_still_being_written_ends_its_record_with_the_write() {
        let tmp = ScratchDir::new();
        let engine = crate::test_support::unstarted_test_engine(tmp.path());
        engine
            .config_writer
            .set_eager_wait(std::time::Duration::from_millis(50));
        let config = engine.paths.config_path.clone();
        let handle = crate::test_support::spawn_test_engine(engine, &tmp);
        let app = crate::server::router(handle);
        let held = dux_core::config_write::ConfigFileLock::acquire(&config).unwrap();
        let (status, operation, stated, record) = accepted(
            &app,
            json_req(
                "PUT",
                "/api/v1/macros/late?operation=1",
                r#"{"text":"echo late","surface":"agent"}"#,
            ),
        )
        .await;
        assert_eq!(status, StatusCode::ACCEPTED, "{record}");
        assert_eq!(record["state"], "running", "{record}");
        assert!(!stated, "{record}");
        let id = record["id"].as_str().unwrap().to_string();
        assert_eq!(operation.as_deref(), Some(id.as_str()));
        for (uri, body) in [
            ("/api/v1/global-env/LATER", r#"{"value":"1"}"#),
            ("/api/v1/ui/toggle-github-integration", ""),
        ] {
            let method = if body.is_empty() { "POST" } else { "PUT" };
            let (status, operation, stated, record) =
                accepted(&app, json_req(method, uri, body)).await;
            assert_eq!(status, StatusCode::ACCEPTED, "{uri}: {record}");
            assert!(!stated, "{uri}: {record}");
            assert_eq!(record["kind"], "config.write", "{uri}: {record}");
            assert_eq!(record["state"], "running", "{uri}: {record}");
            assert_eq!(
                operation.as_ref(),
                record["id"].as_str().map(str::to_string).as_ref()
            );
        }
        drop(held);
        let (status, record) = answer(
            &app,
            Request::get(format!("/api/v1/operations/{id}?wait_seconds=20"))
                .body(axum::body::Body::empty())
                .unwrap(),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{record}");
        assert_eq!(record["state"], "succeeded", "{record}");
        assert!(
            record["message"]
                .as_str()
                .unwrap()
                .starts_with("dux finished writing the macros"),
            "{record}"
        );
    }

    /// A change dux accepted whose record cannot be found is still answered as
    /// accepted, with a sentence and no reason, never as dux's failure.
    #[tokio::test]
    async fn an_accepted_change_whose_record_is_gone_is_still_accepted() {
        let resp = still_writing(
            &dux_core::operations::Operations::default(),
            Some("no-such-record"),
        );
        assert_eq!(resp.status(), StatusCode::ACCEPTED);
        assert!(
            resp.headers()
                .get(dux_core::answer::REASON_HEADER)
                .is_none(),
            "{:?}",
            resp.headers()
        );
        assert_eq!(
            resp.headers()
                .get(dux_core::client::stated::ACCEPTED_HEADER)
                .map(|value| value.to_str().unwrap()),
            Some(dux_core::client::stated::ACCEPTED_WITHOUT_RECORD)
        );
        let bytes = axum::body::to_bytes(resp.into_body(), usize::MAX)
            .await
            .unwrap();
        let body: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        assert!(
            body["message"].as_str().unwrap().contains("accepted"),
            "{body}"
        );
    }

    /// A change dux accepted whose record cannot be found is answered the same
    /// way followed (`?operation=1`) or not: `202`, no reason, no record id,
    /// and the sentence that dux accepted it and cannot say how it ends.
    #[tokio::test]
    async fn an_accepted_change_answered_without_its_record_is_accepted_followed_or_not() {
        let tmp = ScratchDir::new();
        let engine = crate::test_support::unstarted_test_engine(tmp.path());
        let handle = crate::test_support::spawn_test_engine(engine, &tmp);
        let app = crate::server::router(crate::engine_actor::answering_without_records(handle));
        for (method, uri, body) in [
            (
                "PUT",
                "/api/v1/macros/late?operation=1",
                r#"{"text":"echo late","surface":"agent"}"#,
            ),
            (
                "PUT",
                "/api/v1/global-env/LATER?operation=1",
                r#"{"value":"1"}"#,
            ),
            ("DELETE", "/api/v1/macros/late?operation=1", ""),
            ("POST", "/api/v1/config/reload?operation=1", ""),
            ("POST", "/api/v1/config/reload", ""),
            (
                "POST",
                "/api/v1/ui/agent-sort?operation=1",
                r#"{"sort":"manual"}"#,
            ),
        ] {
            let resp = app
                .clone()
                .oneshot(json_req(method, uri, body))
                .await
                .unwrap();
            let header = |name: &str| {
                resp.headers()
                    .get(name)
                    .map(|value| value.to_str().unwrap().to_string())
            };
            assert_eq!(resp.status(), StatusCode::ACCEPTED, "{uri}");
            assert_eq!(
                header(dux_core::client::stated::ACCEPTED_HEADER).as_deref(),
                Some(dux_core::client::stated::ACCEPTED_WITHOUT_RECORD),
                "{uri}"
            );
            assert_eq!(header(dux_core::answer::REASON_HEADER), None, "{uri}");
            assert_eq!(
                header(dux_core::client::stated::OPERATION_HEADER),
                None,
                "{uri}"
            );
            let bytes = axum::body::to_bytes(resp.into_body(), usize::MAX)
                .await
                .unwrap();
            let answer: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
            assert_eq!(
                answer,
                serde_json::json!({ "message": crate::answer::ACCEPTED_WITHOUT_RECORD_SENTENCE }),
                "{uri}"
            );
        }
    }

    /// A save of the macros, the global environment, one macro or one variable,
    /// or a flip of the GitHub switch whose `config.toml` write failed is dux's
    /// failure, answered so, followed or not; and memory holds what it held
    /// before every one of them.
    #[tokio::test]
    async fn a_config_save_dux_could_not_write_is_its_failure_and_changes_nothing() {
        let tmp = ScratchDir::new();
        let mut engine = crate::test_support::unstarted_test_engine(tmp.path());
        engine
            .config
            .env
            .insert("KEEP".to_string(), "1".to_string());
        engine.config.macros.entries.insert(
            "kept".to_string(),
            dux_core::config::MacroEntry {
                text: "echo kept".to_string(),
                surface: dux_core::config::MacroSurface::Agent,
            },
        );
        engine.config_writer = dux_core::config_queue::ConfigWriteQueue::with_dead_writer();
        let handle = crate::test_support::spawn_test_engine(engine, &tmp);
        let app = crate::server::router(handle);
        let before = bootstrap(&app).await;
        for (method, uri, body, said) in [
            (
                "PUT",
                "/api/v1/macros",
                r#"{"entries":[{"name":"new","text":"echo new","surface":"agent"}]}"#,
                "The macros were not saved",
            ),
            (
                "PUT",
                "/api/v1/macros/new",
                r#"{"text":"echo new","surface":"agent"}"#,
                "The macros were not saved",
            ),
            (
                "PUT",
                "/api/v1/macros/new?operation=1",
                r#"{"text":"echo new","surface":"agent"}"#,
                "The macros were not saved",
            ),
            (
                "DELETE",
                "/api/v1/macros/kept",
                "",
                "The macros were not saved",
            ),
            (
                "PUT",
                "/api/v1/global-env",
                r#"{"env":{"NEW":"1"}}"#,
                "The global environment variables were not saved",
            ),
            (
                "PUT",
                "/api/v1/global-env/NEW",
                r#"{"value":"1"}"#,
                "The global environment variables were not saved",
            ),
            (
                "DELETE",
                "/api/v1/global-env/KEEP?operation=1",
                "",
                "The global environment variables were not saved",
            ),
            (
                "POST",
                "/api/v1/ui/toggle-github-integration",
                "",
                "GitHub integration was not turned",
            ),
        ] {
            let resp = app
                .clone()
                .oneshot(json_req(method, uri, body))
                .await
                .unwrap();
            let status = resp.status();
            let reason = resp
                .headers()
                .get(dux_core::answer::REASON_HEADER)
                .map(|value| value.to_str().unwrap().to_string());
            let bytes = axum::body::to_bytes(resp.into_body(), 64 * 1024)
                .await
                .unwrap();
            let text = String::from_utf8_lossy(&bytes);
            assert_eq!(
                status,
                StatusCode::INTERNAL_SERVER_ERROR,
                "{method} {uri}: {text}"
            );
            assert_eq!(reason.as_deref(), Some("failed"), "{method} {uri}");
            let body: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
            assert_eq!(body["error"], "failed", "{method} {uri}");
            assert!(
                body["message"].as_str().unwrap().starts_with(said),
                "{method} {uri}: {body}"
            );
        }
        let after = bootstrap(&app).await;
        for held in ["macros", "global_env", "github_integration"] {
            assert_eq!(after[held], before[held], "{held}");
        }
    }

    /// Set and remove one global variable through its per-entry routes, and check
    /// that no refusal echoes the name or value it refused.
    async fn global_env_routes_change_one_variable(app: &Router) {
        let (status, record) = answer(
            app,
            json_req(
                "PUT",
                "/api/v1/global-env/API_KEY?operation=1",
                r#"{"value":"secret"}"#,
            ),
        )
        .await;
        assert_eq!(status, StatusCode::ACCEPTED);
        assert_eq!(record["kind"], "env.set");
        assert_eq!(record["state"], "succeeded");
        assert!(
            !record.to_string().contains("secret"),
            "a value is never echoed: {record}"
        );
        let (status, refusal) =
            answer(app, json_req("DELETE", "/api/v1/global-env/zz%20LEAK", "")).await;
        assert_eq!(status, StatusCode::NOT_FOUND);
        assert!(!refusal.to_string().contains("LEAK"), "{refusal}");
        let before = bootstrap(app).await["global_env"].clone();
        for (name, value, secret) in [
            ("1BAD", "x", "1BAD"),
            ("BAD_VALUE", "nul\u{0}inside", "inside"),
            ("BAD_VALUE", "${1UNCLOSED}", "UNCLOSED"),
        ] {
            let one = json_req(
                "PUT",
                &format!("/api/v1/global-env/{name}"),
                &serde_json::json!({ "value": value }).to_string(),
            );
            let whole = json_req(
                "PUT",
                "/api/v1/global-env",
                &serde_json::json!({ "env": { "FINE": "1", name: value } }).to_string(),
            );
            for (route, req) in [("one", one), ("whole", whole)] {
                let resp = app.clone().oneshot(req).await.unwrap();
                let status = resp.status();
                let header = |header: &str| {
                    resp.headers()
                        .get(header)
                        .map(|value| value.to_str().unwrap().to_string())
                };
                let stated = (
                    header(dux_core::answer::REASON_HEADER),
                    header(dux_core::client::stated::FIELD_HEADER),
                );
                let bytes = axum::body::to_bytes(resp.into_body(), 64 * 1024)
                    .await
                    .unwrap();
                let refusal: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
                assert_eq!(status, StatusCode::BAD_REQUEST, "{route} {name}: {refusal}");
                assert_eq!(
                    stated,
                    (Some("invalid".to_string()), Some("env".to_string())),
                    "{route} {name}"
                );
                assert!(
                    !refusal.to_string().contains(secret),
                    "{route}: a refused name or value is never echoed: {refusal}"
                );
                if name == "BAD_VALUE" {
                    assert!(
                        refusal["message"].as_str().unwrap().contains("BAD_VALUE"),
                        "{route}: the refusal names the variable: {refusal}"
                    );
                }
            }
        }
        assert_eq!(
            bootstrap(app).await["global_env"],
            before,
            "a refused variable is not kept, nor any beside it"
        );
        let (status, record) = answer(
            app,
            json_req("DELETE", "/api/v1/global-env/API_KEY?operation=1", ""),
        )
        .await;
        assert_eq!(status, StatusCode::ACCEPTED);
        assert_eq!(record["kind"], "env.remove");
        assert_eq!(bootstrap(app).await["global_env"], serde_json::json!({}));
        let (status, _) = answer(app, json_req("DELETE", "/api/v1/global-env/API_KEY", "")).await;
        assert_eq!(status, StatusCode::NOT_FOUND);
    }

    #[tokio::test]
    async fn set_changes_pane_accepts_a_flag() {
        let (_tmp, app) = router_no_auth();
        let resp = app
            .oneshot(json_req(
                "PUT",
                "/api/v1/ui/changes-pane",
                r#"{"visible":false}"#,
            ))
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
    }

    /// Read the raw `config.toml` text back through `GET /api/v1/config/raw` so a
    /// persistence assertion sees what actually landed on disk / in the running
    /// config, not just the POST's status code.
    async fn read_raw_config_text(app: &Router) -> String {
        let resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("GET")
                    .uri("/api/v1/config/raw")
                    .body(axum::body::Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        let status = resp.status();
        let bytes = axum::body::to_bytes(resp.into_body(), usize::MAX)
            .await
            .unwrap();
        assert_eq!(
            status,
            StatusCode::OK,
            "reading config.toml answered: {}",
            String::from_utf8_lossy(&bytes)
        );
        let v: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        v["content"].as_str().unwrap().to_string()
    }

    #[tokio::test]
    async fn instance_identity_accepts_a_single_field_body() {
        // `#[serde(default)]` on both fields: a favicon-only body deserializes.
        let (_tmp, app) = router_no_auth();
        let resp = app
            .clone()
            .oneshot(json_req(
                "POST",
                "/api/v1/config/instance-identity",
                r#"{"favicon":"amber"}"#,
            ))
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
    }

    #[tokio::test]
    async fn instance_identity_persists_a_valid_post() {
        let (_tmp, app) = router_no_auth();
        let resp = app
            .clone()
            .oneshot(json_req(
                "POST",
                "/api/v1/config/instance-identity",
                r#"{"title":"dux prod","favicon":"amber"}"#,
            ))
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);

        let raw = read_raw_config_text(&app).await;
        assert!(
            raw.contains("title = \"dux prod\""),
            "title should persist: {raw}"
        );
        assert!(
            raw.contains("favicon = \"amber\""),
            "favicon should persist: {raw}"
        );
    }

    #[tokio::test]
    async fn instance_identity_empty_body_resets_to_default() {
        // The dialog's "Reset to default" button POSTs empty strings for both
        // fields. Empty title normalizes back to "dux" and empty favicon back to
        // "" (the default full-colour duck). First set a non-default identity, then
        // reset, and confirm the re-read config reflects the defaults.
        let (_tmp, app) = router_no_auth();
        let resp = app
            .clone()
            .oneshot(json_req(
                "POST",
                "/api/v1/config/instance-identity",
                r#"{"title":"x","favicon":"amber"}"#,
            ))
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);

        let resp = app
            .clone()
            .oneshot(json_req(
                "POST",
                "/api/v1/config/instance-identity",
                r#"{"title":"","favicon":""}"#,
            ))
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);

        let raw = read_raw_config_text(&app).await;
        assert!(
            raw.contains("title = \"dux\""),
            "empty title should reset to \"dux\": {raw}"
        );
        assert!(
            raw.contains("favicon = \"\""),
            "empty favicon should reset to the default (empty): {raw}"
        );
    }

    #[tokio::test]
    async fn instance_identity_rejects_bad_favicon_and_leaves_config_unchanged() {
        let (_tmp, app) = router_no_auth();
        let before = read_raw_config_text(&app).await;

        let resp = app
            .clone()
            .oneshot(json_req(
                "POST",
                "/api/v1/config/instance-identity",
                r#"{"favicon":"mauve"}"#,
            ))
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::BAD_REQUEST);
        assert_eq!(reason_and_field(&resp), (Some("invalid"), Some("favicon")));

        let resp = app
            .clone()
            .oneshot(json_req(
                "POST",
                "/api/v1/config/instance-identity",
                r#"{"favicon":7}"#,
            ))
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::BAD_REQUEST);
        assert_eq!(reason_and_field(&resp), (Some("invalid"), None));

        let after = read_raw_config_text(&app).await;
        assert_eq!(before, after, "a rejected favicon must not mutate config");
        assert!(!after.contains("mauve"));
    }

    #[tokio::test]
    async fn instance_identity_empty_body_is_a_noop() {
        let (_tmp, app) = router_no_auth();
        let before = read_raw_config_text(&app).await;

        let resp = app
            .clone()
            .oneshot(json_req("POST", "/api/v1/config/instance-identity", "{}"))
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);

        let after = read_raw_config_text(&app).await;
        assert_eq!(before, after, "an empty body must not mutate config");
    }

    /// A reload under way answers its record, followed or not; one the config
    /// writer is in the way of is refused as in the way, followed or not.
    #[tokio::test]
    async fn a_reload_answers_its_record_or_that_the_writer_is_in_the_way() {
        let (_tmp, app) = router_no_auth();
        let (status, operation, stated, record) =
            accepted(&app, json_req("POST", "/api/v1/config/reload", "{}")).await;
        assert_eq!(status, StatusCode::ACCEPTED, "{record}");
        assert!(!stated, "{record}");
        assert_eq!(record["kind"], "config.reload", "{record}");
        assert_eq!(operation.as_deref(), record["id"].as_str(), "{record}");

        let tmp = ScratchDir::new();
        let mut engine = crate::test_support::unstarted_test_engine(tmp.path());
        engine.config_writer = dux_core::config_queue::ConfigWriteQueue::with_dead_writer();
        let handle = crate::test_support::spawn_test_engine(engine, &tmp);
        let app = crate::server::router(handle);
        for uri in ["/api/v1/config/reload", "/api/v1/config/reload?operation=1"] {
            let resp = app
                .clone()
                .oneshot(json_req("POST", uri, "{}"))
                .await
                .unwrap();
            assert_eq!(resp.status(), StatusCode::CONFLICT, "{uri}");
            assert_eq!(
                resp.headers()[dux_core::answer::REASON_HEADER],
                "in-the-way",
                "{uri}"
            );
        }
    }

    /// Asked as an operation, a reload answers its record at once and the
    /// record ends on how the reload really went: applied when the file
    /// reads, refused, with the reason, when it does not.
    #[tokio::test]
    async fn a_reload_asked_as_an_operation_ends_on_how_it_went() {
        let tmp = dux_core::test_scratch::ScratchDir::new();
        let engine = crate::test_support::unstarted_test_engine(tmp.path());
        let handle = crate::test_support::spawn_test_engine(engine, &tmp);
        let app = crate::server::router(handle);

        let (status, record) = answer(
            &app,
            json_req("POST", "/api/v1/config/reload?operation=1", "{}"),
        )
        .await;
        assert_eq!(status, StatusCode::ACCEPTED);
        assert_eq!(record["kind"], "config.reload");
        let id = record["id"].as_str().expect("an id").to_string();
        let (status, done) = answer(
            &app,
            json_req(
                "GET",
                &format!("/api/v1/operations/{id}?wait_seconds=10"),
                "",
            ),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(done["state"], "failed", "{done}");
        assert!(
            done["message"]
                .as_str()
                .unwrap()
                .starts_with("Config reload failed:"),
            "{done}"
        );

        std::fs::write(
            tmp.path().join("config.toml"),
            "[ui]\nleft_width_pct = 30\n",
        )
        .unwrap();
        let (_, record) = answer(
            &app,
            json_req("POST", "/api/v1/config/reload?operation=1", "{}"),
        )
        .await;
        let id = record["id"].as_str().expect("an id").to_string();
        let (_, done) = answer(
            &app,
            json_req(
                "GET",
                &format!("/api/v1/operations/{id}?wait_seconds=10"),
                "",
            ),
        )
        .await;
        assert_eq!(done["state"], "succeeded", "{done}");
        assert_eq!(
            done["message"],
            "Configuration reloaded. New settings are active now."
        );
    }

    /// A `config.toml` the engine cannot read is answered as dux's failure, in
    /// a sentence that names the file and says what to do.
    #[tokio::test]
    async fn an_unreadable_raw_config_answers_failed_with_a_sentence() {
        let (tmp, app) = router_no_auth();
        let config = tmp.path().join("config.toml");
        let _ = std::fs::remove_file(&config);
        std::fs::create_dir(&config).unwrap();

        let resp = app
            .oneshot(
                Request::builder()
                    .method("GET")
                    .uri("/api/v1/config/raw")
                    .body(axum::body::Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();

        assert_eq!(resp.status(), StatusCode::INTERNAL_SERVER_ERROR);
        assert_eq!(resp.headers()["x-dux-reason"], "failed");
        let body: serde_json::Value = serde_json::from_slice(
            &axum::body::to_bytes(resp.into_body(), usize::MAX)
                .await
                .unwrap(),
        )
        .unwrap();
        assert_eq!(body["error"], "failed");
        let message = body["message"].as_str().unwrap_or_default();
        assert!(
            message.starts_with("dux could not read config.toml: "),
            "{message}"
        );
        assert!(
            message.ends_with("then open the editor again."),
            "{message}"
        );
        assert!(
            body["segments"]
                .as_array()
                .is_some_and(|segments| segments.iter().any(|s| s["name"] == "config.toml")),
            "{body}"
        );
    }

    #[tokio::test]
    async fn read_raw_config_returns_ok() {
        let (_tmp, app) = router_no_auth();
        let resp = app
            .oneshot(
                Request::builder()
                    .method("GET")
                    .uri("/api/v1/config/raw")
                    .body(axum::body::Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
    }

    #[tokio::test]
    async fn read_then_write_round_trips_with_200() {
        let (_tmp, app) = router_no_auth();
        // Read the current raw config and confirm the body carries `content`.
        let get = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("GET")
                    .uri("/api/v1/config/raw")
                    .body(axum::body::Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(get.status(), StatusCode::OK);
        let bytes = axum::body::to_bytes(get.into_body(), usize::MAX)
            .await
            .unwrap();
        let parsed: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        let content = parsed["content"]
            .as_str()
            .expect("read body must carry a content string")
            .to_string();
        assert!(!content.is_empty(), "content must not be empty");

        // Write it back unchanged: valid TOML with an unchanged [server] section,
        // so the happy path returns 200 (exercises the Ok arm of the persist).
        let token = parsed["token"].as_str().expect("a token").to_string();
        let body = serde_json::json!({ "content": content, "token": token }).to_string();
        let put = app
            .oneshot(json_req("PUT", "/api/v1/config/raw", &body))
            .await
            .unwrap();
        assert_eq!(put.status(), StatusCode::OK);
    }

    /// The raw editor writes whatever an authenticated (or unprotected) page
    /// sends, so it is where a password could be swapped or dropped without
    /// the current one. It refuses every change to the credential, and lets
    /// everything else through, the rest of `[server.auth]` included.
    #[tokio::test]
    async fn the_raw_editor_cannot_add_change_or_remove_the_password() {
        let hash = |p: &str| {
            dux_core::auth::hash_password(&dux_core::auth::Password::new(p.to_string())).unwrap()
        };
        // From this machine, which the default `require` asks for nothing: the
        // editor is open to it, and this is about what the editor may write.
        let put = |app: Router, content: String| async move {
            let local = axum::extract::ConnectInfo(crate::auth::Arrival::Tcp {
                peer: "127.0.0.1:40000".parse().unwrap(),
                local: "127.0.0.1:3890".parse().unwrap(),
            });
            let token = raw_token_from(&app, Some(local)).await;
            let body = serde_json::json!({ "content": content, "token": token }).to_string();
            let mut request = json_req("PUT", "/api/v1/config/raw", &body);
            request.extensions_mut().insert(local);
            let answer = app.oneshot(request).await.unwrap();
            let status = answer.status();
            let text = axum::body::to_bytes(answer.into_body(), usize::MAX)
                .await
                .unwrap();
            (status, String::from_utf8_lossy(&text).into_owned())
        };

        // No password yet: adding one through the editor is refused.
        let (tmp, app) = router_no_auth();
        let added = format!(
            "[server.auth]\npassword_hash = \"{}\"\n",
            hash("orbit velvet quarry lantern cobalt")
        );
        let (status, said) = put(app.clone(), added).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{said}");
        assert!(said.contains("password"), "{said}");
        let on_disk = std::fs::read_to_string(tmp.path().join("config.toml")).unwrap_or_default();
        assert!(!on_disk.contains("$argon2id$"), "{on_disk}");

        // A password set: changing it and removing it are refused; an edit that
        // keeps it, even one tightening the rest of the section, is not.
        let tmp = dux_core::test_scratch::ScratchDir::new();
        let current = hash("orbit velvet quarry lantern cobalt");
        std::fs::write(
            tmp.path().join("config.toml"),
            format!("[server.auth]\npassword_hash = \"{current}\"\n"),
        )
        .unwrap();
        let app = crate::server::router(crate::test_support::test_engine_handle(&tmp));
        let other = hash("harbor cinnamon glacier tundra mosaic");
        for (content, what) in [
            (
                format!("[server.auth]\npassword_hash = \"{other}\"\n"),
                "changed",
            ),
            (
                "[server.auth]\npassword_hash = \"\"\n".to_string(),
                "cleared",
            ),
            ("[ui]\n".to_string(), "section removed"),
        ] {
            let (status, said) = put(app.clone(), content).await;
            assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{what}: {said}");
            assert!(said.contains("current password"), "{what}: {said}");
            let on_disk = std::fs::read_to_string(tmp.path().join("config.toml")).unwrap();
            assert!(on_disk.contains(&current), "{what}: nothing was written");
        }
        let kept =
            format!("[server.auth]\npassword_hash = \"{current}\"\nrequire = \"everywhere\"\n");
        let (status, said) = put(app, kept).await;
        assert_eq!(status, StatusCode::OK, "{said}");
        let on_disk = std::fs::read_to_string(tmp.path().join("config.toml")).unwrap();
        assert!(on_disk.contains("require = \"everywhere\""), "{on_disk}");
    }

    /// The structured settings write has no field for anything in
    /// `[server.auth]`, and a body that names one is refused whole, so the
    /// password can never ride in on a settings patch.
    #[tokio::test]
    async fn a_settings_patch_cannot_reach_the_password() {
        let (tmp, app) = router_no_auth();
        for body in [
            serde_json::json!({ "server": { "auth": { "password_hash": "$argon2id$x" } } }),
            serde_json::json!({ "ui": { "password_hash": "$argon2id$x" } }),
            serde_json::json!({ "auth": { "password": "orbit velvet quarry lantern" } }),
        ] {
            let answer = app
                .clone()
                .oneshot(json_req(
                    "PATCH",
                    "/api/v1/config/settings",
                    &body.to_string(),
                ))
                .await
                .unwrap();
            assert_eq!(answer.status(), StatusCode::BAD_REQUEST, "{body}");
        }
        let on_disk = std::fs::read_to_string(tmp.path().join("config.toml")).unwrap_or_default();
        assert!(!on_disk.contains("$argon2id$"), "{on_disk}");
    }

    /// The token the raw read hands out, read as the editor reads it.
    async fn raw_token_from(
        app: &Router,
        from: Option<axum::extract::ConnectInfo<crate::auth::Arrival>>,
    ) -> String {
        let mut request = Request::builder()
            .method("GET")
            .uri("/api/v1/config/raw")
            .body(axum::body::Body::empty())
            .unwrap();
        if let Some(from) = from {
            request.extensions_mut().insert(from);
        }
        let answer = app.clone().oneshot(request).await.unwrap();
        let bytes = axum::body::to_bytes(answer.into_body(), usize::MAX)
            .await
            .unwrap();
        let parsed: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        parsed["token"].as_str().expect("a token").to_string()
    }

    /// A save over a file that moved since it was read is a conflict the
    /// browser can tell apart, and writes nothing; one with no token is
    /// refused.
    #[tokio::test]
    async fn a_raw_save_over_a_changed_file_is_a_409_and_one_without_a_token_a_400() {
        let (tmp, app) = router_no_auth();
        let path = tmp.path().join("config.toml");
        std::fs::write(&path, "[ui]\nleft_width_pct = 20\n").unwrap();
        let token = raw_token_from(&app, None).await;
        std::fs::write(&path, "[ui]\nleft_width_pct = 22\n").unwrap();
        let body = serde_json::json!({ "content": "[ui]\nleft_width_pct = 25\n", "token": token });
        let answer = app
            .clone()
            .oneshot(json_req("PUT", "/api/v1/config/raw", &body.to_string()))
            .await
            .unwrap();
        assert_eq!(answer.status(), StatusCode::CONFLICT);
        assert_eq!(answer.headers()[dux_core::answer::REASON_HEADER], "changed");
        assert_eq!(
            answer.headers()[dux_core::answer::SUBJECT_HEADER],
            "config-file"
        );
        let bytes = axum::body::to_bytes(answer.into_body(), usize::MAX)
            .await
            .unwrap();
        let parsed: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(parsed["error"], "changed");
        assert!(
            parsed["message"]
                .as_str()
                .unwrap()
                .contains("nothing was saved")
        );
        assert!(std::fs::read_to_string(&path).unwrap().contains("= 22"));

        let no_token = serde_json::json!({ "content": "[ui]\nleft_width_pct = 25\n" });
        let answer = app
            .oneshot(json_req("PUT", "/api/v1/config/raw", &no_token.to_string()))
            .await
            .unwrap();
        assert_eq!(answer.status(), StatusCode::BAD_REQUEST);
        assert_eq!(answer.headers()[dux_core::answer::REASON_HEADER], "invalid");
        assert_eq!(
            answer.headers()[dux_core::client::stated::FIELD_HEADER],
            "token"
        );
        assert!(std::fs::read_to_string(&path).unwrap().contains("= 22"));
    }

    /// A raw save dux refuses on its merits is refused; one it could not write
    /// is its failure; one over the route's size is too large. None writes.
    #[tokio::test]
    async fn a_raw_save_answers_why_it_was_not_written() {
        let (tmp, app) = router_no_auth();
        let path = tmp.path().join("config.toml");
        std::fs::write(&path, "[ui]\nleft_width_pct = 20\n").unwrap();
        let send = |content: String, token: String| {
            let app = app.clone();
            async move {
                let body = serde_json::json!({ "content": content, "token": token });
                let resp = app
                    .oneshot(json_req("PUT", "/api/v1/config/raw", &body.to_string()))
                    .await
                    .unwrap();
                let reason = resp
                    .headers()
                    .get(dux_core::answer::REASON_HEADER)
                    .map(|value| value.to_str().unwrap().to_string());
                (resp.status(), reason)
            }
        };
        let token = raw_token_from(&app, None).await;
        assert_eq!(
            send("this is = = not valid toml".to_string(), token.clone()).await,
            (
                StatusCode::UNPROCESSABLE_ENTITY,
                Some("refused".to_string())
            )
        );
        assert_eq!(
            send("# ".repeat(200 * 1024), token.clone()).await,
            (StatusCode::PAYLOAD_TOO_LARGE, Some("too-large".to_string()))
        );
        let mode = <std::fs::Permissions as std::os::unix::fs::PermissionsExt>::from_mode;
        std::fs::set_permissions(tmp.path(), mode(0o500)).unwrap();
        let unwritable = send("[ui]\nleft_width_pct = 25\n".to_string(), token).await;
        std::fs::set_permissions(tmp.path(), mode(0o700)).unwrap();
        assert_eq!(
            unwritable,
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                Some("failed".to_string())
            )
        );
        assert!(std::fs::read_to_string(&path).unwrap().contains("= 20"));
    }

    /// A raw save another write holds the config file's lock against for the
    /// whole wait is in the way, and one with a `[server.auth]` problem is
    /// refused; neither is dux's failure, neither names a path, and neither writes.
    #[tokio::test]
    async fn a_raw_save_behind_the_lock_is_in_the_way_and_an_auth_problem_is_refused() {
        let (tmp, app) = router_no_auth();
        let path = tmp.path().join("config.toml");
        std::fs::write(&path, "[ui]\nleft_width_pct = 20\n").unwrap();
        let send = |content: &str, token: String| {
            let app = app.clone();
            let body = serde_json::json!({ "content": content, "token": token }).to_string();
            async move {
                let resp = app
                    .oneshot(json_req("PUT", "/api/v1/config/raw", &body))
                    .await
                    .unwrap();
                let stated = (
                    resp.status(),
                    resp.headers()
                        .get(dux_core::answer::REASON_HEADER)
                        .map(|value| value.to_str().unwrap().to_string()),
                );
                let bytes = axum::body::to_bytes(resp.into_body(), usize::MAX)
                    .await
                    .unwrap();
                let body: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
                (stated, body)
            }
        };
        let token = raw_token_from(&app, None).await;
        // A password hash where dux does not read one, which the write itself
        // would refuse too.
        let (stated, body) = send("[ui]\npassword_hash = \"x\"\n", token.clone()).await;
        assert_eq!(
            stated,
            (
                StatusCode::UNPROCESSABLE_ENTITY,
                Some("refused".to_string())
            ),
            "{body}"
        );
        let message = body["message"].as_str().unwrap();
        assert!(
            !message.contains(&tmp.path().display().to_string()),
            "{message}"
        );

        let held = dux_core::config_write::ConfigFileLock::acquire(&path).unwrap();
        let (stated, body) = send("[ui]\nleft_width_pct = 25\n", token).await;
        drop(held);
        assert_eq!(
            stated,
            (StatusCode::CONFLICT, Some("in-the-way".to_string())),
            "{body}"
        );
        let message = body["message"].as_str().unwrap();
        assert!(
            !message.contains(&tmp.path().display().to_string()),
            "{message}"
        );
        // The holder may be this dux, another one or the command line.
        assert!(!message.contains("dux process"), "{message}");
        assert_eq!(
            message,
            crate::engine_actor::RawWriteError::InTheWay.to_string()
        );
        assert!(std::fs::read_to_string(&path).unwrap().contains("= 20"));
    }

    /// A raw save dux's config writer can no longer take is answered with the
    /// one sentence that says so and what to do, not wrapped in the sentence
    /// about a file or folder that cannot be written.
    #[tokio::test]
    async fn a_raw_save_after_the_config_writer_ended_says_so_in_one_sentence() {
        let tmp = ScratchDir::new();
        let path = tmp.path().join("config.toml");
        std::fs::write(&path, "[ui]\nleft_width_pct = 20\n").unwrap();
        let mut engine = crate::test_support::unstarted_test_engine(tmp.path());
        engine.config_writer = dux_core::config_queue::ConfigWriteQueue::with_dead_writer();
        let handle = crate::test_support::spawn_test_engine(engine, &tmp);
        let app = crate::server::router(handle);
        let token = raw_token_from(&app, None).await;
        let body = serde_json::json!({ "content": "[ui]\nleft_width_pct = 25\n", "token": token })
            .to_string();
        let resp = app
            .oneshot(json_req("PUT", "/api/v1/config/raw", &body))
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::INTERNAL_SERVER_ERROR);
        assert_eq!(resp.headers()[dux_core::answer::REASON_HEADER], "failed");
        let bytes = axum::body::to_bytes(resp.into_body(), usize::MAX)
            .await
            .unwrap();
        let body: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(
            body["message"],
            "The config writer thread ended before it wrote this save, so config.toml is \
             unchanged. Restart dux and save again.",
            "{body}"
        );
        assert!(
            body["segments"]
                .as_array()
                .is_some_and(|segments| segments.iter().any(|s| s["name"] == "config.toml")),
            "{body}"
        );
        assert!(std::fs::read_to_string(&path).unwrap().contains("= 20"));
    }

    // ── Settings PATCH (grouped Settings modal) ──────────────────────────────

    /// Preferences whose config.toml write outlasts the wait are accepted with
    /// the record that ends with the write, never answered as failed; a second
    /// change to them meanwhile is refused as in the way; and they are then
    /// written.
    #[tokio::test]
    async fn set_settings_still_being_written_is_accepted_and_then_written() {
        let tmp = ScratchDir::new();
        let engine = crate::test_support::unstarted_test_engine(tmp.path());
        engine
            .config_writer
            .set_eager_wait(std::time::Duration::from_millis(50));
        let config = engine.paths.config_path.clone();
        let handle = crate::test_support::spawn_test_engine(engine, &tmp);
        let app = crate::server::router(handle);
        let held = dux_core::config_write::ConfigFileLock::acquire(&config).unwrap();
        let patch = || {
            json_req(
                "PATCH",
                "/api/v1/config/settings",
                r#"{"ui":{"status_clear_seconds":9}}"#,
            )
        };
        let header = |resp: &Response, name: &str| {
            resp.headers()
                .get(name)
                .map(|value| value.to_str().unwrap().to_string())
        };
        let (status, record, stated, body) = accepted(&app, patch()).await;
        assert_eq!(status, StatusCode::ACCEPTED, "{body}");
        assert!(!stated, "{body}");
        let record = record.expect("the record that ends with the write");
        assert_eq!(body["id"], record.as_str(), "{body}");
        assert_eq!(body["kind"], "config.write", "{body}");
        assert_eq!(body["state"], "running", "{body}");
        let again = app.clone().oneshot(patch()).await.unwrap();
        assert_eq!(again.status(), StatusCode::CONFLICT);
        assert_eq!(
            header(&again, dux_core::answer::REASON_HEADER).as_deref(),
            Some("in-the-way")
        );
        drop(held);
        let (status, ended) = answer(
            &app,
            Request::get(format!("/api/v1/operations/{record}?wait_seconds=20"))
                .body(axum::body::Body::empty())
                .unwrap(),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{ended}");
        assert_eq!(ended["state"], "succeeded", "{ended}");
        assert_eq!(ended["kind"], "config.write", "{ended}");
        tokio::time::timeout(std::time::Duration::from_secs(30), async {
            while !read_raw_config_text(&app)
                .await
                .contains("status_clear_seconds = 9")
            {
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("the late write lands");
    }

    /// Preferences dux itself could not write are its failure, not the request's.
    #[tokio::test]
    async fn set_settings_dux_could_not_write_is_a_500() {
        let (tmp, app) = router_no_auth();
        let config = tmp.path().join("config.toml");
        let _ = std::fs::remove_file(&config);
        std::fs::create_dir(&config).unwrap();
        let resp = app
            .oneshot(json_req(
                "PATCH",
                "/api/v1/config/settings",
                r#"{"ui":{"status_clear_seconds":9}}"#,
            ))
            .await
            .unwrap();
        let status = resp.status();
        let body = axum::body::to_bytes(resp.into_body(), 64 * 1024)
            .await
            .unwrap();
        assert_eq!(
            status,
            StatusCode::INTERNAL_SERVER_ERROR,
            "{}",
            String::from_utf8_lossy(&body)
        );
    }

    #[tokio::test]
    async fn set_settings_accepts_a_valid_ui_patch() {
        let (_tmp, app) = router_no_auth();
        let resp = app
            .clone()
            .oneshot(json_req(
                "PATCH",
                "/api/v1/config/settings",
                r#"{"ui":{"copy_on_select":false,"always_show_tab_strip":true,"pr_banner_position":"top"}}"#,
            ))
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);

        let raw = read_raw_config_text(&app).await;
        assert!(raw.contains("copy_on_select = false"), "raw: {raw}");
        assert!(raw.contains("always_show_tab_strip = true"), "raw: {raw}");
        assert!(raw.contains("pr_banner_position = \"top\""), "raw: {raw}");
    }

    /// The top-level `quiet` flag rides beside the groups (it is not a
    /// settings field) and still persists the accessory-bar write; the engine
    /// drops the info status for such a request (pinned in
    /// `dux_core::wire`'s `set_settings_quiet_*` tests).
    #[tokio::test]
    async fn set_settings_accepts_the_quiet_flag() {
        let (_tmp, app) = router_no_auth();
        let resp = app
            .clone()
            .oneshot(json_req(
                "PATCH",
                "/api/v1/config/settings",
                r#"{"ui":{"mobile_accessory_bar":false},"quiet":true}"#,
            ))
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);

        let raw = read_raw_config_text(&app).await;
        assert!(raw.contains("mobile_accessory_bar = false"), "raw: {raw}");
    }

    #[tokio::test]
    async fn set_settings_clamps_out_of_range_status_clear_seconds() {
        let (_tmp, app) = router_no_auth();
        let resp = app
            .clone()
            .oneshot(json_req(
                "PATCH",
                "/api/v1/config/settings",
                r#"{"ui":{"status_clear_seconds":65535}}"#,
            ))
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);

        let raw = read_raw_config_text(&app).await;
        assert!(
            raw.contains(&format!(
                "status_clear_seconds = {}",
                dux_core::config::MAX_STATUS_CLEAR_SECONDS
            )),
            "expected the clamped ceiling to persist: {raw}"
        );
    }

    #[tokio::test]
    async fn set_settings_degrades_an_out_of_range_terminal_font_size_to_the_default() {
        let (_tmp, app) = router_no_auth();
        let resp = app
            .clone()
            .oneshot(json_req(
                "PATCH",
                "/api/v1/config/settings",
                r#"{"ui":{"terminal_font_size":200}}"#,
            ))
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);

        let raw = read_raw_config_text(&app).await;
        assert!(
            raw.contains(&format!(
                "terminal_font_size = {}",
                dux_core::config::DEFAULT_TERMINAL_FONT_SIZE
            )),
            "expected the out-of-range value to degrade to the default: {raw}"
        );
    }

    #[tokio::test]
    async fn set_settings_accepts_zero_for_attention_grace_seconds() {
        let (_tmp, app) = router_no_auth();
        let resp = app
            .clone()
            .oneshot(json_req(
                "PATCH",
                "/api/v1/config/settings",
                r#"{"ui":{"attention_grace_seconds":0}}"#,
            ))
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);

        let raw = read_raw_config_text(&app).await;
        assert!(
            raw.contains("attention_grace_seconds = 0"),
            "0 must persist as a real value, not a clamp/default: {raw}"
        );
    }

    /// CROSS-LANGUAGE PIN. The Preferences modal's PATCH keys live twice: in
    /// `SettingsBody` here, and in the `writeTarget: "settings"` descriptors in
    /// `crates/dux-web/web/src/lib/settingsDescriptors.ts`. There is no codegen
    /// between them, so both halves are pinned by a loud test. This is the
    /// server half; the twin is the set-equality assertion in
    /// `settingsDescriptors.test.ts` ("the settings-PATCH key set matches the
    /// server's accepted fields").
    ///
    /// This `PATCHes` every key that modal can emit, in one body, across all
    /// three groups. Because `SettingsBody` is `deny_unknown_fields`, a key the
    /// modal sends but the server dropped fails here with a 400 rather than
    /// being silently ignored. Each value is asserted to land, so a key that
    /// parses but is never mapped fails too.
    ///
    /// `ui.show_changes_pane` is deliberately absent: the server accepts it,
    /// but the modal routes that row to the dedicated Changes-pane endpoint.
    /// `ui.github_integration` and `server.title`/`favicon` are absent for the
    /// same reason, each keeping its own endpoint.
    #[tokio::test]
    async fn set_settings_accepts_every_key_the_modal_can_send() {
        let (_tmp, app) = router_no_auth();
        let resp = app
            .clone()
            .oneshot(json_req(
                "PATCH",
                "/api/v1/config/settings",
                r#"{
                    "ui": {
                        "copy_on_select": false,
                        "drag_selects_text": false,
                        "compose_bar": "never",
                        "mobile_accessory_bar": false,
                        "upload_write_gitignore": false,
                        "auto_reopen_agents": true,
                        "always_show_tab_strip": true,
                        "tab_reaches_agent": true,
                        "extended_keys": "off",
                        "nerd_font_icons": true,
                        "status_clear_seconds": 42,
                        "attention_grace_seconds": 11,
                        "hint_toast_limit": 3,
                        "attention_indicator": false,
                        "attention_on_bell": false,
                        "pr_banner_position": "top",
                        "disable_automated_welcome_screen": true,
                        "disable_release_notes": true,
                        "terminal_font_family": "Fira Code",
                        "terminal_font_size": 18
                    },
                    "capabilities": {
                        "web_notifications": true,
                        "hyperlinks": false
                    },
                    "defaults": {
                        "enable_randomized_pet_name_by_default": true,
                        "provider": "codex"
                    }
                }"#,
            ))
            .await
            .unwrap();
        assert_eq!(
            resp.status(),
            StatusCode::OK,
            "every key the modal can send must be accepted"
        );

        let raw = read_raw_config_text(&app).await;
        for expected in [
            "copy_on_select = false",
            "drag_selects_text = false",
            "compose_bar = \"never\"",
            "mobile_accessory_bar = false",
            "upload_write_gitignore = false",
            "auto_reopen_agents = true",
            "always_show_tab_strip = true",
            "tab_reaches_agent = true",
            "extended_keys = \"off\"",
            "nerd_font_icons = true",
            "status_clear_seconds = 42",
            "attention_grace_seconds = 11",
            "hint_toast_limit = 3",
            "attention_indicator = false",
            "attention_on_bell = false",
            "pr_banner_position = \"top\"",
            "web_notifications = true",
            "hyperlinks = false",
            "enable_randomized_pet_name_by_default = true",
            "provider = \"codex\"",
            "disable_automated_welcome_screen = true",
            "disable_release_notes = true",
            "terminal_font_family = \"Fira Code\"",
            "terminal_font_size = 18",
        ] {
            assert!(
                raw.contains(expected),
                "expected {expected:?} to persist, got:\n{raw}"
            );
        }
    }

    /// The `defaults` group is the one that drifted out of the TS body type
    /// unnoticed, so pin it end to end at the HTTP boundary on its own.
    #[tokio::test]
    async fn set_settings_applies_the_defaults_group_end_to_end() {
        let (_tmp, app) = router_no_auth();
        let (status, reply) = answer(
            &app,
            json_req(
                "PATCH",
                "/api/v1/config/settings",
                r#"{"defaults":{"enable_randomized_pet_name_by_default":true,"provider":"codex"}}"#,
            ),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "the PATCH answered: {reply}");

        let raw = read_raw_config_text(&app).await;
        assert!(
            raw.contains("enable_randomized_pet_name_by_default = true"),
            "the defaults group must persist: {raw}"
        );
        assert!(
            raw.contains("provider = \"codex\""),
            "the defaults group must persist: {raw}"
        );
    }

    /// A rejected value must take the WHOLE patch down, including valid fields
    /// in OTHER groups. `set_settings_rejects_an_unconfigured_default_provider_with_400`
    /// covers the lone-invalid-field case; this covers the all-or-nothing part,
    /// which is the half a partial apply would break.
    #[tokio::test]
    async fn set_settings_rejects_a_whole_patch_when_one_group_is_invalid() {
        let (_tmp, app) = router_no_auth();
        let before = read_raw_config_text(&app).await;

        let resp = app
            .clone()
            .oneshot(json_req(
                "PATCH",
                "/api/v1/config/settings",
                r#"{"ui":{"copy_on_select":false},"defaults":{"provider":"not-a-real-provider"}}"#,
            ))
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::BAD_REQUEST);
        assert_eq!(
            reason_and_field(&resp),
            (Some("invalid"), Some("defaults.provider"))
        );

        let after = read_raw_config_text(&app).await;
        assert_eq!(
            before, after,
            "a rejected provider must not partially apply the rest of the patch"
        );
    }

    #[tokio::test]
    async fn set_settings_refuses_an_unknown_enum_value() {
        let (_tmp, app) = router_no_auth();
        let before = read_raw_config_text(&app).await;

        let resp = app
            .clone()
            .oneshot(json_req(
                "PATCH",
                "/api/v1/config/settings",
                r#"{"ui":{"pr_banner_position":"sideways"}}"#,
            ))
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::BAD_REQUEST);
        assert_eq!(
            reason_and_field(&resp),
            (Some("invalid"), Some("ui.pr_banner_position"))
        );

        for (body, field) in [
            (r#"{"ui":{"extended_keys":"kitty"}}"#, "ui.extended_keys"),
            (r#"{"ui":{"compose_bar":"sometimes"}}"#, "ui.compose_bar"),
        ] {
            let resp = app
                .clone()
                .oneshot(json_req("PATCH", "/api/v1/config/settings", body))
                .await
                .unwrap();
            assert_eq!(resp.status(), StatusCode::BAD_REQUEST, "{body}");
            assert_eq!(reason_and_field(&resp), (Some("invalid"), Some(field)));
        }

        let after = read_raw_config_text(&app).await;
        assert_eq!(
            before, after,
            "a rejected enum value must not mutate config"
        );
    }

    #[tokio::test]
    async fn set_settings_empty_patch_is_a_noop_200() {
        let (_tmp, app) = router_no_auth();
        let before = read_raw_config_text(&app).await;

        let resp = app
            .clone()
            .oneshot(json_req("PATCH", "/api/v1/config/settings", "{}"))
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);

        let after = read_raw_config_text(&app).await;
        assert_eq!(before, after, "an empty patch must not mutate config");
    }

    #[tokio::test]
    async fn set_settings_ignores_absent_fields() {
        let (_tmp, app) = router_no_auth();

        // Set the PR banner position first.
        let resp = app
            .clone()
            .oneshot(json_req(
                "PATCH",
                "/api/v1/config/settings",
                r#"{"ui":{"pr_banner_position":"top"}}"#,
            ))
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);

        // A second patch that only touches an unrelated field must leave the
        // PR banner position untouched.
        let resp = app
            .clone()
            .oneshot(json_req(
                "PATCH",
                "/api/v1/config/settings",
                r#"{"ui":{"status_clear_seconds":8}}"#,
            ))
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);

        let raw = read_raw_config_text(&app).await;
        assert!(raw.contains("pr_banner_position = \"top\""), "raw: {raw}");
        assert!(raw.contains("status_clear_seconds = 8"), "raw: {raw}");
    }

    #[tokio::test]
    async fn set_settings_rejects_unknown_top_level_key_with_400() {
        let (_tmp, app) = router_no_auth();
        let resp = app
            .oneshot(json_req(
                "PATCH",
                "/api/v1/config/settings",
                r#"{"server":{"title":"hacked"}}"#,
            ))
            .await
            .unwrap();
        // `deny_unknown_fields` rejects a "server" group outright: title/favicon
        // stay on the dedicated instance-identity endpoint, not this one.
        assert_eq!(resp.status(), StatusCode::BAD_REQUEST);
        assert_eq!(reason_and_field(&resp), (Some("invalid"), None));
    }

    #[tokio::test]
    async fn set_settings_rejects_unknown_field_within_a_group_with_400() {
        let (_tmp, app) = router_no_auth();
        let resp = app
            .oneshot(json_req(
                "PATCH",
                "/api/v1/config/settings",
                r#"{"ui":{"not_a_real_field":true}}"#,
            ))
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::BAD_REQUEST);
    }

    #[tokio::test]
    async fn set_settings_accepts_a_capabilities_patch() {
        let (_tmp, app) = router_no_auth();
        let resp = app
            .clone()
            .oneshot(json_req(
                "PATCH",
                "/api/v1/config/settings",
                r#"{"capabilities":{"web_notifications":false,"hyperlinks":false}}"#,
            ))
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);

        let raw = read_raw_config_text(&app).await;
        assert!(raw.contains("web_notifications = false"), "raw: {raw}");
        assert!(raw.contains("hyperlinks = false"), "raw: {raw}");
    }

    // The `[defaults]` group is the first non-`ui`/`capabilities` group on this
    // PATCH. It exists because the Preferences dialog carries the random
    // pet-name default. Unlike `github_integration` (whose flip has PR-sync side
    // effects and therefore keeps its dedicated endpoint), this is a plain field
    // write, so it rides the generic settings PATCH.
    #[tokio::test]
    async fn set_settings_accepts_a_defaults_patch() {
        let (_tmp, app) = router_no_auth();
        let resp = app
            .clone()
            .oneshot(json_req(
                "PATCH",
                "/api/v1/config/settings",
                r#"{"defaults":{"enable_randomized_pet_name_by_default":true}}"#,
            ))
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);

        let raw = read_raw_config_text(&app).await;
        assert!(
            raw.contains("enable_randomized_pet_name_by_default = true"),
            "raw: {raw}"
        );
    }

    #[tokio::test]
    async fn set_settings_rejects_unknown_field_within_defaults_with_400() {
        let (_tmp, app) = router_no_auth();
        let resp = app
            .oneshot(json_req(
                "PATCH",
                "/api/v1/config/settings",
                r#"{"defaults":{"not_a_real_field":true}}"#,
            ))
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::BAD_REQUEST);
    }

    // `defaults.provider` is the GLOBAL default provider (distinct from a
    // project's own `default_provider` override). It rides this generic patch
    // because, like the pet-name default, flipping it is a plain field write
    // with no side effects.
    #[tokio::test]
    async fn set_settings_accepts_a_valid_default_provider_patch() {
        let (_tmp, app) = router_no_auth();
        let resp = app
            .clone()
            .oneshot(json_req(
                "PATCH",
                "/api/v1/config/settings",
                r#"{"defaults":{"provider":"codex"}}"#,
            ))
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);

        let raw = read_raw_config_text(&app).await;
        assert!(raw.contains("provider = \"codex\""), "raw: {raw}");
    }

    // Test engines default to the five built-in providers (claude, codex,
    // opencode, copilot, grok; see `Config::default()`/`default_provider_commands()`),
    // so a name outside that set is unconfigured and must be refused, mirroring
    // `set_settings_refuses_an_unknown_enum_value` for `pr_banner_position`.
    #[tokio::test]
    async fn set_settings_refuses_an_unconfigured_default_provider() {
        let (_tmp, app) = router_no_auth();
        let before = read_raw_config_text(&app).await;

        let resp = app
            .clone()
            .oneshot(json_req(
                "PATCH",
                "/api/v1/config/settings",
                r#"{"defaults":{"provider":"not-a-real-provider"}}"#,
            ))
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::BAD_REQUEST);
        assert_eq!(
            reason_and_field(&resp),
            (Some("invalid"), Some("defaults.provider"))
        );

        let after = read_raw_config_text(&app).await;
        assert_eq!(
            before, after,
            "an unconfigured provider must not mutate config"
        );
    }

    #[tokio::test]
    async fn preference_toggles_accept_a_post_with_no_body() {
        for uri in [
            "/api/v1/defaults/toggle-randomized-pet-name",
            "/api/v1/ui/toggle-pr-banner-position",
            "/api/v1/ui/toggle-github-integration",
            "/api/v1/ui/toggle-copy-on-select",
            "/api/v1/ui/toggle-always-show-tab-strip",
            "/api/v1/ui/toggle-hide-finished-pull-requests",
        ] {
            let (_tmp, app) = router_no_auth();
            let resp = app
                .oneshot(
                    Request::builder()
                        .method("POST")
                        .uri(uri)
                        .body(axum::body::Body::empty())
                        .unwrap(),
                )
                .await
                .unwrap();
            assert_eq!(resp.status(), StatusCode::OK, "POST {uri}");
        }
    }
}
