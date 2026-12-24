use super::components::{FocusStep, next_focus};
use super::modal::{ModalKeyStep, binding_lookup_is_suppressed, focus_move_step, modal_key_step};
use super::mouse_targets::cursor_from_single_line_click;
use super::text_input::TextInput;
use super::{
    App, BranchOfferAnswer, BrowsePurpose, CenterMode, ChangeAgentProviderMode,
    ChangeAgentProviderOption, ChangeAgentProviderPrompt, ChangeDefaultProviderOption,
    ChangeDefaultProviderPrompt, ChangeProjectDefaultProviderOption,
    ChangeProjectDefaultProviderPrompt, ChangeThemePrompt, CloneDraft, CloneProjectFocus,
    ConfigureFieldFocus, ConfirmFocus, ConfirmKillRunningPrompt, ConfirmNonDefaultBranchFocus,
    DIFF_STATUS_KEY, DeleteAgentFocus, DeleteReport, DockLayout, FocusPane, FullscreenOverlay,
    InputTarget, KillRunningAction, KillRunningFocus, KillRunningPrompt, KillableRuntime,
    KillableRuntimeKind, LaunchView, LeftItem, NameNewAgentFocus, NameStandaloneAgentFocus,
    OverlayMouseLayout, PendingDiff, PersistFinalOutcome, PickProjectWorktreePrompt,
    PrLookupFinalOutcome, PrLookupWait, ProjectAction, ProjectActionsPrompt, ProjectActionsTarget,
    ProjectChooserEntry, ProjectChooserIntent, PromptState, PullRequestInputFocus,
    RecreateWorkingCopyFocus, RenameSessionFocus, ReviewCopyQuestion, RuntimeTargetId,
    SLOW_DIFF_READ, SearchableList, StandaloneFolder, StartupCommandLogPrompt, StartupLogViewer,
    TuiCheckoutInspectOutcome, TuiDeleteOutcome, TuiServerFlipOutcome, WorktreesFinalOutcome,
    diff_read_busy, kill_running_matches, pick_project_matches, preflight_server_listeners,
    project_display_name,
};
use crate::app::ui_jobs::RequestKind;
use crate::editor;
use crate::keybindings::{Action, BindingScope, text_field_owns_key};
use crate::model::{AgentSession, Project, ProjectBranchStatus, ProviderKind, SessionSurface};
use crate::statusline::StatusTone;
use crate::{git, logger};
use anyhow::Result;
use crossterm::event::{KeyCode, KeyEvent};
use dux_core::clone_project::UpfrontReviewCopy;
use dux_core::conversation::ConversationOnClose;
use dux_core::engine::status_op::PendingStatusOp;
use dux_core::engine::{
    Command, EventReaction, FinishDeleteSessionOutcome, WaitedSave, WorktreeRemoval,
};
use dux_core::ids::{SessionIdRef, TabId, TabIdRef};
use dux_core::model::CompanionTerminal;
use dux_core::model::TerminalOwner;
use dux_core::project_browser::{AddPathProbe, RepositoryProbe, leading_branch_for_project};
use dux_core::prose::Prose;
use dux_core::worker::ReviewCopyConsent;
use dux_core::worker::{
    AgentLaunchKind, AgentLaunchRequest, BranchWarningKind, CreateAgentBranchInspection,
    CreateAgentRequest, NonDefaultBranchAction, ProjectPersistenceAction, PullTarget, WorkerEvent,
};
use std::collections::HashSet;
use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::sync::{Arc, mpsc};
use std::thread;
use std::time::Instant;
use uuid::Uuid;

/// Where a clone of `address` goes by default: the repository's folder name
/// inside `start_folder`, or the start folder while the address names no repository.
pub(crate) fn clone_destination_for(
    start_folder: &Path,
    address: &str,
    hosts: &dux_core::gh::GithubHosts,
) -> String {
    let name = dux_core::clone_project::clone_dir_name(address, hosts).unwrap_or_default();
    // A start folder spelled relative to the working directory would be read
    // against the server's directory by the clone, not this one.
    let start_folder = if start_folder.is_relative() {
        std::path::absolute(start_folder).unwrap_or_else(|_| start_folder.to_path_buf())
    } else {
        start_folder.to_path_buf()
    };
    start_folder.join(name).display().to_string()
}

/// Flip the randomized-name box; ticking fills `input` with a fresh pet name and
/// unticking clears it only if the user has not typed over it.
pub(super) fn flip_randomized_name(
    input: &mut TextInput,
    ticked: &mut bool,
    generated: &mut Option<String>,
) {
    *ticked = !*ticked;
    if *ticked {
        let name = crate::git::docker_style_name();
        input.set_text(name.clone());
        *generated = Some(name);
        return;
    }
    if generated.as_deref() == Some(input.text.as_str()) {
        input.clear();
    }
    *generated = None;
}

fn set_create_agent_request_custom_name(request: &mut CreateAgentRequest, name: String) {
    match request {
        CreateAgentRequest::NewProject { custom_name, .. }
        | CreateAgentRequest::ForkSession { custom_name, .. }
        | CreateAgentRequest::PullRequest { custom_name, .. }
        | CreateAgentRequest::ExistingManagedWorktree { custom_name, .. }
        | CreateAgentRequest::ExternalWorktree { custom_name, .. } => {
            *custom_name = Some(name);
        }
        // A standalone create resolves its title before dispatching, so its field
        // is a plain `title` rather than an optional custom name.
        CreateAgentRequest::Standalone { title, .. }
        | CreateAgentRequest::StandaloneInNewFolder { title, .. } => {
            *title = name;
        }
    }
}

impl App {
    /// Re-derive an open clone form's suggested destination from the current
    /// GitHub hosts, unless the user has edited it.
    pub(crate) fn refresh_clone_destination_suggestion(&mut self) {
        let hosts = self.engine.clone_github_hosts();
        if let PromptState::CloneProject {
            address,
            destination,
            destination_edited: false,
            start_folder,
            pull_request: None,
            ..
        } = &mut self.prompt
        {
            destination.set_text(clone_destination_for(start_folder, &address.text, &hosts));
        }
    }

    pub(crate) fn open_project_browser(&mut self) {
        {
            self.open_folder_browser(BrowsePurpose::AddProject);
        }
    }

    /// Ask for a new standalone agent's name, pre-filled with a random pet name
    /// when that default is on.
    pub(crate) fn open_new_standalone_agent(&mut self) {
        let mut input = TextInput::new().with_char_map(crate::git::agent_name_char_map);
        let randomized_name = self
            .engine
            .config
            .defaults
            .enable_randomized_pet_name_by_default
            .then(crate::git::docker_style_name);
        if let Some(name) = &randomized_name {
            input.insert_str(name);
        }
        self.prompt = PromptState::NameStandaloneAgent {
            folder: crate::app::StandaloneFolder::New,
            input,
            randomize_name: randomized_name.is_some(),
            randomized_name,
            focus: crate::app::NameStandaloneAgentFocus::Input,
        };
    }

    /// Pick an existing folder to run a provider in, through the add-project
    /// folder browser with the purpose switched.
    pub(crate) fn open_standalone_agent_browser(&mut self) {
        {
            self.open_folder_browser(BrowsePurpose::StandaloneAgent);
        }
    }

    /// Ask what to call the standalone agent about to run in the folder the
    /// browser just committed to. A plain folder is the ordinary case here.
    pub(crate) fn open_standalone_agent_name_prompt(&mut self, path: String) {
        self.prompt = PromptState::NameStandaloneAgent {
            folder: crate::app::StandaloneFolder::Picked(path),
            input: TextInput::new().with_char_map(crate::git::agent_name_char_map),
            randomize_name: false,
            randomized_name: None,
            focus: crate::app::NameStandaloneAgentFocus::Input,
        };
    }

    /// What the open standalone name prompt would create right now, or `None`
    /// when it is not open; the `Err` is the engine's own refusal.
    pub(crate) fn planned_standalone_agent_create(
        &self,
    ) -> Option<Result<(CreateAgentRequest, dux_core::status_text::StatusText)>> {
        match &self.prompt {
            PromptState::NameStandaloneAgent { folder, input, .. } => {
                Some(self.plan_standalone_agent(folder, &input.text, None))
            }
            PromptState::ChangeAgentProvider(ChangeAgentProviderPrompt {
                mode: ChangeAgentProviderMode::NewStandaloneAgent { folder, name, .. },
                options,
                selected,
                ..
            }) => {
                let provider = options.get(*selected).map(|o| o.provider.as_str());
                Some(self.plan_standalone_agent(folder, name, provider))
            }
            _ => None,
        }
    }

    /// The engine's plan for a standalone agent in `folder`; `None` for the
    /// provider is the global default, and an empty name means the folder's own.
    fn plan_standalone_agent(
        &self,
        folder: &crate::app::StandaloneFolder,
        name: &str,
        provider: Option<&str>,
    ) -> Result<(CreateAgentRequest, dux_core::status_text::StatusText)> {
        match folder {
            crate::app::StandaloneFolder::New => self
                .engine
                .plan_standalone_agent_in_new_folder(name, provider),
            crate::app::StandaloneFolder::Picked(folder) => {
                self.engine.plan_standalone_agent(folder, name, provider)
            }
        }
    }

    /// The options of the standalone agent's provider question: every
    /// configured provider, with the effective global default marked.
    fn standalone_provider_options(&self) -> Vec<ChangeAgentProviderOption> {
        let default = self.engine.config.default_provider();
        self.engine
            .config
            .providers
            .commands
            .keys()
            .map(|name| {
                let provider = ProviderKind::new(name.clone());
                ChangeAgentProviderOption {
                    is_current: provider == default,
                    supports_resume: self.engine.provider_continues(&provider),
                    provider,
                    resume_available: false,
                }
            })
            .collect()
    }

    /// Ask which provider the standalone agent `request` plans runs; `false`
    /// means create it at once, as with one provider configured.
    fn ask_standalone_agent_provider(
        &mut self,
        folder: crate::app::StandaloneFolder,
        name: String,
        randomized_name: Option<String>,
        request: &CreateAgentRequest,
    ) -> bool {
        let options = self.standalone_provider_options();
        if options.len() <= 1 {
            return false;
        }
        let (label, path) = match request {
            CreateAgentRequest::Standalone { folder, title, .. } => {
                (title.clone(), folder.to_string_lossy().to_string())
            }
            CreateAgentRequest::StandaloneInNewFolder { root, title, .. } => (
                title.clone(),
                dux_core::agent_folders::folder_path_for(root, title)
                    .to_string_lossy()
                    .to_string(),
            ),
            CreateAgentRequest::NewProject { .. }
            | CreateAgentRequest::PullRequest { .. }
            | CreateAgentRequest::ForkSession { .. }
            | CreateAgentRequest::ExistingManagedWorktree { .. }
            | CreateAgentRequest::ExternalWorktree { .. } => return false,
        };
        let selected = options.iter().position(|o| o.is_current).unwrap_or(0);
        self.prompt = PromptState::ChangeAgentProvider(ChangeAgentProviderPrompt {
            session_id: String::new(),
            tab_id: String::new(),
            session_label: label,
            worktree_path: path,
            options,
            selected,
            mode: ChangeAgentProviderMode::NewStandaloneAgent {
                folder,
                name,
                randomized_name,
            },
        });
        self.set_prompt_hint(
            "Choose the provider the new standalone agent runs. The global default is selected.",
        );
        true
    }

    /// Confirm on the standalone name field: ask the provider, or create the
    /// agent; a refusal returns to the name step with what was typed.
    pub(crate) fn confirm_standalone_agent_name(&mut self) {
        let PromptState::NameStandaloneAgent { input, folder, .. } = &self.prompt else {
            return;
        };
        let typed = input.text.trim();
        if typed.is_empty() && *folder == crate::app::StandaloneFolder::New {
            self.set_error(
                "Give the agent a name first: dux names the folder it creates after the agent.",
            );
            return;
        }
        if !typed.is_empty() && !crate::git::is_valid_agent_name(typed) {
            let refusal = crate::git::invalid_agent_name_refusal(typed);
            self.set_error(refusal);
            return;
        }
        let (request, busy_message) = match self.planned_standalone_agent_create() {
            Some(Ok(planned)) => planned,
            Some(Err(err)) => {
                self.set_error(dux_core::status_text![
                    "Could not create the standalone agent: ",
                    dux_core::status_text::StatusText::from_error_chain(&err)
                ]);
                return;
            }
            None => return,
        };
        let PromptState::NameStandaloneAgent {
            input,
            folder,
            randomized_name,
            ..
        } = std::mem::replace(&mut self.prompt, PromptState::None)
        else {
            return;
        };
        if !self.ask_standalone_agent_provider(
            folder.clone(),
            input.text.clone(),
            randomized_name.clone(),
            &request,
        ) {
            self.dispatch_standalone_create(
                folder,
                input.text,
                randomized_name,
                request,
                busy_message,
            );
        }
    }

    /// Back to the standalone name step for `folder`, with `name` typed and the
    /// pet name box ticked when it made a name before.
    pub(crate) fn reopen_standalone_name(
        &mut self,
        folder: crate::app::StandaloneFolder,
        name: String,
        randomized_name: Option<String>,
    ) {
        let mut input = TextInput::new().with_char_map(crate::git::agent_name_char_map);
        input.set_text(name);
        self.prompt = PromptState::NameStandaloneAgent {
            folder,
            input,
            randomize_name: randomized_name.is_some(),
            randomized_name,
            focus: crate::app::NameStandaloneAgentFocus::Input,
        };
    }

    /// A standalone create this surface sent was refused after it was
    /// dispatched: back to its name step, or as soon as the open dialog closes.
    pub(crate) fn standalone_create_refused(&mut self, op_id: &str) {
        let Some(draft) = self.standalone_create.take_if(|draft| draft.op_id == op_id) else {
            return;
        };
        self.standalone_refused
            .push(crate::app::HeldStandaloneRefusal {
                draft,
                reason: None,
            });
        self.reopen_refused_standalone_name();
    }

    /// Keep the refusal each held create's final put on the status line, so
    /// its name step can say why when it reopens later.
    pub(crate) fn note_held_standalone_refusals(&mut self) {
        if self
            .standalone_refused
            .iter()
            .all(|held| held.reason.is_some())
        {
            return;
        }
        let shown = self.status.snapshot();
        for held in &mut self.standalone_refused {
            if held.reason.is_none() {
                held.reason = shown
                    .iter()
                    .find(|status| status.key.as_deref() == Some(held.draft.op_id.as_str()))
                    .cloned();
            }
        }
    }

    pub(crate) fn reopen_refused_standalone_name(&mut self) {
        if !matches!(self.prompt, PromptState::None) {
            return;
        }
        let Some(held) = self.standalone_refused.pop() else {
            return;
        };
        self.reopen_standalone_name(
            held.draft.folder,
            held.draft.name,
            held.draft.randomized_name,
        );
        if let Some(reason) = held.reason
            && !self
                .status
                .snapshot()
                .iter()
                .any(|status| status.message == reason.message)
        {
            self.status.set_scoped(
                Instant::now(),
                None,
                dux_core::statusline::StatusTone::from_wire(&reason.tone),
                dux_core::status_text::StatusText::from_parts(reason.message, reason.segments),
                dux_core::statusline::StatusScope::All,
                dux_core::statusline::Stickiness::Dismisses,
            );
        }
        self.mark_frame_dirty();
    }

    /// Send a planned standalone create, remembering what was typed so a
    /// refusal that comes back from the worker can reopen the name step.
    fn dispatch_standalone_create(
        &mut self,
        folder: crate::app::StandaloneFolder,
        name: String,
        randomized_name: Option<String>,
        request: CreateAgentRequest,
        busy_message: dux_core::status_text::StatusText,
    ) {
        let was_in_flight = self
            .engine
            .is_in_flight(&dux_core::engine::InFlightKey::CreateAgent);
        if let Err(err) = self.dispatch_create_agent_request(request, busy_message) {
            self.reopen_standalone_name(folder, name, randomized_name);
            self.set_error(format!("Could not create the standalone agent: {err:#}"));
            return;
        }
        let accepted = !was_in_flight
            && self
                .engine
                .is_in_flight(&dux_core::engine::InFlightKey::CreateAgent);
        match self.engine.last_created_op_id.clone() {
            Some(op_id) if accepted => {
                self.standalone_create = Some(crate::app::StandaloneCreate {
                    op_id,
                    folder,
                    name,
                    randomized_name,
                });
            }
            // The engine refuses some creates with a status rather than an
            // error; that status is already on the line.
            _ => self.reopen_standalone_name(folder, name, randomized_name),
        }
    }

    fn open_folder_browser(&mut self, purpose: BrowsePurpose) {
        // A new browser: whatever an earlier one had out is not its answer.
        self.browser_add.instance += 1;
        self.browser_add.checking = None;
        self.path_completion.ask = None;
        let start_dir = dux_core::project_browser::resolve_start_dir(&self.engine.config);
        self.prompt = PromptState::BrowseProjects {
            purpose,
            current_dir: start_dir.clone(),
            entries: Vec::new(),
            loading: true,
            selected: 0,
            filter: TextInput::new(),
            searching: false,
            editing_path: false,
            path_input: TextInput::new(),
            tab_completions: Vec::new(),
            tab_index: 0,
            project_chooser: crate::app::StandaloneProjectChooser::default(),
        };
        self.engine.spawn_browser_entries(&start_dir);
        let chooser_has_keys =
            purpose == BrowsePurpose::StandaloneAgent && self.open_standalone_project_chooser();
        {
            let open = self.bindings.label_for(Action::OpenEntry);
            let add = self.bindings.label_for(Action::AddCurrentDir);
            let search = self.bindings.label_for(Action::SearchToggle);
            let goto = self.bindings.label_for(Action::GoToPath);
            let what = match purpose {
                BrowsePurpose::AddProject => "adds current dir",
                BrowsePurpose::StandaloneAgent => "runs an agent in current dir",
            };
            if chooser_has_keys {
                // The project list has the keys on this first frame; the status
                // describes only those.
                let confirm = self.bindings.label_for(Action::Confirm);
                let switch = self.bindings.label_for(Action::FocusNext);
                self.set_info(format!(
                    "Standalone agent: {confirm} on a project browses to its folder. {switch} \
                     moves to the folder browser, where {add} {what}.",
                ));
            } else {
                self.set_info(format!(
                    "Folder browser: {open} opens folders, {add} {what}, {search} to search, {goto} to go to a path.",
                ));
            }
        }
    }

    /// Fill the just-opened picker's project chooser from what the engine knows,
    /// checking the folders on a worker.
    fn open_standalone_project_chooser(&mut self) -> bool {
        let inputs = self.engine.standalone_shortcut_inputs();
        let unchecked = dux_core::standalone_shortcuts::unchecked_shortcuts(&inputs);
        if unchecked.rows.is_empty() {
            return false;
        }
        if let PromptState::BrowseProjects {
            project_chooser, ..
        } = &mut self.prompt
        {
            *project_chooser = super::StandaloneProjectChooser {
                entries: unchecked
                    .rows
                    .into_iter()
                    .map(|row| {
                        shortcut_entry(
                            row.project_id,
                            row.name,
                            row.path,
                            row.folder_label,
                            dux_core::standalone_shortcuts::ShortcutCheck::Pending,
                        )
                    })
                    .collect(),
                caption: unchecked.caption,
                list: super::SearchableList::new(),
                focused: true,
            };
        }
        let instance = self.browser_add.instance;
        self.spawn_quiet_ui_job(
            move || dux_core::standalone_shortcuts::project_shortcuts(&inputs),
            move |app, list| app.finish_standalone_shortcut_check(instance, list.as_ref()),
        );
        true
    }

    /// The worker's answer about the project shortcuts' folders, for the picker
    /// that was `instance` when it asked; `None` is a worker that stopped.
    pub(crate) fn finish_standalone_shortcut_check(
        &mut self,
        instance: u64,
        list: Option<&dux_core::standalone_shortcuts::ProjectShortcutList>,
    ) {
        if self.browser_add.instance != instance
            || !matches!(
                self.prompt,
                PromptState::BrowseProjects {
                    purpose: BrowsePurpose::StandaloneAgent,
                    ..
                }
            )
        {
            return;
        }
        let Some(list) = list else {
            if let PromptState::BrowseProjects {
                project_chooser, ..
            } = &mut self.prompt
            {
                for entry in &mut project_chooser.entries {
                    entry.shortcut = Some(dux_core::standalone_shortcuts::ShortcutCheck::Failed);
                }
            }
            let switch = self.bindings.label_for(Action::FocusNext);
            self.set_warning(format!(
                "dux could not check your projects' folders, so none of them can be picked as \
                 a shortcut here. Press {switch} for the folder browser and browse to the \
                 folder by hand, or close the picker and open it again; dux.log has the \
                 details.",
            ));
            return;
        };
        self.set_checked_project_shortcuts(list);
    }

    /// Put core's checked rows into the open picker, keeping the cursor, query
    /// and keys where they are.
    pub(crate) fn set_checked_project_shortcuts(
        &mut self,
        list: &dux_core::standalone_shortcuts::ProjectShortcutList,
    ) {
        let PromptState::BrowseProjects {
            purpose: BrowsePurpose::StandaloneAgent,
            project_chooser,
            ..
        } = &mut self.prompt
        else {
            return;
        };
        project_chooser.entries = list
            .rows
            .iter()
            .map(|row| {
                shortcut_entry(
                    row.project_id.clone(),
                    row.name.clone(),
                    row.path.clone(),
                    row.folder_label.clone(),
                    dux_core::standalone_shortcuts::ShortcutCheck::Checked(row.state),
                )
            })
            .collect();
        project_chooser.caption = list.caption;
        let visible = project_chooser.visible().len();
        project_chooser.list.clamp_selected(visible);
    }

    /// Add the repository at `raw_path` as a project, reading what git says on a
    /// worker; the dialogs' test door.
    #[cfg(test)]
    pub(crate) fn add_project(&mut self, raw_path: &str, name: String) {
        self.spawn_add_path_probe(raw_path, move |app: &mut App, probe| match probe {
            None => {}
            Some(AddPathProbe::Repository(repository)) => {
                if let Err(error) = app.add_probed_project(repository, name) {
                    app.set_error(format!("{error:#}"));
                }
            }
            Some(AddPathProbe::Initable { add_refusal, .. }) => app.set_error(add_refusal),
            Some(AddPathProbe::Refused(message)) => app.set_error(message),
        });
    }

    /// Read what the add-project flows need to know about `raw_path` on a
    /// worker, against the projects registered now, then run `then` with it.
    pub(crate) fn spawn_add_path_probe(
        &mut self,
        raw_path: &str,
        then: impl FnOnce(&mut App, Option<AddPathProbe>) + Send + 'static,
    ) {
        let raw = raw_path.to_string();
        let shown = raw_path.trim().to_string();
        let registered = self.engine.project_paths();
        self.spawn_ui_job(
            crate::app::ui_jobs::UiJob {
                busy: dux_core::status_text![
                    "Checking ",
                    n(shown.clone()),
                    " before adding it as a project\u{2026}"
                ],
                stopped: dux_core::status_text![
                    "dux could not finish checking ",
                    n(&shown),
                    ", so it was not added; dux.log has the details."
                ],
            },
            move || dux_core::project_browser::probe_add_path(&raw, &registered),
            then,
        );
    }

    /// The add once git has answered for a repository root: the dialog its
    /// state needs, or the add itself.
    pub(crate) fn add_probed_project(
        &mut self,
        repository: RepositoryProbe,
        name: String,
    ) -> Result<()> {
        use dux_core::add_project_plan::{AddProjectAction, AddProjectWarning};
        let RepositoryProbe {
            path,
            branch,
            inspection,
            stay_base,
        } = repository;
        logger::info(&format!("attempting to add project {}", path.display()));

        // Core's `add_project_plan` decides the action and warning; the probe has
        // already rejected blocked and non-repo paths.
        let plan = dux_core::add_project_plan::add_project_plan(&inspection);
        if matches!(plan.action, AddProjectAction::NeedsInitialCommit) {
            self.prompt = PromptState::ConfirmCreateInitialCommit {
                path: path.to_string_lossy().to_string(),
                name,
                focus: ConfirmFocus::Cancel,
            };
            return Ok(());
        }

        // A non-default-branch warning maps to the TUI's `BranchWarningKind`;
        // `None` falls through to the direct add.
        let warning_kind = match &plan.warning {
            AddProjectWarning::NotOnDefaultBranch { default_branch } => {
                Some(BranchWarningKind::Known {
                    default_branch: default_branch.clone(),
                })
            }
            AddProjectWarning::NotOnDefaultBranchUnknown => Some(BranchWarningKind::Heuristic),
            AddProjectWarning::None => None,
        };
        if let Some(kind) = warning_kind {
            self.prompt = PromptState::ConfirmNonDefaultBranch {
                add: crate::app::PendingProjectAdd {
                    path: path.to_string_lossy().to_string(),
                    name,
                },
                current_branch: branch,
                kind,
                focus: ConfirmNonDefaultBranchFocus::Cancel,
                // Only the known-default warning offers the checkout;
                // `can_checkout_default` is the core rule.
                checkout_default: plan.can_checkout_default,
            };
            return Ok(());
        }

        // No dialog, no checkout: new worktrees branch from where the folder is
        // (the default, or the fallback on a detached HEAD).
        let path_str = path.to_string_lossy().to_string();
        self.finish_add_project(&path_str, &name, branch, stay_base)
    }

    /// Saves the project to SQLite and config.toml inline, so the runtime list
    /// holds it with a final status when this returns.
    pub(crate) fn finish_add_project(
        &mut self,
        path: &str,
        name: &str,
        branch: String,
        leading_branch: String,
    ) -> Result<()> {
        let display_name = project_display_name(name, path);
        let status_message =
            dux_core::status_text!["Added project ", q(&display_name), " to workspace"];
        self.finish_add_project_with_status(path, name, branch, leading_branch, status_message)
    }

    pub(crate) fn finish_add_project_with_status(
        &mut self,
        path: &str,
        name: &str,
        branch: String,
        leading_branch: String,
        status_message: impl Into<dux_core::status_text::StatusText>,
    ) -> Result<()> {
        let path_buf = PathBuf::from(&path);
        let display_name = project_display_name(name, path);
        let project_id = Uuid::new_v4().to_string();
        let project = Project {
            id: project_id,
            name: display_name.clone(),
            path: path.to_string(),
            explicit_default_provider: None,
            default_provider: self.engine.config.default_provider(),
            leading_branch: Some(leading_branch),
            auto_reopen_agents: None,
            startup_command: None,
            env: std::collections::BTreeMap::new(),
            current_branch: branch,
            branch_status: ProjectBranchStatus::Unknown,
            path_missing: false,
            created_at: Some(chrono::Utc::now()),
        };
        logger::info(&format!("registered project {}", path_buf.display()));
        let reaction = self.engine.apply(Command::PersistProject {
            action: Box::new(ProjectPersistenceAction::Add {
                project: Box::new(project),
                status_message: status_message.into(),
            }),
            // Add is inline (returns its final immediately); no handler-resolved op.
            status_op_id: None,
        })?;
        // The add is inline and the reaction already carries the final status; a
        // trailing `set_busy` would run last and never resolve.
        self.apply_reaction(reaction);
        Ok(())
    }

    /// `new-agent` / `n`: open the project chooser to pick which project the new
    /// agent belongs to.
    pub(crate) fn create_agent_for_selected_project(&mut self) {
        {
            self.open_project_chooser(ProjectChooserIntent::NewAgent);
        }
    }

    /// Per-project body for `NewAgent`: kicks off branch inspection, which then
    /// opens the name prompt.
    pub(crate) fn begin_new_agent_for_project(&mut self, project: Project) {
        // Close the chooser (or any prior prompt) before dispatching; the name
        // prompt is opened later by the branch-inspection completion handler.
        self.prompt = PromptState::None;
        if project.path_missing {
            self.set_warning(dux_core::status_text![
                "Cannot create an agent in project ",
                q(&project.name),
                format!(": its folder is missing at {}.", project.path)
            ]);
            return;
        }
        self.dispatch_create_agent_branch_inspection(project);
    }

    /// Build one chooser row per project from the live engine state, in the core
    /// recency order the web picker mirrors.
    pub(crate) fn build_project_chooser_entries(&self) -> Vec<ProjectChooserEntry> {
        let order = dux_core::project_order::order_projects_by_recency(
            &self.engine.projects,
            &self.engine.sessions,
        );
        // The folder as the rows print it, and so as a search matches it.
        let start_dir = self.engine.config.defaults.start_directory.as_deref();
        order
            .into_iter()
            .filter_map(|index| self.engine.projects.get(index))
            .map(|project| ProjectChooserEntry {
                id: project.id.clone(),
                name: project.name.clone(),
                path: project.path.clone(),
                shown_folder: git::display_path_relative_to(&project.path, start_dir),
                agent_count: self.project_agent_count(&project.id),
                path_missing: project.path_missing,
                base_branch: project.leading_branch.clone(),
                orphaned: false,
                shortcut: None,
            })
            .collect()
    }

    /// One row per orphaned group, from the same core grouping the sidebar and
    /// the browser read.
    pub(crate) fn build_orphaned_group_entries(&self) -> Vec<ProjectChooserEntry> {
        dux_core::sidebar::build_sidebar(
            &self.engine.projects,
            &self.engine.sessions,
            &HashSet::new(),
            0,
        )
        .groups
        .into_iter()
        .filter(|group| group.orphaned)
        .map(|group| ProjectChooserEntry {
            agent_count: group.session_ids.len(),
            id: group.project_id,
            name: group.name,
            path: String::new(),
            shown_folder: String::new(),
            path_missing: false,
            base_branch: None,
            orphaned: true,
            shortcut: None,
        })
        .collect()
    }

    /// Open the project chooser for the given intent; with no projects it sets an
    /// error instead of showing an empty modal.
    pub(crate) fn open_project_chooser(&mut self, intent: ProjectChooserIntent) {
        {
            self.open_project_chooser_over(intent, None);
        }
    }

    /// [`Self::open_project_chooser`] narrowed to a set of project ids, for a
    /// pull-request reference that matched several projects.
    pub(crate) fn open_project_chooser_over(
        &mut self,
        intent: ProjectChooserIntent,
        only: Option<&[String]>,
    ) {
        let mut entries = self.build_project_chooser_entries();
        if intent.lists_orphans() {
            entries.extend(self.build_orphaned_group_entries());
        }
        if let Some(only) = only {
            entries.retain(|entry| only.iter().any(|id| id == &entry.id));
        }
        if entries.is_empty() {
            self.set_error("No projects yet. Add one first.");
            return;
        }
        self.input_target = InputTarget::None;
        self.fullscreen_overlay = FullscreenOverlay::None;
        self.prompt = PromptState::PickProject {
            intent,
            entries,
            list: SearchableList::new(),
        };
    }

    /// Confirm the highlighted project and dispatch by intent; an empty list is a
    /// no-op and a vanished project surfaces an error.
    pub(crate) fn confirm_project_chooser_selection(&mut self) -> Result<()> {
        let (intent, entry, list) = match &self.prompt {
            PromptState::PickProject {
                intent,
                entries,
                list,
            } => {
                // `list.selected` indexes the visible list; resolve to an entry.
                let visible = list.visible_indices(entries, pick_project_matches);
                match visible.get(list.selected).and_then(|i| entries.get(*i)) {
                    Some(entry) => (*intent, entry.clone(), list.clone()),
                    None => return Ok(()),
                }
            }
            _ => return Ok(()),
        };
        if entry.orphaned {
            return {
                self.confirm_orphaned_group_pick(intent, entry, list);
                Ok(())
            };
        }
        let Some(project) = self
            .engine
            .projects
            .iter()
            .find(|p| p.id == entry.id)
            .cloned()
        else {
            self.prompt = PromptState::None;
            self.set_error("That project is no longer available.");
            return Ok(());
        };
        match intent {
            ProjectChooserIntent::NewAgent => {
                self.begin_new_agent_for_project(project);
                Ok(())
            }
            ProjectChooserIntent::FromPr => {
                // The reference typed before stepping out to choose a project
                // travels back into the field.
                let seed = self.pending_pr_reference.take().unwrap_or_default();
                {
                    self.begin_pr_agent_for_project_with(project, seed);
                    Ok(())
                }
            }
            ProjectChooserIntent::FromPrReference => {
                // The reference is already typed, so this pick completes it; a
                // missing reference falls back to the project-first field.
                if let Some(raw_input) = self.pending_pr_reference.take() {
                    self.dispatch_pull_request_lookup(project, raw_input);
                } else {
                    self.begin_pr_agent_for_project(project);
                }
                Ok(())
            }
            ProjectChooserIntent::FromWorktree => {
                self.begin_worktree_agent_for_project(project);
                Ok(())
            }
            ProjectChooserIntent::ManageWorktrees => {
                self.begin_manage_worktrees_for_project(project, None);
                Ok(())
            }
            ProjectChooserIntent::Manage => {
                self.open_project_actions(
                    ProjectActionsTarget::Project { id: project.id },
                    Some(list),
                );
                Ok(())
            }
            ProjectChooserIntent::Action(action) => {
                self.prompt = PromptState::None;
                self.run_project_action(&project, action, None)
            }
            ProjectChooserIntent::ProjectTerminal => {
                self.prompt = PromptState::None;
                {
                    self.show_project_terminal(&project);
                    Ok(())
                }
            }
        }
    }

    /// An orphaned group was picked: manage opens its action list, anything else
    /// asks the removal question.
    fn confirm_orphaned_group_pick(
        &mut self,
        intent: ProjectChooserIntent,
        entry: ProjectChooserEntry,
        list: SearchableList,
    ) {
        if self.project_agent_count(&entry.id) == 0 {
            self.prompt = PromptState::None;
            self.set_error("That project is no longer available.");
            return;
        }
        if intent == ProjectChooserIntent::Manage {
            self.open_project_actions(
                ProjectActionsTarget::Orphaned {
                    project_id: entry.id,
                    name: entry.name,
                },
                Some(list),
            );
        } else {
            self.prompt = PromptState::None;
            self.confirm_remove_orphaned_group(entry.id, entry.name, None);
        }
    }

    pub(crate) fn continue_create_agent_after_branch_inspection(
        &mut self,
        mut project: Project,
        inspection: CreateAgentBranchInspection,
    ) {
        project.current_branch = inspection.current_branch;
        project.leading_branch = Some(inspection.leading_branch);
        let copy_start_warning = inspection.copy_start_warning;
        project.branch_status =
            if project.leading_branch.as_deref() == Some(&project.current_branch) {
                ProjectBranchStatus::Leading
            } else {
                ProjectBranchStatus::NotLeading
            };
        {
            self.open_name_new_agent_prompt(CreateAgentRequest::NewProject {
                project,
                custom_name: None,
                use_existing_branch: false,
                pull_before_create: self
                    .engine
                    .config
                    .defaults
                    .pull_before_creating_agent_by_default,
                copy_uncommitted_changes: self
                    .engine
                    .config
                    .defaults
                    .copy_uncommitted_changes_by_default,
                cloned: None,
            });
            if let PromptState::NameNewAgent {
                copy_start_warning: shown,
                ..
            } = &mut self.prompt
            {
                *shown = copy_start_warning;
            }
        }
    }

    /// `new-agent-from-worktree`: open the project chooser, then (per project)
    /// load that project's worktrees into `PickProjectWorktree`.
    pub(crate) fn create_agent_from_existing_worktree(&mut self) {
        {
            self.open_project_chooser(ProjectChooserIntent::FromWorktree);
        }
    }

    /// Per-project body for `FromWorktree`: opens the worktree picker and spawns
    /// the worktrees loader. Shared by the chooser and any direct selection path.
    pub(crate) fn begin_worktree_agent_for_project(&mut self, project: Project) {
        if project.path_missing {
            self.prompt = PromptState::None;
            self.set_warning(format!("Project path not found: {}", project.path));
            return;
        }

        self.input_target = InputTarget::None;
        self.fullscreen_overlay = FullscreenOverlay::None;
        self.prompt = PromptState::PickProjectWorktree(PickProjectWorktreePrompt {
            project: project.clone(),
            entries: Vec::new(),
            loading: true,
            selected: None,
            error: None,
        });
        // A `HandlerStatusOp` with a three-way outcome: the final depends on
        // whether the picker is still open when the worktrees arrive.
        let project_name = project.name.clone();
        let op = dux_core::engine::status_op("Loading git worktrees for the selected project...")
            .resolve_in_handler(move |o: &WorktreesFinalOutcome| match o {
                WorktreesFinalOutcome::Loaded => dux_core::engine::Final::info(
                    "Choose an available worktree to launch a new agent.",
                ),
                WorktreesFinalOutcome::Failed(error) => {
                    dux_core::engine::Final::error(dux_core::status_text![
                        "Failed to load worktrees for project ",
                        q(&project_name),
                        format!(": {error}")
                    ])
                }
                WorktreesFinalOutcome::Dismissed => dux_core::engine::Final::clear(),
            });
        let pending = self.engine.begin_status_op(&op);
        let op_id = op.id().to_string();
        self.pending_worktree_ops.insert(op_id.clone(), op);
        self.engine
            .spawn_project_worktrees_worker(project, Some(op_id));
        self.apply_reaction(dux_core::engine::EventReaction::Status(pending));
    }

    pub(crate) fn fork_selected_session(&mut self) {
        let Some(source_session) = self.selected_session().cloned() else {
            self.set_error("Select an agent session first to fork.");
            return;
        };
        // Forking copies a branch into a new worktree, which a standalone agent
        // has no half of.
        if let Err(err) = self.engine.branch_git_workspace(
            &source_session.id,
            "fork",
            dux_core::engine::STANDALONE_ADD_AS_PROJECT_REMEDY,
        ) {
            self.set_engine_error(&err);
            return;
        }
        // Fork is agent-scoped: the new worktree belongs to the SAME project as
        // the agent being forked. Derive it from the source session itself.
        let Some(project) = self
            .engine
            .projects
            .iter()
            .find(|p| Some(p.id.as_str()) == source_session.project_id())
            .cloned()
        else {
            self.set_error("Select an agent session first to fork.");
            return;
        };
        let source_label = source_session.display_label();

        {
            self.open_name_new_agent_prompt(CreateAgentRequest::ForkSession {
                project,
                source_session: Box::new(source_session),
                source_label,
                custom_name: None,
            });
        }
    }

    /// `new-agent-from-pr`: fail fast if gh integration is unavailable, then open
    /// the reference field with no project chosen.
    pub(crate) fn open_new_agent_from_pr_prompt(&mut self) {
        if !self.github_pr_agent_command_available() {
            self.set_error(
                "GitHub PR agent creation requires GitHub integration and an authenticated gh CLI.",
            );
            return;
        }
        self.invalidate_pull_request_resolution();
        self.input_target = InputTarget::None;
        self.fullscreen_overlay = FullscreenOverlay::None;
        self.pending_pr_reference = None;
        self.prompt = PromptState::PullRequestInput {
            project: None,
            input: TextInput::new(),
            focus: PullRequestInputFocus::Input,
        };
        self.set_info(
            "Paste a pull request link, or type owner/repo#123. dux finds the project it belongs to.",
        );
    }

    /// Per-project body for `FromPr`: opens the PR input for a project already
    /// chosen.
    pub(crate) fn begin_pr_agent_for_project(&mut self, project: Project) {
        {
            self.begin_pr_agent_for_project_with(project, String::new());
        }
    }

    /// [`Self::begin_pr_agent_for_project`] seeding the field with text the user
    /// has already typed.
    pub(crate) fn begin_pr_agent_for_project_with(&mut self, project: Project, seed: String) {
        if project.path_missing {
            self.prompt = PromptState::None;
            self.set_warning(dux_core::status_text![
                "Cannot create an agent from a PR: path not found for ",
                q(&project.name)
            ]);
            return;
        }
        // Retargeting the modal at a project supersedes any resolution still
        // out: its answer is about a question this screen is no longer asking.
        self.invalidate_pull_request_resolution();
        self.input_target = InputTarget::None;
        self.fullscreen_overlay = FullscreenOverlay::None;
        let mut input = TextInput::new();
        if !seed.is_empty() {
            input.set_text(seed);
        }
        self.prompt = PromptState::PullRequestInput {
            project: Some(project),
            input,
            focus: PullRequestInputFocus::Input,
        };
        self.set_info("Paste a GitHub PR URL or enter a PR number for the chosen project.");
    }

    /// Confirm on the reference field with no project chosen: parse it, then
    /// resolve it against every project's configured address on a worker.
    pub(crate) fn dispatch_pull_request_reference(&mut self, raw_input: String) {
        let reference = match dux_core::pr_reference::parse_typed_reference(&raw_input) {
            Ok(reference) => reference,
            Err(message) => {
                self.set_error(message);
                return;
            }
        };
        if reference.owner_repo.is_none() {
            self.set_error(
                "A pull request number on its own does not say which repository it is in. \
                 Paste a link, type owner/repo#123, or choose an existing project first.",
            );
            return;
        }
        let policy = self.engine.github_host_policy();
        // The typed host is gated before any per-project git work: a host `gh` is
        // not signed in to gets the authentication error.
        if let Some(host) = reference.host.as_deref()
            && !policy.allows(host)
        {
            self.set_error(dux_core::gh::host_not_signed_in(host));
            return;
        }
        let Some(repository) = reference.repository_label() else {
            self.set_error("That reference does not name a repository.");
            return;
        };

        // A resubmit supersedes whatever was already out: an earlier reply cannot
        // act on this screen.
        self.invalidate_pull_request_resolution();
        self.prompt = PromptState::None;
        let op =
            dux_core::engine::status_op(format!("Looking for the project for {repository}..."))
                .resolve_in_handler(|o: &PrLookupFinalOutcome| match o {
                    PrLookupFinalOutcome::HandedOff | PrLookupFinalOutcome::Failed => {
                        dux_core::engine::Final::clear()
                    }
                });
        let pending = self.engine.begin_status_op(&op);
        let op_id = op.id().to_string();
        self.pending_pr_lookup_ops.insert(op_id.clone(), op);
        // The op id is the generation stamp: a reply carrying another id belongs
        // to a screen the user has left.
        self.pending_pr_reference_op = Some(op_id.clone());
        // A lookup by link is the one the user wants now: the lookup this
        // screen was still awaiting stays in `pending_pr_lookup_ops` without
        // being awaited, so its answer opens nothing.
        self.pending_pr_lookup_op = PrLookupWait::Nothing;
        self.apply_reaction(dux_core::engine::EventReaction::Status(pending));

        let worker_tx = self.engine.worker_tx.clone();
        let projects = self.engine.projects.clone();
        let protocols = self.engine.github_git_protocols();
        let gh_program = self.engine.gh_probe.program.clone();
        thread::spawn(move || {
            use std::panic::AssertUnwindSafe;
            let tx_panic = worker_tx.clone();
            let op_id_panic = op_id.clone();
            let repository_panic = repository.clone();
            let raw_panic = raw_input.clone();
            if let Err(payload) = std::panic::catch_unwind(AssertUnwindSafe(|| {
                dux_core::pr_reference::run_reference_resolution_job(
                    &reference,
                    raw_input,
                    &projects,
                    &policy,
                    &protocols,
                    &gh_program,
                    &worker_tx,
                    Some(op_id),
                );
            })) {
                let reason = dux_core::engine::format_panic_payload(&*payload);
                dux_core::logger::error(&format!(
                    "pull-request-reference resolution worker panicked: {reason}"
                ));
                // A panic still completes the event, so the busy and the modal do
                // not strand.
                let _ = tx_panic.send(WorkerEvent::PullRequestReferenceResolved {
                    raw_input: raw_panic,
                    repository: repository_panic,
                    result: Err(reason),
                    offer: None,
                    clone_unavailable: None,
                    status_op_id: Some(op_id_panic),
                });
            }
        });
    }

    /// Forget the resolution this screen was waiting for, so its reply lands on
    /// nothing, and dismiss its busy.
    pub(crate) fn invalidate_pull_request_resolution(&mut self) {
        let Some(op_id) = self.pending_pr_reference_op.take() else {
            return;
        };
        if let Some(op) = self.pending_pr_lookup_ops.remove(&op_id) {
            self.apply_reaction(op.resolve(&PrLookupFinalOutcome::HandedOff).into_reaction());
        }
    }

    /// What the resolution worker's answer means on screen: one, several, or no
    /// matching project, each keeping the reference the user typed.
    pub(crate) fn apply_pull_request_reference_resolution(
        &mut self,
        raw_input: String,
        repository: &str,
        result: Result<dux_core::pr_reference::ReferenceResolution, String>,
        offer: Option<dux_core::pr_reference::PullRequestCloneFacts>,
        clone_unavailable: Option<String>,
    ) {
        let resolution = match result {
            Ok(resolution) => resolution,
            Err(reason) => {
                self.set_error(format!(
                    "dux could not work out which project {repository} is open in: {reason}. \
                     Try again, or choose an existing project."
                ));
                return;
            }
        };
        let matches = &resolution.matches;
        match matches.len() {
            1 => {
                let project = matches[0].clone();
                {
                    self.dispatch_pull_request_lookup(project, raw_input);
                }
            }
            0 => {
                // The pull request exists and a clone can be offered: the form
                // names it and keeps the existing-project route one stop away.
                if let Some(offer) = offer {
                    self.open_pull_request_clone_form(
                        raw_input,
                        resolution.uninspected_summary(),
                        offer,
                    );
                    return;
                }
                self.pending_pr_reference = Some(raw_input);
                // With a project it could not inspect, "no project is a checkout
                // of this" is a certainty dux does not have.
                let mut sentence = match resolution.uninspected_summary() {
                    None => format!(
                        "No project in dux is a checkout of {repository}. Choose a project that \
                         already has it, or add one from a directory on disk."
                    ),
                    Some(summary) => format!(
                        "No project dux could check is a checkout of {repository}, and dux \
                         could not check every project ({summary}). Choose a project that \
                         already has it, or add one from a directory on disk."
                    ),
                };
                if let Some(unavailable) = clone_unavailable {
                    let _ = write!(
                        sentence,
                        " dux could not look the pull request up to offer a clone: {unavailable}"
                    );
                }
                self.set_warning(sentence);
                {
                    self.open_project_chooser_over(ProjectChooserIntent::FromPrReference, None);
                }
            }
            _ => {
                let ids: Vec<String> = matches.iter().map(|p| p.id.clone()).collect();
                let count = ids.len();
                self.pending_pr_reference = Some(raw_input);
                self.set_info(format!(
                    "{count} projects are checkouts of {repository}. Choose which one this \
                     agent belongs in."
                ));
                {
                    self.open_project_chooser_over(
                        ProjectChooserIntent::FromPrReference,
                        Some(&ids),
                    );
                }
            }
        }
    }

    pub(crate) fn dispatch_pull_request_lookup(&mut self, project: Project, raw_input: String) {
        #[cfg(test)]
        self.dispatched_pr_lookups
            .push((project.id.clone(), raw_input.clone()));
        self.prompt = PromptState::None;
        // Keyed by an op id that rides through the lookup worker, so its busy is
        // dismissed rather than left to time out; the final comes from elsewhere.
        let op = dux_core::engine::status_op(dux_core::status_text![
            "Resolving PR for project ",
            q(&project.name),
            "..."
        ])
        .resolve_in_handler(|o: &PrLookupFinalOutcome| match o {
            PrLookupFinalOutcome::HandedOff | PrLookupFinalOutcome::Failed => {
                dux_core::engine::Final::clear()
            }
        });
        let pending = self.engine.begin_status_op(&op);
        let op_id = op.id().to_string();
        self.pending_pr_lookup_ops.insert(op_id.clone(), op);
        // The stamp for the one lookup this screen waits for; an earlier lookup
        // that answers later finds its id replaced and opens nothing.
        self.pending_pr_lookup_op = PrLookupWait::ThisScreen(op_id.clone());
        self.apply_reaction(dux_core::engine::EventReaction::Status(pending));
        let worker_tx = self.engine.worker_tx.clone();
        let policy = self.engine.github_host_policy();
        let program = self.engine.gh_probe.program.clone();
        thread::spawn(move || {
            use std::panic::AssertUnwindSafe;
            // No custom name travels through this lookup: the name prompt comes
            // after. `tx_panic` stays outside `catch_unwind` so it is valid on panic.
            let tx_panic = worker_tx.clone();
            let op_id_panic = op_id.clone();
            if let Err(payload) = std::panic::catch_unwind(AssertUnwindSafe(|| {
                dux_core::gh::run_pull_request_lookup_job(
                    project,
                    &raw_input,
                    None,
                    ReviewCopyConsent::default(),
                    None,
                    &worker_tx,
                    Some(op_id),
                    &policy,
                    program.as_os_str(),
                );
            })) {
                let reason = dux_core::engine::format_panic_payload(&*payload);
                dux_core::logger::error(&format!("pull-request-lookup worker panicked: {reason}"));
                let _ = tx_panic.send(WorkerEvent::PullRequestResolved {
                    result: Err(format!("Worker panicked: {reason}").into()),
                    status_op_id: Some(op_id_panic),
                });
            }
        });
    }

    pub(crate) fn open_name_new_agent_prompt(&mut self, request: CreateAgentRequest) {
        let initial_name = match &request {
            CreateAgentRequest::NewProject { custom_name, .. }
            | CreateAgentRequest::ForkSession { custom_name, .. }
            | CreateAgentRequest::ExternalWorktree { custom_name, .. } => custom_name.clone(),
            // A standalone create already has its title (resolved from the
            // folder), so the prompt opens pre-filled with it.
            CreateAgentRequest::Standalone { title, .. }
            | CreateAgentRequest::StandaloneInNewFolder { title, .. } => Some(title.clone()),
            CreateAgentRequest::PullRequest {
                custom_name,
                head_branch,
                ..
            } => custom_name.clone().or_else(|| Some(head_branch.clone())),
            CreateAgentRequest::ExistingManagedWorktree {
                custom_name,
                worktree_path,
                ..
            } => custom_name.clone().or_else(|| {
                worktree_path
                    .file_name()
                    .and_then(|part| part.to_str())
                    .map(str::to_string)
            }),
        };
        let wants_random_name = initial_name.is_none()
            && self
                .engine
                .config
                .defaults
                .enable_randomized_pet_name_by_default;
        let mut input = TextInput::new().with_char_map(crate::git::agent_name_char_map);
        let mut randomized_name = None;
        if let Some(name) = initial_name {
            input.set_text(name);
        } else if wants_random_name {
            let name = crate::git::docker_style_name();
            input.set_text(name.clone());
            randomized_name = Some(name);
        }

        self.input_target = InputTarget::None;
        self.fullscreen_overlay = FullscreenOverlay::None;
        self.prompt = PromptState::NameNewAgent {
            request,
            input,
            randomize_name: wants_random_name,
            randomized_name,
            copy_changes: self
                .engine
                .config
                .defaults
                .copy_uncommitted_changes_by_default,
            copy_start_warning: None,
            uncommitted_files: None,
            review_copy: None,
            focus: NameNewAgentFocus::Input,
        };
        self.spawn_uncommitted_files_count();
    }

    /// Count the files the copy would carry from the project checkout off the UI thread
    /// for the New Agent prompt's copy box, which only a fresh project agent has.
    fn spawn_uncommitted_files_count(&mut self) {
        let PromptState::NameNewAgent {
            request: CreateAgentRequest::NewProject { project, .. },
            ..
        } = &self.prompt
        else {
            self.uncommitted_files_rx = None;
            return;
        };
        let checkout = project.path.clone();
        let (tx, rx) = std::sync::mpsc::channel();
        self.uncommitted_files_rx = Some(rx);
        std::thread::spawn(move || {
            let files = dux_core::git::uncommitted_files_to_copy(std::path::Path::new(&checkout))
                .map_err(|err| {
                    dux_core::logger::debug(&format!(
                        "could not count the uncommitted files to copy in {checkout}: {err:#}"
                    ));
                })
                .ok();
            let _ = tx.send((checkout, files));
        });
    }

    /// Fold a landed count into the New Agent prompt for the checkout it counted;
    /// a prompt opened since for another project drops it.
    pub(crate) fn drain_uncommitted_files(&mut self) {
        let Some(rx) = self.uncommitted_files_rx.as_ref() else {
            return;
        };
        let (checkout, files) = match rx.try_recv() {
            Ok(answer) => answer,
            Err(std::sync::mpsc::TryRecvError::Empty) => return,
            Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                self.uncommitted_files_rx = None;
                return;
            }
        };
        self.uncommitted_files_rx = None;
        if let PromptState::NameNewAgent {
            request: CreateAgentRequest::NewProject { project, .. },
            uncommitted_files,
            ..
        } = &mut self.prompt
            && project.path == checkout
        {
            *uncommitted_files = files;
            self.mark_frame_dirty();
        }
    }

    /// Reopen the name prompt on a pull-request create refused for want of
    /// review-copy agreement, with the warning shown and the box focused.
    pub(crate) fn reopen_name_prompt_for_review_copy(
        &mut self,
        mut request: CreateAgentRequest,
        warned: String,
        warning: Vec<dux_core::prose::ProseSegment>,
    ) {
        if let CreateAgentRequest::PullRequest { review_copy, .. } = &mut request {
            *review_copy = dux_core::worker::ReviewCopyConsent::Withheld;
        }
        self.open_name_new_agent_prompt(request);
        if let PromptState::NameNewAgent {
            review_copy, focus, ..
        } = &mut self.prompt
        {
            *review_copy = Some(ReviewCopyQuestion {
                warned,
                warning: dux_core::prose::Prose::from_segments(warning),
                agreed: false,
            });
            *focus = NameNewAgentFocus::ReviewCopyCheckbox;
        }
    }

    /// Open the clone form: the destination follows the address until edited, and
    /// a refused or failed clone reopens on what it was given.
    pub(crate) fn open_clone_project_prompt(&mut self) {
        self.input_target = InputTarget::None;
        self.fullscreen_overlay = FullscreenOverlay::None;
        let mut agent_name = TextInput::new().with_char_map(crate::git::agent_name_char_map);
        // A pull request's draft is restored by the pull request's own opener,
        // and stays in place until then.
        if let Some(draft) = self
            .clone_draft
            .as_ref()
            .filter(|draft| draft.restorable && draft.pull_request.is_none())
        {
            agent_name.set_text(draft.agent_name.clone());
            self.prompt = PromptState::CloneProject {
                address: TextInput::with_text(draft.address.clone()),
                destination: TextInput::with_text(draft.destination.clone()),
                destination_edited: draft.destination_edited,
                start_folder: draft.start_folder.clone(),
                agent_name,
                randomize_name: draft.randomize_name,
                randomized_name: draft.randomized_name.clone(),
                focus: CloneProjectFocus::Address,
                pull_request: None,
            };
            return;
        }
        let start_folder = dux_core::project_browser::resolve_start_dir(&self.engine.config);
        let wants_random_name = self
            .engine
            .config
            .defaults
            .enable_randomized_pet_name_by_default;
        let mut randomized_name = None;
        if wants_random_name {
            let name = crate::git::docker_style_name();
            agent_name.set_text(name.clone());
            randomized_name = Some(name);
        }
        self.prompt = PromptState::CloneProject {
            address: TextInput::new(),
            destination: TextInput::with_text(clone_destination_for(
                &start_folder,
                "",
                &self.engine.clone_github_hosts(),
            )),
            destination_edited: false,
            start_folder,
            agent_name,
            randomize_name: wants_random_name,
            randomized_name,
            focus: CloneProjectFocus::Address,
            pull_request: None,
        };
    }

    /// Submit the clone form, keeping it open when the engine refuses up front and
    /// saving the draft for a worker refusal or git failure.
    pub(crate) fn confirm_clone_project(&mut self) {
        if matches!(
            self.prompt,
            PromptState::CloneProject {
                pull_request: Some(_),
                ..
            }
        ) {
            self.confirm_pull_request_clone();
            return;
        }
        let PromptState::CloneProject {
            address,
            destination,
            destination_edited,
            start_folder,
            agent_name,
            randomize_name,
            randomized_name,
            ..
        } = &self.prompt
        else {
            return;
        };
        let draft = CloneDraft {
            op_id: String::new(),
            restorable: false,
            address: address.text.clone(),
            destination: destination.text.clone(),
            destination_edited: *destination_edited,
            start_folder: start_folder.clone(),
            agent_name: agent_name.text.clone(),
            randomize_name: *randomize_name,
            randomized_name: randomized_name.clone(),
            pull_request: None,
        };
        let name = agent_name.text.trim();
        let command = Command::CloneProject {
            url: address.text.trim().to_string(),
            path: destination.text.trim().to_string(),
            agent_name: (!name.is_empty()).then(|| name.to_string()),
            random_name: *randomize_name,
            pull_request: None,
            add_existing: false,
            review_copy: UpfrontReviewCopy::default(),
        };
        match self.engine.apply(command) {
            Ok(reaction) => {
                let refused = matches!(
                    &reaction,
                    EventReaction::Status(update) if update.tone == StatusTone::Error
                );
                if !refused {
                    self.prompt = PromptState::None;
                    // The clone's busy carries its op id, which its worker's
                    // answer names; a fresh submit replaces any earlier draft.
                    self.clone_draft = match &reaction {
                        EventReaction::Status(update) => update
                            .key
                            .clone()
                            .map(|op_id| CloneDraft { op_id, ..draft }),
                        _ => None,
                    };
                }
                self.apply_reaction(reaction);
            }
            Err(err) => self.set_error(format!("Could not start the clone: {err:#}")),
        }
    }

    pub(crate) fn open_name_new_agent_prompt_for_request(&mut self, request: CreateAgentRequest) {
        {
            self.open_name_new_agent_prompt(request);
        }
    }

    /// Begin the keyed status op a checkout inspection runs under, register it
    /// for the worker's outcome, and return its id. Its final is the inspector's
    /// outcome, cleared on `Done`.
    fn begin_checkout_inspect_op(
        &mut self,
        busy: impl Into<dux_core::status_text::StatusText>,
    ) -> String {
        let op = dux_core::engine::status_op(busy).resolve_in_handler(
            |o: &TuiCheckoutInspectOutcome| match o {
                TuiCheckoutInspectOutcome::Done => dux_core::engine::Final::clear(),
            },
        );
        let pending = self.engine.begin_status_op(&op);
        let status_op_id = op.id().to_string();
        self.pending_checkout_inspect_ops
            .insert(status_op_id.clone(), op);
        self.apply_reaction(dux_core::engine::EventReaction::Status(pending));
        status_op_id
    }

    /// Spawn a worker that switches the source repo to `target_branch`;
    /// `carried_op_id` forwards an existing op or mints a keyed one.
    pub(crate) fn dispatch_non_default_branch_checkout(
        &mut self,
        action: NonDefaultBranchAction,
        target_branch: String,
        reason: &str,
        carried_op_id: Option<String>,
    ) {
        let path = action.repo_path().to_string();
        let status_op_id = if let Some(id) = carried_op_id {
            id
        } else {
            self.begin_checkout_inspect_op(dux_core::status_text![
                "Checking out ",
                q(&target_branch),
                format!(" in {path} {reason}...")
            ])
        };
        let worker_tx = self.engine.worker_tx.clone();
        let guard = self.engine.checkout_move_guard();
        thread::spawn(move || {
            dux_core::project_browser::run_checkout_job_reporting_panics(
                action,
                target_branch,
                worker_tx,
                Some(status_op_id),
                |action, branch, tx, id| {
                    dux_core::project_browser::run_add_project_checkout_job(
                        action, branch, &tx, id, &guard,
                    );
                },
            );
        });
    }

    /// Dispatch the empty-initial-commit flow to a worker, serialized per repo
    /// path so a repeat confirm cannot double-commit.
    pub(crate) fn dispatch_create_initial_commit(&mut self, path: &str, name: String) {
        // A git error propagates rather than defaulting the branch, and the
        // non-default-branch warning is skipped for a repo the user just created.
        let repo = path.to_string();
        let owned = path.to_string();
        self.spawn_ui_job(
            crate::app::ui_jobs::UiJob {
                busy: dux_core::status_text![
                    "Checking ",
                    n(path.to_string()),
                    " before creating an initial commit\u{2026}"
                ],
                stopped: dux_core::status_text![
                    "dux could not finish checking ",
                    n(path),
                    ", so no initial commit was created; dux.log has the details."
                ],
            },
            move || {
                let repo_path = Path::new(&repo);
                git::current_branch_opt(repo_path)
                    .map(|branch| {
                        let branch = branch.unwrap_or_default();
                        let leading_branch = leading_branch_for_project(
                            repo_path,
                            (!branch.is_empty()).then_some(branch.as_str()),
                        );
                        (branch, leading_branch, git::repo_commit_state(repo_path))
                    })
                    .map_err(|e| format!("{e:#}"))
            },
            move |app: &mut App,
                  probed: Option<Result<(String, String, git::CommitState), String>>| {
                match probed {
                    None => {}
                    Some(Ok((branch, leading_branch, state))) => app
                        .continue_create_initial_commit(
                            &owned,
                            name,
                            branch,
                            leading_branch,
                            state,
                        ),
                    Some(Err(e)) => app.set_error(dux_core::status_text![
                        "Couldn't read the current branch of ",
                        q(&owned),
                        format!(": {e}")
                    ]),
                }
            },
        );
    }

    /// The initial-commit flow once git has answered for `path`.
    fn continue_create_initial_commit(
        &mut self,
        path: &str,
        name: String,
        branch: String,
        leading_branch: String,
        state: git::CommitState,
    ) {
        // Only a confirmed unborn repo goes through the bootstrap worker; a commit
        // that raced in is registered directly, and an unknown state stops.
        match state {
            git::CommitState::Unborn => {}
            git::CommitState::Born => {
                if let Err(e) = self.finish_add_project(path, &name, branch, leading_branch) {
                    self.set_error(format!("{e:#}"));
                }
                return;
            }
            git::CommitState::Indeterminate => {
                self.set_error(dux_core::status_text![
                    "Couldn't determine the commit state of ",
                    q(path),
                    "; not creating an initial commit. Check the repository and retry."
                ]);
                return;
            }
        }
        if !self
            .engine
            .mark_in_flight(dux_core::engine::InFlightKey::InitialCommit(
                path.to_string(),
            ))
        {
            self.set_warning(dux_core::status_text![
                "An initial commit is already being created for ",
                q(path),
                ". Please wait for it to finish."
            ]);
            return;
        }
        let add = dux_core::worker::InitialCommitAdd {
            path: path.to_string(),
            name,
            branch,
            leading_branch,
            initialized_repo: false,
            seeded_gitignore: false,
            seed_warning: None,
        };
        // The keyed busy is dismissed by the op's final; the visible final is the
        // add view's message or the engine's error.
        let status_op_id = self.begin_checkout_inspect_op(format!(
            "Creating an initial commit in {path} before adding the project..."
        ));
        let worker_tx = self.engine.worker_tx.clone();
        #[cfg(test)]
        let admitted =
            dux_core::test_scratch::admit_background_git(Path::new(path), "an initial-commit job");
        thread::spawn(move || {
            use std::panic::AssertUnwindSafe;
            #[cfg(test)]
            let _admitted = admitted;
            let tx_panic = worker_tx.clone();
            let add_panic = add.clone();
            let op_id_panic = status_op_id.clone();
            if let Err(payload) = std::panic::catch_unwind(AssertUnwindSafe(|| {
                dux_core::project_browser::run_create_initial_commit_job(
                    add,
                    &worker_tx,
                    Some(status_op_id),
                );
            })) {
                let reason = dux_core::engine::format_panic_payload(&*payload);
                dux_core::logger::error(&format!("initial-commit worker panicked: {reason}"));
                let _ = tx_panic.send(WorkerEvent::InitialCommitCreated {
                    add: add_panic,
                    result: Err(format!("Worker panicked: {reason}").into()),
                    status_op_id: Some(op_id_panic),
                });
            }
        });
    }

    /// Dispatch the adopt-a-folder flow (init, starter .gitignore, initial
    /// commit, add) to a worker, sharing the initial-commit key.
    pub(crate) fn dispatch_init_repo(&mut self, path: &str, name: String) {
        if !self
            .engine
            .mark_in_flight(dux_core::engine::InFlightKey::InitialCommit(
                path.to_string(),
            ))
        {
            self.set_warning(dux_core::status_text![
                "A repository is already being initialized in ",
                q(path),
                ". Please wait for it to finish."
            ]);
            return;
        }
        let add = dux_core::worker::InitialCommitAdd {
            path: path.to_string(),
            name,
            // The worker resolves the real branch after the commit lands;
            // these placeholders are rewritten by `init_repo_and_commit`.
            branch: String::new(),
            leading_branch: String::new(),
            initialized_repo: false,
            seeded_gitignore: false,
            seed_warning: None,
        };
        // The keyed busy is dismissed by the op's final; the visible final is the
        // add view's message or the engine's error.
        let status_op_id = self.begin_checkout_inspect_op(format!(
            "Initializing a git repository in {path} before adding the project..."
        ));
        let worker_tx = self.engine.worker_tx.clone();
        #[cfg(test)]
        let admitted = dux_core::test_scratch::admit_background_git(
            Path::new(path),
            "a repository-initialization job",
        );
        thread::spawn(move || {
            use std::panic::AssertUnwindSafe;
            #[cfg(test)]
            let _admitted = admitted;
            let tx_panic = worker_tx.clone();
            let add_panic = add.clone();
            let op_id_panic = status_op_id.clone();
            if let Err(payload) = std::panic::catch_unwind(AssertUnwindSafe(|| {
                dux_core::project_browser::run_init_repo_job(add, &worker_tx, Some(status_op_id));
            })) {
                let reason = dux_core::engine::format_panic_payload(&*payload);
                dux_core::logger::error(&format!(
                    "repository-initialization worker panicked: {reason}"
                ));
                let _ = tx_panic.send(WorkerEvent::InitialCommitCreated {
                    add: add_panic,
                    result: Err(format!("Worker panicked: {reason}").into()),
                    status_op_id: Some(op_id_panic),
                });
            }
        });
    }

    pub(crate) fn dispatch_create_agent_branch_inspection(&mut self, project: Project) {
        // The keyed busy is dismissed by the op's final; the visible final comes
        // from the continuation handler or the engine's error.
        let status_op_id = self.begin_checkout_inspect_op(dux_core::status_text![
            "Checking the current branch for project ",
            q(&project.name),
            " before creating an agent..."
        ]);
        let worker_tx = self.engine.worker_tx.clone();
        let defaults = self.engine.config.defaults.clone();
        thread::spawn(move || {
            use std::panic::AssertUnwindSafe;
            let tx_panic = worker_tx.clone();
            let project_panic = project.clone();
            let op_id_panic = status_op_id.clone();
            if let Err(payload) = std::panic::catch_unwind(AssertUnwindSafe(|| {
                super::workers::run_create_agent_branch_inspection_job(
                    project,
                    &worker_tx,
                    Some(status_op_id),
                    &defaults,
                );
            })) {
                let reason = dux_core::engine::format_panic_payload(&*payload);
                dux_core::logger::error(&format!(
                    "create-agent-branch-inspection worker panicked for project \"{}\": {reason}",
                    project_panic.name
                ));
                let _ = tx_panic.send(WorkerEvent::CreateAgentBranchInspected {
                    project: project_panic,
                    result: Err(format!("Worker panicked: {reason}").into()),
                    status_op_id: Some(op_id_panic),
                });
            }
        });
    }

    /// `checkout-project-default-branch`: ask about the selected agent's
    /// project, or pick one from the project list first.
    pub(crate) fn checkout_selected_project_default_branch(&mut self) -> Result<()> {
        self.run_project_command(ProjectAction::CheckoutDefaultBranch)
    }

    /// Ask the "check out the default branch?" question about `project`;
    /// `return_to` is the action list a cancel steps back to.
    pub(crate) fn ask_checkout_project_default_branch(
        &mut self,
        project: &Project,
        return_to: Option<Box<ProjectActionsPrompt>>,
    ) {
        if project.path_missing {
            self.set_warning(dux_core::status_text![
                "Cannot check out default branch: path not found for ",
                q(&project.name)
            ]);
            return;
        }

        // Ask first: the checkout moves HEAD in the user's folder and moves the
        // project's base with it.
        self.prompt = PromptState::ConfirmCheckoutDefaultBranch {
            project_id: project.id.clone(),
            project_name: project.name.clone(),
            stored_base: project.leading_branch.clone(),
            focus: ConfirmFocus::Cancel, // Cancel is the safe default
            return_to,
        };
    }

    /// Run the confirmed "check out the default branch": inspect, then check
    /// out (or find the folder already there) and move the project's base.
    pub(crate) fn dispatch_checkout_project_default_branch(&mut self, project: Project) {
        // One at a time per repository, whichever surface asked first; the
        // engine releases it at every ending of the chain.
        if let Err(refusal) = self.engine.begin_project_folder_action(
            &project.path,
            &project.name,
            dux_core::engine::ProjectFolderAction::CheckoutDefaultBranch,
        ) {
            self.apply_reaction(dux_core::engine::EventReaction::Status(*refusal));
            return;
        }
        // One op spans the whole chain: short-circuit terminals clear it, and the
        // Known case forwards this id through the switch worker.
        let status_op_id = self.begin_checkout_inspect_op(dux_core::status_text![
            "Checking the default branch for project ",
            q(&project.name),
            "..."
        ]);
        let worker_tx = self.engine.worker_tx.clone();
        thread::spawn(move || {
            use std::panic::AssertUnwindSafe;
            let tx_panic = worker_tx.clone();
            let project_panic = project.clone();
            let op_id_panic = status_op_id.clone();
            if let Err(payload) = std::panic::catch_unwind(AssertUnwindSafe(|| {
                dux_core::project_browser::run_checkout_project_default_branch_inspection_job(
                    project,
                    &worker_tx,
                    Some(status_op_id),
                );
            })) {
                let reason = dux_core::engine::format_panic_payload(&*payload);
                dux_core::logger::error(&format!(
                    "checkout-default-branch-inspection worker panicked for project \"{}\": \
                     {reason}",
                    project_panic.name
                ));
                let _ = tx_panic.send(WorkerEvent::CheckoutProjectDefaultBranchInspected {
                    project: project_panic,
                    result: Err(format!("Worker panicked: {reason}")),
                    status_op_id: Some(op_id_panic),
                });
            }
        });
    }

    pub(crate) fn dispatch_create_agent_request(
        &mut self,
        request: CreateAgentRequest,
        busy_message: impl Into<dux_core::status_text::StatusText>,
    ) -> Result<()> {
        let term_size = crossterm::terminal::size().unwrap_or((80, 24));
        let pull_request =
            matches!(request, CreateAgentRequest::PullRequest { .. }).then(|| request.clone());
        // Arm only once the dispatch is accepted: a refused second create would
        // otherwise leave the arm on a later create.
        let was_in_flight = self
            .engine
            .is_in_flight(&dux_core::engine::InFlightKey::CreateAgent);
        let reaction = self.engine.apply(Command::DispatchCreateAgentRequest {
            request: Box::new(request),
            busy_message: busy_message.into(),
            term_size,
        })?;
        if !was_in_flight
            && self
                .engine
                .is_in_flight(&dux_core::engine::InFlightKey::CreateAgent)
        {
            self.notes.create_agent_started_here = true;
            // Armed only now that the create is accepted, under the key its
            // answer will carry.
            self.pull_request_create = self.engine.last_created_op_id.clone().zip(pull_request);
        }
        self.apply_reaction(reaction);
        Ok(())
    }

    pub(crate) fn pty_size_for_launch(&self) -> (u16, u16) {
        match self.focused_pty_size() {
            (0, 0) => (24, 80),
            sent => sent,
        }
    }

    /// Create a fresh extra tab for `session_id` running `provider`, focus it, and
    /// report the outcome on the status line.
    fn spawn_tab_with_provider(&mut self, session_id: &str, provider: ProviderKind) {
        let owner = TerminalOwner::Session(session_id.to_string());
        if let Err(in_the_way) = self
            .engine
            .check_admission(&self.engine.inside_admission(&owner))
        {
            self.set_error(self.engine.terminal_refusal(&in_the_way));
            return;
        }
        let pty_size = self.pty_size_for_launch();
        let missing = self.engine.provider_command_warning(provider.as_str());
        let Some(created) = self.row_create_tab(session_id, provider, pty_size) else {
            return;
        };
        match created {
            Ok(tab_id) => {
                // The dispatch happened inside `create_tab`, so the claim is
                // armed here instead (see `dispatch_agent_launch`).
                self.tui_launched_ptys.insert(tab_id.clone());
                self.set_focused_tab(session_id, &tab_id);
                self.rebuild_left_items();
                let added =
                    "Added a tab. It starts fresh: a new tab does not resume a prior conversation.";
                match missing {
                    Some(warning) => self.set_warning(
                        dux_core::prose::Prose::new()
                            .text(format!("{added} "))
                            .then(warning.sentence()),
                    ),
                    None => self.set_info(added.to_string()),
                }
            }
            Err(e) => self.set_error(format!("Could not add tab: {e}")),
        }
    }

    /// Open the new-agent-tab provider picker, refusing at the per-agent tab cap;
    /// with one provider configured it creates the tab directly.
    pub(crate) fn open_new_tab_provider_prompt(&mut self) -> Result<()> {
        let Some(session) = self.selected_session().cloned() else {
            self.set_error("Select an agent session first.");
            return Ok(());
        };
        if self.engine.config.providers.commands.is_empty() {
            self.set_error("No providers are configured.");
            return Ok(());
        }

        let max_per_agent = i64::from(self.engine.agent_tabs_max());
        // Every tab is a row, the slot tab included, so the stored count is the
        // whole count and the comparison is the engine's own (`create_tab`).
        let current_tabs = self.engine.session_store.count_agent_tabs(&session.id)?;
        if current_tabs >= max_per_agent {
            self.set_error(format!(
                "This agent already has the maximum of {max_per_agent} tabs. Close a tab before adding another."
            ));
            return Ok(());
        }

        let options = self.change_agent_provider_options(&session, &session.provider);

        // Single-provider skip: a one-option radio list is pure friction, so
        // create the tab directly.
        if options.len() == 1 {
            let provider = options[0].provider.clone();
            self.spawn_tab_with_provider(&session.id, provider);
            return Ok(());
        }

        // The single-source new-tab default provider (owning project else global
        // config default), shared with the web via `default_provider_for_new_tab`.
        let default_provider = self
            .engine
            .default_provider_for_new_tab(session.project_id());
        let selected = options
            .iter()
            .position(|option| option.provider == default_provider)
            .unwrap_or(0);

        self.input_target = InputTarget::None;
        self.fullscreen_overlay = FullscreenOverlay::None;
        self.prompt = PromptState::ChangeAgentProvider(ChangeAgentProviderPrompt {
            session_id: session.id.clone(),
            tab_id: session.id.clone(),
            session_label: session.display_label(),
            worktree_path: session.directory().to_string(),
            options,
            selected,
            mode: ChangeAgentProviderMode::NewTab,
        });
        self.set_prompt_hint(
            "Choose a provider for the new tab. It starts fresh; a new tab does not resume a prior conversation.",
        );
        Ok(())
    }

    /// Launch a dormant focused tab; resume is decided per provider by
    /// `tab_resume_decision`.
    pub(crate) fn launch_focused_extra_tab(
        &mut self,
        session_id: &str,
        tab_id: &str,
        view: LaunchView,
    ) {
        if self.selected_session().is_some_and(|s| s.id == session_id) && self.refuse_row_change() {
            return;
        }
        // The request build and resume decision come from
        // `Engine::dormant_tab_launch_request`; `None` is a silent no-op.
        let pty_size = self.pty_size_for_launch();
        if let Some(mut request) = self.engine.dormant_tab_launch_request(tab_id, pty_size) {
            request.wants_fullscreen = self.launch_seeks_fullscreen(view);
            self.dispatch_agent_launch(request);
        }
    }

    /// Whether a launch dispatched now should land fullscreen; a launch started
    /// while the fullscreen relaunch screen is up stays fullscreen.
    pub(crate) fn launch_seeks_fullscreen(&self, view: LaunchView) -> bool {
        view == LaunchView::Fullscreen
            || !matches!(self.fullscreen_overlay, FullscreenOverlay::None)
    }

    /// Close-tab entry point: every tab but an agent's only tab asks first, and
    /// the session-slot tab's dialog names its successor.
    pub(crate) fn close_focused_tab_prompt(&mut self) {
        let Some(session) = self.selected_session() else {
            return;
        };
        let session_id = session.id.clone();
        let tab_id = self.focused_tab_id(&session_id);
        if self.is_closing(&tab_id) {
            self.confirm_force_stop_tab(&session_id, &tab_id);
            return;
        }
        let closing_the_slot = self
            .engine
            .is_slot_tab_of(SessionIdRef::new(&session_id), TabIdRef::new(&tab_id));
        // The dialog and status-line names come from `Engine::tab_prose_label`,
        // so they cannot differ.
        let promoted_label = if closing_the_slot {
            let successor = self
                .engine
                .successor_slot_tab(SessionIdRef::new(&session_id))
                .map(|t| TabId::new(t.id.clone()));
            let Some(label) = successor.and_then(|id| {
                self.engine
                    .tab_prose_label(SessionIdRef::new(&session_id), id.as_ref_id())
            }) else {
                // The engine refuses this close; its own sentence keeps the
                // browser's disabled item and this line in the same words.
                self.set_warning(dux_core::agent_tabs::ONLY_TAB_CLOSE_REFUSAL);
                return;
            };
            Some(label)
        } else {
            None
        };
        let provider_label = self
            .engine
            .tab_prose_label(SessionIdRef::new(&session_id), TabIdRef::new(&tab_id))
            .unwrap_or_else(|| Self::title_case_word(session.provider.as_str()));
        let provider = self
            .engine
            .tab_running_provider(session, TabIdRef::new(&tab_id));
        let on_close = if self
            .engine
            .closing_shows_conversation_command(TabIdRef::new(&tab_id), &provider)
        {
            ConversationOnClose::CommandShown
        } else {
            ConversationOnClose::CliHistoryOnly
        };
        self.prompt = PromptState::ConfirmCloseTab {
            attached: Vec::new(),
            session_id,
            tab_id,
            provider_label,
            promoted_label,
            on_close,
            focus: ConfirmFocus::Cancel,
            on_closing: dux_core::engine::OnClosing::Leave,
        };
    }

    /// Make the selected agent's focused tab its first tab; the engine's sentence
    /// confirms it.
    pub(crate) fn make_focused_tab_first(&mut self) {
        if self.refused_as_closing_tab() {
            return;
        }
        let Some(session) = self.selected_session() else {
            return;
        };
        let session_id = session.id.clone();
        let tab_id = self.focused_tab_id(&session_id);
        let Some(made) = self.row_make_tab_first(&session_id, &tab_id) else {
            return;
        };
        match made {
            Ok(outcome) => {
                if let Some(status) = outcome.status {
                    // The parts, not the flattened message, so the tab and the
                    // agent are drawn as chips.
                    let text = match status.segments {
                        Some(segments) => dux_core::status_text::StatusText::from(
                            dux_core::prose::Prose::from_segments(segments),
                        ),
                        None => dux_core::status_text::StatusText::plain(status.message),
                    };
                    self.status.set_scoped(
                        Instant::now(),
                        None,
                        StatusTone::Info,
                        text,
                        dux_core::statusline::StatusScope::All,
                        dux_core::statusline::Stickiness::Dismisses,
                    );
                }
            }
            Err(error) => self.set_error(format!("{error:#}")),
        }
    }

    /// Start a new conversation in the selected agent's focused tab; a running tab is refused.
    pub(crate) fn start_new_conversation_in_focused_tab(&mut self) {
        if self.refused_as_closing_tab() {
            return;
        }
        let Some(session) = self.selected_session() else {
            return;
        };
        let session_id = session.id.clone();
        let tab_id = self.focused_tab_id(&session_id);
        let pty_size = self.pty_size_for_launch();
        match self.row_start_new_conversation(&session_id, &tab_id, pty_size) {
            // The dispatch happened inside the engine, so the claim is armed
            // here (see `dispatch_agent_launch`).
            Some(Ok(_)) => {
                self.tui_launched_ptys.insert(tab_id);
            }
            Some(Err(error)) => self.set_engine_error(&error),
            None => {}
        }
    }

    /// Stop the selected agent's focused tab: one with no process stops at once, so it does not
    /// return at startup and a start of it that waits never runs; a running one is confirmed first.
    pub(crate) fn stop_focused_tab_prompt(&mut self) {
        if self.refused_as_closing_tab() {
            return;
        }
        let Some(session) = self.selected_session() else {
            return;
        };
        let session_id = session.id.clone();
        let tab_id = self.focused_tab_id(&session_id);
        let provider_label = self
            .engine
            .tab_prose_label(SessionIdRef::new(&session_id), TabIdRef::new(&tab_id))
            .unwrap_or_else(|| Self::title_case_word(session.provider.as_str()));
        if !self.engine.providers.contains_key(TabIdRef::new(&tab_id)) {
            match self.row_stop_tab(&session_id, &tab_id) {
                Some(Ok(outcome)) => {
                    self.rebuild_left_items();
                    if let Some(status) = outcome.status {
                        self.set_info(dux_core::status_text::StatusText::from_parts(
                            status.message,
                            status.segments,
                        ));
                    }
                }
                Some(Err(error)) => self.set_engine_error(&error),
                None => {}
            }
            return;
        }
        let last_running = self
            .engine
            .live_tab_ids(&session_id)
            .iter()
            .all(|live| live.as_str() == tab_id);
        self.prompt = PromptState::ConfirmStopTab {
            session_id,
            tab_id,
            provider_label,
            last_running,
            focus: ConfirmFocus::Cancel,
            attached: Vec::new(),
        };
    }

    #[cfg(test)]
    pub(crate) fn agent_launch_request(
        &self,
        session: AgentSession,
        start: dux_core::model::ConversationStart,
        kind: AgentLaunchKind,
    ) -> AgentLaunchRequest {
        self.engine
            .build_agent_launch_request(session, start, self.pty_size_for_launch(), kind)
    }

    /// Build the keyed status op for a reconnect or fresh restart; its resolver
    /// reads the terminal message off the launch outcome.
    pub(super) fn build_reconnect_status_op(
        busy_message: String,
    ) -> dux_core::engine::HandlerStatusOp<dux_core::engine::LaunchOutcome> {
        dux_core::engine::status_op(busy_message).resolve_in_handler(
            |o: &dux_core::engine::LaunchOutcome| dux_core::engine::launch_outcome_final(o),
        )
    }

    pub(crate) fn dispatch_agent_launch(&mut self, request: AgentLaunchRequest) -> bool {
        // Every launch asked for here arms an ownership claim on its tab; a
        // browser's launches and the startup sweep arm nothing.
        let tab_id = super::pty_ownership::launch_claims_its_pty(&request.kind)
            .then(|| request.tab_id.clone());
        // Only a start of an existing tab is admission-checked: the startup sweep
        // and a create's own launch start nothing another change could hold.
        if matches!(
            request.kind,
            AgentLaunchKind::Reconnect { .. }
                | AgentLaunchKind::ForceReconnect { .. }
                | AgentLaunchKind::Tab { .. }
        ) && let Err(in_the_way) = self.engine.check_admission(
            &self
                .engine
                .tab_admission(&request.session.id, request.tab_id.clone()),
        ) {
            self.set_error(self.engine.terminal_refusal(&in_the_way));
            return false;
        }
        let Some(applied) = self.row_dispatch_launch(request) else {
            return false;
        };
        let reaction = match applied {
            Ok(r) => r,
            Err(e) => {
                self.set_error(format!("{e:#}"));
                return false;
            }
        };
        let launched = matches!(
            &reaction,
            EventReaction::DispatchAgentLaunchView(view) if view.launched
        );
        if let Some(tab_id) = tab_id
            && launched
        {
            self.tui_launched_ptys.insert(tab_id.as_str().to_string());
        }
        self.apply_reaction(reaction);
        launched
    }

    pub(crate) fn show_agent_surface(&mut self) {
        self.focus = FocusPane::Center;
        self.center_mode = CenterMode::Agent;
        self.session_surface = SessionSurface::Agent;
        self.fullscreen_overlay = FullscreenOverlay::None;
    }

    /// Landing for a completed launch: fullscreen only when `wants_fullscreen`
    /// was stamped at dispatch; otherwise focused but minimized.
    pub(crate) fn land_completed_launch(&mut self, view: LaunchView) {
        if view == LaunchView::Fullscreen {
            self.input_target = InputTarget::Agent;
            self.fullscreen_overlay = FullscreenOverlay::Agent;
        } else {
            self.input_target = InputTarget::None;
            self.fullscreen_overlay = FullscreenOverlay::None;
        }
    }

    /// Append the TUI's landing note and key to the engine's launch-completion
    /// message, which the web shares.
    pub(crate) fn launch_completion_message(
        &self,
        engine_message: &str,
        view: LaunchView,
    ) -> String {
        let key = self.bindings.label_for(Action::ToggleFullscreen);
        if view == LaunchView::Fullscreen {
            format!("{engine_message} The pane is fullscreen; press {key} to minimize.")
        } else {
            format!(
                "{engine_message} The pane is focused, so you can type to the agent right away; press {key} for fullscreen."
            )
        }
    }

    /// Show `terminal_id` in the center pane and focus it.
    pub(crate) fn show_terminal_in_center(&mut self, terminal_id: &str) {
        let owner = match self.engine.companion_terminals.get(terminal_id) {
            Some(terminal) => terminal.owner.clone(),
            None => return,
        };
        match owner {
            TerminalOwner::Session(session_id) => {
                if self.refuse_row_change_of(&session_id) {
                    return;
                }
                if self.selected_session().map(|s| s.id.as_str()) != Some(session_id.as_str()) {
                    self.reselect_left_session(&session_id);
                    self.close_diff_view();
                    self.reload_changed_files();
                }
                self.dock_active
                    .insert(session_id.clone(), terminal_id.to_string());
                if self
                    .dock_layouts
                    .get(&session_id)
                    .is_none_or(|layout| *layout == DockLayout::Agent)
                {
                    self.row_remember_layout(&session_id, DockLayout::Split);
                }
            }
            TerminalOwner::Project(_) | TerminalOwner::Standalone => {
                self.remember_shown_row_tab(terminal_id);
                self.rebuild_left_items();
                self.reselect_left_terminal(terminal_id);
                self.close_diff_view();
            }
        }
        self.active_terminal_id = Some(terminal_id.to_string());
        self.session_surface = SessionSurface::Terminal;
        self.center_mode = CenterMode::Agent;
        self.focus = FocusPane::Center;
        self.fullscreen_overlay = FullscreenOverlay::None;
        self.reconcile_center_target();
    }

    /// Claim and focus a terminal whose PTY was just created, landing focused but
    /// windowed. Claim before opening the surface so it cannot flash behind the takeover card.
    pub(crate) fn activate_new_terminal(&mut self, terminal_id: &str) {
        self.claim_launched_pty(terminal_id);
        self.show_terminal_in_center(terminal_id);
        self.input_target = InputTarget::None;
    }

    pub(crate) fn show_companion_terminal(&mut self) {
        if self.refuse_row_change() {
            return;
        }
        let Some(session) = self.selected_session().cloned() else {
            self.set_error("Select an agent session first.");
            return;
        };

        // The shared core creator mints the id, identity label and sort order,
        // the same ones the web sees.
        if let Err(in_the_way) = self.engine.check_admission(
            &self
                .engine
                .inside_admission(&TerminalOwner::Session(session.id.clone())),
        ) {
            self.set_error(self.engine.terminal_refusal(&in_the_way));
            return;
        }
        let (rows, cols) = self.pty_size_for_launch();
        let Some(created) = self.row_create_terminal(&session.id, rows, cols) else {
            return;
        };
        let terminal_id = match created {
            Ok((id, _label)) => id,
            Err(e) => {
                self.set_error(terminal_launch_failure("Could not launch terminal", &e));
                return;
            }
        };
        // No confirmation: the centre pane launches the shell and streams its
        // prompt, which is a big and unmistakable change.
        self.activate_new_terminal(&terminal_id);
    }

    /// Spawn a new project terminal at the project's repo root; it is a plain
    /// shell and does not run the startup command.
    pub(crate) fn show_project_terminal(&mut self, project: &Project) {
        if project.path_missing {
            self.set_warning(dux_core::status_text![
                "Cannot open a project terminal: path not found for ",
                q(&project.name),
                "."
            ]);
            return;
        }
        // Shared core creator (see `show_companion_terminal`).
        if let Err(in_the_way) = self.engine.check_admission(
            &self
                .engine
                .inside_admission(&TerminalOwner::Project(project.id.clone())),
        ) {
            self.set_error(self.engine.terminal_refusal(&in_the_way));
            return;
        }
        let (rows, cols) = self.pty_size_for_launch();
        let terminal_id = match self.engine.create_project_terminal(&project.id, rows, cols) {
            Ok((id, _label)) => id,
            Err(e) => {
                self.set_error(terminal_launch_failure(
                    "Could not launch project terminal",
                    &e,
                ));
                return;
            }
        };
        self.activate_new_terminal(&terminal_id);
        // A project terminal keeps its project above the "no agents" separator,
        // so the sidebar grouping may have changed.
        self.rebuild_left_items();
        self.set_info(dux_core::status_text![
            "Launched project terminal at the repo root of ",
            q(&project.name),
            "."
        ]);
    }

    /// Palette command (`new-standalone-terminal`): spawn a standalone terminal in
    /// the user's home directory that belongs to no project and no agent.
    pub(crate) fn show_standalone_terminal(&mut self) {
        // Shared core creator (see `show_companion_terminal`).
        let (rows, cols) = self.pty_size_for_launch();
        let terminal_id = match self.engine.create_standalone_terminal(rows, cols) {
            Ok((id, _label)) => id,
            Err(e) => {
                self.set_error(terminal_launch_failure(
                    "Could not launch standalone terminal",
                    &e,
                ));
                return;
            }
        };
        let where_it_is =
            dux_core::home_path::shorten_home(&dux_core::home_path::standalone_terminal_dir());
        self.activate_new_terminal(&terminal_id);
        // Only dux's own shutdown closes this terminal; removing a project or
        // deleting an agent leaves it alone.
        self.set_info(format!(
            "Launched a standalone terminal in {where_it_is}. It belongs to no project and no agent, so it keeps running until it exits, you close it, or dux shuts down."
        ));
    }

    /// Open the selected agent's first companion terminal, or spawn one; project
    /// terminals are reached by their own command.
    pub(crate) fn show_or_open_first_terminal(&mut self) {
        if self.refuse_row_change() {
            return;
        }
        let Some(session) = self.selected_session() else {
            self.set_warning(
                "Select an agent first, or use new-terminal-for-project for a project terminal.",
            );
            return;
        };
        let owner = TerminalOwner::Session(session.id.clone());

        let first = self
            .dock_active
            .get(&session.id)
            .filter(|id| {
                self.engine
                    .companion_terminals
                    .get(id.as_str())
                    .is_some_and(|t| t.owner == owner)
            })
            .cloned()
            .or_else(|| self.dock_terminal_ids(&session.id).into_iter().next());

        if let Some(terminal_id) = first {
            self.show_terminal_in_center(&terminal_id);
            self.input_target = InputTarget::None;
            // No confirmation: the dock opens on that terminal.
            return;
        }
        {
            self.show_companion_terminal();
        }
    }

    /// Spawns a new terminal for the owner (project, or none) of the terminal
    /// whose row is selected in the agents list.
    pub(crate) fn spawn_terminal_for_selected_terminal(&mut self) {
        // A closing row's sibling belongs to the owner its closing tab had.
        let Some(owner) = self.selected_terminal_row().and_then(|id| {
            match self.engine.companion_terminals.get(&id) {
                Some(terminal) => Some(terminal.owner.clone()),
                None => match self.engine.closing_state(&id)? {
                    dux_core::engine::ClosingShell::Terminal(closing) => {
                        Some(closing.owner.clone())
                    }
                    dux_core::engine::ClosingShell::Tab(_) => None,
                },
            }
        }) else {
            self.set_warning("No terminal selected.");
            return;
        };

        let session_id = match owner {
            TerminalOwner::Session(session_id) => session_id,
            TerminalOwner::Project(project_id) => {
                // A project terminal's sibling is another project terminal.
                let Some(project) = self
                    .engine
                    .projects
                    .iter()
                    .find(|p| p.id == project_id)
                    .cloned()
                else {
                    self.set_warning("The parent project no longer exists.");
                    return;
                };
                return {
                    self.show_project_terminal(&project);
                };
            }
            // A standalone terminal's sibling is another standalone terminal.
            // There is no owner to resolve first, and none to have gone missing.
            TerminalOwner::Standalone => {
                return {
                    self.show_standalone_terminal();
                };
            }
        };

        let Some(session) = self
            .engine
            .sessions
            .iter()
            .find(|s| s.id == session_id)
            .cloned()
        else {
            self.set_warning("The parent agent session no longer exists.");
            return;
        };

        // Shared core creator (see `show_companion_terminal`).
        if let Err(in_the_way) = self.engine.check_admission(
            &self
                .engine
                .inside_admission(&TerminalOwner::Session(session.id.clone())),
        ) {
            self.set_error(self.engine.terminal_refusal(&in_the_way));
            return;
        }
        let (rows, cols) = self.pty_size_for_launch();
        let Some(created) = self.row_create_terminal(&session.id, rows, cols) else {
            return;
        };
        let terminal_id = match created {
            Ok((id, _label)) => id,
            Err(e) => {
                self.set_error(terminal_launch_failure("Could not launch terminal", &e));
                return;
            }
        };
        // No confirmation, for the same reason as the first terminal: the pane
        // launches and streams.
        self.activate_new_terminal(&terminal_id);
    }

    /// Palette command (`new-terminal-for-agent`): spawn a companion terminal for
    /// the selected agent only, warning when none is selected.
    pub(crate) fn new_companion_terminal(&mut self) {
        if self.selected_session().is_some() {
            return {
                self.show_companion_terminal();
            };
        }
        self.set_warning(
            "Select an agent first, or use new-terminal-for-project for a project terminal.",
        );
    }

    /// Focus the terminal whose row is selected in the agents list, windowed
    /// and typeable, the way activating an agent row focuses the agent.
    pub(crate) fn open_selected_terminal_row(&mut self) {
        let Some(terminal_id) = self.selected_terminal_row() else {
            return;
        };
        self.show_terminal_in_center(&terminal_id);
        self.input_target = InputTarget::None;
    }

    /// `pull-project`: pull the selected agent's project, or pick one from the
    /// project list first.
    pub(crate) fn refresh_selected_project(&mut self) -> Result<()> {
        self.run_project_command(ProjectAction::Pull)
    }

    /// Pull `project` from its remote (after switching its folder back to its
    /// base, the engine's rule for a project pull).
    pub(crate) fn pull_project(&mut self, project: &Project) -> Result<()> {
        let project = project.clone();
        if project.path_missing {
            self.set_warning(dux_core::status_text![
                "Cannot refresh: path not found for ",
                q(&project.name)
            ]);
            return Ok(());
        }
        logger::info(&format!("refreshing project {}", project.path));
        let reaction = self.engine.apply(Command::Pull {
            repo_path: PathBuf::from(&project.path),
            target: PullTarget::Project {
                project_id: project.id,
                project_name: project.name.clone(),
                leading_branch: project.leading_branch.clone(),
            },
            busy_message: dux_core::status_text![
                "Refreshing project ",
                q(&project.name),
                " from remote\u{2026}"
            ],
            already_running_message: dux_core::status_text![
                "Project refresh already in progress for ",
                q(&project.name),
                ". Wait for the current pull to finish."
            ],
        })?;
        self.apply_reaction(reaction);
        Ok(())
    }

    /// The palette's `detach-agent`: raise the confirmation for the selected
    /// agent, or say loudly why there is nothing to confirm.
    pub(crate) fn confirm_detach_selected_session(&mut self) {
        let Some(session) = self.selected_session().cloned() else {
            self.set_error("Select an agent first, then run detach-agent on it.");
            return;
        };
        let label = session.display_label();
        // Ask the engine rather than `any_tab_active`: a tab a recreate waits to
        // start again has an old process the stop ends, so it confirms too.
        if !self.engine.stop_ends_processes(&session.id) {
            // Nothing runs, so there is nothing to confirm, but the stop still
            // keeps its tabs from returning and cancels a start that waits.
            if let Some(detach) = self.row_begin_detach(&session.id) {
                self.show_detach_outcome(detach);
            }
            return;
        }
        self.prompt = PromptState::ConfirmDetachAgent {
            attached: Vec::new(),
            session_id: session.id.clone(),
            label,
            grace_seconds: dux_core::config::shutdown_grace(
                self.engine.config.shutdown_timeout_seconds,
            )
            .as_secs(),
            live_tabs: self.engine.live_tab_count(&session.id),
            focus: ConfirmFocus::Cancel, // Cancel is the safe default
        };
    }

    /// The palette's `recreate-working-copy`: raise the confirmation for the
    /// selected agent, or say loudly why there is nothing to confirm.
    pub(crate) fn confirm_recreate_selected_working_copy(&mut self) {
        let Some(session) = self.selected_session().cloned() else {
            self.set_error("Select an agent first, then run recreate-working-copy on it.");
            return;
        };
        let Some(inputs) = self.engine.recreate_working_copy_inputs(&session.id) else {
            if self.engine.worktree_replaced(&session.id) {
                self.set_warning(dux_core::working_copy::REPLACED_WORKING_COPY_INFO_LINE);
                return;
            }
            if let Some(unconfirmed) = self.engine.worktree_unconfirmed_prose(&session.id) {
                self.set_warning(unconfirmed);
                return;
            }
            self.set_warning(dux_core::status_text![
                "There is nothing to recreate for ",
                q(&session.display_label()),
                ": dux only recreates a working copy it manages, and only when its directory is \
                 gone."
            ]);
            return;
        };
        self.prompt = PromptState::ConfirmRecreateWorkingCopy {
            session_id: inputs.session_id,
            worktree_path: inputs.worktree_path,
            branch_name: inputs.branch_name,
            source_branch: inputs.source_branch,
            conversation_resumes: inputs.conversation_resumes,
            running_tabs: inputs.running_tabs,
            // Ticked whenever it is offered: a tab that cannot follow the
            // folder is stuck until it is restarted.
            restart_tabs: !inputs.restart_offer.is_empty(),
            restart_offer: inputs.restart_offer,
            focus: RecreateWorkingCopyFocus::Cancel, // Cancel is the safe default
            attached: Vec::new(),
        };
    }

    pub(crate) fn confirm_delete_selected_session(&mut self) {
        let Some(session) = self.selected_session().cloned() else {
            self.set_error("Select a session first.");
            return;
        };
        let target = match &session.workspace {
            dux_core::model::AgentWorkspace::Managed(managed) => {
                // Agents sharing this worktree by identity get no removal offer;
                // anything living inside it is found when the removal runs.
                let worktree_shared = self.engine.sessions.iter().any(|s| {
                    s.id != session.id
                        && dux_core::project_browser::same_directory(
                            s.directory(),
                            session.directory(),
                        )
                });
                crate::app::DeleteAgentTarget::Managed {
                    branch_name: managed.branch_name.clone(),
                    worktree_shared,
                }
            }
            // Offers no box: the person's worktree and its branch stay.
            dux_core::model::AgentWorkspace::External(external) => {
                crate::app::DeleteAgentTarget::External {
                    worktree_label: dux_core::home_path::shorten_home(std::path::Path::new(
                        &external.worktree_path,
                    )),
                    branch_name: external.branch_name.clone(),
                }
            }
            dux_core::model::AgentWorkspace::Folder(folder) => {
                crate::app::DeleteAgentTarget::Folder {
                    folder_label: dux_core::home_path::shorten_home(std::path::Path::new(
                        &folder.folder_path,
                    )),
                    created: session.workspace.folder_created_by_dux().then_some(
                        crate::app::CreatedFolderBox {
                            delete: true,
                            files: None,
                            shared_with: None,
                        },
                    ),
                }
            }
        };
        let offers_branches = target.offers_worktree_checkbox();
        let counts_folder = target
            .offers_folder_checkbox()
            .then(|| session.folder_path().map(str::to_string))
            .flatten();
        self.prompt = PromptState::ConfirmDeleteAgent {
            attached: Vec::new(),
            session_id: session.id.clone(),
            agent_label: session.display_label(),
            target,
            focus: DeleteAgentFocus::Cancel, // Cancel is the safe default
            delete_worktree: false,          // Opt-in destructive action
            delete_branch: None,
            delete_other_branches: None,
            offer: crate::app::DeleteBranchOffer::Pending,
        };
        if offers_branches {
            self.spawn_branch_offer(&session.id);
        }
        if let Some(folder) = counts_folder {
            self.spawn_folder_files_count(&session.id, folder);
        }
    }

    /// Count the files in a folder dux created, and find another agent using
    /// it, off the UI thread, for the delete dialog's folder box.
    fn spawn_folder_files_count(&mut self, session_id: &str, folder: String) {
        let (tx, rx) = std::sync::mpsc::channel();
        self.folder_files_rx = Some(rx);
        let others = self.engine.other_agents(session_id);
        let session_id = session_id.to_string();
        std::thread::spawn(move || {
            let files = dux_core::agent_folders::count_folder_files(std::path::Path::new(&folder));
            let shared_with = dux_core::agent_folders::agent_sharing(&folder, &others);
            let _ = tx.send((session_id, files, shared_with));
        });
    }

    /// Fold a landed file count into the delete dialog that asked for it, and
    /// only that one: another dialog opened since is about another agent.
    pub(crate) fn drain_folder_files(&mut self) {
        let Some(rx) = self.folder_files_rx.as_ref() else {
            return;
        };
        let (session, files, shared_with) = match rx.try_recv() {
            Ok(answer) => answer,
            Err(std::sync::mpsc::TryRecvError::Empty) => return,
            Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                self.folder_files_rx = None;
                return;
            }
        };
        self.folder_files_rx = None;
        self.mark_frame_dirty();
        if let PromptState::ConfirmDeleteAgent {
            session_id,
            target:
                crate::app::DeleteAgentTarget::Folder {
                    created: Some(folder_box),
                    ..
                },
            focus,
            ..
        } = &mut self.prompt
            && *session_id == session
        {
            folder_box.files = Some(files);
            // The box goes when another agent uses the folder, and focus
            // with it, back to the safe default.
            if shared_with.is_some() && *focus == DeleteAgentFocus::FolderCheckbox {
                *focus = DeleteAgentFocus::Cancel;
            }
            folder_box.shared_with = shared_with;
        }
    }

    /// Ask git off the UI thread what the delete dialog's branch boxes offer, and
    /// how much work each branch holds that no remote has.
    fn spawn_branch_offer(&mut self, session_id: &str) {
        let Some(inputs) = self.engine.branch_delete_inputs(session_id) else {
            if let PromptState::ConfirmDeleteAgent { offer, .. } = &mut self.prompt {
                *offer = crate::app::DeleteBranchOffer::Failed(
                    "the agent's project is gone".to_string(),
                );
            }
            return;
        };
        let (tx, rx) = std::sync::mpsc::channel();
        self.unpushed_count_rx = Some(rx);
        let session_id = session_id.to_string();
        std::thread::spawn(move || {
            let offer = dux_core::branch_history::delete_branch_offer(&inputs);
            let _ = tx.send(BranchOfferAnswer { session_id, offer });
        });
    }

    /// Fold a landed branch offer into the dialog that asked for it, and record
    /// branches the agent's list did not have; an answer for another dialog is dropped.
    pub(crate) fn drain_unpushed_count(&mut self) {
        let Some(rx) = self.unpushed_count_rx.as_ref() else {
            return;
        };
        let answer = match rx.try_recv() {
            Ok(answer) => answer,
            Err(std::sync::mpsc::TryRecvError::Empty) => return,
            Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                self.unpushed_count_rx = None;
                if let PromptState::ConfirmDeleteAgent { offer, .. } = &mut self.prompt {
                    *offer = crate::app::DeleteBranchOffer::Failed(
                        "the branch check stopped unexpectedly".to_string(),
                    );
                }
                self.mark_frame_dirty();
                return;
            }
        };
        self.unpushed_count_rx = None;
        self.mark_frame_dirty();
        self.engine
            .record_offered_branches(&answer.session_id, &answer.offer.newly_seen);
        if let PromptState::ConfirmDeleteAgent {
            session_id, offer, ..
        } = &mut self.prompt
            && *session_id == answer.session_id
        {
            *offer = crate::app::DeleteBranchOffer::answered(answer.offer);
        }
    }

    /// Delete an agent through the one real pipeline, as a test drives it.
    #[cfg(test)]
    #[expect(
        clippy::panic_in_result_fn,
        reason = "a test helper: a delete that never finishes must fail the test, not read as the delete's own error"
    )]
    pub(crate) fn do_delete_session(
        &mut self,
        session_id: &str,
        worktree: dux_core::engine::WorktreeOnDelete,
        delete_branch: Option<bool>,
    ) -> Result<()> {
        self.begin_delete_session_asking(session_id, worktree, delete_branch, None, None);
        self.await_the_look_for_a_mount(session_id);
        let deadline = Instant::now() + std::time::Duration::from_secs(60);
        while self.pending_delete_ops.contains_key(session_id)
            || self.engine.pending_deletions.contains(session_id)
        {
            assert!(Instant::now() < deadline, "the delete never finished");
            self.apply_reaped_terminations();
            self.drain_events();
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        if self.status.tone() == crate::statusline::StatusTone::Error {
            anyhow::bail!("{}", self.status.text());
        }
        Ok(())
    }

    /// Apply worker events until the delete of `session_id` is no longer looking
    /// for a mount in its worktree.
    #[cfg(test)]
    pub(crate) fn await_the_look_for_a_mount(&mut self, session_id: &str) {
        let deadline = Instant::now() + std::time::Duration::from_secs(10);
        while self.engine.delete_is_looking_for_a_mount(session_id) {
            assert!(
                Instant::now() < deadline,
                "the look for a mount never ended"
            );
            if !self.drain_one_worker_event() {
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
        }
    }

    /// Build the keyed status op for an async worktree deletion, capturing the
    /// dispatch-time agent facts the core formatter needs.
    pub(super) fn build_delete_status_op(
        &self,
        session_id: &str,
        busy_message: String,
    ) -> dux_core::engine::HandlerStatusOp<TuiDeleteOutcome> {
        // The default is unreachable in practice: the op is built while the
        // agent is still here, which is the whole reason it is built at dispatch.
        let facts = self
            .engine
            .sessions
            .iter()
            .find(|s| s.id == session_id)
            .map_or_default(|session| {
                let project_name = session
                    .project_id()
                    .and_then(|project_id| self.engine.projects.iter().find(|p| p.id == project_id))
                    .map(|p| p.name.clone());
                dux_core::wire::DeleteReportFacts::from_session(session, project_name)
            });
        dux_core::engine::status_op(busy_message).resolve_in_handler(move |o: &TuiDeleteOutcome| {
            match o {
                TuiDeleteOutcome::SucceededPresent { branches } => {
                    let removal = dux_core::engine::WorktreeRemoval::Performed {
                        branches: branches.clone(),
                    };
                    let message = dux_core::wire::delete_session_status_message(&facts, &removal);
                    // A surviving branch is a warning, not info: the web makes it
                    // sticky and this surface uses warning retention.
                    if removal.refused_a_branch() {
                        dux_core::engine::Final::warning(message)
                    } else {
                        dux_core::engine::Final::info(message)
                    }
                }
                TuiDeleteOutcome::SucceededGone {
                    our_busy_still_showing,
                } => {
                    if *our_busy_still_showing {
                        dux_core::engine::Final::info("Worktree removal finished.")
                    } else {
                        dux_core::engine::Final::clear()
                    }
                }
                TuiDeleteOutcome::FailedNamed { message } => dux_core::wire::delete_failure_final(
                    dux_core::wire::delete_session_failure_message(Some(&facts), message),
                ),
                // The session was already gone when the failure landed, so there
                // is nothing to name and the formatter says the bare line.
                TuiDeleteOutcome::FailedBare { message } => dux_core::wire::delete_failure_final(
                    dux_core::wire::delete_session_failure_message(None, message),
                ),
                TuiDeleteOutcome::Kept { reason, said } => dux_core::wire::delete_kept_final(
                    dux_core::wire::delete_session_kept_message(Some(&facts), reason, *said),
                    *said,
                ),
            }
        })
    }

    /// Start deleting an agent. A refusal naming who is attached is returned for
    /// the dialog; any other failure goes on the status line.
    #[cfg(test)]
    pub(crate) fn begin_delete_session(
        &mut self,
        session_id: &str,
        worktree: dux_core::engine::WorktreeOnDelete,
        branches: Option<dux_core::branch_history::BranchAnswersWire>,
    ) -> Option<dux_core::engine::Attached> {
        let outcome = self.begin_delete_session_asking(session_id, worktree, None, branches, None);
        self.await_the_look_for_a_mount(session_id);
        outcome
    }

    /// Start deleting an agent with the folder box's answer, `None` when no folder
    /// box was offered.
    pub(crate) fn begin_delete_session_with_folder(
        &mut self,
        session_id: &str,
        worktree: dux_core::engine::WorktreeOnDelete,
        branches: Option<dux_core::branch_history::BranchAnswersWire>,
        delete_folder: Option<bool>,
    ) -> Option<dux_core::engine::Attached> {
        self.begin_delete_session_asking(session_id, worktree, None, branches, delete_folder)
    }

    /// [`Self::begin_delete_session_with_folder`] with the older single branch
    /// answer too, which only a test still sends.
    fn begin_delete_session_asking(
        &mut self,
        session_id: &str,
        worktree: dux_core::engine::WorktreeOnDelete,
        delete_branch: Option<bool>,
        branches: Option<dux_core::branch_history::BranchAnswersWire>,
        delete_folder: Option<bool>,
    ) -> Option<dux_core::engine::Attached> {
        let begun =
            self.row_begin_delete(session_id, worktree, delete_branch, branches, delete_folder)?;
        match begun {
            Ok(reaction) => self.apply_reaction(reaction),
            Err(e) => match super::attachment_presence::attached_refusal(e) {
                Ok(refused) => return Some(refused),
                Err(e) => self.set_error(format!("{e:#}")),
            },
        }
        None
    }

    /// Remove local bookkeeping for a session whose git side is handled; idempotent
    /// because the project may be gone before the worker replies, and `report` says whether to write.
    pub(crate) fn finish_delete_session(
        &mut self,
        session_id: &str,
        removal: WorktreeRemoval,
        report: DeleteReport,
    ) -> Result<()> {
        let reaction = self.engine.apply(Command::FinishDeleteSession {
            session_id: session_id.to_string(),
            removal,
            update_status: report == DeleteReport::Announce,
        })?;
        self.apply_reaction(reaction);
        Ok(())
    }

    pub(super) fn apply_finish_delete_session_outcome(
        &mut self,
        session_id: &str,
        outcome: FinishDeleteSessionOutcome,
        removal: &WorktreeRemoval,
        report: DeleteReport,
    ) {
        let FinishDeleteSessionOutcome {
            session,
            project,
            other_sessions_on_worktree: _,
            // The flat list re-clamps the cursor after a delete; no project header
            // fallback.
            project_still_has_sessions: _,
        } = outcome;

        // View-side cleanup the engine could not do; the tab-keyed runtime maps
        // are already cleared for every tab by `finish_delete_session_memory`.
        self.clear_companion_terminals_for_session(session_id);
        self.clear_focused_tab_for_session(session_id);

        // The deleted session is already gone, so a cursor on it rests on no row
        // and the centre shows the tips screen.
        self.rebuild_left_items();
        self.reload_changed_files();

        if report == DeleteReport::Announce {
            let facts = dux_core::wire::DeleteReportFacts::from_session(
                &session,
                project.as_ref().map(|p| p.name.clone()),
            );
            let message = dux_core::wire::delete_session_status_message(&facts, removal);
            // A branch git refused to delete is still on disk, so the line is a
            // warning.
            if removal.refused_a_branch() {
                self.set_warning(message);
            } else {
                self.set_info(message);
            }
        }
    }

    /// Open the close confirm for the terminal the close binding means: the
    /// selected terminal row's, or the dock's active one while it has focus.
    pub(crate) fn confirm_close_focused_terminal(&mut self) {
        let focused = self.focused_terminal_to_close();
        if let Some(closing) = focused.as_deref().filter(|id| self.is_closing(id)) {
            let closing = closing.to_string();
            self.confirm_force_stop_terminal(&closing);
            return;
        }
        let Some((terminal_id, terminal)) =
            focused.and_then(|id| self.engine.companion_terminals.get_key_value(&id))
        else {
            self.set_error("Select a terminal first.");
            return;
        };
        self.prompt = PromptState::ConfirmDeleteTerminal {
            attached: Vec::new(),
            terminal_id: terminal_id.clone(),
            terminal_label: terminal.label.clone(),
            foreground_cmd: terminal.foreground_cmd.clone(),
            focus: ConfirmFocus::Cancel, // Cancel is default
            whole_row: None,
            on_closing: dux_core::engine::OnClosing::Leave,
        };
    }

    /// Close a terminal. A refusal naming who is attached is returned for the
    /// dialog; any other failure goes on the status line.
    pub(crate) fn do_delete_terminal(
        &mut self,
        terminal_id: &str,
    ) -> Option<dux_core::engine::Attached> {
        let reaction = match self.row_close_terminal(terminal_id)? {
            Ok(r) => r,
            Err(e) => {
                match super::attachment_presence::attached_refusal(e) {
                    Ok(refused) => return Some(refused),
                    Err(e) => self.set_engine_error(&e),
                }
                return None;
            }
        };
        self.apply_reaction(reaction);
        None
    }

    /// Force-stop closing terminal `terminal_id`. A refusal naming who is
    /// attached is returned for the dialog; any other failure goes on the
    /// status line.
    pub(crate) fn do_force_stop_terminal(
        &mut self,
        terminal_id: &str,
    ) -> Option<dux_core::engine::Attached> {
        let reaction = match self.row_force_stop_terminal(terminal_id)? {
            Ok(r) => r,
            Err(e) => {
                match super::attachment_presence::attached_refusal(e) {
                    Ok(refused) => return Some(refused),
                    Err(e) => self.set_engine_error(&e),
                }
                return None;
            }
        };
        self.apply_reaction(reaction);
        None
    }

    /// Close every tab of terminal row `row_id`, force-stopping the ones already
    /// closing, as its dialog says; a refusal naming who is attached is
    /// returned for the dialog.
    pub(crate) fn do_delete_terminal_row(
        &mut self,
        row: &super::WholeTerminalRow,
    ) -> Option<dux_core::engine::Attached> {
        let row_id = row.row_id.as_str();
        let on_closing = if row.closing > 0 {
            dux_core::engine::OnClosing::ForceStop
        } else {
            dux_core::engine::OnClosing::Leave
        };
        let reaction = match self.row_close_terminal_row(row_id, on_closing) {
            Ok(r) => r,
            Err(e) => {
                match super::attachment_presence::attached_refusal(e) {
                    Ok(refused) => return Some(refused),
                    Err(e) => self.set_engine_error(&e),
                }
                return None;
            }
        };
        self.apply_reaction(reaction);
        None
    }

    fn configured_tab_provider<'a>(
        &'a self,
        session: &'a AgentSession,
        tab_id: &TabIdRef,
    ) -> &'a ProviderKind {
        if self.engine.is_slot_tab(session, tab_id) {
            return &session.provider;
        }
        self.engine
            .agent_tabs
            .get(tab_id)
            .filter(|tab| tab.session_id == session.id)
            .map_or(&session.provider, |tab| &tab.provider)
    }

    fn change_agent_provider_options(
        &self,
        session: &AgentSession,
        current: &ProviderKind,
    ) -> Vec<ChangeAgentProviderOption> {
        self.engine
            .config
            .providers
            .commands
            .keys()
            .map(|name| {
                let provider = ProviderKind::new(name.clone());
                let supports_resume = self.engine.provider_continues(&provider);
                // A tracked provider continues when this tab has a conversation
                // with it; any other when the agent ran it here before.
                let resume_available = if self.engine.provider_is_tracked(&provider) {
                    self.engine
                        .tab_resume_decision(
                            session,
                            session.slot_tab_id(),
                            &provider,
                            dux_core::model::ConversationStart::Resume,
                            dux_core::engine::ResumeStart::Eligible,
                        )
                        .is_resume()
                } else {
                    supports_resume && session.has_started_provider(&provider)
                };
                ChangeAgentProviderOption {
                    is_current: provider == *current,
                    provider,
                    supports_resume,
                    resume_available,
                }
            })
            .collect()
    }

    pub(crate) fn open_change_agent_provider_prompt(&mut self) {
        let Some(session) = self.selected_session().cloned() else {
            self.set_error("Select an agent session first.");
            return;
        };
        if self.engine.config.providers.commands.is_empty() {
            self.set_error("No providers are configured.");
            return;
        }
        self.input_target = InputTarget::None;
        self.fullscreen_overlay = FullscreenOverlay::None;
        let tab_id = self.focused_tab_id(&session.id);
        let current = self.configured_tab_provider(&session, TabIdRef::new(&tab_id));
        let options = self.change_agent_provider_options(&session, current);
        let selected = options
            .iter()
            .position(|option| option.is_current)
            .unwrap_or(0);
        self.prompt = PromptState::ChangeAgentProvider(ChangeAgentProviderPrompt {
            session_id: session.id.clone(),
            tab_id,
            session_label: session.display_label(),
            worktree_path: session.directory().to_string(),
            options,
            selected,
            mode: ChangeAgentProviderMode::Retarget,
        });
        self.set_prompt_hint(
            "Choose a provider for this worktree. The change takes effect on the next launch; dux resumes each provider's prior session on this worktree when available.",
        );
    }

    pub(crate) fn apply_change_agent_provider(&mut self) {
        let prompt = match &self.prompt {
            PromptState::ChangeAgentProvider(prompt) => prompt.clone(),
            _ => return,
        };
        // The picker's instruction goes with the picker, so the outcome below
        // takes the line.
        self.clear_prompt_hint();
        let Some(selected) = prompt.options.get(prompt.selected).cloned() else {
            self.prompt = PromptState::None;
            self.set_error("Select a provider first.");
            return;
        };
        if let ChangeAgentProviderMode::NewStandaloneAgent {
            folder,
            name,
            randomized_name,
        } = prompt.mode
        {
            let planned = self.planned_standalone_agent_create();
            self.prompt = PromptState::None;
            match planned {
                Some(Ok((request, busy_message))) => {
                    self.dispatch_standalone_create(
                        folder,
                        name,
                        randomized_name,
                        request,
                        busy_message,
                    );
                }
                // Back to the name, so confirming it asks again with the
                // providers as they are now.
                Some(Err(err)) => {
                    self.reopen_standalone_name(folder, name, randomized_name);
                    self.set_error(format!("Could not create the standalone agent: {err:#}"));
                }
                None => {}
            }
            return;
        }
        let Some(session_index) = self
            .engine
            .sessions
            .iter()
            .position(|session| session.id == prompt.session_id)
        else {
            self.prompt = PromptState::None;
            self.set_error("The selected agent is no longer available.");
            return;
        };

        if prompt.mode == ChangeAgentProviderMode::NewTab {
            self.prompt = PromptState::None;
            let session_id = self.engine.sessions[session_index].id.clone();
            self.spawn_tab_with_provider(&session_id, selected.provider);
            return;
        }

        if selected.is_current {
            self.prompt = PromptState::None;
            self.set_info(dux_core::status_text![
                "Agent ",
                q(&prompt.session_label),
                format!(
                    " already uses {}. Pick another provider to swap.",
                    selected.provider.as_str()
                )
            ]);
            return;
        }

        self.prompt = PromptState::None;

        let session_id = self.engine.sessions[session_index].id.clone();
        // Retarget the focused tab (Main delegates to the session-level change).
        let Some(outcome) =
            self.row_change_tab_provider(&session_id, &prompt.tab_id, &selected.provider)
        else {
            return;
        };
        let outcome = match outcome {
            Ok(outcome) => outcome,
            Err(err) => {
                self.set_engine_error(&err);
                return;
            }
        };
        self.rebuild_left_items();

        self.say_agent_provider_swapped(&prompt.session_label, &selected.provider, &outcome);
    }

    /// Say what a swapped provider means for the worktree: still running and owed
    /// a relaunch, or used from the next launch.
    fn say_agent_provider_swapped(
        &mut self,
        session_label: &str,
        provider: &ProviderKind,
        outcome: &dux_core::engine::ChangeAgentProviderOutcome,
    ) {
        let reconnect_key = self.bindings.label_for(Action::ReconnectAgent);
        if outcome.running {
            // Pinned: the swap has happened but the relaunch is owed until the
            // user exits the agent, so it outlasts the warning window.
            self.set_pinned_warning(dux_core::status_text![
                "Worktree ",
                q(session_label),
                format!(
                    " is set to {}, but the {} agent is still running. Exit it and press {} to relaunch with {}.",
                    provider.as_str(),
                    outcome.previous.as_str(),
                    reconnect_key,
                    provider.as_str(),
                )
            ]);
        } else {
            let resume_note = if outcome.resume_available {
                " dux will resume its prior session on this worktree."
            } else {
                " This provider hasn't run on this worktree yet, so it'll start a fresh session."
            };
            self.set_info(dux_core::status_text![
                "Worktree ",
                q(session_label),
                format!(
                    " will use {} next launch. Press {} to start it.{}",
                    provider.as_str(),
                    reconnect_key,
                    resume_note,
                )
            ]);
        }
    }

    fn change_default_provider_options(&self) -> Vec<ChangeDefaultProviderOption> {
        let current = self.engine.config.default_provider();
        self.engine
            .config
            .providers
            .commands
            .keys()
            .map(|name| {
                let provider = ProviderKind::new(name.clone());
                ChangeDefaultProviderOption {
                    is_current: provider == current,
                    provider,
                }
            })
            .collect()
    }

    fn change_project_default_provider_options(
        &self,
        project_id: &str,
    ) -> Vec<ChangeProjectDefaultProviderOption> {
        let global_default = self.engine.config.default_provider();
        let explicit = self.engine.project_explicit_default_provider(project_id);
        let mut options = vec![ChangeProjectDefaultProviderOption {
            provider: None,
            is_current: explicit.is_none(),
        }];
        options.extend(self.engine.config.providers.commands.keys().map(|name| {
            let provider = ProviderKind::new(name.clone());
            ChangeProjectDefaultProviderOption {
                is_current: explicit.as_ref() == Some(&provider),
                provider: Some(provider),
            }
        }));
        if explicit.is_none()
            && !options
                .iter()
                .any(|option| option.provider.as_ref() == Some(&global_default))
        {
            options.push(ChangeProjectDefaultProviderOption {
                provider: Some(global_default),
                is_current: false,
            });
        }
        options
    }

    pub(crate) fn open_change_default_provider_prompt(&mut self) {
        if self.engine.config.providers.commands.is_empty() {
            self.set_error("No providers are configured.");
            return;
        }
        let options = self.change_default_provider_options();
        let selected = options
            .iter()
            .position(|option| option.is_current)
            .unwrap_or(0);
        let current = self.engine.config.default_provider();
        self.input_target = InputTarget::None;
        self.fullscreen_overlay = FullscreenOverlay::None;
        self.prompt = PromptState::ChangeDefaultProvider(ChangeDefaultProviderPrompt {
            current,
            options,
            selected,
        });
        self.set_prompt_hint(
            "Choose the global default provider for newly created agent sessions. Projects with an explicit project provider keep their override, and existing agents keep their current provider.",
        );
    }

    /// `change-project-default-provider`: for the selected agent's project, or
    /// for one picked from the project list first.
    pub(crate) fn open_change_project_default_provider_prompt(&mut self) -> Result<()> {
        self.run_project_command(ProjectAction::DefaultProvider)
    }

    /// Open the default-provider picker for `project`.
    pub(crate) fn open_change_project_default_provider_for(
        &mut self,
        project: &Project,
        return_to: Option<Box<ProjectActionsPrompt>>,
    ) {
        if self.engine.config.providers.commands.is_empty() {
            self.set_error("No providers are configured.");
            return;
        }
        let project = project.clone();
        let options = self.change_project_default_provider_options(&project.id);
        let selected = options
            .iter()
            .position(|option| option.is_current)
            .unwrap_or(0);
        let global_default = self.engine.config.default_provider();
        let inherits_global_default = !self
            .engine
            .project_uses_explicit_default_provider(&project.id);
        self.input_target = InputTarget::None;
        self.fullscreen_overlay = FullscreenOverlay::None;
        self.prompt =
            PromptState::ChangeProjectDefaultProvider(ChangeProjectDefaultProviderPrompt {
                return_to,
                project_id: project.id,
                project_name: project.name,
                current: project.default_provider,
                global_default,
                inherits_global_default,
                options,
                selected,
            });
        self.set_prompt_hint(
            "Choose the selected project's default provider for future agents. Choose \"inherit global default\" to remove a project-specific override. Existing agents keep their current provider.",
        );
    }

    pub(crate) fn apply_change_default_provider(&mut self) {
        let prompt = match &self.prompt {
            PromptState::ChangeDefaultProvider(prompt) => prompt.clone(),
            _ => return,
        };
        self.clear_prompt_hint();
        let Some(selected) = prompt.options.get(prompt.selected).cloned() else {
            self.prompt = PromptState::None;
            self.set_error("Select a provider first.");
            return;
        };
        self.prompt = PromptState::None;
        // The stand-in for an unconfigured default reads as current, yet
        // choosing it is what repairs the file.
        let repairing = self
            .engine
            .config
            .missing_default_provider
            .as_deref()
            .is_some();
        if let Some(refusal) = self.engine.change_in_the_way(|config| {
            config.set_default_provider(selected.provider.as_str());
        }) {
            self.set_error(self.engine.terminal_refusal(&refusal));
            return;
        }
        if selected.is_current && !repairing {
            self.set_info(format!(
                "{} is already the global default provider. Pick a different one to change it.",
                selected.provider.as_str(),
            ));
            return;
        }
        if !self
            .engine
            .config
            .providers
            .commands
            .contains_key(selected.provider.as_str())
        {
            self.set_error(dux_core::status_text::StatusText::from(
                dux_core::provider::provider_not_configured(selected.provider.as_str()),
            ));
            return;
        }
        let mut candidate = self.engine.config.clone();
        candidate.set_default_provider(selected.provider.as_str());
        match self
            .engine
            .save_config_waited(candidate.clone(), "the global default provider")
        {
            WaitedSave::Saved => self.engine.config = candidate,
            WaitedSave::NotSaved(err) => {
                self.set_error(format!(
                    "Couldn't persist the global default provider change: {err}"
                ));
                return;
            }
            WaitedSave::InTheWay(refusal) => {
                self.set_error(self.engine.terminal_refusal(&refusal));
                return;
            }
            WaitedSave::StillWriting(busy) => {
                self.apply_reaction(EventReaction::Status(busy));
                return;
            }
        }
        self.engine.reconcile_missing_providers();
        self.notify_companion(&dux_core::engine::EventReaction::SettingsChanged);
        self.rebuild_left_items();
        self.set_info(format!(
            "Global default provider changed to {}. New agents in projects without a project-specific override will use it; existing agents keep their current provider. Use \"change-project-default-provider\" to override one project or \"change-agent-provider\" to switch an existing worktree.",
            selected.provider.as_str(),
        ));
    }

    /// Apply the project default-provider picker, then step back to the action
    /// list it was opened from once it has closed (after its own status).
    pub(crate) fn apply_change_project_default_provider(&mut self) {
        let return_to = match &mut self.prompt {
            PromptState::ChangeProjectDefaultProvider(prompt) => prompt.return_to.take(),
            _ => None,
        };
        self.apply_change_project_default_provider_now();
        if matches!(self.prompt, PromptState::None) {
            self.return_to_project_actions(return_to);
        }
    }

    fn apply_change_project_default_provider_now(&mut self) {
        let prompt = match &self.prompt {
            PromptState::ChangeProjectDefaultProvider(prompt) => prompt.clone(),
            _ => return,
        };
        self.clear_prompt_hint();
        let Some(selected) = prompt.options.get(prompt.selected).cloned() else {
            self.prompt = PromptState::None;
            self.set_error("Select a provider first.");
            return;
        };
        self.prompt = PromptState::None;
        if selected.is_current {
            let message = if let Some(provider) = selected.provider {
                dux_core::status_text![
                    format!("{} is already the project provider for ", provider.as_str()),
                    q(&prompt.project_name),
                    ". Pick a different option to change it."
                ]
            } else {
                dux_core::status_text![
                    q(&prompt.project_name),
                    format!(
                        " is already inheriting the global default provider ({}).",
                        prompt.global_default.as_str(),
                    )
                ]
            };
            self.set_info(message);
            return;
        }

        if !self
            .engine
            .projects
            .iter()
            .any(|project| project.id == prompt.project_id)
        {
            self.set_error(dux_core::status_text![
                "Could not find project ",
                q(&prompt.project_name),
                "."
            ]);
            return;
        }

        // The final is decided in `apply_project_persistence_outcome`; all three
        // are declared here because the config write is fallible.
        let project_name = prompt.project_name.clone();
        let global_default = prompt.global_default.clone();
        let provider = selected.provider.clone();
        let success_message =
            project_provider_changed(&project_name, provider.as_ref(), &global_default);
        let db_fail_name = project_name.clone();
        let config_fail_name = project_name.clone();
        let op = dux_core::engine::status_op(dux_core::status_text![
            "Saving provider preference for project ",
            q(&project_name),
            "..."
        ])
        .resolve_in_handler(move |o: &PersistFinalOutcome| match o {
            PersistFinalOutcome::Saved => dux_core::engine::Final::info(success_message.clone()),
            PersistFinalOutcome::DbFailed(error) => {
                dux_core::engine::Final::error(dux_core::status_text![
                    "Could not save the provider change for project ",
                    q(&db_fail_name),
                    format!(": {error}")
                ])
            }
            PersistFinalOutcome::ConfigWriteFailed(err) => {
                dux_core::engine::Final::error(dux_core::status_text![
                    "Provider preference saved to the database for ",
                    q(&config_fail_name),
                    format!(", but config.toml could not be updated: {err}")
                ])
            }
            PersistFinalOutcome::StillWriting => dux_core::engine::Final::clear(),
        });
        let op_id = op.id().to_string();
        // Begun only once the engine took the change: a provider removed while
        // the picker was open is refused here, and that refusal is the outcome.
        let reaction = match self.engine.apply(Command::PersistProject {
            action: Box::new(ProjectPersistenceAction::UpdateDefaultProvider {
                project_id: prompt.project_id,
                project_name: prompt.project_name.clone(),
                provider: selected.provider,
                global_default: prompt.global_default,
            }),
            status_op_id: Some(op_id.clone()),
        }) {
            Ok(reaction) => reaction,
            Err(err) => {
                self.set_engine_error(&err);
                return;
            }
        };
        let pending = self.engine.begin_status_op(&op);
        self.pending_persist_ops.insert(op_id, op);
        self.apply_reaction(reaction);
        self.apply_reaction(dux_core::engine::EventReaction::Status(pending));
    }

    /// `toggle-project-auto-reopen-agents`: for the selected agent's project,
    /// or for one picked from the project list first.
    pub(crate) fn toggle_project_auto_reopen_agents(&mut self) -> Result<()> {
        self.run_project_command(ProjectAction::AutoReopen)
    }

    /// Flip whether `project`'s agents reopen at startup.
    pub(crate) fn toggle_project_auto_reopen_agents_for(
        &mut self,
        project: &Project,
    ) -> Result<()> {
        let project = project.clone();
        let enabled = self.engine.project_allows_auto_reopen(&project.id);
        let auto_reopen_agents = if enabled { Some(false) } else { None };
        let project_name = project.name.clone();
        // Mirror the handler's success branch: it derives enabled/disabled from
        // `auto_reopen_agents.unwrap_or(true)`.
        let new_enabled = auto_reopen_agents.unwrap_or(true);
        let success_name = project_name.clone();
        let db_fail_name = project_name.clone();
        let config_fail_name = project_name.clone();
        let op = dux_core::engine::status_op(dux_core::status_text![
            "Saving auto-reopen preference for project ",
            q(&project_name),
            "..."
        ])
        .resolve_in_handler(move |o: &PersistFinalOutcome| match o {
            PersistFinalOutcome::Saved => dux_core::engine::Final::info(dux_core::status_text![
                format!(
                    "Startup auto-reopen {} for project ",
                    if new_enabled { "enabled" } else { "disabled" },
                ),
                q(&success_name),
                "."
            ]),
            PersistFinalOutcome::DbFailed(error) => {
                dux_core::engine::Final::error(dux_core::status_text![
                    "Could not save the auto-reopen change for project ",
                    q(&db_fail_name),
                    format!(": {error}")
                ])
            }
            PersistFinalOutcome::ConfigWriteFailed(err) => {
                dux_core::engine::Final::error(dux_core::status_text![
                    "Auto-reopen preference saved to the database for ",
                    q(&config_fail_name),
                    format!(", but config.toml could not be updated: {err}")
                ])
            }
            PersistFinalOutcome::StillWriting => dux_core::engine::Final::clear(),
        });
        self.persist_project_change(
            ProjectPersistenceAction::UpdateAutoReopen {
                project_id: project.id.clone(),
                project_name: project.name.clone(),
                auto_reopen_agents,
            },
            op,
        )
    }

    /// Send a project-persistence change under `op` and begin the status op that
    /// answers it; an engine refusal is shown instead of the change.
    fn persist_project_change(
        &mut self,
        action: ProjectPersistenceAction,
        op: dux_core::engine::HandlerStatusOp<PersistFinalOutcome>,
    ) -> Result<()> {
        let op_id = op.id().to_string();
        let reaction = match self.engine.apply(Command::PersistProject {
            action: Box::new(action),
            status_op_id: Some(op_id.clone()),
        }) {
            Ok(reaction) => reaction,
            Err(err) => {
                if !self.show_engine_refusal(&err) {
                    return Err(err);
                }
                return Ok(());
            }
        };
        let pending = self.engine.begin_status_op(&op);
        self.pending_persist_ops.insert(op_id, op);
        self.apply_reaction(reaction);
        self.apply_reaction(dux_core::engine::EventReaction::Status(pending));
        Ok(())
    }

    pub(crate) fn toggle_agent_auto_reopen(&mut self) -> Result<()> {
        let Some(session) = self.selected_session().cloned() else {
            self.set_error("Select an agent first.");
            return Ok(());
        };
        if let Some(toggled) = self.row_toggle_auto_reopen(&session) {
            self.apply_reaction(toggled?);
        }
        Ok(())
    }

    /// `configure-startup-command`: for the selected agent's project, or for
    /// one picked from the project list first.
    pub(crate) fn open_configure_startup_command(&mut self) -> Result<()> {
        self.run_project_command(ProjectAction::StartupCommand)
    }

    /// Open the startup-command editor for `project`.
    pub(crate) fn open_configure_startup_command_for(
        &mut self,
        project: &Project,
        return_to: Option<Box<ProjectActionsPrompt>>,
    ) {
        let project = project.clone();
        self.input_target = InputTarget::None;
        self.fullscreen_overlay = FullscreenOverlay::None;
        self.prompt = PromptState::ConfigureStartupCommand {
            return_to,
            project_id: project.id,
            project_name: project.name.clone(),
            input: TextInput::with_text(project.startup_command.unwrap_or_default())
                .with_multiline(6)
                .with_placeholder("Enter startup command..."),
            focus: ConfigureFieldFocus::default(),
        };
        self.set_info("Enter a startup command for this project. Empty clears it.");
    }

    /// Save, then step back to the action list once the editor closes; an invalid
    /// entry keeps it open.
    pub(crate) fn apply_configure_startup_command(&mut self) -> Result<()> {
        let return_to = super::project_actions::configure_return_to(&mut self.prompt);
        let result = self.apply_configure_startup_command_now();
        match &mut self.prompt {
            PromptState::None => self.return_to_project_actions(return_to),
            PromptState::ConfigureStartupCommand {
                return_to: slot, ..
            }
            | PromptState::ConfigureProjectEnv {
                return_to: slot, ..
            } => *slot = return_to,
            _ => {}
        }
        result
    }

    fn apply_configure_startup_command_now(&mut self) -> Result<()> {
        let (project_id, project_name, command) = match &self.prompt {
            PromptState::ConfigureStartupCommand {
                project_id,
                project_name,
                input,
                ..
            } => (
                project_id.clone(),
                project_name.clone(),
                input.text.trim().to_string(),
            ),
            _ => return Ok(()),
        };
        self.prompt = PromptState::None;
        self.input_target = InputTarget::None;
        if !self
            .engine
            .projects
            .iter()
            .any(|project| project.id == project_id)
        {
            self.set_error(dux_core::status_text![
                "Could not find project ",
                q(&project_name),
                "."
            ]);
            return Ok(());
        }
        let startup_command = (!command.is_empty()).then_some(command);
        let success_command = startup_command.clone();
        let success_name = project_name.clone();
        let db_fail_name = project_name.clone();
        let config_fail_name = project_name.clone();
        let op = dux_core::engine::status_op(dux_core::status_text![
            "Saving startup command for project ",
            q(&project_name),
            "..."
        ])
        .resolve_in_handler(move |o: &PersistFinalOutcome| match o {
            PersistFinalOutcome::Saved => match &success_command {
                Some(command) => dux_core::engine::Final::info(dux_core::status_text![
                    "Startup command for project ",
                    q(&success_name),
                    format!(" set to: {command}")
                ]),
                None => dux_core::engine::Final::info(dux_core::status_text![
                    "Startup command cleared for project ",
                    q(&success_name),
                    "."
                ]),
            },
            PersistFinalOutcome::DbFailed(error) => {
                dux_core::engine::Final::error(dux_core::status_text![
                    "Could not save the startup command for project ",
                    q(&db_fail_name),
                    format!(": {error}")
                ])
            }
            PersistFinalOutcome::ConfigWriteFailed(err) => {
                dux_core::engine::Final::error(dux_core::status_text![
                    "Startup command saved to the database for ",
                    q(&config_fail_name),
                    format!(", but config.toml could not be updated: {err}")
                ])
            }
            PersistFinalOutcome::StillWriting => dux_core::engine::Final::clear(),
        });
        self.persist_project_change(
            ProjectPersistenceAction::UpdateStartupCommand {
                project_id,
                project_name: project_name.clone(),
                startup_command,
            },
            op,
        )
    }

    /// `configure-project-env`: for the selected agent's project, or for one
    /// picked from the project list first.
    pub(crate) fn open_configure_project_env(&mut self) -> Result<()> {
        self.run_project_command(ProjectAction::Environment)
    }

    /// Open the environment editor for `project`.
    pub(crate) fn open_configure_project_env_for(
        &mut self,
        project: &Project,
        return_to: Option<Box<ProjectActionsPrompt>>,
    ) {
        let project = project.clone();
        self.input_target = InputTarget::None;
        self.fullscreen_overlay = FullscreenOverlay::None;
        self.prompt = PromptState::ConfigureProjectEnv {
            return_to,
            project_id: project.id,
            project_name: project.name.clone(),
            input: TextInput::with_text(crate::config::project_env_to_lines(&project.env))
                .with_multiline(8)
                .with_placeholder("KEY=value"),
            // As its untouched line parses back: a line's trailing spaces and
            // tabs do not reach its value, so such a value is no edit.
            opened: project
                .env
                .into_iter()
                .map(|(name, value)| {
                    let shown = value.trim_end().to_string();
                    (name, shown)
                })
                .collect(),
            focus: ConfigureFieldFocus::default(),
        };
        self.set_info(
            "Enter one environment variable per line as KEY=value. Save sets the lines you add \
             or change and removes the ones you delete; variables set elsewhere meanwhile stay.",
        );
    }

    pub(crate) fn open_configure_global_env(&mut self) {
        self.input_target = InputTarget::None;
        self.fullscreen_overlay = FullscreenOverlay::None;
        self.prompt = PromptState::ConfigureGlobalEnv {
            project_name: "All projects".to_string(),
            input: TextInput::with_text(crate::config::project_env_to_lines(
                &self.engine.config.env,
            ))
            .with_multiline(8)
            .with_placeholder("KEY=value"),
            focus: ConfigureFieldFocus::default(),
        };
        self.set_info("Enter global environment variables as KEY=value. Empty clears them.");
    }

    pub(crate) fn apply_configure_global_env(&mut self) -> Result<()> {
        let env = match &self.prompt {
            PromptState::ConfigureGlobalEnv { input, .. } => {
                match crate::config::parse_project_env_lines(&input.text) {
                    Ok(env) => env,
                    Err(err) => {
                        self.set_error(format!(
                            "Global environment variables are invalid: {err:#}"
                        ));
                        return Ok(());
                    }
                }
            }
            _ => return Ok(()),
        };
        self.prompt = PromptState::None;
        self.input_target = InputTarget::None;
        if let Some(refusal) = self
            .engine
            .change_in_the_way(|config| config.env.clone_from(&env))
        {
            self.set_error(self.engine.terminal_refusal(&refusal));
            return Ok(());
        }
        // `PersistGlobalEnv` eager-saves and returns a final status synchronously,
        // so no trailing busy is set.
        let reaction = self.engine.apply(Command::PersistGlobalEnv { env })?;
        if matches!(
            &reaction,
            dux_core::engine::EventReaction::Status(status) if status.tone == StatusTone::Info
        ) {
            self.notify_companion(&dux_core::engine::EventReaction::SettingsChanged);
        }
        self.apply_reaction(reaction);
        Ok(())
    }

    /// Save, then step back to the action list once the editor closes; an invalid
    /// entry keeps it open.
    pub(crate) fn apply_configure_project_env(&mut self) -> Result<()> {
        let return_to = super::project_actions::configure_return_to(&mut self.prompt);
        let result = self.apply_configure_project_env_now();
        match &mut self.prompt {
            PromptState::None => self.return_to_project_actions(return_to),
            PromptState::ConfigureStartupCommand {
                return_to: slot, ..
            }
            | PromptState::ConfigureProjectEnv {
                return_to: slot, ..
            } => *slot = return_to,
            _ => {}
        }
        result
    }

    fn apply_configure_project_env_now(&mut self) -> Result<()> {
        let (project_id, project_name, opened, env) = match &self.prompt {
            PromptState::ConfigureProjectEnv {
                project_id,
                project_name,
                opened,
                input,
                ..
            } => {
                let env = match crate::config::parse_project_env_lines(&input.text) {
                    Ok(env) => env,
                    Err(err) => {
                        self.set_error(dux_core::status_text![
                            "Environment variables for project ",
                            q(project_name),
                            format!(" are invalid: {err:#}")
                        ]);
                        return Ok(());
                    }
                };
                (
                    project_id.clone(),
                    project_name.clone(),
                    opened.clone(),
                    env,
                )
            }
            _ => return Ok(()),
        };
        self.prompt = PromptState::None;
        self.input_target = InputTarget::None;
        if !self
            .engine
            .projects
            .iter()
            .any(|project| project.id == project_id)
        {
            self.set_error(dux_core::status_text![
                "Could not find project ",
                q(&project_name),
                "."
            ]);
            return Ok(());
        }
        let changes = dux_core::worker::env_changes(&opened, &env);
        let saved_message = super::render::project_env_saved_message(&changes, &project_name);
        let db_fail_name = project_name.clone();
        let config_fail_name = project_name.clone();
        let op = dux_core::engine::status_op(dux_core::status_text![
            "Saving environment variables for project ",
            q(&project_name),
            "..."
        ])
        .resolve_in_handler(move |o: &PersistFinalOutcome| match o {
            PersistFinalOutcome::Saved => dux_core::engine::Final::info(saved_message.clone()),
            PersistFinalOutcome::DbFailed(error) => {
                dux_core::engine::Final::error(dux_core::status_text![
                    "Could not save environment variables for project ",
                    q(&db_fail_name),
                    format!(": {error}")
                ])
            }
            PersistFinalOutcome::ConfigWriteFailed(err) => {
                dux_core::engine::Final::error(dux_core::status_text![
                    "Environment variables saved to the database for ",
                    q(&config_fail_name),
                    format!(", but config.toml could not be updated: {err}")
                ])
            }
            PersistFinalOutcome::StillWriting => dux_core::engine::Final::clear(),
        });
        self.persist_project_change(
            ProjectPersistenceAction::ChangeEnv {
                project_id,
                project_name: project_name.clone(),
                changes,
            },
            op,
        )
    }

    /// The project a startup-command rerun runs for, its command and environment,
    /// or the sentence that refuses it.
    fn startup_rerun_inputs(
        &self,
        project_id: &str,
    ) -> Result<crate::app::StartupRerunInputs, dux_core::status_text::StatusText> {
        let project = self
            .engine
            .projects
            .iter()
            .find(|project| project.id == project_id)
            .cloned()
            .ok_or_else(|| {
                dux_core::status_text::StatusText::plain(
                    "Could not find the selected agent's project.",
                )
            })?;
        let command = project
            .startup_command
            .as_deref()
            .map(str::trim)
            .filter(|command| !command.is_empty())
            .map(str::to_string)
            .ok_or_else(|| {
                dux_core::status_text![
                    "Project ",
                    q(&project.name),
                    " does not have a startup command."
                ]
            })?;
        let env = dux_core::engine::resolve_env_or_refuse(
            &self.engine.config.env,
            dux_core::engine::EnvOverlay::Project {
                name: &project.name,
                env: &project.env,
            },
            "rerun the startup command",
        )
        .map_err(|refusal| dux_core::status_text::StatusText::from_error(&refusal))?;
        Ok(crate::app::StartupRerunInputs {
            project,
            command,
            env,
        })
    }

    /// The rerun's status op: its busy, and the final for each outcome.
    fn startup_rerun_op(
        &self,
        branch: &str,
        project_name: &str,
    ) -> dux_core::engine::StatusOp<(), crate::startup::StartupRunFailed> {
        // Resolve the palette key here and bake it into the op's outcomes; the
        // status rides a separate event from the worker.
        let palette_key = self.bindings.label_for(Action::OpenPalette);
        let success_name = project_name.to_string();
        let failure_name = project_name.to_string();
        dux_core::engine::status_op(dux_core::status_text![
            "Rerunning startup command for agent ",
            q(branch),
            "..."
        ])
        .on_success(move |(): &()| {
            dux_core::engine::Final::info(dux_core::status_text![
                "Startup command completed for project ",
                q(&success_name),
                format!(
                    ". Press {palette_key} and run read-startup-command-logs to view the latest log."
                )
            ])
        })
        .on_failure(move |failed: &crate::startup::StartupRunFailed| {
            // A run that kept no log says it all in its own sentence.
            if !failed.log_kept {
                return dux_core::engine::Final::error(failed.said.clone());
            }
            dux_core::engine::Final::error(dux_core::status_text![
                "Startup command failed for project ",
                q(&failure_name),
                ": ",
                &failed.said,
                ". Run read-startup-command-logs for details."
            ])
        })
    }

    pub(crate) fn rerun_startup_command_on_agent(&mut self) {
        let Some(session) = self.selected_session().cloned() else {
            self.set_error("Select an agent first.");
            return;
        };
        // A startup command provisions a project worktree, so a standalone agent
        // has neither one to run nor a place to run it.
        let (project_id, managed) = match self.engine.branch_git_workspace(
            &session.id,
            "run a startup command for",
            "A startup command provisions a new worktree, and this agent runs in a folder that already exists.",
        ) {
            Ok(worktree) => (
                worktree.project_id.to_string(),
                crate::startup::StartupWorktree::from(worktree),
            ),
            Err(err) => {
                self.set_engine_error(&err);
                return;
            }
        };
        let crate::app::StartupRerunInputs {
            project,
            command,
            env,
        } = match self.startup_rerun_inputs(&project_id) {
            Ok(inputs) => inputs,
            Err(refusal) => {
                self.set_error(refusal);
                return;
            }
        };
        // One run per agent at a time, and a hold on the worktree so a removal
        // waits for it; one sentence when either is refused.
        let Some(claimed) = self.row_claim_startup_rerun(
            &session.id,
            &session.display_label(),
            &managed.worktree_path,
        ) else {
            return;
        };
        let claim = match claimed {
            Ok(claim) => claim,
            Err(refusal) => {
                self.set_error(refusal);
                return;
            }
        };
        let paths = self.engine.paths.clone();
        let tx = self.engine.worker_tx.clone();
        let terminal = self.engine.config.startup_command_terminal.clone();
        let op = self.startup_rerun_op(&managed.branch_name, &project.name);
        let pending = self.engine.begin_status_op(&op);
        let panic_final = status_op_panic_final(
            PendingStatusOp::status_key(&op),
            "rerun the startup command",
        );
        let panic_tx = tx.clone();
        spawn_guarded(
            "startup command rerun",
            move || {
                let dux_core::engine::StartupRerunClaim {
                    run: run_claim,
                    hold,
                } = claim;
                let _hold = hold;
                let result = crate::startup::run_claimed_startup_command(
                    &paths,
                    crate::startup::StartupCommandRun {
                        project,
                        session,
                        worktree: managed,
                        command,
                        terminal,
                        env,
                    },
                    run_claim,
                );
                let resolved = op.resolve(&result.ended());
                let _ = tx.send(WorkerEvent::StatusOpCompleted { resolved });
            },
            move |reason| {
                let _ = panic_tx.send(panic_final(reason));
            },
        );
        self.apply_reaction(dux_core::engine::EventReaction::Status(pending));
    }

    pub(crate) fn open_startup_command_logs(&mut self) -> Result<()> {
        // A standalone agent has no project and so no startup-command logs;
        // the scope falls through to the selected project, or to nothing.
        let selected_agent_scope = self
            .selected_session()
            .cloned()
            .filter(|session| session.project_id().is_some());
        let (scope_label, scope) = if let Some(session) = selected_agent_scope {
            let project_name = self.engine.project_name_for_session(&session);
            let project_id = session
                .project_id()
                .expect("filtered to agents with a project")
                .to_string();
            (
                Prose::new()
                    .text("agent ")
                    .quoted(session.display_label())
                    .text(" in project ")
                    .quoted(project_name),
                crate::startup::StartupCommandLogScope::Agent {
                    project_id,
                    session_id: session.id,
                },
            )
        } else {
            // No agent selected: the logs of every agent in a project, picked
            // from the project list.
            return self.run_project_command(ProjectAction::StartupLogs);
        };

        self.spawn_startup_command_log_load(scope_label, scope);
        Ok(())
    }

    /// Load the startup-command logs of every agent in `project`.
    pub(crate) fn open_project_startup_command_logs(&mut self, project: &Project) {
        self.spawn_startup_command_log_load(
            Prose::new().text("project ").quoted(&project.name),
            crate::startup::StartupCommandLogScope::Project {
                project_id: project.id.clone(),
            },
        );
    }

    /// Move the picker's selection onto `selected` and load that run's output on
    /// a worker; re-selecting the current row is a no-op.
    pub(crate) fn select_startup_command_log(&mut self, selected: usize) {
        let Some((path, display_name, count, already_selected)) = (match &self.prompt {
            PromptState::StartupCommandLogs(prompt) => prompt.entries.get(selected).map(|entry| {
                (
                    entry.path.clone(),
                    entry.display_name.clone(),
                    prompt.entries.len(),
                    prompt.selected == selected,
                )
            }),
            _ => None,
        }) else {
            return;
        };
        if already_selected {
            return;
        }
        if let PromptState::StartupCommandLogs(prompt) = &mut self.prompt {
            prompt.selected = selected.min(count.saturating_sub(1));
            prompt.content = format!("Reading {display_name}...");
            prompt.wrapped.clear();
            prompt.scroll_offset = 0;
        }
        self.startup_log_selection = None;
        self.spawn_startup_command_log_content_load(path, &display_name);
    }

    /// Apply a run body read off-thread; an answer is dropped unless `path` is
    /// still the selected run.
    pub(crate) fn apply_startup_command_log_content(
        &mut self,
        path: &Path,
        result: Result<String, String>,
    ) {
        let PromptState::StartupCommandLogs(prompt) = &mut self.prompt else {
            return;
        };
        if prompt
            .entries
            .get(prompt.selected)
            .map(|e| e.path.as_path())
            != Some(path)
        {
            return;
        }
        prompt.content = match result {
            Ok(content) => content,
            Err(err) => format!("Could not read {}: {err}", path.display()),
        };
        prompt.wrapped.clear();
        prompt.scroll_offset = 0;
    }

    /// Promote the picker's selected run to the fullscreen viewer, with the
    /// picker as its `return_to`.
    pub(crate) fn promote_startup_command_log_to_fullscreen(&mut self) {
        let PromptState::StartupCommandLogs(prompt) = &self.prompt else {
            return;
        };
        let Some(entry) = prompt.entries.get(prompt.selected) else {
            self.set_error("No startup command log is selected.");
            return;
        };
        let viewer = StartupLogViewer {
            scope_label: prompt.scope_label.clone(),
            path: Some(entry.path.clone()),
            display_name: entry.display_name.clone(),
            content: prompt.content.clone(),
            scroll_offset: 0,
            // Inherit the width the promoting picker was measured at, so a
            // promotion that keeps the same body width keeps its scroll.
            wrap_width: prompt.wrap_width,
            wrapped: Vec::new(),
            search: TextInput::new(),
            searching: false,
            return_to: Some(Box::new(prompt.clone())),
        };
        self.prompt = PromptState::None;
        self.input_target = InputTarget::None;
        self.startup_log_selection = None;
        self.terminal_selection = None;
        self.fullscreen_overlay = FullscreenOverlay::StartupLog;
        self.startup_log_viewer = Some(viewer);
    }

    pub(crate) fn startup_command_log_filtered_indices(
        prompt: &StartupCommandLogPrompt,
    ) -> Vec<usize> {
        let query = prompt.filter.text.trim().to_lowercase();
        prompt
            .entries
            .iter()
            .enumerate()
            .filter_map(|(index, entry)| {
                (query.is_empty() || entry.display_name.to_lowercase().contains(&query))
                    .then_some(index)
            })
            .collect()
    }

    pub(crate) fn startup_command_log_selected_visual_index(
        prompt: &StartupCommandLogPrompt,
        visible_indices: &[usize],
    ) -> Option<usize> {
        visible_indices
            .iter()
            .position(|index| *index == prompt.selected)
    }

    pub(crate) fn select_startup_command_log_visual_index(&mut self, visual_index: usize) {
        let Some(actual_index) = (match &self.prompt {
            PromptState::StartupCommandLogs(prompt) => {
                Self::startup_command_log_filtered_indices(prompt)
                    .get(visual_index)
                    .copied()
            }
            _ => None,
        }) else {
            return;
        };
        self.select_startup_command_log(actual_index);
    }

    /// The log file the open actions act on; the picker wins over the viewer
    /// because it is on top.
    pub(crate) fn selected_startup_command_log_path(&self) -> Option<PathBuf> {
        match &self.prompt {
            PromptState::StartupCommandLogs(prompt) => prompt
                .entries
                .get(prompt.selected)
                .map(|entry| entry.path.clone()),
            _ => self
                .startup_log_viewer
                .as_ref()
                .and_then(|viewer| viewer.path.clone()),
        }
    }

    pub(crate) fn open_selected_startup_command_log(&mut self) {
        let Some(path) = self.selected_startup_command_log_path() else {
            self.set_error("No startup command log is selected.");
            return;
        };
        self.spawn_open_path(path, "startup command log file");
    }

    pub(crate) fn open_selected_startup_command_log_folder(&mut self) {
        let Some(path) = self
            .selected_startup_command_log_path()
            .and_then(|path| path.parent().map(Path::to_path_buf))
        else {
            self.set_error("No startup command log folder is selected.");
            return;
        };
        self.spawn_open_path(path, "startup command log folder");
    }

    fn spawn_open_path(&mut self, path: PathBuf, target: &'static str) {
        match self.engine.apply(Command::OpenPath {
            path,
            target: target.to_string(),
        }) {
            Ok(reaction) => self.apply_reaction(reaction),
            Err(e) => self.set_error(format!("{e:#}")),
        }
    }

    fn spawn_startup_command_log_load(
        &mut self,
        scope_label: Prose,
        scope: crate::startup::StartupCommandLogScope,
    ) {
        let paths = self.engine.paths.clone();
        let tx = self.engine.worker_tx.clone();
        // Declare the loading and final states together; the status rides a
        // separate event and the domain event only opens the overlay.
        let success_label = scope_label.clone();
        let failure_label = scope_label.clone();
        let op = dux_core::engine::status_op(dux_core::status_text![
            "Opening startup command logs for ",
            scope_label.clone(),
            "...",
        ])
        // A scope that never ran its startup command is a success with nothing to
        // show, not an "Opened" line over a surface that never opened.
        .on_success(move |listing: &crate::startup::StartupCommandLogListing| {
            if listing.entries.is_empty() {
                dux_core::engine::Final::info(dux_core::status_text![
                    "No startup command logs recorded for ",
                    success_label.clone(),
                    " yet.",
                ])
            } else {
                // Quiet on the terminal UI: a full view opens and lists the runs
                // itself, which is the big and unmistakable change.
                dux_core::engine::Final::info(dux_core::status_text![
                    format!(
                        "Opened {} startup command log run(s) for ",
                        listing.entries.len()
                    ),
                    success_label.clone(),
                    ".",
                ])
                .quiet_on(dux_core::statusline::QuietSurfaces::TUI)
            }
        })
        .on_failure(move |err: &String| {
            dux_core::engine::Final::error(dux_core::status_text![
                "Could not read startup command logs for ",
                failure_label.clone(),
                ": ",
                err,
            ])
        });
        let pending = self.engine.begin_status_op(&op);
        let panic_final = status_op_panic_final(
            PendingStatusOp::status_key(&op),
            "read the startup command logs",
        );
        let panic_tx = tx.clone();
        spawn_guarded(
            "startup command logs",
            move || {
                let result = crate::startup::load_logs_for_scope(&paths, scope)
                    .map_err(|err| format!("{err:#}"));
                let resolved = op.resolve(&result);
                let _ = tx.send(WorkerEvent::StatusOpCompleted { resolved });
                // Domain work exists only when there is something to open; failure
                // and nothing-recorded are carried by the status event.
                match result {
                    Ok(listing) if !listing.entries.is_empty() => {
                        let _ = tx.send(WorkerEvent::StartupCommandLogsLoaded {
                            scope_label,
                            result: Ok(listing),
                        });
                    }
                    _ => {}
                }
            },
            move |reason| {
                let _ = panic_tx.send(panic_final(reason));
            },
        );
        self.apply_reaction(dux_core::engine::EventReaction::Status(pending));
    }

    /// Read one listed run off-thread for the picker's preview; success is
    /// `Final::clear` because the output appearing in the pane is the confirmation.
    fn spawn_startup_command_log_content_load(&mut self, path: PathBuf, display_name: &str) {
        let tx = self.engine.worker_tx.clone();
        let failure_name = display_name.to_string();
        let op =
            dux_core::engine::status_op(format!("Reading startup command log {display_name}..."))
                .on_success(|_: &String| dux_core::engine::Final::clear())
                .on_failure(move |err: &String| {
                    dux_core::engine::Final::error(format!(
                        "Could not read startup command log {failure_name}: {err}"
                    ))
                });
        let pending = self.engine.begin_status_op(&op);
        let read_path = path.clone();
        let panic_path = path.clone();
        let panic_final = status_op_panic_final(
            PendingStatusOp::status_key(&op),
            "read the startup command log",
        );
        let panic_tx = tx.clone();
        spawn_guarded(
            "startup command log",
            move || {
                let result = crate::startup::read_log(&read_path).map_err(|err| format!("{err:#}"));
                let resolved = op.resolve(&result);
                let _ = tx.send(WorkerEvent::StatusOpCompleted { resolved });
                let _ = tx.send(WorkerEvent::StartupCommandLogContentLoaded { path, result });
            },
            move |reason| {
                let _ = panic_tx.send(panic_final(reason.clone()));
                let _ = panic_tx.send(WorkerEvent::StartupCommandLogContentLoaded {
                    path: panic_path,
                    result: Err(format!("the reader stopped unexpectedly: {reason}")),
                });
            },
        );
        self.apply_reaction(dux_core::engine::EventReaction::Status(pending));
    }

    /// Open the theme picker; themes are listed and read on a worker, so the
    /// picker opens once they are in.
    pub(crate) fn open_change_theme_prompt(&mut self) {
        let paths = self.engine.paths.clone();
        self.spawn_ui_job(
            crate::app::ui_jobs::UiJob {
                busy: "Reading the themes\u{2026}".into(),
                stopped: "dux could not finish reading the themes; dux.log has the details.".into(),
            },
            move || {
                let options = crate::theme::discover_available(&paths);
                let loaded = options
                    .iter()
                    .map(|option| {
                        let theme = crate::theme::load(&option.id, &paths)
                            .map_err(|err| format!("{err:#}"));
                        (option.id.clone(), theme)
                    })
                    .collect::<std::collections::HashMap<_, _>>();
                (options, loaded)
            },
            |app: &mut App, read| {
                if let Some((options, loaded)) = read {
                    app.show_change_theme_prompt(options, loaded);
                }
            },
        );
    }

    fn show_change_theme_prompt(
        &mut self,
        options: Vec<crate::theme::ThemeListing>,
        loaded: std::collections::HashMap<String, Result<crate::theme::Theme, String>>,
    ) {
        if options.is_empty() {
            self.set_error("No themes available.");
            return;
        }
        if let Some(blocker) = self.job_dialog_blocker() {
            self.set_info(format!(
                "The theme picker was not opened because {blocker}. Open it again when you are \
                 ready."
            ));
            return;
        }
        let current = self.engine.config.ui.theme.clone();
        let selected = options
            .iter()
            .position(|opt| opt.id == current)
            .unwrap_or(0);
        self.theme_previews = Some(crate::app::ThemePreviews {
            loaded,
            original: self.theme,
        });
        self.input_target = InputTarget::None;
        self.fullscreen_overlay = FullscreenOverlay::None;
        self.prompt = PromptState::ChangeTheme(ChangeThemePrompt {
            options,
            selected,
            current,
        });
        self.set_info(format!(
            "Themes preview live as you move. {} saves the choice; {} reverts to the previous theme.",
            self.bindings.label_for(Action::Confirm),
            self.bindings.label_for(Action::CloseOverlay),
        ));
    }

    /// Live-preview the theme at the picker's selection, so the UI repaints
    /// without committing; a theme that will not load leaves the last preview.
    pub(crate) fn preview_change_theme_selection(&mut self) {
        let id = match &self.prompt {
            PromptState::ChangeTheme(prompt) => prompt
                .options
                .get(prompt.selected)
                .map(|option| option.id.clone()),
            _ => None,
        };
        let Some(id) = id else { return };
        if let Some(Ok(theme)) = self
            .theme_previews
            .as_ref()
            .and_then(|previews| previews.loaded.get(&id))
        {
            self.theme = *theme;
        }
    }

    /// Cancel the theme picker, putting back the theme that was active when it
    /// opened so any live previews are reverted.
    pub(crate) fn cancel_change_theme(&mut self) {
        self.prompt = PromptState::None;
        if let Some(previews) = self.theme_previews.take() {
            self.theme = previews.original;
        }
    }

    pub(crate) fn apply_change_theme(&mut self) {
        let prompt = match &self.prompt {
            PromptState::ChangeTheme(prompt) => prompt.clone(),
            _ => return,
        };
        let Some(selected) = prompt.options.get(prompt.selected).cloned() else {
            self.prompt = PromptState::None;
            self.set_error("Select a theme first.");
            return;
        };
        self.prompt = PromptState::None;
        if let Some(refusal) = self
            .engine
            .change_in_the_way(|config| config.ui.theme.clone_from(&selected.id))
        {
            if let Some(previews) = self.theme_previews.take() {
                self.theme = previews.original;
            }
            self.set_error(self.engine.terminal_refusal(&refusal));
            return;
        }
        let previews = self.theme_previews.take();
        if selected.id == prompt.current {
            // quote-ok: a theme name, which is not a listed kind of name.
            self.set_info(format!(
                "Theme \"{}\" is already active. Pick a different one to change it.",
                selected.display_name,
            ));
            return;
        }
        let theme = match previews
            .as_ref()
            .and_then(|previews| previews.loaded.get(&selected.id))
        {
            Some(Ok(theme)) => *theme,
            Some(Err(err)) => {
                // quote-ok: a theme name, which is not a listed kind of name.
                self.set_error(format!(
                    "Couldn't load theme \"{}\": {err}",
                    selected.display_name
                ));
                return;
            }
            None => {
                // quote-ok: a theme name, which is not a listed kind of name.
                self.set_error(format!(
                    "Couldn't load theme \"{}\": the theme picker had not read it. Open the \
                     picker again.",
                    selected.display_name
                ));
                return;
            }
        };
        let mut candidate = self.engine.config.clone();
        candidate.ui.theme.clone_from(&selected.id);
        let saved = self.engine.save_config_waited(candidate, "the theme");
        if let WaitedSave::StillWriting(busy) = saved {
            self.apply_reaction(EventReaction::Status(busy));
            self.theme = theme;
            return;
        }
        if let WaitedSave::InTheWay(refusal) = saved {
            if let Some(previews) = previews.as_ref() {
                self.theme = previews.original;
            }
            self.set_error(self.engine.terminal_refusal(&refusal));
            return;
        }
        if let WaitedSave::NotSaved(err) = saved {
            self.set_error(format!(
                "Couldn't persist the theme change: {err}. The new theme is loaded for this session only."
            ));
            // Still apply to the running session: the user asked for it, and a
            // wrong-color flash beats silently ignoring the request.
            self.theme = theme;
            return;
        }
        self.engine.config.ui.theme.clone_from(&selected.id);
        // No confirmation: every colour on screen changes, which is the biggest
        // visible change dux makes.
        self.theme = theme;
    }

    /// `remove-project`: ask first; the target is the selected agent's project,
    /// an orphaned agent's group, or a pick from the project list.
    pub(crate) fn remove_selected_project(&mut self) {
        if let Some(project) = self.selected_project().cloned() {
            self.confirm_remove_project(&project, None);
            return;
        }
        // A standalone agent is not an orphan and has no ghost group to clear.
        if let Some(session) = self.selected_session().cloned()
            && let Some(project_id) = session.project_id().map(str::to_string)
        {
            let name = dux_core::sidebar::short_project_id(&project_id);
            self.confirm_remove_orphaned_group(project_id, name, None);
            return;
        }
        {
            self.open_project_chooser(ProjectChooserIntent::Action(ProjectAction::Remove));
        }
    }

    /// Ask the "remove project?" question about a real project; one that still
    /// holds agents is refused before anything is asked.
    pub(crate) fn confirm_remove_project(
        &mut self,
        project: &Project,
        return_to: Option<Box<ProjectActionsPrompt>>,
    ) {
        if self.project_agent_count(&project.id) > 0 {
            self.set_error("Delete all agents in this project first.");
            return;
        }
        self.prompt = PromptState::ConfirmRemoveProject {
            attached: Vec::new(),
            project_id: project.id.clone(),
            project_name: project.name.clone(),
            agent_count: 0,
            orphaned: false,
            focus: ConfirmFocus::Cancel, // Cancel is the safe default
            return_to,
        };
    }

    /// Ask the "remove project?" question about an orphaned group: confirming
    /// clears its agents' records and keeps their worktrees on disk.
    pub(crate) fn confirm_remove_orphaned_group(
        &mut self,
        project_id: String,
        name: String,
        return_to: Option<Box<ProjectActionsPrompt>>,
    ) {
        self.prompt = PromptState::ConfirmRemoveProject {
            attached: Vec::new(),
            agent_count: self.project_agent_count(&project_id),
            project_name: name,
            project_id,
            orphaned: true,
            focus: ConfirmFocus::Cancel, // Cancel is the safe default
            return_to,
        };
    }

    /// `delete-project`: ask first, because the cascade deletes every agent and
    /// removes their worktrees from disk.
    pub(crate) fn delete_selected_project(&mut self) -> Result<()> {
        self.run_project_command(ProjectAction::Delete)
    }

    /// Ask the "delete project?" question about `project`.
    pub(crate) fn confirm_delete_project(
        &mut self,
        project: &Project,
        return_to: Option<Box<ProjectActionsPrompt>>,
    ) {
        // A counter left by an earlier dialog stops before this one asks.
        self.project_worktree_files = None;
        self.ask_git_about_project_worktrees(project);
        self.prompt = PromptState::ConfirmDeleteProject {
            attached: Vec::new(),
            agent_count: self.project_agent_count(&project.id),
            project_id: project.id.clone(),
            project_name: project.name.clone(),
            focus: ConfirmFocus::Cancel, // Cancel is the safe default
            return_to,
            worktree_files: Vec::new(),
        };
        self.follow_project_worktrees();
    }

    /// Ask git, off the UI thread, which of `project`'s agents' worktrees hold
    /// another worktree, which the delete keeps, and how many commits the
    /// branches that go with the others hold alone; the dialog says so once
    /// it knows, and takes no confirm until then.
    pub(crate) fn ask_git_about_project_worktrees(&mut self, project: &Project) {
        self.project_delete_worktrees = None;
        self.project_delete_failed = None;
        let (tx, rx) = mpsc::channel();
        self.project_delete_worktrees_rx = Some(rx);
        let worktrees =
            dux_core::project_prose::ProjectWorktrees::of(&self.engine.sessions, &project.id);
        let asked_for = self.project_delete_question(&project.id);
        let branches = self.engine.project_delete_branches(&project.id);
        self.project_delete_asked = Some((project.id.clone(), asked_for.clone()));
        let (project_id, repo) = (project.id.clone(), PathBuf::from(&project.path));
        let started = std::thread::Builder::new()
            .name("project-delete-look".to_string())
            .spawn(move || {
                let (worktrees, lost_commits) =
                    dux_core::branch_history::project_delete_look(&repo, worktrees, &branches);
                let _ = tx.send(crate::app::ProjectDeleteLook {
                    project_id,
                    asked_for,
                    worktrees,
                    lost_commits,
                });
            });
        if let Err(err) = started {
            self.project_delete_worktrees_rx = None;
            self.project_delete_failed = Some(format!("Its thread could not start: {err}."));
        }
    }

    /// What a look at git about a delete of `project_id` is asked about now.
    pub(crate) fn project_delete_question(
        &self,
        project_id: &str,
    ) -> crate::app::ProjectDeleteQuestion {
        self.engine.project_delete_question(project_id)
    }

    /// Git's answer about a delete of `project_id`, while it still speaks of
    /// the project's agents and their own deletes as they are.
    pub(crate) fn project_delete_look(
        &self,
        project_id: &str,
    ) -> Option<&crate::app::ProjectDeleteLook> {
        self.project_delete_worktrees.as_ref().filter(|look| {
            look.project_id == project_id
                && look.asked_for == self.project_delete_question(project_id)
        })
    }

    /// Fold git's answer about the Delete Project dialog's worktrees into the
    /// dialog that asked.
    pub(crate) fn drain_project_delete_worktrees(&mut self) {
        let Some(rx) = self.project_delete_worktrees_rx.as_ref() else {
            return;
        };
        let answer = match rx.try_recv() {
            Ok(answer) => answer,
            Err(mpsc::TryRecvError::Empty) => return,
            Err(mpsc::TryRecvError::Disconnected) => {
                self.project_delete_worktrees_rx = None;
                self.project_delete_failed =
                    Some("Its thread stopped before it answered.".to_string());
                self.mark_frame_dirty();
                return;
            }
        };
        self.project_delete_worktrees_rx = None;
        self.project_delete_worktrees = Some(answer);
        self.mark_frame_dirty();
        self.follow_project_worktrees();
    }

    /// Why the last look at git about a delete of `project_id` ended without
    /// an answer, while it is the look the dialog asked for.
    pub(crate) fn project_delete_failure(&self, project_id: &str) -> Option<&str> {
        self.project_delete_failed.as_deref().filter(|_| {
            self.project_delete_asked
                .as_ref()
                .is_some_and(|(asked, _)| asked == project_id)
        })
    }

    /// The agent and its label of every agent worktree a delete of `project_id`
    /// removes, as git said; one kept for a worktree inside it is not among them.
    fn project_worktrees(
        &self,
        look: &crate::app::ProjectDeleteLook,
        project_id: &str,
    ) -> Vec<(String, String)> {
        self.engine
            .sessions
            .iter()
            .filter(|s| s.project_id() == Some(project_id))
            .filter(|s| {
                s.managed_worktree()
                    .is_some_and(|path| look.worktrees.removes(path))
            })
            .map(|s| (s.id.clone(), s.display_label()))
            .collect()
    }

    /// Keep the open Delete Project dialog's worktree lines in step with the
    /// project's agents, keeping answers already in.
    fn follow_project_worktrees(&mut self) {
        let PromptState::ConfirmDeleteProject { project_id, .. } = &self.prompt else {
            return;
        };
        let project_id = project_id.clone();
        // The agents or their own deletes changed since git was asked: ask
        // again, about them.
        let asked = self
            .project_delete_asked
            .as_ref()
            .is_some_and(|(asked, question)| {
                *asked == project_id && *question == self.project_delete_question(&project_id)
            });
        if !asked
            && let Some(project) = self
                .engine
                .projects
                .iter()
                .find(|project| project.id == project_id)
                .cloned()
        {
            self.ask_git_about_project_worktrees(&project);
        }
        // Until git has answered, the dialog names no worktree from records.
        let Some(look) = self.project_delete_look(&project_id) else {
            return;
        };
        let worktrees = self.project_worktrees(look, &project_id);
        let PromptState::ConfirmDeleteProject { worktree_files, .. } = &self.prompt else {
            return;
        };
        let unchanged = worktree_files
            .iter()
            .map(|entry| entry.session_id.as_str())
            .eq(worktrees.iter().map(|(session_id, ..)| session_id.as_str()));
        if unchanged {
            return;
        }
        let PromptState::ConfirmDeleteProject { worktree_files, .. } = &mut self.prompt else {
            return;
        };
        let mut previous = std::mem::take(worktree_files);
        let mut to_count = Vec::new();
        for (session_id, agent_label) in worktrees {
            let answer = previous
                .iter_mut()
                .find(|entry| entry.session_id == session_id)
                .map(|entry| entry.answer.take());
            let answer = answer.unwrap_or_else(|| {
                to_count.push(session_id.clone());
                None
            });
            worktree_files.push(crate::app::ProjectWorktreeFiles {
                session_id,
                agent_label,
                answer,
            });
        }
        self.mark_frame_dirty();
        for session_id in to_count {
            // The Delete agent dialog's question: what git must find at the worktree first.
            if let Some(probe) = self.engine.rename_pushed_probe(&session_id) {
                self.queue_project_worktree_count(&project_id, (session_id, probe));
            }
        }
    }

    /// Hand one worktree to the dialog's counter, starting it if this dialog has
    /// none; a dead worker is seen by the drain.
    fn queue_project_worktree_count(
        &mut self,
        project_id: &str,
        job: (String, dux_core::engine::PushedProbe),
    ) {
        let counter = match self.project_worktree_files.take() {
            Some(counter) if counter.project_id == project_id => counter,
            _ => spawn_project_worktree_counter(
                project_id,
                dux_core::engine::PushedProbe::uncommitted_files,
            ),
        };
        let _ = counter.queue.send(job);
        self.project_worktree_files = Some(counter);
    }

    /// Fold landed uncommitted-file counts into the dialog that asked for them,
    /// stopping the counter when that dialog is gone.
    pub(crate) fn drain_project_worktree_files(&mut self) {
        let open_project = match &self.prompt {
            PromptState::ConfirmDeleteProject { project_id, .. } => Some(project_id.as_str()),
            _ => None,
        };
        if self
            .project_worktree_files
            .as_ref()
            .is_some_and(|counter| open_project != Some(counter.project_id.as_str()))
        {
            self.project_worktree_files = None;
        }
        if open_project.is_none() {
            return;
        }
        self.follow_project_worktrees();
        let Some(counter) = self.project_worktree_files.as_ref() else {
            return;
        };
        let mut landed = Vec::new();
        let stopped = loop {
            match counter.answers.try_recv() {
                Ok(answer) => landed.push(answer),
                Err(std::sync::mpsc::TryRecvError::Empty) => break false,
                Err(std::sync::mpsc::TryRecvError::Disconnected) => break true,
            }
        };
        if stopped {
            self.project_worktree_files = None;
        }
        if landed.is_empty() && !stopped {
            return;
        }
        self.mark_frame_dirty();
        let PromptState::ConfirmDeleteProject {
            project_id,
            worktree_files,
            ..
        } = &mut self.prompt
        else {
            return;
        };
        for answer in landed {
            if answer.project_id != *project_id {
                continue;
            }
            if let Some(entry) = worktree_files
                .iter_mut()
                .find(|entry| entry.session_id == answer.session_id)
            {
                entry.answer = Some(answer.answer);
            }
        }
        if stopped {
            for entry in worktree_files.iter_mut().filter(|e| e.answer.is_none()) {
                entry.answer = Some(Err("the uncommitted-file check stopped unexpectedly"
                    .to_string()
                    .into()));
            }
        }
    }

    /// How many agents belong to `project_id`, a real project's or an
    /// orphaned group's.
    pub(crate) fn project_agent_count(&self, project_id: &str) -> usize {
        self.engine
            .sessions
            .iter()
            .filter(|s| s.project_id() == Some(project_id))
            .count()
    }

    /// Remove an agent-less project from dux, keeping its files; refuses one that
    /// gained an agent behind the open dialog.
    pub(crate) fn run_remove_project(&mut self, project: &Project) -> Result<()> {
        // Removing one that still has agents here would orphan them. Use
        // "delete project" to remove agents too.
        if self.project_agent_count(&project.id) > 0 {
            self.set_error("Delete all agents in this project first.");
            return Ok(());
        }
        let project_name = project.name.clone();
        let success_name = project_name.clone();
        let db_fail_name = project_name.clone();
        let op = dux_core::engine::status_op(dux_core::status_text![
            "Removing project ",
            q(&project_name),
            " from workspace..."
        ])
        .resolve_in_handler(move |o: &PersistFinalOutcome| match o {
            PersistFinalOutcome::Saved => dux_core::engine::Final::info(dux_core::status_text![
                "Removed project ",
                q(&success_name),
                " from app"
            ]),
            PersistFinalOutcome::DbFailed(error) => {
                dux_core::engine::Final::error(dux_core::status_text![
                    "Could not remove project ",
                    q(&db_fail_name),
                    format!(" from the database: {error}")
                ])
            }
            PersistFinalOutcome::ConfigWriteFailed(err) => dux_core::engine::Final::error(format!(
                "Project was removed from the database, but config.toml could not be updated: {err}"
            )),
            PersistFinalOutcome::StillWriting => dux_core::engine::Final::clear(),
        });
        let pending = self.engine.begin_status_op(&op);
        let op_id = op.id().to_string();
        self.pending_persist_ops.insert(op_id.clone(), op);
        let reaction = match self.engine.apply(Command::PersistProject {
            action: Box::new(ProjectPersistenceAction::Remove {
                project_id: project.id.clone(),
                project_name: project.name.clone(),
            }),
            status_op_id: Some(op_id.clone()),
        }) {
            Ok(reaction) => reaction,
            // Refused before anything ran, so no final will ever come for this op.
            Err(error) => {
                self.pending_persist_ops.remove(&op_id);
                self.engine.retire_status_key(&op_id);
                return Err(error);
            }
        };
        self.apply_reaction(reaction);
        self.apply_reaction(dux_core::engine::EventReaction::Status(pending));
        Ok(())
    }

    /// Clear an orphaned group: the cascade removes the session records and keeps
    /// their worktrees on disk.
    pub(crate) fn run_remove_orphaned_project(
        &mut self,
        project_id: String,
        project_name: String,
    ) -> Result<()> {
        let reaction = self.engine.apply(Command::RemoveProject {
            project_id,
            project_name,
        })?;
        self.apply_reaction(reaction);
        // The cascade mutates engine state synchronously, so refresh the cache; a
        // cursor on a removed agent rests on no row.
        self.rebuild_left_items();
        Ok(())
    }

    /// Delete a project, every agent in it and their worktrees. Runs only once
    /// the deletion is confirmed.
    pub(crate) fn run_delete_project(&mut self, project: &Project) -> Result<()> {
        // The whole delete is owned by core's `Command::DeleteProject`; records go
        // at once and each worktree is removed on a worker as its agent stops.
        logger::info(&format!("deleting project {}", project.path));
        let reaction = self.engine.apply(Command::DeleteProject {
            project_id: project.id.clone(),
            project_name: project.name.clone(),
        })?;
        self.apply_reaction(reaction);
        // The cascade mutated engine state synchronously, so refresh the cache; a
        // cursor on a deleted agent rests on no row.
        self.rebuild_left_items();
        Ok(())
    }

    /// Restart the selected agent with a fresh session, bypassing resume
    /// arguments; routes through the shared reconnect plan.
    pub(crate) fn force_reconnect_agent(&mut self) -> Result<()> {
        let Some(session_id) = self.selected_session().map(|s| s.id.clone()) else {
            self.set_error("Select an agent first.");
            return Ok(());
        };
        logger::info(&format!(
            "restarting agent {session_id} with fresh session (no resume args)"
        ));
        self.dispatch_reconnect_plan(
            &session_id,
            dux_core::engine::ReconnectMode::Force,
            LaunchView::Minimized,
        )
    }

    /// `view` marks a fullscreen-seeking relaunch; only the fullscreen toggle
    /// passes `LaunchView::Fullscreen`.
    pub(crate) fn reconnect_selected_session(&mut self, view: LaunchView) -> Result<()> {
        if self.refuse_row_change() {
            return Ok(());
        }
        let Some(session_id) = self.selected_session().map(|s| s.id.clone()) else {
            self.set_error("Select a stopped agent first to reconnect.");
            return Ok(());
        };
        logger::info(&format!("reconnecting session {session_id}"));
        self.dispatch_reconnect_plan(&session_id, dux_core::engine::ReconnectMode::Normal, view)
    }

    /// Shared reconnect dispatch: build the single-source
    /// `Engine::reconnect_plan` and render each variant.
    fn dispatch_reconnect_plan(
        &mut self,
        session_id: &str,
        mode: dux_core::engine::ReconnectMode,
        view: LaunchView,
    ) -> Result<()> {
        if self.refuse_row_change_of(session_id) {
            return Ok(());
        }
        // A start ends another agent on the same working copy, a forced one this
        // agent's own run too: all of it is reserved before anything is torn down.
        let mut scope = self.engine.launch_conflict_scope(session_id);
        if mode == dux_core::engine::ReconnectMode::Force {
            scope.extend(self.engine.agent_scope(session_id));
        }
        let _reservation = if scope.is_empty() {
            None
        } else {
            match self.engine.reserve_destruction(scope) {
                Ok(reservation) => Some(reservation),
                Err(attached) => {
                    self.set_error(attached.to_string());
                    return Ok(());
                }
            }
        };
        let pty_size = self.pty_size_for_launch();
        let Some(plan) = self.row_reconnect_plan(session_id, mode, pty_size) else {
            return Ok(());
        };
        match plan? {
            dux_core::engine::ReconnectPlan::AlreadyConnected { message } => {
                self.set_info(message);
            }
            dux_core::engine::ReconnectPlan::WorktreeMissing { message } => {
                self.set_error(message);
            }
            dux_core::engine::ReconnectPlan::Launch {
                mut request,
                busy_message,
                ..
            } => {
                request.wants_fullscreen = self.launch_seeks_fullscreen(view);
                if self.dispatch_agent_launch(*request) {
                    // Route the busy through a keyed reconnect op so its final
                    // replaces exactly this spinner, not most-recent-wins.
                    let op = Self::build_reconnect_status_op(busy_message.to_string());
                    let pending = self.engine.begin_status_op(&op);
                    self.apply_reaction(dux_core::engine::EventReaction::Status(pending));
                    self.pending_reconnect_ops
                        .insert(session_id.to_string(), op);
                }
            }
        }
        Ok(())
    }

    pub(crate) fn open_diff_for_selected_file(&mut self) {
        let Some(session_id) = self.selected_session().map(|s| s.id.clone()) else {
            self.set_error("Select a session first.");
            return;
        };
        // A folder row expands or collapses instead: it has no diff.
        if self.toggle_selected_folder() {
            return;
        }
        let Some((rel_path, kind, non_utf8_name)) = self
            .selected_changed_file()
            .map(|file| (file.path.clone(), file.kind.clone(), file.non_utf8_name))
        else {
            return;
        };
        let (worktree_path, source) = if let Some(access) =
            self.engine.session_git_access(&session_id)
            && access.lists_plain_folder()
        {
            if matches!(kind, dux_core::model::ChangedFileKind::Symlink) {
                self.set_status_text(
                    StatusTone::Warning,
                    dux_core::status_text![
                        q(rel_path),
                        " is a symbolic link; dux does not follow links in this list."
                    ],
                );
                return;
            }
            if non_utf8_name {
                self.set_status_text(
                    StatusTone::Error,
                    dux_core::status_text![
                        "Cannot open ",
                        q(rel_path),
                        ": its name on disk is not valid UTF-8, so dux cannot address it safely."
                    ],
                );
                return;
            }
            (
                access.directory().to_path_buf(),
                crate::diff::DiffSource::PlainFolder,
            )
        } else {
            // Through the same gate every other changes-panel action uses, so a folder
            // with no repository cannot render every file as fully added.
            let Some(worktree_path) = self.diff_worktree_for_selection() else {
                return;
            };
            (worktree_path, crate::diff::DiffSource::Git)
        };
        let worktree_path = worktree_path.to_string_lossy().to_string();
        // The pane switches to Diff straight away and everything that fills it
        // runs on a worker, so a large file never holds the run loop.
        self.center_mode = CenterMode::Diff {
            lines: Arc::new(Vec::new()),
            scroll: 0,
            gutter_width: 0,
            worktree_path: worktree_path.clone(),
            rel_path: rel_path.clone(),
        };
        self.focus = FocusPane::Center;
        self.begin_diff_computation(worktree_path, rel_path, source, 0);
    }

    /// Re-generate the displayed diff, e.g. after toggling line numbers or a
    /// config reload changed the tab width.
    pub(crate) fn refresh_current_diff(&mut self) {
        let (worktree_path, rel_path, scroll) = match &self.center_mode {
            CenterMode::Diff {
                worktree_path,
                rel_path,
                scroll,
                ..
            } => (worktree_path.clone(), rel_path.clone(), *scroll),
            CenterMode::Agent => return,
        };
        let source = self
            .selected_session()
            .and_then(|session| self.engine.session_git_access(&session.id))
            .filter(|access| {
                access.lists_plain_folder() && access.directory().to_string_lossy() == worktree_path
            })
            .map_or(crate::diff::DiffSource::Git, |_| {
                crate::diff::DiffSource::PlainFolder
            });
        self.begin_diff_computation(worktree_path, rel_path, source, scroll);
    }

    /// What the diff worker asks before it reads `key`'s file: for a git diff,
    /// git confirms the selected agent's folder is what dux believes, and with
    /// no such agent at that folder nothing is read; a plain folder runs no git.
    fn diff_confirmation(
        &self,
        key: &crate::diff::DiffRequestKey,
    ) -> impl FnOnce() -> std::result::Result<(), String> + Send + 'static {
        let check = match key.source {
            crate::diff::DiffSource::PlainFolder => None,
            crate::diff::DiffSource::Git => Some(
                self.selected_session()
                    .and_then(|session| self.engine.session_git_access(&session.id))
                    .filter(|access| access.directory().to_string_lossy() == key.worktree_path)
                    .and_then(|access| access.folder_check().cloned()),
            ),
        };
        move || match check {
            None => Ok(()),
            Some(Some(check)) => check
                .confirm("show the diff")
                .map_err(|refused| refused.into_prose().plain()),
            Some(None) => Err(
                "dux did not show the diff: the agent is gone, or its folder is no longer one \
                 git may run in, so git ran nothing there. Select the agent again and try again."
                    .to_string(),
            ),
        }
    }

    /// Dispatch one diff computation to a worker, superseding any in flight; the
    /// busy is deferred by `SLOW_DIFF_READ`.
    fn begin_diff_computation(
        &mut self,
        worktree_path: String,
        rel_path: String,
        source: crate::diff::DiffSource,
        scroll: usize,
    ) {
        self.diff_request_seq = self.diff_request_seq.wrapping_add(1);
        let key = crate::diff::DiffRequestKey {
            worktree_path,
            rel_path: rel_path.clone(),
            source,
            show_line_numbers: self.view_prefs.show_diff_line_numbers,
            tab_width: self.engine.config.ui.diff_tab_width,
            seq: self.diff_request_seq,
        };
        let (tx, rx) = std::sync::mpsc::channel();
        let confirm = self.diff_confirmation(&key);
        crate::diff::spawn_diff_job(
            key.clone(),
            &self.theme,
            Arc::clone(&self.syntax_cache),
            tx,
            confirm,
        );
        self.pending_diff = Some(PendingDiff {
            key,
            rx,
            label: rel_path,
            scroll,
            announce_at: Some(Instant::now() + SLOW_DIFF_READ),
        });
    }

    /// Explain a blank Diff pane once the computation has gone on long enough; a
    /// diff that lands first never gets here.
    pub(crate) fn announce_slow_diff(&mut self, now: Instant) {
        let Some(pending) = self.pending_diff.as_mut() else {
            return;
        };
        let Some(announce_at) = pending.announce_at else {
            return;
        };
        if now < announce_at {
            return;
        }
        pending.announce_at = None;
        let message = diff_read_busy(&pending.label);
        self.engine.register_status_key(DIFF_STATUS_KEY);
        self.status.set_scoped(
            now,
            Some(DIFF_STATUS_KEY.to_string()),
            StatusTone::Busy,
            message,
            dux_core::statusline::StatusScope::All,
            dux_core::statusline::Stickiness::Dismisses,
        );
    }

    /// Drop the in-flight diff because the pane it was for is gone, retiring its
    /// spinner here rather than on the worker's reply.
    pub(crate) fn abandon_pending_diff(&mut self) {
        if self.pending_diff.take().is_some() {
            self.status.clear(DIFF_STATUS_KEY, None);
        }
    }

    /// Fold a landed diff into the pane that asked for it; an answer whose key is
    /// no longer pending is dropped.
    pub(crate) fn drain_pending_diff(&mut self) {
        let Some(pending) = self.pending_diff.as_ref() else {
            return;
        };
        let answer = match pending.rx.try_recv() {
            Ok(answer) => answer,
            Err(mpsc::TryRecvError::Empty) => return,
            // The worker is gone without an answer (it panicked): its busy
            // gets a final rather than spinning forever.
            Err(mpsc::TryRecvError::Disconnected) => {
                self.pending_diff = None;
                self.mark_frame_dirty();
                self.status.set(
                    Instant::now(),
                    Some(DIFF_STATUS_KEY.to_string()),
                    StatusTone::Error,
                    "dux could not build the diff: the worker building it stopped before \
                     answering. Open the file again to retry."
                        .to_string(),
                );
                return;
            }
        };
        let pending = self.pending_diff.take().expect("checked just above");
        self.mark_frame_dirty();
        if answer.key != pending.key {
            return;
        }
        // The user closed the diff (or moved to another agent) while the worker
        // was running. Retire the spinner without writing over the status line.
        let CenterMode::Diff {
            worktree_path,
            rel_path,
            ..
        } = &self.center_mode
        else {
            self.status.clear(DIFF_STATUS_KEY, None);
            return;
        };
        if *worktree_path != answer.key.worktree_path || *rel_path != answer.key.rel_path {
            self.status.clear(DIFF_STATUS_KEY, None);
            return;
        }
        match answer.result {
            Ok(output) => {
                self.center_mode = CenterMode::Diff {
                    lines: Arc::new(output.lines),
                    scroll: pending.scroll,
                    gutter_width: output.gutter_width,
                    worktree_path: answer.key.worktree_path,
                    rel_path: answer.key.rel_path,
                };
                self.status.clear(DIFF_STATUS_KEY, None);
            }
            Err(error) => {
                self.center_mode = CenterMode::Agent;
                self.focus = FocusPane::Files;
                self.status.set(
                    Instant::now(),
                    Some(DIFF_STATUS_KEY.to_string()),
                    StatusTone::Error,
                    dux_core::status_text![
                        "Could not diff ",
                        q(&pending.label),
                        format!(
                            ": {}. The diff view is closed; the file itself is untouched.",
                            error.trim().trim_end_matches('.')
                        )
                    ],
                );
            }
        }
    }

    pub(crate) fn copy_selected_path(&mut self) -> Result<()> {
        // Agent selection wins: copy the selected agent's worktree path.
        let agent_path = match self.left_items().get(self.selected_left) {
            Some(LeftItem::Session(index)) => self
                .engine
                .sessions
                .get(*index)
                .map(|s| s.directory().to_string()),
            _ => None,
        };
        // With no agent selected the path is a project's: the project list opens
        // and the pick's path is copied.
        let Some(path) = agent_path else {
            return self.run_project_command(ProjectAction::CopyPath);
        };
        self.copy_to_clipboard(&path, "Agent's path copied to clipboard.");
        Ok(())
    }

    /// Copy `project`'s folder path to the clipboard.
    pub(crate) fn copy_project_path(&mut self, project: &Project) {
        self.copy_to_clipboard(&project.path, "Project's path copied to clipboard.");
    }

    /// Hand `text` to the clipboard worker, its spinner and `label` (the
    /// success sentence) with it, or say why it could not be handed over.
    pub(crate) fn copy_to_clipboard(&mut self, text: &str, label: &str) {
        match self
            .clipboard
            .copy_text(text, label, &self.engine.worker_tx)
        {
            Ok(pending) => {
                // The worker answers long after this returns, so its key is live
                // until it does; without that the busy reads as a stranded one.
                if let Some(key) = &pending.key {
                    self.engine.register_status_key(key);
                }
                self.apply_reaction(dux_core::engine::EventReaction::Status(pending));
            }
            Err(e) => self.set_error(format!("Clipboard copy failed: {e}.")),
        }
    }

    /// Open the selected agent's directory in the configured editor; finding
    /// editors reads every `PATH` directory, so it runs on a worker.
    pub(crate) fn open_selected_worktree_in_default_editor(&mut self) {
        let Some(session) = self.selected_session().cloned() else {
            self.set_error("Select an agent session first.");
            return;
        };
        let directory = session.directory().to_string();
        let session_label = session.display_label();
        let request = self.ui_jobs.begin_request(RequestKind::Editor);
        self.spawn_ui_job(
            editor_search_job(),
            editor::detect_installed_editors,
            move |app: &mut App, editors: Option<Vec<editor::DetectedEditor>>| {
                let Some(editors) = editors else { return };
                if !app.ui_jobs.is_newest(RequestKind::Editor, request) {
                    app.set_info(dux_core::status_text![
                        "Agent ",
                        q(&session_label),
                        " was not opened in an editor: a newer editor request replaced it."
                    ]);
                    return;
                }
                app.open_in_preferred_editor(&directory, &session_label, &editors);
            },
        );
    }

    fn open_in_preferred_editor(
        &mut self,
        directory: &str,
        session_label: &str,
        editors: &[editor::DetectedEditor],
    ) {
        let Some(selected_editor) =
            editor::preferred_editor(editors, &self.engine.config.editor.default)
        else {
            self.set_error(
                "No supported editor CLI found on PATH. Install cursor, code, zed, vscodium, or sublime.",
            );
            return;
        };

        let configured_default = self.engine.config.editor.default.trim().to_string();
        if let Err(e) = self.open_worktree_in_editor(directory, session_label, &selected_editor) {
            self.set_engine_error(&e);
            return;
        }

        if !configured_default.is_empty()
            && !editor::matches_configured_editor(&selected_editor, &configured_default)
        {
            self.set_info(dux_core::status_text![
                "Opened agent ",
                q(session_label),
                format!(
                    " in {} via {} (configured default ",
                    selected_editor.label, selected_editor.command
                ),
                q(&configured_default),
                " was not found on PATH)."
            ]);
        }
    }

    /// Offer the editors found on `PATH` for the selected agent's directory; the
    /// picker opens when the search answers.
    pub(crate) fn open_worktree_editor_picker(&mut self) {
        let Some(session) = self.selected_session().cloned() else {
            self.set_error("Select an agent session first.");
            return;
        };
        let worktree_path = session.directory().to_string();
        let session_label = session.display_label();
        let request = self.ui_jobs.begin_request(RequestKind::Editor);
        self.spawn_ui_job(
            editor_search_job(),
            editor::detect_installed_editors,
            move |app: &mut App, editors: Option<Vec<editor::DetectedEditor>>| {
                let Some(editors) = editors else { return };
                if !app.ui_jobs.is_newest(RequestKind::Editor, request) {
                    app.set_info(dux_core::status_text![
                        "The editor picker for agent ",
                        q(&session_label),
                        " was not opened: a newer editor request replaced it."
                    ]);
                    return;
                }
                app.open_editor_picker_with(worktree_path, session_label, editors);
            },
        );
    }

    fn open_editor_picker_with(
        &mut self,
        worktree_path: String,
        session_label: String,
        editors: Vec<editor::DetectedEditor>,
    ) {
        if editors.is_empty() {
            self.set_error(
                "No supported editor CLI found on PATH. Install cursor, code, zed, vscodium, or sublime.",
            );
            return;
        }
        if let Some(blocker) = self.job_dialog_blocker() {
            self.set_info(dux_core::status_text![
                "The editor picker for agent ",
                q(&session_label),
                format!(" was not opened because {blocker}. Ask for it again when you are ready.")
            ]);
            return;
        }

        let selected = editor::preferred_editor(&editors, &self.engine.config.editor.default)
            .and_then(|preferred| {
                editors
                    .iter()
                    .position(|editor| editor.command == preferred.command)
            })
            .unwrap_or(0);
        self.prompt = PromptState::PickEditor {
            session_label,
            worktree_path,
            editors,
            selected,
        };
        let confirm = self.bindings.label_for(Action::Confirm);
        self.set_prompt_hint(format!(
            "Choose an editor and press {confirm} to open the selected worktree."
        ));
    }

    /// Start `editor_choice` on `worktree_path`, unless it is the folder of an agent dux cannot
    /// confirm is the one it made.
    pub(crate) fn open_worktree_in_editor(
        &mut self,
        worktree_path: &str,
        session_label: &str,
        editor_choice: &editor::DetectedEditor,
    ) -> Result<()> {
        if let Some(refusal) = self
            .engine
            .sessions
            .iter()
            .filter(|session| session.directory() == worktree_path)
            .find_map(|session| self.engine.worktree_unconfirmed_prose(&session.id))
        {
            anyhow::bail!(dux_core::answer::Refused::prose(refusal));
        }
        editor::launch_editor(editor_choice, Path::new(worktree_path))?;
        self.set_info(dux_core::status_text![
            "Opened agent ",
            q(session_label),
            format!(" in {} via {}.", editor_choice.label, editor_choice.command)
        ]);
        Ok(())
    }

    /// The pull request the band shows for the selected agent: the one stepped
    /// to, or the first in the agent's order.
    pub(crate) fn current_pr_info(&self) -> Option<&crate::model::AgentPr> {
        self.selected_session()
            .and_then(|session| self.band_pr(&session.id))
            .map(|band| band.pr)
    }

    /// Infallible on purpose: every outcome, including no pull request and a
    /// launcher that will not start, is a status line rather than an error.
    pub(crate) fn open_current_pr_in_browser(&mut self) {
        let Some(pr) = self.current_pr_info().cloned() else {
            self.set_error("No pull request is known for the selected agent yet.");
            return;
        };
        self.open_pr_in_browser(&pr);
    }

    /// Open one pull request in the default browser and say which.
    pub(crate) fn open_pr_in_browser(&mut self, pr: &crate::model::AgentPr) {
        self.open_url_in_browser(
            pr.url.clone(),
            dux_core::status_text![
                "Opened PR ",
                n(format!("{}#{}", pr.owner_repo, pr.number)),
                " in your default browser."
            ],
        );
    }

    pub(crate) fn open_kill_running(&mut self) {
        let runtimes = self.running_runtime_snapshot();
        if runtimes.is_empty() {
            self.set_error(
                "No running agents or companion terminals are available to kill. Start one first, then reopen the command palette.",
            );
            return;
        }

        self.prompt = PromptState::KillRunning(KillRunningPrompt {
            runtimes,
            list: SearchableList::new(),
            selected_ids: HashSet::new(),
            focus: KillRunningFocus::List,
        });
        let select = self.bindings.label_for(Action::ToggleMarked);
        let search = self.bindings.label_for(Action::SearchToggle);
        let next = self.bindings.label_for(Action::FocusNext);
        let prev = self.bindings.label_for(Action::FocusPrev);
        self.set_info(format!(
            "Kill Running opened. Press {select} to toggle runtimes, {search} to search, and {next}/{prev} to move between the list and actions.",
        ));
    }

    pub(crate) fn running_runtime_snapshot(&self) -> Vec<KillableRuntime> {
        let mut runtimes = Vec::new();

        self.push_agent_runtimes(&mut runtimes);

        // The unfiltered terminal list: the kill overlay has its own filter, so
        // the sidebar's query does not decide what it offers.
        let mut terminals: Vec<(&String, &CompanionTerminal)> =
            self.engine.companion_terminals.iter().collect();
        terminals.sort_by_key(|(_, terminal)| terminal.sort_order);
        for (terminal_id, terminal) in terminals {
            let context_owner = self.terminal_runtime_context(terminal);
            // Normalize the foreground through the shared core rule so the kill
            // overlay, sidebar and web agree; `None` reads "shell".
            let label = dux_core::terminal_title::terminal_foreground_display(
                terminal.foreground_cmd.as_deref(),
            )
            .unwrap_or_else(|| "shell".to_string());
            let context = context_owner;
            let search_text = format!(
                "{} {} {} {}",
                label,
                context.plain(),
                terminal.label,
                KillableRuntimeKind::Terminal.noun()
            );
            runtimes.push(KillableRuntime {
                id: RuntimeTargetId::Terminal(terminal_id.clone()),
                kind: KillableRuntimeKind::Terminal,
                label,
                context,
                search_text,
            });
        }

        runtimes.sort_by(|a, b| {
            (
                a.context.plain().to_lowercase(),
                a.kind.noun(),
                a.label.to_lowercase(),
            )
                .cmp(&(
                    b.context.plain().to_lowercase(),
                    b.kind.noun(),
                    b.label.to_lowercase(),
                ))
        });
        runtimes
    }

    /// Every live provider process the kill overlay can stop: each agent's slot
    /// tab and each running extra tab.
    fn push_agent_runtimes(&self, runtimes: &mut Vec<KillableRuntime>) {
        for session in &self.engine.sessions {
            let main_running = self.engine.providers.contains_key(session.slot_tab_id());
            let has_live_support = self
                .engine
                .tab_ids_for_session(&session.id)
                .into_iter()
                .any(|tab_id| {
                    !session.is_slot_tab(&tab_id) && self.engine.providers.contains_key(&tab_id)
                });
            if !main_running && !has_live_support {
                continue;
            }
            let project_name = self.engine.project_name_for_session(session);
            let agent_name = session.display_label();
            if main_running {
                let provider_name = session.provider.as_str();
                let label = Self::title_case_word(provider_name);
                let context = Self::agent_runtime_context(&agent_name, &project_name);
                let search_text = format!(
                    "{} {} {} {} {}",
                    label,
                    context.plain(),
                    provider_name,
                    agent_name,
                    KillableRuntimeKind::Agent.noun()
                );
                runtimes.push(KillableRuntime {
                    id: RuntimeTargetId::Agent(session.id.clone()),
                    kind: KillableRuntimeKind::Agent,
                    label,
                    context,
                    search_text,
                });
            }

            // Extra tabs are independent live processes keyed by tab id; each
            // running one is listed so a runaway tab can be killed.
            for tab_id in self.engine.tab_ids_for_session(&session.id) {
                if session.is_slot_tab(&tab_id) || !self.engine.providers.contains_key(&tab_id) {
                    continue;
                }
                let Some(tab) = self.engine.agent_tabs.get(&tab_id) else {
                    continue;
                };
                let tab_provider = tab.provider.as_str();
                let tab_label = format!("{} tab", Self::title_case_word(tab_provider));
                let tab_context = Self::agent_runtime_context(&agent_name, &project_name);
                let tab_search = format!(
                    "{} {} {} {} {} tab",
                    tab_label,
                    tab_context.plain(),
                    tab_provider,
                    agent_name,
                    KillableRuntimeKind::Agent.noun()
                );
                runtimes.push(KillableRuntime {
                    id: RuntimeTargetId::Tab(tab_id.as_str().to_string()),
                    kind: KillableRuntimeKind::Agent,
                    label: tab_label,
                    context: tab_context,
                    search_text: tab_search,
                });
            }
        }
    }

    fn agent_runtime_context(agent_name: &str, project_name: &str) -> Prose {
        Prose::new()
            .text("on agent ")
            .quoted(agent_name)
            .text(" under project ")
            .quoted(project_name)
    }

    /// Where a terminal in the kill overlay lives, in the words its sidebar row
    /// uses.
    fn terminal_runtime_context(&self, terminal: &CompanionTerminal) -> Prose {
        match &terminal.owner {
            TerminalOwner::Session(session_id) => {
                let (project_name, session_label) = self
                    .engine
                    .sessions
                    .iter()
                    .find(|session| session.id == *session_id)
                    .map_or_else(
                        || ("unknown".to_string(), session_id.clone()),
                        |session| {
                            (
                                self.engine.project_name_for_session(session),
                                session.display_label(),
                            )
                        },
                    );
                Self::agent_runtime_context(&session_label, &project_name)
            }
            TerminalOwner::Project(project_id) => {
                let project_name = self
                    .engine
                    .projects
                    .iter()
                    .find(|project| project.id == *project_id)
                    .map_or_else(|| project_id.clone(), |project| project.name.clone());
                Prose::new()
                    .text("at the repo root of project ")
                    .quoted(project_name)
            }
            // No owner to name, so the kill overlay says where it is instead,
            // which is the same thing its sidebar row says.
            TerminalOwner::Standalone => Prose::new().text(format!(
                "standalone, in {}",
                dux_core::home_path::shorten_home(terminal.client.spawn_dir())
            )),
        }
    }

    pub(crate) fn visible_kill_running_indices(prompt: &KillRunningPrompt) -> Vec<usize> {
        prompt
            .list
            .visible_indices(&prompt.runtimes, kill_running_matches)
    }

    pub(super) fn title_case_word(word: &str) -> String {
        let mut chars = word.chars();
        match chars.next() {
            Some(first) => format!("{}{}", first.to_uppercase(), chars.as_str()),
            None => String::new(),
        }
    }

    pub(crate) fn clamp_kill_running_prompt(prompt: &mut KillRunningPrompt) {
        let visible_len = Self::visible_kill_running_indices(prompt).len();
        prompt.list.clamp_selected(visible_len);
    }

    pub(crate) fn open_confirm_kill_running_action(&mut self, action: KillRunningAction) {
        let PromptState::KillRunning(prompt) = &self.prompt else {
            return;
        };
        let prompt = prompt.clone();
        let visible_indices = Self::visible_kill_running_indices(&prompt);
        let target_ids = match action {
            KillRunningAction::Hovered => visible_indices
                .get(prompt.list.selected)
                .map_or_default(|&index| vec![prompt.runtimes[index].id.clone()]),
            KillRunningAction::Selected => prompt
                .runtimes
                .iter()
                .filter(|runtime| prompt.selected_ids.contains(&runtime.id))
                .map(|runtime| runtime.id.clone())
                .collect(),
            KillRunningAction::Visible => visible_indices
                .iter()
                .map(|&index| prompt.runtimes[index].id.clone())
                .collect(),
        };

        if target_ids.is_empty() {
            let message = match action {
                KillRunningAction::Hovered => {
                    "No running agent or terminal is highlighted. Move to a visible row first."
                        .to_string()
                }
                KillRunningAction::Selected => format!(
                    "No running agents or terminals are selected. Press {} to select one or more runtimes first.",
                    self.bindings.label_for(Action::ToggleMarked)
                ),
                KillRunningAction::Visible => {
                    "No running agents or terminals are visible for the current filter. Clear or change the search first."
                        .to_string()
                }
            };
            self.set_error(message);
            return;
        }

        self.prompt = PromptState::ConfirmKillRunning(ConfirmKillRunningPrompt {
            attached: Vec::new(),
            previous: prompt,
            action,
            target_ids,
            focus: ConfirmFocus::Cancel,
        });
        let confirm = self.bindings.label_for(Action::Confirm);
        let close = self.bindings.label_for(Action::CloseOverlay);
        self.set_info(format!(
            "{} is ready. Review the warning and press {confirm} to confirm, or {close} to keep your running sessions alive.",
            action.button_label()
        ));
    }

    /// Kill the selected runtimes, reporting distinct agents, terminals, and
    /// selected targets that were already gone. A tab is a provider session
    /// inside its agent, so killing one costs that agent and the agent is
    /// counted once however many of its tabs were picked.
    pub(crate) fn kill_runtime_targets(
        &mut self,
        target_ids: &[RuntimeTargetId],
    ) -> (usize, usize, usize) {
        let selected_session_id = self.selected_session().map(|session| session.id.clone());
        let active_terminal_id = self.active_terminal_id.clone();
        let mut killed_agents: std::collections::HashSet<String> = std::collections::HashSet::new();
        let mut killed_terminals = 0;
        let mut already_gone = 0;
        let mut selected_agent_killed = false;
        let mut active_terminal_killed = false;

        for target_id in target_ids {
            match target_id {
                // Both kinds of tab tear down through `Engine::kill_tab_runtime`,
                // which detaches only on the last live tab; a killed extra tab stays dormant.
                RuntimeTargetId::Agent(session_id) => {
                    // An `Agent` target is the agent's session-slot tab; its
                    // extra tabs are listed as `Tab` targets of their own.
                    let slot_tab_id = self
                        .engine
                        .slot_tab_id_of(SessionIdRef::new(session_id))
                        .to_string();
                    if self.engine.kill_tab_runtime(&slot_tab_id).killed {
                        killed_agents.insert(session_id.clone());
                        if selected_session_id.as_deref() == Some(session_id.as_str()) {
                            selected_agent_killed = true;
                        }
                    } else {
                        already_gone += 1;
                    }
                }
                RuntimeTargetId::Tab(tab_id) => {
                    if self.engine.kill_tab_runtime(tab_id).killed {
                        killed_agents.insert(
                            self.engine
                                .owning_session_for_tab(tab_id)
                                .unwrap_or_else(|| tab_id.clone()),
                        );
                    } else {
                        already_gone += 1;
                    }
                }
                RuntimeTargetId::Terminal(terminal_id) => {
                    // Graceful teardown matching `Command::DeleteTerminal`: a bare
                    // map removal would SIGKILL the child and skip `clear_terminal_runtime`.
                    if self
                        .engine
                        .begin_close_companion_terminal(terminal_id)
                        .is_some()
                    {
                        killed_terminals += 1;
                        if active_terminal_id.as_deref() == Some(terminal_id.as_str()) {
                            active_terminal_killed = true;
                        }
                    } else {
                        already_gone += 1;
                    }
                }
            }
        }

        if active_terminal_killed {
            self.active_terminal_id = None;
            if self.focused_surface() == SessionSurface::Terminal {
                self.input_target = InputTarget::None;
                self.fullscreen_overlay = FullscreenOverlay::None;
                self.session_surface = SessionSurface::Agent;
            }
        }

        if selected_agent_killed && self.focused_surface() == SessionSurface::Agent {
            self.input_target = InputTarget::None;
            self.fullscreen_overlay = FullscreenOverlay::None;
            self.focus = FocusPane::Left;
        }

        // A killed agent can leave for the Inactive tail, and a cursor on it
        // then rests on no row.
        self.rebuild_left_items();
        // The kill just removed PTYs; keep the poll-cadence flag honest right
        // away rather than waiting for the next tick.
        self.engine.sync_has_active_processes();

        (killed_agents.len(), killed_terminals, already_gone)
    }

    /// Palette action: tear down the TUI and serve the web UI in the same process,
    /// loopback plus the Tailscale address when enabled; a pending pre-flight refuses another.
    pub(crate) fn start_web_server(&mut self) {
        if self.serving.flip_preflight_pending || self.pending_server_flip.is_some() {
            self.set_warning("Web server start already in progress.".to_string());
            return;
        }
        // The flip and a background server bind the same addresses, so a serving
        // background server would look like a port collision.
        if self.serving.background_preflight_pending {
            self.set_warning(
                "dux is already starting the web server in the background. Wait for it to \
                 report back, then run stop-background-server if you want the terminal handed \
                 over instead."
                    .to_string(),
            );
            return;
        }
        if self.background_server_is_serving() {
            let urls = self
                .companion
                .as_ref()
                .map_or_default(|companion| companion.urls());
            self.set_warning(format!(
                "The web UI is already serving in the background on {}, so just open it. If you \
                 want the terminal handed over to it instead, run stop-background-server first \
                 and then this command again.",
                urls.join(", ")
            ));
            return;
        }
        // Mint the flip's keyed busy op; the resolver covers only the two
        // terminal-with-message outcomes.
        let op = dux_core::engine::status_op(
            "Starting the web server. Your agents keep running.".to_string(),
        )
        .resolve_in_handler(|o: &TuiServerFlipOutcome| match o {
            TuiServerFlipOutcome::Warned(text) => dux_core::engine::Final::warning(text.clone()),
            TuiServerFlipOutcome::Failed(text) => dux_core::engine::Final::error(text.clone()),
        });
        let pending = self.engine.begin_status_op(&op);
        self.apply_reaction(dux_core::engine::EventReaction::Status(pending));
        self.pending_server_flip_op = Some(op);
        self.serving.flip_preflight_pending = true;
        let port = self.engine.config.server.port;
        let tailscale = self.engine.config.server.tailscale_mode();
        let tx = self.engine.worker_tx.clone();
        let panic_tx = tx.clone();
        spawn_guarded(
            "web server pre-flight",
            move || {
                // Detect the Tailscale address off the UI thread; a failed detection
                // the user opted in to carries a warning whose wording differs by mode.
                let (tailscale_ip, detect_warning) = if tailscale.wants_tailscale() {
                    match dux_core::tailscale::detect_ip() {
                        Ok(ip) => (Some(ip), None),
                        Err(reason) => (
                            None,
                            Some(dux_core::tailscale::undetected_warning(
                                tailscale, &reason, "loopback",
                            )),
                        ),
                    }
                } else {
                    (None, None)
                };

                // Combine the detection and best-effort bind-failure warnings into
                // the single `warning` the event carries.
                let result = match preflight_server_listeners(port, tailscale_ip) {
                    Ok((listeners, urls, bind_warnings)) => {
                        // The flip's log opens with these, exactly as `dux server`
                        // prints them.
                        let startup = dux_core::serve_log::StartupNotes {
                            warnings: detect_warning.iter().cloned().collect(),
                            bind_warnings: bind_warnings.clone(),
                            tailscale_detected: tailscale_ip.is_some(),
                        };
                        let warning = combine_flip_warnings(detect_warning, bind_warnings);
                        let _ = tx.send(WorkerEvent::ServerFlipPreflightReady {
                            result: Ok((listeners, urls)),
                            warning,
                            startup,
                        });
                        return;
                    }
                    Err(err) => Err(format!("{err:#}")),
                };
                // A required (loopback) bind failed: surface the error; the detection
                // warning (if any) is moot because the flip is not happening.
                let _ = tx.send(WorkerEvent::ServerFlipPreflightReady {
                    result,
                    warning: detect_warning,
                    startup: dux_core::serve_log::StartupNotes::default(),
                });
            },
            move |reason| {
                let _ = panic_tx.send(WorkerEvent::ServerFlipPreflightReady {
                    result: Err(format!("the pre-flight stopped unexpectedly: {reason}")),
                    warning: None,
                    startup: dux_core::serve_log::StartupNotes::default(),
                });
            },
        );
    }

    pub(super) fn handle_pick_project_prompt_key(&mut self, key: KeyEvent) -> Result<Option<bool>> {
        let PromptState::PickProject { list, .. } = &self.prompt else {
            return Ok(None);
        };
        let searching = list.searching;
        let action = if binding_lookup_is_suppressed(
            key,
            if searching {
                crate::app::modal::TextFieldFocus::Field
            } else {
                crate::app::modal::TextFieldFocus::Elsewhere
            },
            self.extended_keys,
        ) {
            None
        } else {
            self.bindings
                .lookup(&key, BindingScope::ProjectChooser)
                .or_else(|| self.bindings.lookup(&key, BindingScope::Palette))
        };
        let mut do_confirm = false;
        let mut go_standalone = false;
        if let PromptState::PickProject {
            entries,
            list,
            intent,
            ..
        } = &mut self.prompt
        {
            let visible_len = list.visible_indices(entries, pick_project_matches).len();
            match action {
                Some(Action::CloseOverlay) => {
                    if !list.exit_search_clearing_filter() {
                        self.prompt = PromptState::None;
                    }
                }
                Some(Action::SearchToggle) if !searching => list.begin_search(),
                Some(Action::Confirm) => do_confirm = true,
                Some(Action::NewStandaloneAgent) if *intent == ProjectChooserIntent::NewAgent => {
                    go_standalone = true;
                }
                Some(Action::MoveDown) => list.move_down(visible_len),
                Some(Action::MoveUp) => list.move_up(),
                _ if searching => {
                    list.edit_filter(|filter| filter.handle_key(key));
                }
                _ => {}
            }
        }
        if do_confirm {
            self.confirm_project_chooser_selection()?;
        }
        if go_standalone {
            self.open_new_standalone_agent();
        }
        Ok(Some(false))
    }

    /// The standalone-agent name field and, for a new folder, its pet-name box and
    /// button on to the browser: close abandons, confirm creates or presses, Space
    /// flips the box, and the focus keys move between controls.
    pub(super) fn handle_name_standalone_agent_prompt_key(
        &mut self,
        key: KeyEvent,
    ) -> Option<bool> {
        let PromptState::NameStandaloneAgent { focus, folder, .. } = &self.prompt else {
            return None;
        };
        let focus = *focus;
        let field_focused = focus == NameStandaloneAgentFocus::Input;
        let new_folder = *folder == StandaloneFolder::New;
        let field = if field_focused {
            crate::app::modal::TextFieldFocus::Field
        } else {
            crate::app::modal::TextFieldFocus::Elsewhere
        };
        let action = if binding_lookup_is_suppressed(key, field, self.extended_keys) {
            None
        } else {
            self.bindings.lookup(&key, BindingScope::Dialog)
        };
        match (modal_key_step(action, key, field), focus) {
            (ModalKeyStep::Close, _) => self.prompt = PromptState::None,
            (
                ModalKeyStep::Confirm,
                NameStandaloneAgentFocus::Input | NameStandaloneAgentFocus::RandomizedNameCheckbox,
            ) => self.confirm_standalone_agent_name(),
            (ModalKeyStep::ActivateFocus, NameStandaloneAgentFocus::RandomizedNameCheckbox) => {
                self.toggle_name_standalone_agent_randomized_name();
            }
            (
                ModalKeyStep::Confirm | ModalKeyStep::ActivateFocus,
                NameStandaloneAgentFocus::UseExistingFolder,
            ) => self.open_standalone_agent_browser(),
            (ModalKeyStep::ActivateFocus, NameStandaloneAgentFocus::Input) => {}
            (ModalKeyStep::MoveFocus(direction), _) => {
                if let PromptState::NameStandaloneAgent { focus, .. } = &mut self.prompt {
                    *focus = next_focus(
                        &[
                            (NameStandaloneAgentFocus::Input, true),
                            (NameStandaloneAgentFocus::RandomizedNameCheckbox, new_folder),
                            (NameStandaloneAgentFocus::UseExistingFolder, new_folder),
                        ],
                        *focus,
                        direction,
                    );
                }
            }
            (ModalKeyStep::FallThroughToField, _) => {
                if field_focused
                    && let PromptState::NameStandaloneAgent { input, .. } = &mut self.prompt
                {
                    input.handle_key(key);
                }
            }
        }
        Some(false)
    }

    pub(super) fn handle_rename_session_prompt_key(&mut self, key: KeyEvent) -> Option<bool> {
        let PromptState::RenameSession { focus, .. } = &self.prompt else {
            return None;
        };
        let checkbox_focused = *focus == RenameSessionFocus::RenameBranchCheckbox;
        let action = if binding_lookup_is_suppressed(
            key,
            if checkbox_focused {
                crate::app::modal::TextFieldFocus::Elsewhere
            } else {
                crate::app::modal::TextFieldFocus::Field
            },
            self.extended_keys,
        ) {
            None
        } else {
            self.bindings.lookup(&key, BindingScope::Dialog)
        };
        match modal_key_step(
            action,
            key,
            if checkbox_focused {
                crate::app::modal::TextFieldFocus::Elsewhere
            } else {
                crate::app::modal::TextFieldFocus::Field
            },
        ) {
            ModalKeyStep::Close => self.prompt = PromptState::None,
            ModalKeyStep::Confirm => {
                let PromptState::RenameSession {
                    session_id,
                    input,
                    rename_branch,
                    branch_named,
                    ..
                } = &self.prompt
                else {
                    unreachable!()
                };
                let id = session_id.clone();
                let new_name = input.text.clone();
                let also_rename_branch = *rename_branch && *branch_named;
                // The dialog stays up, and says why, rather than closing on a
                // refusal the user would then have to open it again to fix.
                if also_rename_branch && new_name.trim().is_empty() {
                    self.set_error(dux_core::engine::branch_rename_refusal(
                        &dux_core::engine::BranchRenameRejection::EmptyName,
                    ));
                    return Some(false);
                }
                // Any other refusal keeps it up too, with the name as typed.
                if self.apply_rename_session(
                    &id,
                    &new_name,
                    if also_rename_branch {
                        dux_core::engine::BranchRename::AlsoTheBranch
                    } else {
                        dux_core::engine::BranchRename::NameOnly
                    },
                ) {
                    self.prompt = PromptState::None;
                }
            }
            ModalKeyStep::MoveFocus(direction) => self.focus_next_rename_session_control(direction),
            ModalKeyStep::ActivateFocus if checkbox_focused => {
                self.toggle_rename_session_branch();
            }
            ModalKeyStep::ActivateFocus => {}
            ModalKeyStep::FallThroughToField => {
                if !checkbox_focused
                    && let PromptState::RenameSession { input, .. } = &mut self.prompt
                {
                    input.handle_key(key);
                }
            }
        }
        Some(false)
    }

    fn create_agent_request_message(
        request: &CreateAgentRequest,
        name: &str,
    ) -> dux_core::status_text::StatusText {
        match request {
            CreateAgentRequest::NewProject { project, .. } => dux_core::status_text![
                "Creating a new agent worktree ",
                q(name),
                " for project ",
                q(&project.name),
                " and launching a fresh session..."
            ],
            CreateAgentRequest::PullRequest {
                project, number, ..
            } => dux_core::status_text![
                "Creating a new agent worktree ",
                q(name),
                " from ",
                n(format!("PR #{number}")),
                " for project ",
                q(&project.name),
                " and launching a fresh session..."
            ],
            CreateAgentRequest::Standalone { folder, .. } => dux_core::status_text![
                "Creating a standalone agent ",
                q(name),
                " in ",
                q(dux_core::home_path::shorten_home(folder)),
                "..."
            ],
            CreateAgentRequest::StandaloneInNewFolder { root, .. } => dux_core::status_text![
                "Creating the folder ",
                q(dux_core::home_path::shorten_home(
                    &dux_core::agent_folders::folder_path_for(root, name)
                )),
                " and a standalone agent ",
                q(name),
                " in it..."
            ],
            CreateAgentRequest::ForkSession { source_label, .. } => dux_core::status_text![
                "Forking agent ",
                q(source_label),
                " as ",
                q(name),
                " by cloning its current worktree contents into a fresh session..."
            ],
            CreateAgentRequest::ExistingManagedWorktree {
                project,
                worktree_path,
                ..
            } => dux_core::status_text![
                "Starting agent ",
                q(name),
                " in existing worktree ",
                n(worktree_path.display()),
                " for project ",
                q(&project.name),
                "..."
            ],
            CreateAgentRequest::ExternalWorktree {
                project,
                worktree_path,
                ..
            } => dux_core::status_text![
                "Starting agent ",
                q(name),
                " in your worktree ",
                n(worktree_path.display()),
                " for project ",
                q(&project.name),
                "..."
            ],
        }
    }

    fn confirm_name_new_agent_prompt(&mut self) -> Result<()> {
        let name = match &self.prompt {
            PromptState::NameNewAgent { input, .. } => input.text.trim().to_string(),
            _ => return Ok(()),
        };
        if name.is_empty() {
            self.set_error("Agent name cannot be empty.");
            return Ok(());
        }
        if !git::is_valid_agent_name(&name) {
            self.set_error(git::invalid_agent_name_refusal(&name));
            return Ok(());
        }

        // The question stays up, with what was typed, until the box is ticked:
        // making the copy is the thing the user has to say yes to.
        if let PromptState::NameNewAgent {
            review_copy: Some(question),
            focus,
            ..
        } = &mut self.prompt
            && !question.agreed
        {
            *focus = NameNewAgentFocus::ReviewCopyCheckbox;
            self.set_error(
                "This agent needs a separate review copy of the pull request. Tick Create a review copy to go ahead, or cancel.",
            );
            return Ok(());
        }

        let old_prompt = std::mem::replace(&mut self.prompt, PromptState::None);
        let PromptState::NameNewAgent {
            mut request,
            copy_changes,
            review_copy,
            ..
        } = old_prompt
        else {
            unreachable!()
        };
        if let CreateAgentRequest::NewProject {
            copy_uncommitted_changes,
            ..
        } = &mut request
        {
            *copy_uncommitted_changes = copy_changes;
        }
        if let (
            CreateAgentRequest::PullRequest {
                review_copy: consent,
                ..
            },
            Some(question),
        ) = (&mut request, review_copy)
        {
            *consent = dux_core::worker::ReviewCopyConsent::Warned(question.warned);
        }

        if let CreateAgentRequest::NewProject { project, .. } = &request {
            // Whether the name is taken asks git, so it is asked on a worker
            // and the create (or the question about attaching) follows.
            let repo_path = std::path::PathBuf::from(&project.path);
            let branch = name.clone();
            self.spawn_ui_job(
                crate::app::ui_jobs::UiJob {
                    busy: dux_core::status_text![
                        "Checking whether a branch named ",
                        q(name.clone()),
                        " already exists\u{2026}"
                    ],
                    stopped: dux_core::status_text![
                        "dux could not check whether a branch named ",
                        q(&name),
                        " already exists, so the agent was not created; dux.log has the details."
                    ],
                },
                move || git::create_agent_branch_preflight(&repo_path, &branch),
                move |app: &mut App, plan: Option<git::CreateAgentBranchPlan>| {
                    if let Some(plan) = plan {
                        app.continue_create_agent_after_preflight(request, name, plan);
                    }
                },
            );
            return Ok(());
        }

        let message = Self::create_agent_request_message(&request, &name);
        set_create_agent_request_custom_name(&mut request, name);
        self.dispatch_create_agent_request(request, message)
    }

    /// A new agent's create once git has said whether its name is a branch already:
    /// a taken name asks whether to attach, anything else creates.
    fn continue_create_agent_after_preflight(
        &mut self,
        mut request: CreateAgentRequest,
        name: String,
        plan: git::CreateAgentBranchPlan,
    ) {
        // The project as it is now: its base or provider may have changed
        // while git was asked, and the create follows what is in force.
        if let CreateAgentRequest::NewProject { project, .. } = &mut request {
            let Some(current) = self.engine.projects.iter().find(|p| p.id == project.id) else {
                self.set_error(dux_core::status_text![
                    "Agent ",
                    q(&name),
                    " was not created: project ",
                    q(&project.name),
                    " is no longer in the workspace."
                ]);
                return;
            };
            *project = current.clone();
        }
        if let git::CreateAgentBranchPlan::ExistingBranch { location } = plan {
            if let Some(blocker) = self.job_dialog_blocker() {
                self.set_status_text(
                    StatusTone::Warning,
                    dux_core::status_text![
                        "Agent ",
                        q(&name),
                        " was not created: a branch with that name already exists, \
                         and attaching to it needs your confirmation, which was not asked because ",
                        blocker,
                        ". Create the agent again to be asked."
                    ],
                );
                return;
            }
            set_create_agent_request_custom_name(&mut request, name.clone());
            self.prompt = PromptState::ConfirmUseExistingBranch {
                request,
                branch_name: name,
                location,
                focus: ConfirmFocus::Cancel,
            };
            return;
        }
        let message = Self::create_agent_request_message(&request, &name);
        set_create_agent_request_custom_name(&mut request, name);
        if let Err(error) = self.dispatch_create_agent_request(request, message) {
            self.set_error(format!("{error:#}"));
        }
    }

    pub(super) fn handle_name_new_agent_prompt_key(
        &mut self,
        key: KeyEvent,
    ) -> Result<Option<bool>> {
        let PromptState::NameNewAgent { focus, .. } = &self.prompt else {
            return Ok(None);
        };
        let checkbox_focused = matches!(
            focus,
            NameNewAgentFocus::RandomizedNameCheckbox
                | NameNewAgentFocus::CopyChangesCheckbox
                | NameNewAgentFocus::ReviewCopyCheckbox
        );
        let action = if !checkbox_focused && text_field_owns_key(key, self.extended_keys) {
            None
        } else {
            self.bindings.lookup(&key, BindingScope::Dialog)
        };
        match action {
            Some(Action::CloseOverlay) => self.prompt = PromptState::None,
            Some(Action::ToggleSelection) => {
                self.focus_next_name_new_agent_control(focus_move_step(key));
            }
            Some(Action::Confirm) => self.confirm_name_new_agent_prompt()?,
            _ if checkbox_focused && key.code == KeyCode::Char(' ') => {
                self.toggle_focused_name_new_agent_checkbox();
            }
            _ if !checkbox_focused => {
                if let PromptState::NameNewAgent { input, .. } = &mut self.prompt {
                    input.handle_key(key);
                }
            }
            _ => {}
        }
        Ok(Some(false))
    }

    pub(super) fn set_rename_cursor_from_mouse(&mut self, column: u16) {
        let OverlayMouseLayout::RenameSession {
            input: input_area, ..
        } = self.overlay_layout.active
        else {
            return;
        };
        if let PromptState::RenameSession { input, focus, .. } = &mut self.prompt {
            // The single-line renderer pads by one leading space.
            input.cursor =
                cursor_from_single_line_click(&input.text, input.cursor, input_area, 1, column);
            *focus = RenameSessionFocus::Input;
        }
    }

    pub(super) fn set_standalone_name_cursor_from_mouse(&mut self, column: u16) {
        let OverlayMouseLayout::NameStandaloneAgent {
            input: input_area, ..
        } = self.overlay_layout.active
        else {
            return;
        };
        if let PromptState::NameStandaloneAgent { input, focus, .. } = &mut self.prompt {
            // The single-line renderer pads by one leading space. A click in
            // the field gives it focus.
            *focus = NameStandaloneAgentFocus::Input;
            input.cursor =
                cursor_from_single_line_click(&input.text, input.cursor, input_area, 1, column);
        }
    }

    pub(super) fn set_name_new_agent_cursor_from_mouse(&mut self, column: u16) {
        let OverlayMouseLayout::NameNewAgent {
            input: input_area, ..
        } = self.overlay_layout.active
        else {
            return;
        };
        if let PromptState::NameNewAgent { input, focus, .. } = &mut self.prompt {
            // The single-line renderer pads by one leading space.
            input.cursor =
                cursor_from_single_line_click(&input.text, input.cursor, input_area, 1, column);
            *focus = NameNewAgentFocus::Input;
        }
    }

    pub(super) fn set_macro_name_cursor_from_mouse(&mut self, column: u16) {
        let OverlayMouseLayout::EditMacros { name_input, .. } = self.overlay_layout.active else {
            return;
        };
        if let Some(state) = self.macro_edit_state_mut() {
            // The single-line renderer pads by one leading space.
            state.name_input.cursor = cursor_from_single_line_click(
                &state.name_input.text,
                state.name_input.cursor,
                name_input,
                1,
                column,
            );
        }
    }

    pub(super) fn set_macro_text_cursor_from_mouse(&mut self, column: u16, row: u16) {
        let OverlayMouseLayout::EditMacros { text_input, .. } = self.overlay_layout.active else {
            return;
        };
        if let Some(state) = self.macro_edit_state_mut() {
            let display_row = usize::from(row.saturating_sub(text_input.y));
            // The multiline renderer pads by one leading space per line.
            let display_col = usize::from(column.saturating_sub(text_input.x)).saturating_sub(1);
            state
                .text_input
                .set_cursor_from_display_pos(display_row, display_col);
        }
    }

    /// Move focus between the rename modal's name field and its conditional
    /// rename-branch checkbox.
    fn focus_next_rename_session_control(&mut self, direction: FocusStep) {
        if let PromptState::RenameSession {
            focus,
            branch_named,
            ..
        } = &mut self.prompt
        {
            // The checkbox stop is conditional: a standalone agent's rename does
            // not render one, and focus must not move off screen.
            let branch_named = *branch_named;
            *focus = next_focus(
                &[
                    (RenameSessionFocus::Input, true),
                    (RenameSessionFocus::RenameBranchCheckbox, branch_named),
                ],
                *focus,
                direction,
            );
        }
    }

    pub(super) fn toggle_rename_session_branch(&mut self) {
        if let PromptState::RenameSession {
            rename_branch,
            focus,
            ..
        } = &mut self.prompt
        {
            *focus = RenameSessionFocus::RenameBranchCheckbox;
            *rename_branch = !*rename_branch;
        }
    }

    fn focus_next_name_new_agent_control(&mut self, direction: FocusStep) {
        if let PromptState::NameNewAgent {
            request,
            review_copy,
            focus,
            ..
        } = &mut self.prompt
        {
            // The stops in Tab order: only fresh project agents expose the copy
            // box, and the review-copy box exists only while it is being asked.
            let mut ring = vec![
                NameNewAgentFocus::Input,
                NameNewAgentFocus::RandomizedNameCheckbox,
            ];
            if matches!(request, CreateAgentRequest::NewProject { .. }) {
                ring.push(NameNewAgentFocus::CopyChangesCheckbox);
            }
            if review_copy.is_some() {
                ring.push(NameNewAgentFocus::ReviewCopyCheckbox);
            }
            let at = ring.iter().position(|stop| stop == focus).unwrap_or(0);
            *focus = if direction == FocusStep::Forward {
                ring[(at + 1) % ring.len()]
            } else {
                ring[(at + ring.len() - 1) % ring.len()]
            };
        }
    }

    fn toggle_focused_name_new_agent_checkbox(&mut self) {
        let focus = match &self.prompt {
            PromptState::NameNewAgent { focus, .. } => *focus,
            _ => return,
        };
        match focus {
            NameNewAgentFocus::RandomizedNameCheckbox => {
                self.toggle_name_new_agent_randomized_name();
            }
            NameNewAgentFocus::CopyChangesCheckbox => self.toggle_name_new_agent_copy_changes(),
            NameNewAgentFocus::ReviewCopyCheckbox => self.toggle_name_new_agent_review_copy(),
            NameNewAgentFocus::Input => {}
        }
    }

    pub(super) fn toggle_name_new_agent_copy_changes(&mut self) {
        if let PromptState::NameNewAgent {
            request,
            copy_changes,
            focus,
            ..
        } = &mut self.prompt
            && matches!(request, CreateAgentRequest::NewProject { .. })
        {
            *focus = NameNewAgentFocus::CopyChangesCheckbox;
            *copy_changes = !*copy_changes;
        }
    }

    pub(super) fn toggle_name_new_agent_review_copy(&mut self) {
        if let PromptState::NameNewAgent {
            review_copy: Some(question),
            focus,
            ..
        } = &mut self.prompt
        {
            *focus = NameNewAgentFocus::ReviewCopyCheckbox;
            question.agreed = !question.agreed;
        }
    }

    pub(super) fn toggle_name_new_agent_randomized_name(&mut self) {
        if let PromptState::NameNewAgent {
            input,
            randomize_name,
            randomized_name,
            focus,
            ..
        } = &mut self.prompt
        {
            *focus = NameNewAgentFocus::RandomizedNameCheckbox;
            flip_randomized_name(input, randomize_name, randomized_name);
        }
    }

    /// Flip the standalone name step's pet name box, which only a new folder's
    /// step has.
    pub(super) fn toggle_name_standalone_agent_randomized_name(&mut self) {
        if let PromptState::NameStandaloneAgent {
            folder: StandaloneFolder::New,
            input,
            randomize_name,
            randomized_name,
            focus,
        } = &mut self.prompt
        {
            *focus = NameStandaloneAgentFocus::RandomizedNameCheckbox;
            flip_randomized_name(input, randomize_name, randomized_name);
        }
    }
}

/// Start the Delete Project dialog's counter: one worker that counts queued
/// worktrees' uncommitted files, in turn, and sends each answer as it lands.
fn spawn_project_worktree_counter(
    project_id: &str,
    count: impl Fn(&dux_core::engine::PushedProbe) -> dux_core::delete_agent_prose::UncommittedAnswer
    + Send
    + 'static,
) -> crate::app::ProjectWorktreeFilesJob {
    let (queue, jobs) = std::sync::mpsc::channel::<(String, dux_core::engine::PushedProbe)>();
    let (answer_tx, answers) = std::sync::mpsc::channel();
    let cancelled = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let stop = std::sync::Arc::clone(&cancelled);
    let tagged = project_id.to_string();
    std::thread::spawn(move || {
        while let Ok((session_id, probe)) = jobs.recv() {
            if stop.load(std::sync::atomic::Ordering::Acquire) {
                return;
            }
            let answer = count(&probe);
            let sent = answer_tx.send(crate::app::ProjectWorktreeFilesAnswer {
                project_id: tagged.clone(),
                session_id,
                answer,
            });
            if sent.is_err() {
                // The dialog is gone; nobody reads the rest.
                return;
            }
        }
    });
    crate::app::ProjectWorktreeFilesJob {
        project_id: project_id.to_string(),
        queue,
        answers,
        cancelled,
    }
}

/// Run `job` on its own thread; a panic is logged and its message handed to
/// `on_panic`, which sends the event the job owed.
fn spawn_guarded(
    label: &'static str,
    job: impl FnOnce() + Send + 'static,
    on_panic: impl FnOnce(String) + Send + 'static,
) {
    std::thread::spawn(move || {
        if let Err(payload) = std::panic::catch_unwind(std::panic::AssertUnwindSafe(job)) {
            let reason = dux_core::engine::format_panic_payload(&*payload);
            dux_core::logger::error(&format!("{label} worker panicked: {reason}"));
            on_panic(reason);
        }
    });
}

/// The final that retires a status op whose worker panicked, keyed to `key`.
fn status_op_panic_final(
    key: &str,
    what: &'static str,
) -> impl FnOnce(String) -> WorkerEvent + use<> {
    let key = key.to_string();
    move |reason| WorkerEvent::StatusOpCompleted {
        resolved: dux_core::engine::ResolvedFinal::error(
            key,
            format!(
                "Could not {what}: the worker stopped unexpectedly ({reason}). dux.log has the details."
            ),
        ),
    }
}

/// Merge the optional Tailscale-detection warning and any bind-failure warnings
/// into one space-joined warning, or `None` when there is nothing to say.
pub(super) fn combine_flip_warnings(detect: Option<String>, binds: Vec<String>) -> Option<String> {
    let mut parts: Vec<String> = Vec::new();
    parts.extend(detect);
    parts.extend(binds);
    if parts.is_empty() {
        None
    } else {
        Some(parts.join(" "))
    }
}

/// The sentence a saved project provider choice ends on.
fn project_provider_changed(
    project_name: &str,
    provider: Option<&ProviderKind>,
    global_default: &ProviderKind,
) -> dux_core::status_text::StatusText {
    if let Some(provider) = provider {
        dux_core::status_text![
            "Project provider for ",
            q(project_name),
            format!(
                " changed to {}. Future agents in this project will use it; existing agents keep their current provider.",
                provider.as_str(),
            )
        ]
    } else {
        dux_core::status_text![
            q(project_name),
            format!(
                " now inherits the global default provider ({}). Future agents in this project will use it; existing agents keep their current provider.",
                global_default.as_str(),
            )
        ]
    }
}

/// The status a terminal that did not launch leaves: an environment refusal as it
/// is, anything else behind `prefix`.
pub(super) fn terminal_launch_failure(
    prefix: &str,
    err: &anyhow::Error,
) -> dux_core::status_text::StatusText {
    if err.downcast_ref::<dux_core::engine::EnvRefusal>().is_some() {
        dux_core::status_text::StatusText::from_error(err)
    } else {
        dux_core::status_text![
            format!("{prefix}: "),
            dux_core::status_text::StatusText::from_error_chain(err)
        ]
    }
}

fn editor_search_job() -> crate::app::ui_jobs::UiJob {
    crate::app::ui_jobs::UiJob {
        busy: "Looking for editor CLIs on PATH\u{2026}".into(),
        stopped: "dux could not finish looking for editor CLIs on PATH; dux.log has the details."
            .into(),
    }
}

/// One of core's shortcut rows as a project chooser row; the agent-count and
/// base-branch columns stay empty.
fn shortcut_entry(
    id: String,
    name: String,
    path: String,
    folder_label: String,
    check: dux_core::standalone_shortcuts::ShortcutCheck,
) -> ProjectChooserEntry {
    use dux_core::standalone_shortcuts::{ShortcutCheck, ShortcutState};
    ProjectChooserEntry {
        id,
        name,
        path,
        shown_folder: folder_label,
        agent_count: 0,
        path_missing: check == ShortcutCheck::Checked(ShortcutState::FolderMissing),
        base_branch: None,
        orphaned: false,
        shortcut: Some(check),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::ChangesTreeState;
    use crate::app::background_server::ReloadListenerChanges;
    use crate::app::redraw::RedrawGate;
    use crate::app::test_support::*;
    use crate::app::{
        ConfirmAnswer, InactiveTailState, LeftRow, LeftRowsState, MouseLayoutState, OneShotNotes,
        OverlayMouseLayout, OverlayMouseLayoutState, PaletteOpenedOver, PaneFlags, RawPaste,
        RightSection, ServingFlags, ViewPrefs, WelcomeLogo, default_url_opener,
    };
    use crate::clipboard::Clipboard;
    use crate::config::DuxPaths;
    use crate::keybindings::{BINDING_DEFS, RuntimeBindings};
    use crate::model::{
        AgentSession, CompanionTerminalStatus, Project, ProviderKind, SessionStatus,
    };
    use crate::pty::PtyClient;
    use crate::statusline::LiveStatusKeys;
    use crate::statusline::StatusScope;
    use crate::storage::SessionStore;
    use crate::theme::Theme;
    use chrono::Utc;
    use crossterm::event::{KeyCode, KeyEvent, KeyModifiers, MouseButton, MouseEventKind};
    use dux_core::attachments::Attachments;
    use dux_core::changes_status::ChangedFilesFailures;
    use dux_core::clone_project::Clones;
    use dux_core::config_sync::portable_project_path;
    use dux_core::engine::BranchSyncWait;
    use dux_core::engine::GhProbeState;
    use dux_core::engine::InFlightKey;
    use dux_core::engine::PrSyncControl;
    use dux_core::engine::ReloadOrigin;
    use dux_core::engine::RemovalCoordination;
    use dux_core::engine::{ProjectPersistenceOutcome, ProjectPersistenceView};
    use dux_core::model::CompanionTerminal;
    use dux_core::operations::Operations;
    use dux_core::process_sessions::AgentProcessRegistry;
    use dux_core::serve_log::StartupNotes;
    use std::collections::BTreeMap;
    use std::collections::HashMap;
    use std::sync::atomic::AtomicBool;
    use std::sync::{Arc, Mutex, mpsc};
    use std::time::Duration;
    use tempfile::tempdir;

    fn test_bindings() -> RuntimeBindings {
        RuntimeBindings::new(|action| {
            BINDING_DEFS
                .iter()
                .find(|d| d.action == action)
                .map_or_default(|d| d.default_keys.to_vec())
        })
    }

    #[expect(
        clippy::too_many_lines,
        reason = "one field initializer per App field, the test twin of the production constructor"
    )]
    fn test_app_with_sessions(sessions: Vec<AgentSession>, projects: Vec<Project>) -> App {
        let tmp = tempdir().expect("tempdir");
        let root = tmp.path().to_path_buf();

        let paths = DuxPaths {
            config_path: root.join("config.toml"),
            sessions_db_path: root.join("sessions.sqlite3"),
            worktrees_root: root.join("worktrees"),
            lock_path: root.join("dux.lock"),
            socket_path: root.join("dux.sock"),
            root: root.clone(),
        };
        std::fs::create_dir_all(&paths.worktrees_root).expect("worktrees dir");
        let session_store = SessionStore::open(&paths.sessions_db_path).expect("session store");
        let bindings = test_bindings();
        let (worker_tx, worker_rx) = mpsc::channel();
        let single_instance_lock = crate::lockfile::SingleInstanceLock::acquire(&paths.lock_path)
            .expect("single-instance lock for test App");
        let config_writer =
            dux_core::config_queue::ConfigWriteQueue::new(paths.config_path.clone());
        let engine = dux_core::engine::Engine {
            config: dux_core::test_provider::harmless_config(),
            paths,
            session_store,
            projects,
            sessions,
            staged_files: Vec::new(),
            unstaged_files: Vec::new(),
            changed_files_revision: 0,
            terminal_counter: 0,
            github_integration_enabled: false,
            single_instance_lock,
            surface_kind: dux_core::term_identity::SurfaceKind::Tui,
            resource_collector: Arc::default(),
            host_env: dux_core::term_identity::HostEnvProbe::default(),
            worker_tx,
            worker_rx,
            config_writer,
            surface: Box::new(crate::TuiConfigSurface),
            reloading: false,
            command_applies: 0,
            deferred_commands: Vec::new(),
            reload_guard: None,
            reload_origin: ReloadOrigin::default(),
            reloaded_projects: None,
            providers: std::collections::HashMap::new(),
            running_provider_pins: std::collections::HashMap::new(),
            pinned_provider_configs: std::collections::HashMap::new(),
            missing_provider_warnings: dux_core::engine::MissingProviderWarnings::default(),
            launched_drop_paste: HashMap::default(),
            companion_terminals: std::collections::HashMap::new(),
            terminal_rows: dux_core::model::TerminalRows::default(),
            agent_tabs: std::collections::HashMap::new(),
            slot_tab_positions: std::collections::HashMap::new(),
            slot_tab_created_ms: std::collections::HashMap::new(),
            terminating_ptys: Vec::new(),
            process_registry: AgentProcessRegistry::default(),
            removal_workers: Vec::new(),
            pending_group_removals: Vec::new(),
            pending_folder_removals: Vec::new(),
            pending_detachments: Vec::new(),
            pending_closes: Vec::new(),
            pending_tab_restarts: Vec::new(),
            project_writes_in_flight: 0,
            unsaved_branch_drifts: std::collections::HashMap::new(),
            gh_status: crate::model::GhStatus::Unknown,
            gh_probe: GhProbeState::default(),
            provider_commands: dux_core::engine::ProviderCommandProbe::default(),
            agent_prs: std::collections::HashMap::new(),
            pr_prefs: std::collections::HashMap::new(),
            pr_prefs_retry_at: None,
            pr_unsaved: std::collections::HashSet::new(),
            branch_histories: std::collections::HashMap::new(),
            pr_revision: std::collections::HashMap::new(),
            branch_sync_sessions: Arc::new(Mutex::new(Vec::new())),
            pr_sync_sessions: Arc::new(Mutex::new(Vec::new())),
            pr_sync: Arc::new(PrSyncControl::default()),
            pr_poll_interval_secs: Arc::new(std::sync::atomic::AtomicU64::new(0)),
            pr_poll_inactive_interval_secs: Arc::new(std::sync::atomic::AtomicU64::new(0)),
            pr_inactive_sessions: HashSet::default(),
            pr_inactive_sweep_at: Arc::default(),
            pr_return_checks_owed: HashSet::default(),
            pr_branch_asks: HashMap::default(),
            pr_own_repos: HashMap::default(),
            checkout_repos: HashMap::default(),
            pr_branch_checks_owed: HashSet::default(),
            branch_sync_interval_secs: Arc::new(std::sync::atomic::AtomicU64::new(0)),
            branch_sync_wait: Arc::new(BranchSyncWait::default()),
            pr_backoff: Arc::new(std::sync::Mutex::new(std::collections::HashMap::new())),
            resume_fallback_candidates: std::collections::HashMap::new(),
            resumed_tab_runs: std::collections::HashSet::new(),
            tabs_wanted_running: std::collections::HashSet::new(),
            conversations: dux_core::engine::ConversationRuntime::default(),
            real_folders: dux_core::engine::RealFolders::default(),
            start_folders: dux_core::engine::StartFolders::default(),
            pending_deletions: std::collections::HashSet::new(),
            folder_repo_statuses: std::collections::HashMap::new(),
            folder_looks: dux_core::engine::FolderLooks::default(),
            no_branch_checked_out: std::collections::HashSet::new(),
            replaced_worktrees: std::collections::HashSet::new(),
            unread_worktrees: std::collections::HashSet::new(),
            changed_files_failures: ChangedFilesFailures::default(),
            closing_sessions: std::collections::HashSet::new(),
            deletion_busy_messages: std::collections::HashMap::new(),
            watched_worktree: Arc::new(Mutex::new(None::<PathBuf>)),
            changed_files_refresh: Arc::default(),
            watched_session_id: None,
            current_origin: StatusScope::default(),
            has_active_processes: Arc::new(AtomicBool::new(false)),
            serve_memory: Arc::default(),
            in_flight: std::collections::HashSet::new(),
            rename_expected: std::collections::HashMap::new(),
            pr_last_checked: std::collections::HashMap::new(),
            changed_files_poller_started: AtomicBool::new(false),
            branch_sync_worker_started: AtomicBool::new(false),
            pty_activity: std::collections::HashMap::new(),
            terminal_activity_at: std::collections::HashMap::new(),
            pty_input: std::collections::HashMap::new(),
            pty_pointer: std::collections::HashMap::new(),
            pty_used: std::collections::HashSet::new(),
            needs_attention: std::collections::HashSet::new(),
            reported_tabs: std::collections::HashMap::new(),
            failed_tab_runs: std::collections::HashMap::new(),
            pty_progress: std::collections::HashMap::new(),
            agent_viewed: std::collections::HashMap::new(),
            last_foreground_refresh: None,
            pending_web_checkout_ops: std::collections::HashMap::new(),
            pending_web_project_saves: std::collections::HashSet::new(),
            late_config_saves: dux_core::engine::LateConfigSaves::default(),
            pending_change_base_ops: std::collections::HashMap::new(),
            pending_web_add_project_ops: std::collections::HashMap::new(),
            pending_web_pr_lookup_ops: std::collections::HashMap::new(),
            clones: Clones::default(),
            pending_pr_attach_ops: std::collections::HashMap::new(),
            pending_pr_refreshes: std::collections::HashMap::new(),
            pending_recreate_ops: std::collections::HashMap::new(),
            pending_delete_ops_web: std::collections::HashMap::new(),
            pending_delete_reports_web: std::collections::HashMap::new(),
            pending_create_ops: std::collections::HashMap::new(),
            pending_web_launch_ops: std::collections::HashMap::new(),
            live_status_keys: LiveStatusKeys::default(),
            last_created_op_id: None,
            declined: None,
            operations: Operations::default(),
            operation_in_dispatch: None,
            worker_busy_key: None,
            attachments: Attachments::default(),
            dispatch_policy: None,
            deferred_operations: Vec::new(),
            deferred_policies: Vec::new(),
            created_session_by_op: std::collections::HashMap::new(),
            removal_coordination: RemovalCoordination::default(),
        };
        let app_live_status_keys = engine.live_status_keys.clone();
        let mut app = App {
            engine,
            bindings,
            missing_project_warning_gen: None,
            palette_hint_gen: None,
            palette_opened_over: PaletteOpenedOver::NotRecorded,
            selected_left: 0,
            left_terminals: Vec::new(),
            left_terminal_rows: HashMap::new(),
            terminal_row_shown: HashMap::new(),
            dock_layouts: std::collections::HashMap::new(),
            dock_active: std::collections::HashMap::new(),
            stopped_layout: None,
            last_dock_strip: None,
            right_section: RightSection::Unstaged,
            files_index: 0,
            unstaged_window_start: 0,
            staged_window_start: 0,
            files_search: TextInput::new(),
            files_search_active: false,
            commit_input: TextInput::new()
                .with_multiline(4)
                .with_placeholder("Type your commit message\u{2026}"),
            pending_commit: None,
            left_width_pct: 20,
            right_width_pct: 23,
            terminal_dock_pct: 35,
            staged_pane_height_pct: 50,
            commit_pane_height_pct: 40,
            focus: FocusPane::Left,
            center_mode: CenterMode::Agent,
            resize_mode: false,
            help_scroll: None,
            last_help_height: 0,
            last_help_lines: 0,
            last_first_load_height: 0,
            last_first_load_lines: 0,
            last_error_dialog_height: 0,
            last_error_dialog_lines: 0,
            pending_first_load: None,
            unpushed_count_rx: None,
            folder_files_rx: None,
            project_worktree_files: None,
            project_delete_worktrees: None,
            project_delete_worktrees_rx: None,
            project_delete_asked: None,
            project_delete_failed: None,
            rename_pushed_rx: None,
            pr_clone_check_rx: None,
            uncommitted_files_rx: None,
            ui_jobs: crate::app::ui_jobs::UiJobs::default(),
            path_completion: crate::app::PathCompletion::default(),
            browser_add: crate::app::BrowserAdd::default(),
            theme_previews: None,
            diff_wrap_ask: None,
            pr_clone_awaiting: None,
            notes_fetch_rx: None,
            notes_fetch_key: None,
            release_notes_api_base: "http://127.0.0.1:1",
            deferred_first_load_notes: None,
            notes_fetch_explicit_request: std::sync::Arc::new(std::sync::atomic::AtomicBool::new(
                false,
            )),
            fullscreen_overlay: FullscreenOverlay::None,
            startup_log_viewer: None,
            server_log_viewer: None,
            status: crate::statusline::KeyedStatusController::with_clear_after(
                std::time::Duration::ZERO,
            )
            .with_live_keys(app_live_status_keys),
            prompt: PromptState::None,
            heard_stop_programs_settles: std::collections::HashMap::new(),
            input_target: InputTarget::None,
            session_surface: crate::model::SessionSurface::Agent,
            clipboard: Clipboard::new(),
            active_terminal_id: None,
            focused_tabs: std::collections::HashMap::new(),
            host_forward_carry: Vec::new(),
            extended_keys: crate::keybindings::ExtendedKeys::Off,
            host_keys: crate::host_keys::HostKeysState::default(),
            host_forward_error_logged_at: None,
            agent_tab_regions: Vec::new(),
            pty_sizes: std::collections::HashMap::new(),
            part_targets: crate::app::PartTargets::default(),
            tui_launched_ptys: HashSet::default(),
            pull_request_create: None,
            standalone_create: None,
            standalone_refused: Vec::new(),
            clone_draft: None,
            macro_editor_version: None,
            pending_pty_takeover: None,
            row_card_memo: crate::app::row_card::RowCardMemo::default(),
            held_row_view: None,
            last_refused_pty_resize: None,
            scroll_mode: std::collections::HashSet::new(),
            last_diff_height: 0,
            last_diff_visual_lines: 0,
            diff_rows: None,
            theme: Theme::default_dark(),
            tick_count: 0,
            start_time: std::time::Instant::now(),
            refusal_blink: None,
            inactive_search_dismissed: None,
            left_items_cache: Vec::new(),
            left_search_order: crate::app::ListSearchOrder::Usual,
            mouse_layout: MouseLayoutState::default(),
            overlay_layout: OverlayMouseLayoutState::default(),
            mouse_drag: None,
            dock_drag_began_pct: 0,
            row_drag: None,
            tab_drag: None,
            last_tab_strip: None,
            center_mouse_forward: None,
            last_mouse_click: None,
            pressed_button: None,
            takeover_press: None,
            dormant_tab_press: None,
            dormant_card_focus: crate::app::dormant_card::DormantCardFocus::default(),
            interactive_patterns: crate::keybindings::InteractiveBytePatterns {
                bindings: Vec::new(),
            },
            raw_input_parser: crate::raw_input::RawInputParser::default(),
            terminal_input: crate::terminal_input::TerminalInput::default(),
            terminal_reading: crate::app::TerminalReading::Reading,
            debug_raw_input: crate::app::debug_input::DebugRawInput::default(),
            raw_input_buf: Vec::new(),
            forwarding_reader_pty: None,
            raw_input_read_while_loading: false,
            last_input_reader: crate::app::RunInputReader::Structured,
            paste_remainder: None,
            keys_went_to: None,
            terminal_focus: crate::focus::TerminalFocus::new(),
            macro_bar: None,
            sigwinch_flag: Arc::new(AtomicBool::new(false)),
            sigwinch_sig_id: None,
            resize_wake: None,
            shutdown_flag: Arc::new(AtomicBool::new(false)),
            shutdown_sig_ids: Vec::new(),
            redraw: RedrawGate::default(),
            welcome_tip_index: 0,
            welcome_tip_selection: usize::MAX,
            syntax_cache: Arc::new(crate::diff::SyntaxCache::new()),
            pending_diff: None,
            changes_tree: ChangesTreeState::default(),
            diff_request_seq: 0,
            part_snapshots: crate::app::PartSnapshots::default(),
            terminal_selection: None,
            pending_link_click: None,
            pending_pr_banner_press: None,
            pr_cursors: std::collections::HashMap::new(),
            last_link_open: None,
            url_opener: default_url_opener(),
            startup_log_selection: None,
            startup_log_selection_base: 0,
            pending_server_flip: None,
            drawn_ptys: Vec::new(),
            published_ptys: None,
            companion: None,
            left_rows: Vec::new(),
            tui_fallback_tabs: HashSet::default(),
            pending_background_server_start: None,
            pending_tailscale_mode_op: None,
            tailscale_answer_from: crate::app::TailscaleAnswerFrom::Serve,
            reload_listener_changes: ReloadListenerChanges::default(),
            pending_persist_ops: std::collections::HashMap::new(),
            pending_worktree_ops: std::collections::HashMap::new(),
            pending_pr_lookup_ops: std::collections::HashMap::new(),
            pending_pr_lookup_op: PrLookupWait::Nothing,
            pending_pr_reference: None,
            pending_pr_reference_op: None,
            dispatched_pr_lookups: Vec::new(),
            pending_delete_ops: std::collections::HashMap::new(),
            pending_reconnect_ops: std::collections::HashMap::new(),
            pending_checkout_inspect_ops: std::collections::HashMap::new(),
            pending_changed_files_refresh: None,
            pending_server_flip_op: None,
            pending_config_reload_op: None,
            project_list_reload: crate::app::ProjectListReload::NotAsked,
            pending_branch_listing: None,
            agent_filter: None,
            test_scratch_dirs: tmp.into(),
            panes: PaneFlags {
                left_collapsed: false,
                right_collapsed: false,
                right_hidden: false,
            },
            inactive_tail: InactiveTailState {
                collapsed: false,
                overridden: false,
            },
            raw_paste: RawPaste {
                in_bracket: false,
                normalize: false,
                newlines: crate::raw_input::PasteNewlines::default(),
                program_in_paste: false,
            },
            welcome_logo: WelcomeLogo {
                visible: false,
                alt: false,
            },
            view_prefs: ViewPrefs {
                show_diff_line_numbers: false,
                pr_banner_at_bottom: true,
            },
            serving: ServingFlags {
                flip_preflight_pending: false,
                background_preflight_pending: false,
                background_wanted: false,
            },
            left_list: LeftRowsState {
                built: false,
                cursor_parked: false,
                top: 0,
                last_top: 0,
                wheel_left_cursor_at: None,
            },
            notes: OneShotNotes {
                force_redraw: false,
                companion_followup_ran: false,
                create_agent_started_here: false,
            },
        };
        app.interactive_patterns = app.bindings.interactive_byte_patterns();
        app.rebuild_left_items();
        app
    }

    fn make_session(id: &str, provider: &str, worktree: &str) -> AgentSession {
        let now = Utc::now();
        AgentSession {
            id: id.to_string(),
            slot_tab_id: format!("{id}-slot"),
            provider: ProviderKind::from_str(provider),
            title: None,
            started_providers: Vec::new(),
            desired_running: false,
            auto_reopen_enabled: true,
            status: SessionStatus::Detached,
            created_at: now,
            updated_at: now,
            last_focused_tab: None,
            workspace: dux_core::model::AgentWorkspace::Managed(
                dux_core::model::ManagedWorkspace {
                    project_id: "project-1".to_string(),
                    project_path: Some("/tmp/project".to_string()),
                    source_branch: "main".to_string(),
                    branch_name: format!("branch-{id}"),
                    initial_branch: format!("branch-{id}"),
                    branch_provenance: dux_core::model::BranchProvenance::CreatedByDux,
                    worktree_path: worktree.to_string(),
                },
            ),
        }
    }

    /// A delete whose worktree is kept for programs standing in it deleted the
    /// agent: the status line says so before the question, and the question
    /// opens its dialog. Dropping either would leave the person guessing.
    #[test]
    fn a_delete_kept_for_programs_says_the_agent_went_and_asks() {
        let mut app = test_app(default_bindings());
        app.engine
            .sessions
            .push(make_session("s1", "claude", "/w/feat"));
        let question =
            dux_core::folder_programs::question(dux_core::folder_programs::StopProgramsTarget {
                asked: dux_core::folder_programs::QuestionId::next(),
                project_id: "project-1".to_string(),
                folder: "/w/feat".to_string(),
                delete_branch: false,
                maker_unknown: false,
                programs: vec![dux_core::folder_programs::NamedProgram {
                    pid: 12,
                    start_time: 7,
                    command: "helper".to_string(),
                    session: 12,
                    session_start: 7,
                    under: None,
                }],
            });
        let op = app.build_delete_status_op("s1", "Removing\u{2026}".to_string());
        app.apply_reaction(
            op.resolve(&TuiDeleteOutcome::FailedNamed {
                message: question.clone(),
            })
            .into_reaction(),
        );
        assert_eq!(
            app.status.text(),
            format!("Deleted claude agent \"branch-s1\". {}", question.message())
        );
        assert!(
            matches!(app.prompt, crate::app::PromptState::StopPrograms(_)),
            "the question opens its dialog"
        );
    }

    /// A guarded worker that panics still answers: the panic's message reaches
    /// `on_panic`, which is what retires the busy the work was shown under.
    #[test]
    fn a_guarded_worker_that_panics_hands_its_message_on() {
        let (tx, rx) = mpsc::channel();
        spawn_guarded(
            "test",
            || panic!("the job broke"),
            move |reason| {
                let _ = tx.send(reason);
            },
        );
        let reason = rx
            .recv_timeout(std::time::Duration::from_secs(10))
            .expect("the panic is handed on");
        assert!(reason.contains("the job broke"), "{reason}");
    }

    /// Forking a standalone agent gives the purposeful refusal, not "select an
    /// agent first" with an agent plainly selected.
    ///
    /// The keystroke and the palette command land here, and the HTTP route
    /// answers through the same chokepoint, so all three say the same thing.
    #[test]
    fn forking_a_standalone_agent_refuses_in_the_shared_words() {
        let mut session = make_session("sa1", "claude", "/unused");
        session.title = Some("My Notes".to_string());
        session.workspace = dux_core::model::AgentWorkspace::Folder(
            dux_core::model::FolderWorkspace::chosen("/home/someone/My Notes".to_string()),
        );
        let mut app = test_app_with_sessions(vec![session], Vec::new());
        app.selected_left = 1;

        app.fork_selected_session();
        let status = app.status.message();
        assert!(
            status.contains("standalone agent") && status.contains("fork"),
            "the refusal names what this agent is and what was refused, got: {status}"
        );
        assert!(
            !status.contains("Select an agent session first"),
            "and never claims nothing is selected, got: {status}"
        );
    }

    #[test]
    fn scratch_roots_are_removed_when_their_holders_drop() {
        let app = test_app_with_sessions(Vec::new(), Vec::new());
        let app_root = app.engine.paths.root.clone();
        assert!(app_root.join("sessions.sqlite3").exists());
        drop(app);
        assert!(
            !app_root.exists(),
            "{} outlived the app",
            app_root.display()
        );

        let (engine, scratch) = test_engine_with_sessions(Vec::new(), Vec::new());
        let engine_root = engine.paths.root.clone();
        drop(engine);
        drop(scratch);
        assert!(
            !engine_root.exists(),
            "{} outlived its guard",
            engine_root.display()
        );
    }

    /// An engine over a scratch config root, returned with the root's guard:
    /// the caller holds it for as long as the engine runs, and dropping it
    /// removes the directory.
    #[expect(
        clippy::too_many_lines,
        reason = "one field initializer per Engine field, the test twin of the production constructor"
    )]
    fn test_engine_with_sessions(
        sessions: Vec<AgentSession>,
        projects: Vec<Project>,
    ) -> (dux_core::engine::Engine, tempfile::TempDir) {
        let tmp = tempdir().expect("tempdir");
        let root = tmp.path().to_path_buf();

        let paths = DuxPaths {
            config_path: root.join("config.toml"),
            sessions_db_path: root.join("sessions.sqlite3"),
            worktrees_root: root.join("worktrees"),
            lock_path: root.join("dux.lock"),
            socket_path: root.join("dux.sock"),
            root: root.clone(),
        };
        std::fs::create_dir_all(&paths.worktrees_root).expect("worktrees dir");
        let session_store = SessionStore::open(&paths.sessions_db_path).expect("session store");
        let single_instance_lock = crate::lockfile::SingleInstanceLock::acquire(&paths.lock_path)
            .expect("single-instance lock for test engine");
        let (worker_tx, worker_rx) = mpsc::channel();
        // auto_reopen on so bootstrap WOULD relaunch, proving resume's skip.
        let mut config = dux_core::test_provider::harmless_config();
        config.ui.auto_reopen_agents = true;
        let config_writer =
            dux_core::config_queue::ConfigWriteQueue::new(paths.config_path.clone());
        let engine = dux_core::engine::Engine {
            config,
            paths,
            session_store,
            projects,
            sessions,
            staged_files: Vec::new(),
            unstaged_files: Vec::new(),
            changed_files_revision: 0,
            terminal_counter: 0,
            github_integration_enabled: false,
            single_instance_lock,
            surface_kind: dux_core::term_identity::SurfaceKind::Tui,
            resource_collector: Arc::default(),
            host_env: dux_core::term_identity::HostEnvProbe::default(),
            worker_tx,
            worker_rx,
            config_writer,
            surface: Box::new(crate::TuiConfigSurface),
            reloading: false,
            command_applies: 0,
            deferred_commands: Vec::new(),
            reload_guard: None,
            reload_origin: ReloadOrigin::default(),
            reloaded_projects: None,
            providers: std::collections::HashMap::new(),
            running_provider_pins: std::collections::HashMap::new(),
            pinned_provider_configs: std::collections::HashMap::new(),
            missing_provider_warnings: dux_core::engine::MissingProviderWarnings::default(),
            launched_drop_paste: HashMap::default(),
            companion_terminals: std::collections::HashMap::new(),
            terminal_rows: dux_core::model::TerminalRows::default(),
            agent_tabs: std::collections::HashMap::new(),
            slot_tab_positions: std::collections::HashMap::new(),
            slot_tab_created_ms: std::collections::HashMap::new(),
            terminating_ptys: Vec::new(),
            process_registry: AgentProcessRegistry::default(),
            removal_workers: Vec::new(),
            pending_group_removals: Vec::new(),
            pending_folder_removals: Vec::new(),
            pending_detachments: Vec::new(),
            pending_closes: Vec::new(),
            pending_tab_restarts: Vec::new(),
            project_writes_in_flight: 0,
            unsaved_branch_drifts: std::collections::HashMap::new(),
            gh_status: crate::model::GhStatus::Unknown,
            gh_probe: GhProbeState::default(),
            provider_commands: dux_core::engine::ProviderCommandProbe::default(),
            agent_prs: std::collections::HashMap::new(),
            pr_prefs: std::collections::HashMap::new(),
            pr_prefs_retry_at: None,
            pr_unsaved: std::collections::HashSet::new(),
            branch_histories: std::collections::HashMap::new(),
            pr_revision: std::collections::HashMap::new(),
            branch_sync_sessions: Arc::new(Mutex::new(Vec::new())),
            pr_sync_sessions: Arc::new(Mutex::new(Vec::new())),
            pr_sync: Arc::new(PrSyncControl::default()),
            pr_poll_interval_secs: Arc::new(std::sync::atomic::AtomicU64::new(0)),
            pr_poll_inactive_interval_secs: Arc::new(std::sync::atomic::AtomicU64::new(0)),
            pr_inactive_sessions: HashSet::default(),
            pr_inactive_sweep_at: Arc::default(),
            pr_return_checks_owed: HashSet::default(),
            pr_branch_asks: HashMap::default(),
            pr_own_repos: HashMap::default(),
            checkout_repos: HashMap::default(),
            pr_branch_checks_owed: HashSet::default(),
            branch_sync_interval_secs: Arc::new(std::sync::atomic::AtomicU64::new(0)),
            branch_sync_wait: Arc::new(BranchSyncWait::default()),
            pr_backoff: Arc::new(std::sync::Mutex::new(std::collections::HashMap::new())),
            resume_fallback_candidates: std::collections::HashMap::new(),
            resumed_tab_runs: std::collections::HashSet::new(),
            tabs_wanted_running: std::collections::HashSet::new(),
            conversations: dux_core::engine::ConversationRuntime::default(),
            real_folders: dux_core::engine::RealFolders::default(),
            start_folders: dux_core::engine::StartFolders::default(),
            pending_deletions: std::collections::HashSet::new(),
            folder_repo_statuses: std::collections::HashMap::new(),
            folder_looks: dux_core::engine::FolderLooks::default(),
            no_branch_checked_out: std::collections::HashSet::new(),
            replaced_worktrees: std::collections::HashSet::new(),
            unread_worktrees: std::collections::HashSet::new(),
            changed_files_failures: ChangedFilesFailures::default(),
            closing_sessions: std::collections::HashSet::new(),
            deletion_busy_messages: std::collections::HashMap::new(),
            watched_worktree: Arc::new(Mutex::new(None::<PathBuf>)),
            changed_files_refresh: Arc::default(),
            watched_session_id: None,
            current_origin: StatusScope::default(),
            has_active_processes: Arc::new(AtomicBool::new(false)),
            serve_memory: Arc::default(),
            in_flight: std::collections::HashSet::new(),
            rename_expected: std::collections::HashMap::new(),
            pr_last_checked: std::collections::HashMap::new(),
            changed_files_poller_started: AtomicBool::new(false),
            branch_sync_worker_started: AtomicBool::new(false),
            pty_activity: std::collections::HashMap::new(),
            terminal_activity_at: std::collections::HashMap::new(),
            pty_input: std::collections::HashMap::new(),
            pty_pointer: std::collections::HashMap::new(),
            pty_used: std::collections::HashSet::new(),
            needs_attention: std::collections::HashSet::new(),
            reported_tabs: std::collections::HashMap::new(),
            failed_tab_runs: std::collections::HashMap::new(),
            pty_progress: std::collections::HashMap::new(),
            agent_viewed: std::collections::HashMap::new(),
            last_foreground_refresh: None,
            pending_web_checkout_ops: std::collections::HashMap::new(),
            pending_web_project_saves: std::collections::HashSet::new(),
            late_config_saves: dux_core::engine::LateConfigSaves::default(),
            pending_change_base_ops: std::collections::HashMap::new(),
            pending_web_add_project_ops: std::collections::HashMap::new(),
            pending_web_pr_lookup_ops: std::collections::HashMap::new(),
            clones: Clones::default(),
            pending_pr_attach_ops: std::collections::HashMap::new(),
            pending_pr_refreshes: std::collections::HashMap::new(),
            pending_recreate_ops: std::collections::HashMap::new(),
            pending_delete_ops_web: std::collections::HashMap::new(),
            pending_delete_reports_web: std::collections::HashMap::new(),
            pending_create_ops: std::collections::HashMap::new(),
            pending_web_launch_ops: std::collections::HashMap::new(),
            live_status_keys: LiveStatusKeys::default(),
            last_created_op_id: None,
            declined: None,
            operations: Operations::default(),
            operation_in_dispatch: None,
            worker_busy_key: None,
            attachments: Attachments::default(),
            dispatch_policy: None,
            deferred_operations: Vec::new(),
            deferred_policies: Vec::new(),
            created_session_by_op: std::collections::HashMap::new(),
            removal_coordination: RemovalCoordination::default(),
        };
        (engine, tmp)
    }

    fn seed_tab(app: &mut App, id: &str, session_id: &str, provider: &str, order: i64) {
        app.engine.agent_tabs.insert(
            TabId::new(id),
            crate::model::AgentTab {
                id: id.to_string(),
                session_id: session_id.to_string(),
                provider: ProviderKind::from_str(provider),
                sort_order: order,
                created_at: Utc::now(),
            },
        );
    }

    #[test]
    fn session_tab_ids_are_main_first_then_sorted() {
        let mut app =
            test_app_with_sessions(vec![make_session("s1", "codex", "/tmp/w1")], Vec::new());
        seed_tab(&mut app, "t2", "s1", "codex", 2);
        seed_tab(&mut app, "t1", "s1", "claude", 1);
        seed_tab(&mut app, "other", "s2", "claude", 1);
        assert_eq!(
            app.session_tab_ids("s1"),
            vec!["s1-slot".to_string(), "t1".to_string(), "t2".to_string()]
        );
    }

    #[test]
    fn focused_tab_defaults_to_main_and_clamps_when_gone() {
        let mut app =
            test_app_with_sessions(vec![make_session("s1", "codex", "/tmp/w1")], Vec::new());
        seed_tab(&mut app, "t1", "s1", "claude", 1);
        assert_eq!(app.focused_tab_id("s1"), "s1-slot");
        app.set_focused_tab("s1", "t1");
        assert_eq!(app.focused_tab_id("s1"), "t1");
        app.focused_tabs
            .insert("s1".to_string(), "gone".to_string());
        assert_eq!(app.focused_tab_id("s1"), "s1-slot");
        // Teardown prune drops the LOCAL entry. `set_focused_tab` also wrote the
        // choice through to the engine's persisted `last_focused_tab`, so the
        // resolver now falls back to that remembered value rather than Main
        // (see `focused_tab_id_falls_back_to_the_engine_remembered_tab_when_the_map_has_no_entry`).
        // In production this is harmless: the real teardown caller
        // (session delete) removes the whole `agent_sessions` row, taking
        // `last_focused_tab` with it.
        app.set_focused_tab("s1", "t1");
        app.clear_focused_tab_for_session("s1");
        assert_eq!(app.focused_tab_id("s1"), "t1");
        app.engine.sessions[0].last_focused_tab = None;
        assert_eq!(app.focused_tab_id("s1"), "s1-slot");
    }

    #[test]
    fn focused_tab_id_falls_back_to_the_engine_remembered_tab_when_the_map_has_no_entry() {
        // Simulates a post-restart App: the in-process `focused_tabs` HashMap is
        // empty, but the engine session (loaded from SQLite) carries a
        // remembered `last_focused_tab`.
        let mut app =
            test_app_with_sessions(vec![make_session("s1", "codex", "/tmp/w1")], Vec::new());
        seed_tab(&mut app, "t1", "s1", "claude", 1);
        app.engine.sessions[0].last_focused_tab = Some("t1".to_string());
        assert!(!app.focused_tabs.contains_key("s1"));

        assert_eq!(app.focused_tab_id("s1"), "t1");
    }

    #[test]
    fn focused_tab_id_falls_back_to_main_when_the_remembered_engine_tab_is_gone() {
        let mut app =
            test_app_with_sessions(vec![make_session("s1", "codex", "/tmp/w1")], Vec::new());
        app.engine.sessions[0].last_focused_tab = Some("gone".to_string());
        assert_eq!(app.focused_tab_id("s1"), "s1-slot");
    }

    #[test]
    fn focused_tab_id_prefers_the_live_hashmap_entry_over_the_engine_remembered_tab() {
        let mut app =
            test_app_with_sessions(vec![make_session("s1", "codex", "/tmp/w1")], Vec::new());
        seed_tab(&mut app, "t1", "s1", "claude", 1);
        seed_tab(&mut app, "t2", "s1", "codex", 2);
        app.engine.sessions[0].last_focused_tab = Some("t1".to_string());
        app.set_focused_tab("s1", "t2");

        assert_eq!(app.focused_tab_id("s1"), "t2");
    }

    #[test]
    fn set_focused_tab_writes_through_to_the_engine_and_persists() {
        let mut app =
            test_app_with_sessions(vec![make_session("s1", "codex", "/tmp/w1")], Vec::new());
        // The session's slot tab is stored too, as every agent's is.
        app.engine
            .session_store
            .create_session(&app.engine.sessions[0].clone())
            .expect("seed session row");
        seed_tab(&mut app, "t1", "s1", "claude", 1);
        let stored_tab = app.engine.agent_tabs[TabIdRef::new("t1")].clone();
        app.engine
            .session_store
            .insert_agent_tab(&stored_tab)
            .expect("store the tab");

        app.set_focused_tab("s1", "t1");
        assert_eq!(
            app.engine.sessions[0].last_focused_tab.as_deref(),
            Some("t1")
        );
        app.engine.wait_for_focused_tab_writes();
        let reloaded = app.engine.session_store.load_sessions().expect("reload");
        let s = reloaded.iter().find(|s| s.id == "s1").expect("row");
        assert_eq!(s.last_focused_tab.as_deref(), Some("t1"));

        // Switching back to Main clears the remembered engine value too.
        app.set_focused_tab("s1", "s1");
        assert_eq!(app.engine.sessions[0].last_focused_tab, None);
        app.engine.wait_for_focused_tab_writes();
        let reloaded = app.engine.session_store.load_sessions().expect("reload");
        let s = reloaded.iter().find(|s| s.id == "s1").expect("row");
        assert_eq!(s.last_focused_tab, None);
    }

    #[test]
    fn start_web_server_sets_busy_and_dispatches_worker() {
        // start_web_server now runs the pre-flight on a WORKER thread (it shells
        // out to `tailscale ip`), so it does not stash the flip synchronously. It
        // must immediately set a Busy status and arm nothing yet.
        let mut app = test_app_with_sessions(Vec::new(), Vec::new());
        app.start_web_server();
        assert!(app.pending_server_flip.is_none());
        assert!(app.status.message().contains("Starting the web server"));
    }

    #[test]
    fn start_web_server_double_trigger_is_guarded() {
        // First trigger arms the in-flight guard and shows Busy. A second trigger
        // while the worker is still pending must be REFUSED (no second worker) with
        // the "already in progress" status. Otherwise two workers race to bind the
        // same LOCAL MODE ports and the loser surfaces a confusing EADDRINUSE.
        let mut app = test_app_with_sessions(Vec::new(), Vec::new());
        app.start_web_server();
        assert!(
            app.serving.flip_preflight_pending,
            "first trigger arms guard"
        );
        assert!(app.status.message().contains("Starting the web server"));

        app.start_web_server();
        assert!(
            app.status
                .message()
                .contains("Web server start already in progress"),
            "second trigger while pending must be refused"
        );
        assert!(
            app.serving.flip_preflight_pending,
            "guard stays armed after a refused retry"
        );

        // The worker event clears the guard (Err arm here) so a later retry works.
        app.apply_reaction(EventReaction::ServerFlipPreflightReady {
            result: Err("could not start the web server: address in use".to_string()),
            warning: None,
            startup: StartupNotes::default(),
        });
        assert!(
            !app.serving.flip_preflight_pending,
            "guard clears when the worker event lands"
        );

        // A stashed flip (success awaiting the run loop) also blocks a re-trigger.
        let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind loopback");
        let url = format!("http://{}", listener.local_addr().unwrap());
        app.apply_reaction(EventReaction::ServerFlipPreflightReady {
            result: Ok((vec![listener], vec![url])),
            warning: None,
            startup: StartupNotes::default(),
        });
        assert!(app.pending_server_flip.is_some());
        app.start_web_server();
        assert!(
            app.status
                .message()
                .contains("Web server start already in progress"),
            "a stashed flip must also refuse a re-trigger"
        );
    }

    /// Mint and stash a server-flip op exactly as `start_web_server` does (without
    /// spawning the real pre-flight worker), returning nothing: the op lives in
    /// `app.pending_server_flip_op`. The keyed busy is shown so the
    /// `ServerFlipPreflightReady` handler under test has a stashed op to advance.
    fn stash_server_flip_op(app: &mut App) {
        let op = dux_core::engine::status_op(
            "Starting the web server. Your agents keep running.".to_string(),
        )
        .resolve_in_handler(|o: &TuiServerFlipOutcome| match o {
            TuiServerFlipOutcome::Warned(text) => dux_core::engine::Final::warning(text.clone()),
            TuiServerFlipOutcome::Failed(text) => dux_core::engine::Final::error(text.clone()),
        });
        app.apply_reaction(EventReaction::Status(op.pending_status()));
        app.pending_server_flip_op = Some(op);
        assert_eq!(
            app.status.tone(),
            crate::statusline::StatusTone::Busy,
            "the keyed busy must show after dispatch"
        );
    }

    #[test]
    fn server_flip_preflight_ready_ok_progresses_busy_and_stashes_flip() {
        // The worker's plain-success path: a constructed event carrying bound
        // listeners and URLs stashes the flip and ADVANCES the keyed busy (via
        // `progress`) to the URL-bearing line, still a Busy spinner, same op,
        // which rides until the run loop flips. The op stays stashed (no success
        // final).
        let mut app = test_app_with_sessions(Vec::new(), Vec::new());
        stash_server_flip_op(&mut app);
        let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind loopback");
        let url = format!("http://{}", listener.local_addr().unwrap());
        app.apply_reaction(EventReaction::ServerFlipPreflightReady {
            result: Ok((vec![listener], vec![url.clone()])),
            warning: None,
            startup: StartupNotes::default(),
        });

        let flip = app
            .pending_server_flip
            .as_ref()
            .expect("a successful pre-flight stashes the flip");
        assert_eq!(flip.listeners.len(), 1);
        assert_eq!(flip.urls, vec![url.clone()]);
        assert_eq!(app.status.tone(), crate::statusline::StatusTone::Busy);
        assert_eq!(
            app.status.message(),
            format!("Starting the web server on {url}. Your agents keep running.")
        );
        assert!(
            app.pending_server_flip_op.is_some(),
            "the plain-success busy rides until the flip, so the op stays stashed"
        );
    }

    /// The pre-flight's warnings and Tailscale facts ride with the flip, so the
    /// server status screen's log opens with them exactly as `dux server` does.
    #[test]
    fn server_flip_preflight_carries_its_startup_notes_to_the_flip() {
        let mut app = test_app_with_sessions(Vec::new(), Vec::new());
        stash_server_flip_op(&mut app);
        let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind loopback");
        let url = format!("http://{}", listener.local_addr().unwrap());
        let startup = dux_core::serve_log::StartupNotes {
            warnings: vec!["Tailscale not detected (test).".to_string()],
            bind_warnings: vec!["could not bind the Tailscale address".to_string()],
            tailscale_detected: true,
        };
        app.apply_reaction(EventReaction::ServerFlipPreflightReady {
            result: Ok((vec![listener], vec![url])),
            warning: None,
            startup: startup.clone(),
        });
        let flip = app
            .pending_server_flip
            .as_ref()
            .expect("a successful pre-flight stashes the flip");
        assert_eq!(flip.startup, startup);
    }

    #[test]
    fn server_flip_preflight_ready_warning_shows_warning_status() {
        let mut app = test_app_with_sessions(Vec::new(), Vec::new());
        stash_server_flip_op(&mut app);
        let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind loopback");
        let url = format!("http://{}", listener.local_addr().unwrap());
        app.apply_reaction(EventReaction::ServerFlipPreflightReady {
            result: Ok((vec![listener], vec![url.clone()])),
            warning: Some("Tailscale not detected, serving on loopback only.".to_string()),
            startup: StartupNotes::default(),
        });
        assert!(app.pending_server_flip.is_some());
        assert_eq!(app.status.tone(), crate::statusline::StatusTone::Warning);
        assert_eq!(
            app.status.message(),
            format!(
                "Tailscale not detected, serving on loopback only. Starting the web server on {url}. Your agents keep running."
            )
        );
        assert!(
            app.pending_server_flip_op.is_none(),
            "the warning final consumes the op"
        );
    }

    #[test]
    fn server_flip_preflight_ready_err_surfaces_error_and_stays_up() {
        let mut app = test_app_with_sessions(Vec::new(), Vec::new());
        stash_server_flip_op(&mut app);
        app.apply_reaction(EventReaction::ServerFlipPreflightReady {
            result: Err("could not start the web server: address in use".to_string()),
            warning: None,
            startup: StartupNotes::default(),
        });
        assert!(
            app.pending_server_flip.is_none(),
            "a failed pre-flight must not arm the flip"
        );
        assert_eq!(app.status.tone(), crate::statusline::StatusTone::Error);
        assert_eq!(
            app.status.message(),
            "could not start the web server: address in use"
        );
        assert!(
            app.pending_server_flip_op.is_none(),
            "the error final consumes the op"
        );
    }

    #[test]
    fn finish_add_project_ends_on_final_status_not_stuck_busy() {
        // The add is INLINE, so the reaction already carries the FINAL status
        // (the `Added` arm's success info). A trailing
        // `set_busy("Saving project…")` after `apply_reaction` would run last and
        // never resolve, leaving a stuck spinner. The post-add status must be the
        // success Info, not a Busy.
        // `finish_add_project_with_status` only persists the project; it does not
        // validate the path as a git repo, so a plain tempdir suffices.
        let repo = tempdir().expect("repo tempdir");
        let mut app = test_app_with_sessions(Vec::new(), Vec::new());

        app.finish_add_project_with_status(
            &repo.path().to_string_lossy(),
            "Demo",
            "main".to_string(),
            "main".to_string(),
            "Added project \"Demo\" to the workspace.".to_string(),
        )
        .expect("finish add");

        assert_eq!(
            app.status.tone(),
            dux_core::statusline::StatusTone::Info,
            "post-add status must be the final Info, not a stuck Busy: {:?} {}",
            app.status.tone(),
            app.status.message()
        );
        assert!(
            app.status.message().contains("Added project \"Demo\""),
            "expected the success message to remain, got: {}",
            app.status.message()
        );
    }

    /// A plain "added project" final and a failed diff read name the project
    /// and the file as chips.
    #[test]
    fn an_added_project_and_a_failed_diff_read_draw_their_names_as_chips() {
        let chip_names = |app: &App| -> Vec<String> {
            let (_, _, status_text) = app
                .status
                .most_recent_tui_status()
                .expect("a status on the line");
            let prose = status_text
                .prose()
                .unwrap_or_else(|| panic!("flattened status {:?}", status_text.message()));
            prose
                .segments()
                .iter()
                .filter_map(|segment| match segment {
                    dux_core::prose::ProseSegment::Name { name, .. } => Some(name.clone()),
                    dux_core::prose::ProseSegment::Text(_) => None,
                })
                .collect()
        };

        let repo = tempdir().expect("repo tempdir");
        let path = repo.path().to_string_lossy().into_owned();
        let mut app = test_app_with_sessions(Vec::new(), Vec::new());
        app.finish_add_project(&path, "Demo", "main".to_string(), "main".to_string())
            .expect("finish add");
        let names = chip_names(&app);
        assert!(
            names.contains(&crate::app::project_display_name("Demo", &path)),
            "{names:?}"
        );

        let mut app = test_app_with_sessions(Vec::new(), Vec::new());
        let key = crate::diff::DiffRequestKey {
            worktree_path: "/tmp/wt".to_string(),
            rel_path: "src/a.rs".to_string(),
            source: crate::diff::DiffSource::Git,
            show_line_numbers: false,
            tab_width: 4,
            seq: 1,
        };
        let (tx, rx) = mpsc::channel();
        tx.send(crate::diff::DiffAnswer {
            key: key.clone(),
            result: Err("git could not answer".to_string()),
        })
        .expect("send the failed answer");
        app.pending_diff = Some(PendingDiff {
            key: key.clone(),
            rx,
            label: "src/a.rs".to_string(),
            scroll: 0,
            announce_at: Some(Instant::now()),
        });
        app.center_mode = CenterMode::Diff {
            lines: Arc::new(Vec::new()),
            scroll: 0,
            gutter_width: 0,
            worktree_path: key.worktree_path.clone(),
            rel_path: key.rel_path.clone(),
        };
        app.drain_pending_diff();
        let names = chip_names(&app);
        assert!(
            names.contains(&"src/a.rs".to_string()),
            "{}",
            app.status.text()
        );
    }

    /// The diff of an agent whose working copy a plain folder inside the
    /// project's checkout replaced is never the checkout's diff: git confirms
    /// the folder first on the diff's worker, and the status line says why
    /// nothing was read.
    #[test]
    fn a_diff_in_a_folder_that_is_not_the_agents_worktree_reads_nothing_there() {
        let tmp = tempdir().expect("tempdir");
        let repo = tmp.path().join("repo");
        let folder = repo.join("inside").join("feat");
        std::fs::create_dir_all(&folder).expect("folder");
        crate::app::test_support::run_git(&repo, &["init", "-q", "-b", "main"]);
        std::fs::write(folder.join("notes.txt"), "seed\n").expect("write");
        crate::app::test_support::run_git(&repo, &["add", "."]);
        crate::app::test_support::run_git(
            &repo,
            &[
                "-c",
                "user.email=t@t",
                "-c",
                "user.name=t",
                "commit",
                "-qm",
                "init",
            ],
        );
        std::fs::write(folder.join("notes.txt"), "the checkout's change\n").expect("write");
        let session = make_session("s1", "claude", &folder.to_string_lossy());
        let mut app = test_app_with_sessions(vec![session], Vec::new());
        app.selected_left = app
            .left_items()
            .iter()
            .position(|item| matches!(item, LeftItem::Session(_)))
            .expect("the agent is listed");
        app.center_mode = CenterMode::Diff {
            lines: Arc::new(Vec::new()),
            scroll: 0,
            gutter_width: 0,
            worktree_path: folder.to_string_lossy().into_owned(),
            rel_path: "notes.txt".to_string(),
        };

        app.refresh_current_diff();
        let deadline = Instant::now() + std::time::Duration::from_secs(10);
        while app.pending_diff.is_some() {
            assert!(Instant::now() < deadline, "the diff never answered");
            std::thread::sleep(std::time::Duration::from_millis(5));
            app.drain_pending_diff();
        }

        assert!(
            matches!(app.center_mode, CenterMode::Agent),
            "no diff is shown"
        );
        assert!(
            app.status.text().contains("no longer a git worktree"),
            "{}",
            app.status.text()
        );
    }

    /// The names the status on the line carries as chips.
    fn status_chip_names(app: &App) -> Vec<String> {
        let (_, _, status) = app
            .status
            .most_recent_tui_status()
            .expect("a status on the line");
        status
            .prose()
            .unwrap_or_else(|| panic!("flattened status {:?}", status.message()))
            .segments()
            .iter()
            .filter_map(|segment| match segment {
                dux_core::prose::ProseSegment::Name { name, .. } => Some(name.clone()),
                dux_core::prose::ProseSegment::Text(_) => None,
            })
            .collect()
    }

    /// The check of a folder before it is added as a project, when its worker
    /// stops, says so and names the folder as a chip.
    #[test]
    fn a_stopped_add_project_check_chips_the_folder() {
        let mut app = test_app_with_sessions(Vec::new(), Vec::new());
        crate::app::ui_jobs::fail_next_ui_job_worker();
        app.add_project("/tmp/dux-check", "Demo".to_string());
        crate::app::test_support::finish_ui_jobs(&mut app);

        let text = app.status.text();
        assert_eq!(app.status.tone(), dux_core::statusline::StatusTone::Error);
        assert!(text.contains("could not finish checking"), "{text}");
        assert!(
            status_chip_names(&app).contains(&"/tmp/dux-check".to_string()),
            "the folder must be a chip: {text}"
        );
    }

    /// The check of a folder before its initial commit is created, when its
    /// worker stops, says so and names the folder as a chip.
    #[test]
    fn a_stopped_initial_commit_check_chips_the_folder() {
        let (_repo, path) = init_unborn_repo();
        let mut app = test_app_with_sessions(Vec::new(), Vec::new());
        crate::app::ui_jobs::fail_next_ui_job_worker();
        app.dispatch_create_initial_commit(&path, "Fresh".to_string());
        crate::app::test_support::finish_ui_jobs(&mut app);

        let text = app.status.text();
        assert_eq!(app.status.tone(), dux_core::statusline::StatusTone::Error);
        assert!(text.contains("could not finish checking"), "{text}");
        assert!(
            status_chip_names(&app).contains(&path),
            "the folder must be a chip: {text}"
        );
    }

    /// Create an unborn git repo (init + identity, NO commit) and return its
    /// path string.
    fn init_unborn_repo() -> (dux_core::test_scratch::ScratchDir, String) {
        fn run_git(cwd: &Path, args: &[&str]) {
            let out = dux_core::test_git::fixture_git()
                .args(args)
                .current_dir(cwd)
                .output()
                .unwrap();
            assert!(out.status.success(), "git {args:?} failed");
        }
        let repo = dux_core::test_scratch::ScratchDir::new();
        run_git(repo.path(), &["init", "-b", "main"]);
        run_git(repo.path(), &["config", "user.name", "test"]);
        run_git(repo.path(), &["config", "user.email", "t@t"]);
        let path = repo.path().to_string_lossy().to_string();
        (repo, path)
    }

    #[test]
    fn add_project_on_unborn_repo_prompts_to_create_initial_commit() {
        let (_repo, path) = init_unborn_repo();
        let mut app = test_app_with_sessions(Vec::new(), Vec::new());

        app.add_project(&path, "Fresh".to_string());

        crate::app::test_support::finish_ui_jobs(&mut app);

        assert!(
            matches!(app.prompt, PromptState::ConfirmCreateInitialCommit { .. }),
            "an unborn repo must prompt to create the initial commit, got {:?}",
            app.prompt
        );
        assert!(
            app.engine.projects.is_empty(),
            "the project must not be added before the commit is confirmed"
        );
    }

    #[test]
    fn resolving_create_initial_commit_births_head_and_adds_project() {
        let (_repo, path) = init_unborn_repo();
        let mut app = test_app_with_sessions(Vec::new(), Vec::new());
        app.add_project(&path.clone(), "Fresh".to_string());
        crate::app::test_support::finish_ui_jobs(&mut app);

        // Confirming dispatches a background worker; the commit + registration
        // complete asynchronously. Drain until the project appears (bounded).
        app.resolve_confirm_create_initial_commit(ConfirmAnswer::Confirm);
        crate::app::test_support::finish_ui_jobs(&mut app);
        assert!(matches!(app.prompt, PromptState::None));
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while app.engine.projects.is_empty() && std::time::Instant::now() < deadline {
            app.drain_events();
            std::thread::sleep(std::time::Duration::from_millis(10));
        }

        assert!(
            dux_core::git::repo_has_commits(Path::new(&path)),
            "confirming must create the initial commit"
        );
        assert_eq!(
            app.engine.projects.len(),
            1,
            "the project must be registered after the commit completes"
        );
        // The project is registered on its REAL branch (not the leading-branch
        // value reused for both fields).
        assert_eq!(app.engine.projects[0].current_branch, "main");
        assert_eq!(
            app.engine.projects[0].leading_branch.as_deref(),
            Some("main")
        );
        assert!(
            !app.engine
                .is_in_flight(&dux_core::engine::InFlightKey::InitialCommit(path.clone())),
            "the in-flight gate must be cleared after completion"
        );
    }

    #[test]
    fn create_initial_commit_gate_is_released_after_a_failed_commit() {
        // A failed bootstrap (read-only object store) must still clear the
        // in-flight gate so the user can retry, and must surface an error.
        if std::process::Command::new("id")
            .arg("-u")
            .output()
            .is_ok_and(|o| String::from_utf8_lossy(&o.stdout).trim() == "0")
        {
            return; // root bypasses the read-only trick
        }
        let (_repo, path) = init_unborn_repo();
        let objects = Path::new(&path).join(".git/objects");
        let original = std::fs::metadata(&objects).unwrap().permissions();
        let mut ro = original.clone();
        ro.set_readonly(true);
        std::fs::set_permissions(&objects, ro).unwrap();

        let mut app = test_app_with_sessions(Vec::new(), Vec::new());
        app.add_project(&path.clone(), "Fresh".to_string());
        crate::app::test_support::finish_ui_jobs(&mut app);
        app.resolve_confirm_create_initial_commit(ConfirmAnswer::Confirm);
        crate::app::test_support::finish_ui_jobs(&mut app);
        // The gate is keyed by the repository's real path, which macOS reaches
        // through a symlink.
        let gate = dux_core::engine::InFlightKey::InitialCommit(
            std::fs::canonicalize(&path)
                .unwrap()
                .to_string_lossy()
                .into_owned(),
        );
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while app.engine.is_in_flight(&gate) && std::time::Instant::now() < deadline {
            app.drain_events();
            std::thread::sleep(std::time::Duration::from_millis(10));
        }

        std::fs::set_permissions(&objects, original).unwrap();

        assert!(
            !app.engine.is_in_flight(&gate),
            "a failed commit must still release the in-flight gate"
        );
        assert!(
            app.engine.projects.is_empty(),
            "a failed commit adds nothing"
        );
        assert_eq!(app.status.tone(), dux_core::statusline::StatusTone::Error);
    }

    #[test]
    fn unborn_repo_on_nonstandard_branch_prompts_for_commit_not_branch_warning() {
        // A fresh `git init -b trunk` is unborn, so the no-commits prompt takes
        // precedence over the non-default-branch heuristic warning: the user
        // just created this branch; warning "that's not main" would be noise.
        fn run_git(cwd: &Path, args: &[&str]) {
            let out = dux_core::test_git::fixture_git()
                .args(args)
                .current_dir(cwd)
                .output()
                .unwrap();
            assert!(out.status.success(), "git {args:?} failed");
        }
        let repo = tempdir().expect("repo tempdir");
        run_git(repo.path(), &["init", "-b", "trunk"]);
        run_git(repo.path(), &["config", "user.name", "test"]);
        run_git(repo.path(), &["config", "user.email", "t@t"]);
        let path = repo.path().to_string_lossy().to_string();

        let mut app = test_app_with_sessions(Vec::new(), Vec::new());
        app.add_project(&path, "Trunk".to_string());
        crate::app::test_support::finish_ui_jobs(&mut app);
        assert!(
            matches!(app.prompt, PromptState::ConfirmCreateInitialCommit { .. }),
            "unborn repo must prompt for a commit, not the branch warning, got {:?}",
            app.prompt
        );
    }

    #[test]
    fn cancelling_create_initial_commit_leaves_repo_and_workspace_untouched() {
        let (_repo, path) = init_unborn_repo();
        let mut app = test_app_with_sessions(Vec::new(), Vec::new());
        app.add_project(&path.clone(), "Fresh".to_string());
        crate::app::test_support::finish_ui_jobs(&mut app);

        app.resolve_confirm_create_initial_commit(ConfirmAnswer::Cancel);
        crate::app::test_support::finish_ui_jobs(&mut app);

        assert!(
            !dux_core::git::repo_has_commits(Path::new(&path)),
            "cancelling must NOT create a commit"
        );
        assert!(
            app.engine.projects.is_empty(),
            "cancelling must not register the project"
        );
        assert!(matches!(app.prompt, PromptState::None));
    }

    /// Mint and stash a checkout/inspect op exactly as the three dispatch sites
    /// do, returning its opaque id. Used by the resolution-wiring tests below so
    /// they exercise `drain_events` without spawning git workers.
    fn stash_checkout_inspect_op(app: &mut App, busy: &str) -> String {
        let op = dux_core::engine::status_op(busy.to_string()).resolve_in_handler(
            |o: &TuiCheckoutInspectOutcome| match o {
                TuiCheckoutInspectOutcome::Done => dux_core::engine::Final::clear(),
            },
        );
        let pending = op.pending_status();
        let id = op.id().to_string();
        app.pending_checkout_inspect_ops.insert(id.clone(), op);
        app.apply_reaction(dux_core::engine::EventReaction::Status(pending));
        assert_eq!(
            app.status.tone(),
            dux_core::statusline::StatusTone::Busy,
            "the keyed busy must show after dispatch"
        );
        id
    }

    /// The inspect op for an already-leading project resolves to a clear, and
    /// the visible final is the engine's byte-identical info line.
    #[test]
    fn checkout_inspect_op_already_leading_clears_busy_and_shows_engine_message() {
        let project = make_project("project-1", "claude");
        let mut app = test_app_with_sessions(Vec::new(), vec![project.clone()]);
        let id = stash_checkout_inspect_op(
            &mut app,
            &format!(
                "Checking the default branch for project \"{}\"...",
                project.name
            ),
        );

        app.engine
            .worker_tx
            .send(WorkerEvent::CheckoutProjectDefaultBranchInspected {
                project: project.clone(),
                result: Ok(("main".to_string(), None)),
                status_op_id: Some(id.clone()),
            })
            .unwrap();
        app.drain_events();

        assert!(
            !app.pending_checkout_inspect_ops.contains_key(&id),
            "the op must be consumed so its busy never strands"
        );
        assert_eq!(app.status.tone(), dux_core::statusline::StatusTone::Info);
        assert_eq!(
            app.status.message(),
            "Project \"demo\" is already on the leading branch \"main\"."
        );
    }

    /// An inspect failure clears the busy; the engine's byte-identical error
    /// line shows.
    #[test]
    fn checkout_inspect_op_inspect_failed_clears_busy_and_shows_engine_error() {
        let project = make_project("project-1", "claude");
        let mut app = test_app_with_sessions(Vec::new(), vec![project.clone()]);
        let id = stash_checkout_inspect_op(
            &mut app,
            &format!(
                "Checking the default branch for project \"{}\"...",
                project.name
            ),
        );

        app.engine
            .worker_tx
            .send(WorkerEvent::CheckoutProjectDefaultBranchInspected {
                project: project.clone(),
                result: Err("git exploded".to_string()),
                status_op_id: Some(id.clone()),
            })
            .unwrap();
        app.drain_events();

        assert!(!app.pending_checkout_inspect_ops.contains_key(&id));
        assert_eq!(app.status.tone(), dux_core::statusline::StatusTone::Error);
        assert_eq!(
            app.status.message(),
            "Couldn't inspect the default branch for project \"demo\": git exploded"
        );
    }

    /// A known default different from the current branch chains the inspection
    /// into the checkout worker: the op survives the inspection completion (the
    /// `DispatchProjectDefaultBranchCheckout` reaction keeps it alive), and its
    /// busy text is re-emitted as the "Checking out…" line on the same id, one
    /// continuous spinner with changing text. The checkout's real `git switch`
    /// completion then clears it. Uses a real repo so the checkout worker is
    /// deterministic (no synthetic event racing the spawned worker).
    #[test]
    fn checkout_inspect_op_known_case_keeps_one_spinner_across_the_chain() {
        fn run_git(cwd: &Path, args: &[&str]) {
            let out = dux_core::test_git::fixture_git()
                .args(args)
                .current_dir(cwd)
                .output()
                .unwrap();
            assert!(out.status.success(), "git {args:?} failed");
        }
        let repo = tempdir().expect("repo tempdir");
        run_git(repo.path(), &["init", "-b", "main"]);
        run_git(repo.path(), &["config", "user.name", "test"]);
        run_git(repo.path(), &["config", "user.email", "t@t"]);
        run_git(repo.path(), &["commit", "--allow-empty", "-m", "init"]);
        run_git(repo.path(), &["switch", "-c", "feature"]);
        let repo_path = repo.path().to_string_lossy().to_string();

        let mut project = make_project("project-1", "claude");
        project.path = repo_path.clone();
        let mut app = test_app_with_sessions(Vec::new(), vec![project.clone()]);
        let id = stash_checkout_inspect_op(
            &mut app,
            &format!(
                "Checking the default branch for project \"{}\"...",
                project.name
            ),
        );

        // The inspection found a known default different from the current
        // branch; this chains into the checkout worker (spawned by the reaction
        // handler).
        app.engine
            .worker_tx
            .send(WorkerEvent::CheckoutProjectDefaultBranchInspected {
                project: project.clone(),
                result: Ok((
                    "feature".to_string(),
                    Some(dux_core::worker::BranchWarningKind::Known {
                        default_branch: "main".to_string(),
                    }),
                )),
                status_op_id: Some(id.clone()),
            })
            .unwrap();
        app.drain_events();

        // The op survives (the chain handoff owns it now) and the spinner text
        // advanced to the checkout worker's busy on the same opaque id.
        assert!(
            app.pending_checkout_inspect_ops.contains_key(&id),
            "the op must survive the inspect→switch handoff"
        );
        assert_eq!(app.status.tone(), dux_core::statusline::StatusTone::Busy);
        assert_eq!(
            app.status.message(),
            format!("Checking out \"main\" in {repo_path} for the selected project...")
        );

        // Drain the checkout worker's real completion (poll briefly; it runs
        // off-thread).
        for _ in 0..200 {
            app.drain_events();
            if !app.pending_checkout_inspect_ops.contains_key(&id) {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }

        assert!(
            !app.pending_checkout_inspect_ops.contains_key(&id),
            "worker 2's completion must consume the op"
        );
        assert_eq!(app.status.tone(), dux_core::statusline::StatusTone::Info);
        assert_eq!(
            app.status.message(),
            "Checked out \"main\" for project \"demo\"."
        );
    }

    /// A checkout-default switch failure clears the busy; the engine's
    /// byte-identical error line shows.
    #[test]
    fn checkout_inspect_op_switch_failure_clears_busy_and_shows_engine_error() {
        let mut project = make_project("project-1", "claude");
        project.path = "/tmp/switch-fail-test".to_string();
        let mut app = test_app_with_sessions(Vec::new(), vec![project.clone()]);
        let id = stash_checkout_inspect_op(
            &mut app,
            "Checking out \"main\" in /tmp/switch-fail-test for the selected project...",
        );

        app.engine
            .worker_tx
            .send(WorkerEvent::NonDefaultBranchCheckoutCompleted {
                action: NonDefaultBranchAction::CheckoutProjectDefault { project },
                target_branch: "main".to_string(),
                result: Err("switch refused".to_string()),
                status_op_id: Some(id.clone()),
            })
            .unwrap();
        app.drain_events();

        assert!(!app.pending_checkout_inspect_ops.contains_key(&id));
        assert_eq!(app.status.tone(), dux_core::statusline::StatusTone::Error);
        assert_eq!(
            app.status.message(),
            "Couldn't check out \"main\" in /tmp/switch-fail-test. Resolve in your terminal and retry."
        );
    }

    /// A create-agent branch inspection failure clears the busy; the engine's
    /// byte-identical error line shows.
    #[test]
    fn create_agent_inspect_op_failure_clears_busy_and_shows_engine_error() {
        let project = make_project("project-1", "claude");
        let mut app = test_app_with_sessions(Vec::new(), vec![project.clone()]);
        let id = stash_checkout_inspect_op(
            &mut app,
            &format!(
                "Checking the current branch for project \"{}\" before creating an agent...",
                project.name
            ),
        );

        app.engine
            .worker_tx
            .send(WorkerEvent::CreateAgentBranchInspected {
                project,
                result: Err("inspection blew up".into()),
                status_op_id: Some(id.clone()),
            })
            .unwrap();
        app.drain_events();

        assert!(!app.pending_checkout_inspect_ops.contains_key(&id));
        assert_eq!(app.status.tone(), dux_core::statusline::StatusTone::Error);
        assert_eq!(app.status.message(), "inspection blew up");
    }

    #[test]
    fn finish_add_project_surfaces_rollback_error_on_config_write_failure() {
        // The TUI failure path: when the inline config write fails, the engine
        // rolls back and returns an error `Status`; `apply_reaction` must surface
        // it as an Error on the status line (not a stuck Busy, not a false Info),
        // and nothing must persist.
        let repo = tempdir().expect("repo tempdir");
        let mut app = test_app_with_sessions(Vec::new(), Vec::new());
        // Point the writer at a nonexistent directory so the eager save fails with
        // an I/O error, forcing the rollback path. (`with_dead_writer` is
        // cfg(test)-gated to dux-core and not visible from this crate's tests.)
        app.engine.config_writer =
            dux_core::config_queue::ConfigWriteQueue::new("/nonexistent/dir/cfg.toml".into());

        app.finish_add_project_with_status(
            &repo.path().to_string_lossy(),
            "Demo",
            "main".to_string(),
            "main".to_string(),
            "Added project \"Demo\" to the workspace.".to_string(),
        )
        .expect("finish add");

        assert_eq!(
            app.status.tone(),
            dux_core::statusline::StatusTone::Error,
            "a rolled-back add must show an Error, got {:?}: {}",
            app.status.tone(),
            app.status.message()
        );
        assert!(
            !app.status.message().contains("Added project \"Demo\""),
            "the optimistic success message leaked on a failed add: {}",
            app.status.message()
        );
        // The rollback undid the in-memory list and the SQLite row.
        assert_eq!(app.engine.projects, []);
        assert_eq!(
            app.engine
                .session_store
                .load_projects()
                .expect("load projects"),
            Vec::<dux_core::config::ProjectConfig>::new()
        );
    }

    #[test]
    fn finish_add_project_writes_config_once_through_the_queue() {
        // The engine handler already writes config.toml through the eager queue
        // (authoritative, with SQLite rollback). The `Added` reaction arm must
        // NOT also write it off-queue via `persist_config_projects_from_runtime`,
        // which would be a DOUBLE write.
        //
        // The two writes leave byte-identical content, so the only observable that
        // distinguishes one write from two is the WRITE COUNT. We isolate the
        // off-queue write: point the eager queue at a DIFFERENT, writable path
        // than `config_path`, so the handler's (queue) write lands elsewhere and
        // leaves `config_path` untouched. Then `config_path` exists on disk if and
        // only if the off-queue `persist_config_projects_from_runtime` ran, and it
        // must NOT exist.
        let repo = tempdir().expect("repo tempdir");
        let raw_path = repo.path().to_string_lossy().into_owned();

        let mut app = test_app_with_sessions(Vec::new(), Vec::new());
        // Redirect the eager queue to a separate file so only the off-queue write
        // (if any) would touch `config_path`. `config_path` is the file ONLY an
        // off-queue `save_config` would create, so its absence after the add is
        // the oracle. (No pre-check needed: the test infra never writes it.)
        let queue_target = repo.path().join("queued-config.toml");
        app.engine.config_writer =
            dux_core::config_queue::ConfigWriteQueue::new(queue_target.clone());

        app.finish_add_project_with_status(
            &raw_path.clone(),
            "Demo",
            "main".to_string(),
            "main".to_string(),
            "Added project \"Demo\" to the workspace.".to_string(),
        )
        .expect("finish add");
        app.engine.config_writer.flush();

        // The handler's authoritative (queue) write landed on the redirected path.
        assert!(
            queue_target.exists(),
            "the inline-Add handler must write config through the queue"
        );
        // The `Added` arm must NOT have written config off-queue: the
        // original config_path is never touched.
        assert!(
            !app.engine.paths.config_path.exists(),
            "the Added arm wrote config off-queue (double write): config_path \
             should never be touched after the queue write"
        );
        // And the add still succeeded end to end. The path is stored in the
        // portable form (the queue handler now portabilizes it, matching what the
        // old off-queue write produced), so compare against that mapping rather
        // than the raw absolute path.
        assert_eq!(app.engine.config.projects.len(), 1);
        assert_eq!(
            app.engine.config.projects[0].path,
            portable_project_path(&raw_path)
        );
        assert_eq!(app.status.tone(), dux_core::statusline::StatusTone::Info);
    }

    #[test]
    fn combine_flip_warnings_none_when_empty() {
        assert_eq!(combine_flip_warnings(None, Vec::new()), None);
    }

    #[test]
    fn combine_flip_warnings_passes_detection_warning_through() {
        let detect = Some("Tailscale not detected, serving on loopback only.".to_string());
        let combined = combine_flip_warnings(detect, Vec::new()).expect("warning present");
        assert!(combined.contains("Tailscale not detected"));
    }

    #[test]
    fn combine_flip_warnings_merges_detection_and_bind_failures() {
        // A best-effort Tailscale bind failure joins the detection warning into
        // a single string so both reach the status line.
        let detect = Some("detect warning.".to_string());
        let binds = vec!["bind warning A.".to_string(), "bind warning B.".to_string()];
        let combined = combine_flip_warnings(detect, binds).expect("warning present");
        assert!(combined.contains("detect warning."));
        assert!(combined.contains("bind warning A."));
        assert!(combined.contains("bind warning B."));
    }

    #[test]
    fn combine_flip_warnings_bind_only() {
        // When Tailscale WAS detected but the bind to it failed, there is no
        // detection warning: only the bind-failure warning surfaces.
        let binds = vec!["the Tailscale port is busy.".to_string()];
        let combined = combine_flip_warnings(None, binds).expect("warning present");
        assert_eq!(combined, "the Tailscale port is busy.");
    }

    /// A terminal refused for its environment shows the refusal as the whole
    /// sentence it already is, not behind a second "could not launch".
    #[test]
    fn a_terminal_refused_for_its_environment_says_so_once() {
        let mut app =
            crate::app::test_support::test_app(crate::app::test_support::default_bindings());
        app.engine
            .config
            .env
            .insert("BROKEN".to_string(), "x$".to_string());

        app.show_standalone_terminal();

        assert_eq!(app.status.tone(), crate::statusline::StatusTone::Error);
        assert!(
            app.status.message().starts_with(
                "dux did not open the standalone terminal: environment variable BROKEN could \
                 not be resolved, because its value has invalid expansion syntax."
            ),
            "{}",
            app.status.message()
        );
    }

    /// A rerun whose environment cannot be resolved is refused on the status
    /// line before anything is claimed.
    #[test]
    fn rerun_startup_command_refuses_an_environment_it_cannot_resolve() {
        let mut app =
            crate::app::test_support::test_app(crate::app::test_support::default_bindings());
        app.selected_left = 1;
        app.engine.projects[0].startup_command = Some("true".to_string());
        app.engine.projects[0]
            .env
            .insert("BROKEN".to_string(), "x$".to_string());

        app.rerun_startup_command_on_agent();

        assert_eq!(app.status.tone(), crate::statusline::StatusTone::Error);
        assert!(
            app.status
                .message()
                .starts_with("dux did not rerun the startup command: environment variable BROKEN"),
            "{}",
            app.status.message()
        );
        assert!(!app.engine.process_registry.startup_running("session-1"));
    }

    /// A rerun git refuses, because the agent's working copy is no git
    /// worktree of its own, says why and sends nobody to a log no run wrote.
    #[test]
    fn a_refused_startup_rerun_points_at_no_log() {
        let mut app =
            crate::app::test_support::test_app(crate::app::test_support::default_bindings());
        app.selected_left = 1;
        app.engine.projects[0].startup_command = Some("true".to_string());
        std::fs::remove_dir_all(app.engine.paths.worktrees_root.join(".git"))
            .expect("take the working copy's repository away");

        app.rerun_startup_command_on_agent();

        let said = crate::app::test_support::wait_for_status(&mut app, "no longer a git worktree");
        assert!(!said.contains("logs"), "{said}");
    }

    /// The way out of a working copy the agent deleted from under itself. It is
    /// offered only in that state, and hidden rather than disabled elsewhere: a
    /// command that exists only while something is broken would otherwise sit in
    /// the palette promising a repair nothing needs.
    /// The editor search runs on a worker: the picker is not up when the key
    /// returns, only a busy, and it opens once the search answers.
    #[test]
    fn the_editor_picker_opens_when_the_editor_search_answers() {
        let mut app =
            crate::app::test_support::test_app(crate::app::test_support::default_bindings());
        app.selected_left = 1;

        app.open_worktree_editor_picker();
        assert!(matches!(app.prompt, PromptState::None));
        assert_eq!(app.status.tone(), crate::statusline::StatusTone::Busy);

        drain_until(&mut app, "the editor picker", |app| {
            matches!(app.prompt, PromptState::PickEditor { .. })
        });
    }

    /// Only the newest editor request acts: an earlier one's answer is
    /// dropped and says so.
    #[test]
    fn only_the_newest_editor_request_opens_the_picker() {
        let mut app =
            crate::app::test_support::test_app(crate::app::test_support::default_bindings());
        app.selected_left = 1;

        app.open_worktree_editor_picker();
        app.open_worktree_editor_picker();
        crate::app::test_support::finish_ui_jobs(&mut app);

        assert!(matches!(app.prompt, PromptState::PickEditor { .. }));
        // The two searches answer in either order, and the picker's own
        // instruction can land after the dropped answer's sentence, so the
        // sentence is looked for among everything the status line holds.
        let said: Vec<String> = app
            .status
            .snapshot()
            .into_iter()
            .map(|status| status.message)
            .collect();
        assert!(
            said.iter()
                .any(|message| message.contains("a newer editor request replaced it")),
            "{said:?}"
        );
    }

    /// A picker whose answer lands over another dialog does not replace it,
    /// and says it was not opened.
    #[test]
    fn the_editor_picker_does_not_replace_a_dialog_opened_meanwhile() {
        let mut app =
            crate::app::test_support::test_app(crate::app::test_support::default_bindings());
        app.selected_left = 1;

        app.open_worktree_editor_picker();
        app.prompt = PromptState::Command {
            input: crate::app::text_input::TextInput::new(),
            selected: 0,
        };
        crate::app::test_support::finish_ui_jobs(&mut app);

        assert!(matches!(app.prompt, PromptState::Command { .. }));
        let said = app
            .status
            .most_recent_tui()
            .map_or_default(|(_, message)| message);
        assert!(said.contains("another dialog is open"), "{said}");
    }

    #[test]
    fn recreate_working_copy_is_offered_only_where_there_is_something_to_recreate() {
        let mut app =
            crate::app::test_support::test_app(crate::app::test_support::default_bindings());
        app.selected_left = 1;
        let id = app.engine.sessions[0].id.clone();

        let names = |app: &App| -> Vec<String> {
            app.filtered_palette_commands("")
                .into_iter()
                .filter_map(|binding| binding.palette_name.map(str::to_string))
                .collect()
        };
        assert!(
            !names(&app).contains(&"recreate-working-copy".to_string()),
            "a working copy that is there has nothing to recreate"
        );

        app.engine
            .folder_repo_statuses
            .insert(id, dux_core::git::FolderRepoStatus::Missing);
        assert!(
            names(&app).contains(&"recreate-working-copy".to_string()),
            "and the way out appears the moment the directory is gone"
        );
    }

    /// Opening the worktree of an agent whose folder dux cannot confirm it made in an editor
    /// starts no editor there and says why.
    #[test]
    fn an_editor_is_not_opened_in_a_replaced_worktree() {
        let mut app =
            crate::app::test_support::test_app(crate::app::test_support::default_bindings());
        let session = app.engine.sessions[0].clone();
        app.engine.replaced_worktrees.insert(session.id.clone());
        let editors = crate::editor::detect_installed_editors();
        let editor = crate::editor::preferred_editor(&editors, &app.engine.config.editor.default)
            .expect("the fixture always has a stand-in editor");

        let opened =
            app.open_worktree_in_editor(session.directory(), &session.display_label(), &editor);

        let said = format!("{:#}", opened.expect_err("no editor opens"));
        assert!(said.contains("cannot confirm the folder at"), "{said}");
    }

    /// The refusal to open an editor in a worktree dux cannot confirm it made keeps the folder
    /// as a name chip.
    #[test]
    fn the_editor_refusal_names_the_folder_as_a_chip() {
        let mut app =
            crate::app::test_support::test_app(crate::app::test_support::default_bindings());
        let session = app.engine.sessions[0].clone();
        app.engine.replaced_worktrees.insert(session.id.clone());
        let editors = crate::editor::detect_installed_editors();

        app.open_in_preferred_editor(session.directory(), &session.display_label(), &editors);

        assert!(
            crate::app::test_support::status_chip_names(&app, "the editor refusal")
                .contains(&session.directory().to_string())
        );
    }

    /// A recreate asked for an agent whose worktree record dux could not read says so, not
    /// that there is nothing to recreate.
    #[test]
    fn a_recreate_while_the_record_is_unread_says_so() {
        let mut app =
            crate::app::test_support::test_app(crate::app::test_support::default_bindings());
        app.selected_left = 1;
        let id = app.engine.sessions[0].id.clone();
        app.engine
            .folder_repo_statuses
            .insert(id.clone(), dux_core::git::FolderRepoStatus::Missing);
        app.engine.unread_worktrees.insert(id);

        app.confirm_recreate_selected_working_copy();

        let said = app.status.message().clone();
        assert!(matches!(app.prompt, PromptState::None));
        assert!(!said.contains("nothing to recreate"), "{said}");
        assert!(
            said.contains("could not read its record of this agent's worktree"),
            "{said}"
        );
    }

    /// A recreate asked for an agent whose worktree holds a folder dux cannot confirm it made
    /// says no working copy is put back there without claiming the working copy is gone, and
    /// names the way back: the folder dux made, put back at its path.
    #[test]
    fn a_recreate_over_a_replaced_worktree_names_the_way_back() {
        let mut app =
            crate::app::test_support::test_app(crate::app::test_support::default_bindings());
        app.selected_left = 1;
        let id = app.engine.sessions[0].id.clone();
        app.engine.replaced_worktrees.insert(id);

        app.confirm_recreate_selected_working_copy();

        let said = app.status.message().clone();
        assert!(matches!(app.prompt, PromptState::None));
        assert!(!said.contains("no longer exists"), "{said}");
        assert!(said.contains("Put the folder dux made back"), "{said}");
    }

    /// An agent whose missing working copy a look found replaced by a folder dux cannot confirm it made
    /// is offered no recreate: the palette hides it, the info panel says why in place of the
    /// line that offers it, and a recreate asked for anyway says why.
    #[test]
    fn recreate_working_copy_is_not_offered_for_a_replaced_worktree() {
        let mut app =
            crate::app::test_support::test_app(crate::app::test_support::default_bindings());
        app.selected_left = 1;
        let id = app.engine.sessions[0].id.clone();
        app.engine
            .folder_repo_statuses
            .insert(id.clone(), dux_core::git::FolderRepoStatus::Missing);
        app.engine.replaced_worktrees.insert(id);

        let offered = app
            .filtered_palette_commands("")
            .into_iter()
            .any(|binding| binding.palette_name == Some("recreate-working-copy"));
        app.open_agent_info();
        let PromptState::AgentInfo(info) = &app.prompt else {
            panic!("the info panel opens: {:?}", app.prompt);
        };
        let lines: Vec<String> = info.lines.iter().map(|(line, _)| line.clone()).collect();
        app.prompt = PromptState::None;
        app.confirm_recreate_selected_working_copy();

        assert!(!offered, "the palette offers no recreate");
        assert!(
            lines
                .iter()
                .any(|line| line == dux_core::working_copy::REPLACED_WORKING_COPY_INFO_LINE),
            "{lines:?}"
        );
        assert!(
            !lines
                .iter()
                .any(|line| line == dux_core::working_copy::MISSING_WORKING_COPY_INFO_LINE),
            "{lines:?}"
        );
        assert!(matches!(app.prompt, PromptState::None));
        assert!(
            app.status
                .message()
                .contains("cannot confirm is the one it made"),
            "got {}",
            app.status.message()
        );
    }

    /// The confirmation captures what it promises when it opens, and says all
    /// three things the user has to know before agreeing.
    #[test]
    fn recreate_working_copy_confirms_before_it_checks_anything_out() {
        let mut app =
            crate::app::test_support::test_app(crate::app::test_support::default_bindings());
        app.selected_left = 1;
        let id = app.engine.sessions[0].id.clone();
        app.engine
            .folder_repo_statuses
            .insert(id, dux_core::git::FolderRepoStatus::Missing);

        app.confirm_recreate_selected_working_copy();
        let PromptState::ConfirmRecreateWorkingCopy {
            worktree_path,
            branch_name,
            source_branch,
            conversation_resumes,
            running_tabs,
            focus,
            ..
        } = &app.prompt
        else {
            panic!("a missing working copy raises the confirmation")
        };
        assert_eq!(
            *focus,
            RecreateWorkingCopyFocus::Cancel,
            "Cancel is the safe default"
        );
        assert!(
            *conversation_resumes,
            "the fixture agent runs codex, which resumes per directory"
        );
        let body = dux_core::working_copy::recreate_confirm_body(
            worktree_path,
            branch_name,
            source_branch,
            if *conversation_resumes {
                dux_core::working_copy::ConversationResume::Resumes
            } else {
                dux_core::working_copy::ConversationResume::StartsFresh
            },
            running_tabs,
        );
        assert!(body.contains("are gone either way"), "{body}");
        assert!(body.contains("same path"), "{body}");
        assert!(body.contains("A running Codex tab"), "{body}");
    }

    /// A live tab is no longer a refusal: the directory goes back under the
    /// running process, and the body says what that process makes of it.
    #[test]
    fn recreate_working_copy_confirms_under_a_running_agent() {
        let mut app =
            crate::app::test_support::test_app(crate::app::test_support::default_bindings());
        app.selected_left = 1;
        let id = app.engine.sessions[0].id.clone();
        app.engine.sessions[0].provider = dux_core::model::ProviderKind::new("claude");
        // The CLI is told by its command; this one is never started.
        app.engine
            .config
            .providers
            .commands
            .get_mut("claude")
            .expect("claude is configured")
            .command = "/nowhere/claude".to_string();
        app.engine
            .folder_repo_statuses
            .insert(id.clone(), dux_core::git::FolderRepoStatus::Missing);
        let tab = app
            .engine
            .slot_tab_id_of(dux_core::ids::SessionIdRef::new(&id))
            .to_owned();
        app.engine
            .mark_in_flight(dux_core::engine::InFlightKey::AgentLaunch(tab));

        app.confirm_recreate_selected_working_copy();

        let PromptState::ConfirmRecreateWorkingCopy {
            running_tabs,
            restart_offer,
            ..
        } = &app.prompt
        else {
            panic!("a running agent is confirmed like any other")
        };
        assert_eq!(running_tabs.follows, vec!["claude".to_string()]);
        assert!(restart_offer.is_empty(), "Claude follows the folder");
    }

    /// The body follows the tab that is RUNNING: a dormant claude slot beside a
    /// live codex extra is a codex process, and the reassuring sentence would be
    /// about a CLI nobody is running.
    #[test]
    fn recreate_working_copy_names_the_live_extra_tabs_provider() {
        let mut app =
            crate::app::test_support::test_app(crate::app::test_support::default_bindings());
        app.selected_left = 1;
        let id = app.engine.sessions[0].id.clone();
        app.engine.sessions[0].provider = dux_core::model::ProviderKind::new("claude");
        app.engine
            .folder_repo_statuses
            .insert(id.clone(), dux_core::git::FolderRepoStatus::Missing);
        app.engine.agent_tabs.insert(
            dux_core::ids::TabId::new("tab-live"),
            dux_core::model::AgentTab {
                id: "tab-live".to_string(),
                session_id: id.clone(),
                provider: dux_core::model::ProviderKind::new("codex"),
                sort_order: 1,
                created_at: chrono::Utc::now(),
            },
        );
        app.engine
            .mark_in_flight(dux_core::engine::InFlightKey::AgentLaunch(
                dux_core::ids::TabId::new("tab-live"),
            ));

        app.confirm_recreate_selected_working_copy();

        let PromptState::ConfirmRecreateWorkingCopy {
            worktree_path,
            branch_name,
            source_branch,
            conversation_resumes,
            running_tabs,
            ..
        } = &app.prompt
        else {
            panic!("a running agent is confirmed like any other")
        };
        assert_eq!(running_tabs.restartable, vec!["codex".to_string()]);
        let body = dux_core::working_copy::recreate_confirm_body(
            worktree_path,
            branch_name,
            source_branch,
            if *conversation_resumes {
                dux_core::working_copy::ConversationResume::Resumes
            } else {
                dux_core::working_copy::ConversationResume::StartsFresh
            },
            running_tabs,
        );
        assert!(body.contains("A running Codex tab cannot follow"), "{body}");
    }

    /// Cancelling leaves the agent exactly as it was, and never touches git.
    #[test]
    fn recreate_working_copy_cancel_checks_nothing_out() {
        let mut app =
            crate::app::test_support::test_app(crate::app::test_support::default_bindings());
        app.selected_left = 1;
        let id = app.engine.sessions[0].id.clone();
        app.engine
            .folder_repo_statuses
            .insert(id.clone(), dux_core::git::FolderRepoStatus::Missing);
        app.confirm_recreate_selected_working_copy();

        app.resolve_confirm_recreate_working_copy(ConfirmAnswer::Cancel);

        assert!(matches!(app.prompt, PromptState::None));
        assert!(
            app.engine.recreate_working_copy_inputs(&id).is_some(),
            "nothing was recreated"
        );
    }

    /// With nothing to recreate, the refusal is LOUD: the palette closed onto an
    /// unchanged screen, so silence is indistinguishable from a failure.
    #[test]
    fn recreate_working_copy_refuses_out_loud_when_the_copy_is_there() {
        let mut app =
            crate::app::test_support::test_app(crate::app::test_support::default_bindings());
        app.selected_left = 1;

        app.confirm_recreate_selected_working_copy();

        assert!(matches!(app.prompt, PromptState::None));
        assert!(
            app.status.message().contains("nothing to recreate"),
            "got {}",
            app.status.message()
        );
    }

    #[test]
    fn resume_skips_session_restore_and_rebuilds_view() {
        // A live session arrives from the web server already Running with
        // desired_running set. bootstrap's restore_sessions would flip its
        // status (worktree missing → Exited) and possibly relaunch it; resume
        // must touch neither, because the provider is already alive.
        let mut session = make_session("agent-1", "codex", "/tmp/nonexistent-worktree");
        session.status = SessionStatus::Active;
        session.desired_running = true;
        let project = make_project("project-1", "codex");
        let (engine, _scratch) = test_engine_with_sessions(vec![session], vec![project]);

        let app = App::resume(engine).expect("resume builds an App");

        // restore_sessions was skipped: the status is untouched (NOT flipped to
        // Exited despite the missing worktree).
        assert_eq!(
            app.engine.sessions[0].status,
            SessionStatus::Active,
            "resume must not re-run restore_sessions"
        );
        // No provider was launched and no launch work was dispatched.
        assert!(
            app.engine.providers.is_empty(),
            "resume must not spawn PTYs"
        );
        // Arming the changes watch classifies the agent's directory, which is a
        // read; what must not be here is launch work.
        while let Ok(event) = app.engine.worker_rx.try_recv() {
            assert!(
                matches!(
                    event,
                    dux_core::worker::WorkerEvent::FolderRepoStatusReady { .. }
                        | dux_core::worker::WorkerEvent::RealFolderFound { .. }
                ),
                "resume must post no launch work"
            );
        }
        // View state was rebuilt: the session shows up in the left pane cache.
        assert!(
            !app.left_items_cache.is_empty(),
            "resume must rebuild the left-pane items"
        );
        // The status line carries the verbose resume message.
        assert!(
            app.status.message().contains("Web server stopped"),
            "resume should arrive with the agents-kept-running message"
        );

        // The first-load gate is pinned INSIDE the `SessionRestore::Restore`
        // guard. `test_engine_with_sessions` opens a brand-new store, so this
        // engine has NO `last_seen_version`, the fresh-install shape that would
        // otherwise show the welcome screen (and, on an upgrade, dispatch the
        // release-notes fetch). A web-server→TUI flip must show neither, and must
        // not stamp the version: the user may still be looking at that screen in
        // the browser, and stamping here would consume it for both surfaces.
        // They fail the moment `begin_first_load` moves out of the guard.
        assert!(
            matches!(app.prompt, PromptState::None),
            "a resume must not open a first-load screen, got {:?}",
            app.prompt
        );
        assert!(
            app.pending_first_load.is_none(),
            "a resume must not dispatch the release-notes fetch"
        );
        assert_eq!(
            app.engine.session_store.last_seen_version().unwrap(),
            None,
            "a resume must not stamp the running version as seen"
        );
    }

    fn make_project(id: &str, provider: &str) -> Project {
        Project {
            id: id.to_string(),
            name: "demo".to_string(),
            path: "/tmp/project".to_string(),
            explicit_default_provider: Some(ProviderKind::from_str(provider)),
            default_provider: ProviderKind::from_str(provider),
            leading_branch: Some("main".to_string()),
            auto_reopen_agents: None,
            startup_command: None,
            env: BTreeMap::default(),
            current_branch: "main".to_string(),
            branch_status: ProjectBranchStatus::Unknown,
            path_missing: false,
            created_at: None,
        }
    }

    /// Inserts a dummy `PtyClient` placeholder into `app.engine.providers` so that the
    /// session appears "active" without actually spawning a process. `providers`
    /// is tab-keyed, so the client lands under the agent's slot tab, which the
    /// resolver names.
    fn mark_active(app: &mut App, session_id: &str) {
        let client =
            crate::pty::PtyClient::spawn("echo", &[], std::path::Path::new("/tmp"), 24, 80, 1000)
                .expect("spawn echo for test");
        let slot = app
            .engine
            .slot_tab_id_of(dux_core::ids::SessionIdRef::new(session_id))
            .to_owned();
        app.engine.providers.insert(slot, client);
    }

    fn dummy_changed_file(path: &str) -> dux_core::model::ChangedFile {
        dux_core::model::ChangedFile {
            status: "M".to_string(),
            path: path.to_string(),
            additions: 1,
            deletions: 0,
            binary: false,
            diff_excluded: false,
            renamed_from: None,
            kind: dux_core::model::ChangedFileKind::File,
            non_utf8_name: false,
        }
    }

    /// Selecting a different agent hands the git read to a worker and shows the
    /// pane's empty state until the answer lands. Rendering the previous
    /// agent's files against the new selection would be a lie, so the clear
    /// stays; what goes is the inline read that froze the interface for the
    /// length of a `git status` sweep on every selection move.
    #[test]
    fn selecting_an_agent_reads_its_changed_files_off_the_interface_thread() {
        let session = make_session("s1", "claude", "/tmp/wt/a");
        let mut app = test_app_with_sessions(vec![session], vec![make_project("p1", "claude")]);
        app.selected_left = 1;
        assert_eq!(
            app.selected_session().map(|s| s.id.as_str()),
            Some("s1"),
            "the agent row is the selection"
        );
        app.engine.watched_session_id = Some("other".to_string());
        app.engine.staged_files = vec![dummy_changed_file("previous-agent.rs")];
        app.engine.unstaged_files = vec![dummy_changed_file("previous-agent-2.rs")];

        app.reload_changed_files();

        assert!(
            app.engine.staged_files.is_empty() && app.engine.unstaged_files.is_empty(),
            "another agent's files must never render under the new selection"
        );
        let pending = app
            .pending_changed_files_refresh
            .as_ref()
            .expect("the read is pending in a worker, not done inline");
        assert_eq!(pending.worktree, PathBuf::from("/tmp/wt/a"));
        assert!(
            pending.announce_at.is_some(),
            "a selection move owes the status line nothing until the read drags on"
        );
        assert!(
            app.status.most_recent_tui().is_none(),
            "navigation must not write over the status line"
        );
    }

    /// An incidental reload of the agent that is already selected (after
    /// staging a file, say) keeps the list on screen while the worker re-reads
    /// it. The lists belong to that same agent, so a stale row for a few
    /// milliseconds is honest, and blanking the pane on every file operation is
    /// a flicker the inline read never had.
    #[test]
    fn re_reading_the_selected_agent_keeps_its_files_on_screen() {
        let session = make_session("s1", "claude", "/tmp/wt/a");
        let mut app = test_app_with_sessions(vec![session], vec![make_project("p1", "claude")]);
        app.selected_left = 1;
        assert_eq!(
            app.selected_session().map(|s| s.id.as_str()),
            Some("s1"),
            "the agent row is the selection"
        );
        app.engine.watched_session_id = Some("s1".to_string());
        app.engine.staged_files = vec![dummy_changed_file("staged.rs")];
        app.engine.unstaged_files = vec![dummy_changed_file("a.rs")];

        app.reload_changed_files();

        assert_eq!(app.engine.staged_files.len(), 1, "no blank flash");
        assert_eq!(app.engine.unstaged_files.len(), 1, "no blank flash");
        assert!(
            app.pending_changed_files_refresh.is_none(),
            "an incidental re-read has no busy to resolve"
        );
    }

    /// A read that drags on gets a spinner, and one that lands first never
    /// raises one.
    #[test]
    fn a_slow_selection_read_explains_the_empty_pane() {
        let session = make_session("s1", "claude", "/tmp/wt/a");
        let mut app = test_app_with_sessions(vec![session], vec![make_project("p1", "claude")]);
        app.selected_left = 1;
        assert_eq!(
            app.selected_session().map(|s| s.id.as_str()),
            Some("s1"),
            "the agent row is the selection"
        );
        app.engine.watched_session_id = Some("other".to_string());
        app.reload_changed_files();
        let started = app
            .pending_changed_files_refresh
            .as_ref()
            .expect("pending read")
            .announce_at
            .expect("a selection read owes a late spinner")
            .checked_sub(crate::app::SLOW_CHANGED_FILES_READ)
            .expect("the monotonic clock reads past the offset a test steps back");

        app.announce_slow_changed_files_read(started + Duration::from_millis(100));
        assert!(
            app.status.most_recent_tui().is_none(),
            "a read that is about to land needs no narration"
        );

        app.announce_slow_changed_files_read(started + Duration::from_secs(1));
        let (tone, message) = app.status.most_recent_tui().expect("the wait is explained");
        assert_eq!(tone, dux_core::statusline::StatusTone::Busy);
        let key = app
            .pending_changed_files_refresh
            .as_ref()
            .expect("still pending")
            .key
            .clone();
        assert!(app.engine.status_op_is_live(&key), "the shown busy is live");
        assert!(
            message.contains("Reading changed files"),
            "unexpected message: {message}"
        );
        assert!(
            app.pending_changed_files_refresh
                .as_ref()
                .expect("still pending")
                .announce_at
                .is_none(),
            "the spinner is owed once, not once per tick"
        );
    }

    /// Adding a new (agent-less) project selects it; the right-pane changed-files
    /// lists must be cleared so the previously selected project's modified files
    /// don't appear to belong to the brand-new project.
    #[test]
    fn adding_project_clears_stale_changed_files() {
        let session = make_session("s1", "claude", "/tmp/wt/a");
        let existing = make_project("project-1", "claude");
        let mut app = test_app_with_sessions(vec![session], vec![existing]);

        app.engine.staged_files = vec![dummy_changed_file("staged.rs")];
        app.engine.unstaged_files = vec![dummy_changed_file("a.rs"), dummy_changed_file("b.rs")];

        // The engine worker has already added the project to engine state;
        // applying the outcome selects it and must refresh the file lists.
        let new_project = make_project("project-2", "claude");
        app.engine.projects.push(new_project);
        app.apply_project_persistence_outcome(ProjectPersistenceOutcome {
            action: ProjectPersistenceAction::Add {
                project: Box::new(make_project("project-2", "claude")),
                status_message: "Added project".to_string().into(),
            },
            view: ProjectPersistenceView::Added {
                project_id: "project-2".to_string(),
                status_message: "Added project".to_string().into(),
            },
            status_op_id: None,
        });

        assert!(
            app.selected_session().is_none(),
            "new agent-less project has no selected agent"
        );
        assert!(
            app.engine.staged_files.is_empty(),
            "staged files should be cleared when switching to an agent-less project"
        );
        assert!(
            app.engine.unstaged_files.is_empty(),
            "unstaged files should be cleared when switching to an agent-less project"
        );
    }

    /// Removing a project refreshes the changed-files panel for the new
    /// selection rather than echoing the removed project's stale files.
    #[test]
    fn removing_project_clears_stale_changed_files() {
        let session = make_session("s1", "claude", "/tmp/wt/a");
        let p1 = make_project("project-1", "claude");
        let mut p2 = make_project("project-2", "claude");
        p2.name = "second".to_string();
        let mut app = test_app_with_sessions(vec![session], vec![p1, p2]);
        app.rebuild_left_items();

        app.engine.staged_files = vec![dummy_changed_file("staged.rs")];
        app.engine.unstaged_files = vec![dummy_changed_file("a.rs")];
        app.selected_left = app.left_items().len().saturating_sub(1);

        // Simulate the worker having removed project-2 from engine state.
        app.engine.projects.retain(|p| p.id != "project-2");
        app.apply_project_persistence_outcome(ProjectPersistenceOutcome {
            action: ProjectPersistenceAction::Remove {
                project_id: "project-2".to_string(),
                project_name: "second".to_string(),
            },
            view: ProjectPersistenceView::Removed {
                project_name: "second".to_string(),
            },
            status_op_id: None,
        });

        assert!(
            app.engine.staged_files.is_empty(),
            "staged files should be cleared after removing a project"
        );
        assert!(
            app.engine.unstaged_files.is_empty() || app.selected_session().is_some(),
            "unstaged files should reflect the new selection after removing a project"
        );
    }

    /// Removing an agent-less project contributes zero rows to the flat list,
    /// so the cursor must not move. The old `saturating_sub(1)` jostled the
    /// selection up one even though the removed project had no rows to reclaim.
    #[test]
    fn removing_agentless_project_leaves_selection_put() {
        let p1 = make_project("project-1", "codex");
        let mut p2 = make_project("project-2", "codex");
        p2.name = "empty".to_string();
        let mut sessions = Vec::new();
        for id in ["s1", "s2", "s3"] {
            let mut s = make_session(id, "codex", &format!("/tmp/worktree-{id}"));
            s.status = SessionStatus::Active;
            sessions.push(s);
        }
        let mut app = test_app_with_sessions(sessions, vec![p1, p2]);
        app.rebuild_left_items();

        // Select an agent below the top of the list.
        app.selected_left = 1;
        let selected_id = app.selected_session().map(|s| s.id.clone());
        assert_eq!(selected_id.as_deref(), Some("s2"));

        // Worker removed the agent-less project from engine state.
        app.engine.projects.retain(|p| p.id != "project-2");
        app.apply_project_persistence_outcome(ProjectPersistenceOutcome {
            action: ProjectPersistenceAction::Remove {
                project_id: "project-2".to_string(),
                project_name: "empty".to_string(),
            },
            view: ProjectPersistenceView::Removed {
                project_name: "empty".to_string(),
            },
            status_op_id: None,
        });

        assert_eq!(
            app.selected_left, 1,
            "removing an agent-less project must not move the cursor",
        );
        assert_eq!(
            app.selected_session().map(|s| s.id.clone()).as_deref(),
            Some("s2"),
            "the same agent should still be selected",
        );
    }

    /// Reloading config in the flat model must preserve the agent selection.
    /// The old clamp against `engine.projects.len()` was meaningless (the flat
    /// list indexes agent rows, not projects) and forced the cursor to the top.
    #[test]
    fn config_reload_preserves_agent_selection() {
        let project = make_project_at("project-1", "codex", "/tmp/project");
        let mut sessions = Vec::new();
        for id in ["s1", "s2", "s3"] {
            let mut s = make_session(id, "codex", &format!("/tmp/worktree-{id}"));
            s.status = SessionStatus::Active;
            sessions.push(s);
        }
        let mut app = test_app_with_sessions(sessions, vec![project.clone()]);
        // Persist the project so the reload path (which reloads projects from the
        // store) keeps it instead of wiping it.
        app.engine
            .session_store
            .upsert_project(&crate::config::ProjectConfig {
                id: project.id.clone(),
                path: project.path.clone(),
                name: Some(project.name.clone()),
                default_provider: None,
                leading_branch: project.leading_branch.clone(),
                auto_reopen_agents: project.auto_reopen_agents,
                startup_command: project.startup_command.clone(),
                env: project.env.clone(),
            })
            .expect("seed project into store");
        app.rebuild_left_items();

        app.selected_left = 2;
        assert_eq!(app.selected_session().map(|s| s.id.as_str()), Some("s3"));

        let config = app.engine.config.clone();
        app.apply_reloaded_config(config);

        assert_eq!(
            app.selected_left, 2,
            "config reload must not reset the agent selection to the top",
        );
        assert_eq!(
            app.selected_session().map(|s| s.id.as_str()),
            Some("s3"),
            "the same agent must stay selected across a config reload",
        );

        // A `dux config set` that re-sorts the list moves the agent's row, and
        // the cursor goes with it.
        let mut config = app.engine.config.clone();
        config.ui.agent_sort = "name_desc".to_string();
        app.apply_reloaded_config(config);
        assert_eq!(
            app.selected_session().map(|s| s.id.as_str()),
            Some("s3"),
            "a reload that re-sorts the list keeps the cursor on its agent",
        );
    }

    /// The "Inactive (N)" toggle count must reflect the active search filter:
    /// it counts only inactive agents currently visible, not every inactive
    /// session regardless of the query.
    #[test]
    fn inactive_toggle_count_honors_the_active_filter() {
        let project = make_project_at("project-1", "codex", "/tmp/project");
        let mut sessions = Vec::new();
        // One active agent (excluded from the inactive tail regardless).
        let mut active = make_session("keep-active", "codex", "/tmp/worktree-a");
        active.status = SessionStatus::Active;
        sessions.push(active);
        // Three inactive agents: two match the "keep" query, one does not.
        for id in ["keep-1", "keep-2", "drop-1"] {
            let mut s = make_session(id, "codex", &format!("/tmp/worktree-{id}"));
            s.status = SessionStatus::Detached;
            sessions.push(s);
        }
        let mut app = test_app_with_sessions(sessions, vec![project]);

        // No filter: all three inactive agents count.
        assert_eq!(app.visible_inactive_count(), 3);

        // Filter to "keep": only the two matching inactive agents remain visible.
        app.agent_filter = Some(TextInput::with_text("keep".to_string()));
        app.rebuild_left_items();
        assert_eq!(
            app.visible_inactive_count(),
            2,
            "the toggle count must drop the filtered-out inactive agent",
        );
    }

    /// A project command run with no agent selected opens the project list,
    /// titled for the command, and picking a project runs the command on it:
    /// the agent-less project is reachable, and nothing is remembered after.
    #[test]
    fn a_project_command_with_no_agent_selected_runs_on_the_project_picked_from_the_list() {
        use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
        let p1 = make_project("project-1", "codex");
        let mut p2 = make_project("project-2", "codex");
        p2.name = "empty".to_string();
        let mut sessions = Vec::new();
        for id in ["s1", "s2"] {
            let mut s = make_session(id, "codex", &format!("/tmp/worktree-{id}"));
            s.status = SessionStatus::Active;
            sessions.push(s);
        }
        let mut app = test_app_with_sessions(sessions, vec![p1, p2]);
        app.rebuild_left_items();
        // Nothing agent-shaped under the cursor.
        app.left_items_cache.clear();
        app.selected_left = 0;
        assert!(app.selected_session().is_none());

        app.execute_command("configure-project-env")
            .expect("open the list");
        let pick_empty = match &app.prompt {
            PromptState::PickProject {
                intent, entries, ..
            } => {
                assert_eq!(
                    *intent,
                    ProjectChooserIntent::Action(ProjectAction::Environment)
                );
                assert_eq!(intent.title(), "Configure project environment");
                entries
                    .iter()
                    .position(|entry| entry.id == "project-2")
                    .expect("the agent-less project is listed")
            }
            other => panic!("expected the project list, got {other:?}"),
        };
        for _ in 0..pick_empty {
            app.handle_key(KeyEvent::new(KeyCode::Down, KeyModifiers::NONE))
                .unwrap();
        }
        app.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE))
            .unwrap();

        match &app.prompt {
            PromptState::ConfigureProjectEnv { project_id, .. } => {
                assert_eq!(project_id, "project-2");
            }
            other => panic!("expected ConfigureProjectEnv prompt, got {other:?}"),
        }
    }

    /// With an agent selected, a project command acts on that agent's project
    /// straight away, with no list in between.
    #[test]
    fn a_project_command_acts_on_the_selected_agents_project() {
        let p1 = make_project("project-1", "codex");
        let mut p2 = make_project("project-2", "codex");
        p2.name = "empty".to_string();
        let mut session = make_session("s1", "codex", "/tmp/worktree-s1");
        session.status = SessionStatus::Active;
        let mut app = test_app_with_sessions(vec![session], vec![p1, p2]);
        app.rebuild_left_items();
        app.selected_left = app
            .left_items()
            .iter()
            .position(|item| matches!(item, LeftItem::Session(_)))
            .expect("the agent row");

        app.execute_command("configure-project-env")
            .expect("open the editor");

        match &app.prompt {
            PromptState::ConfigureProjectEnv { project_id, .. } => {
                assert_eq!(project_id, "project-1");
            }
            other => panic!("expected ConfigureProjectEnv prompt, got {other:?}"),
        }
    }

    /// Confirming the project chooser after the picked project vanished from
    /// `engine.projects` must report an error and close the prompt, not panic.
    #[test]
    fn confirm_project_chooser_selection_handles_vanished_project() {
        let project = make_project("project-1", "codex");
        let mut app = test_app_with_sessions(vec![], vec![project]);
        app.prompt = PromptState::PickProject {
            intent: ProjectChooserIntent::NewAgent,
            entries: vec![ProjectChooserEntry {
                id: "ghost".to_string(),
                name: "ghost".to_string(),
                path: "/tmp/ghost".to_string(),
                shown_folder: "/tmp/ghost".to_string(),
                agent_count: 0,
                path_missing: false,
                base_branch: None,
                orphaned: false,
                shortcut: None,
            }],
            list: SearchableList::new(),
        };

        app.confirm_project_chooser_selection()
            .expect("must not panic when the project is gone");

        assert!(
            matches!(app.prompt, PromptState::None),
            "the prompt must close",
        );
        assert_eq!(app.status.tone(), crate::statusline::StatusTone::Error);
        assert!(app.status.text().contains("no longer available"));
    }

    #[test]
    fn project_chooser_search_filters_then_confirms_the_visible_pick() {
        use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
        let press = |app: &mut App, code: KeyCode| {
            app.handle_key(KeyEvent::new(code, KeyModifiers::NONE))
                .unwrap();
        };

        let mut p1 = make_project("alpha", "codex");
        p1.name = "alpha".to_string();
        let mut p2 = make_project("beta", "codex");
        p2.name = "beta".to_string();
        let mut p3 = make_project("gamma", "codex");
        p3.name = "gamma".to_string();
        let mut app = test_app_with_sessions(vec![], vec![p1, p2, p3]);

        app.open_project_chooser(ProjectChooserIntent::Manage);

        // `/` enters search; typing "beta" narrows the visible list to one row.
        press(&mut app, KeyCode::Char('/'));
        for c in "beta".chars() {
            press(&mut app, KeyCode::Char(c));
        }
        // Confirm the sole match.
        press(&mut app, KeyCode::Enter);

        // Manage opens the picked project's actions: even though "beta" is
        // index 1 in `entries`, the visible-index resolution must land on it,
        // not on `entries[0]`.
        match &app.prompt {
            PromptState::ProjectActions(prompt) => assert_eq!(
                prompt.target,
                ProjectActionsTarget::Project {
                    id: "beta".to_string()
                }
            ),
            other => panic!("expected beta's action list, got {other:?}"),
        }
    }

    /// Typing a query highlights its first match, wherever the cursor was
    /// before, so Enter right after typing picks the top row.
    #[test]
    fn project_chooser_query_highlights_the_first_match() {
        use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
        let press = |app: &mut App, code: KeyCode| {
            app.handle_key(KeyEvent::new(code, KeyModifiers::NONE))
                .unwrap();
        };

        let projects = ["alpha", "beta-one", "beta-two"].map(|name| {
            let mut project = make_project(name, "codex");
            project.name = name.to_string();
            project
        });
        let mut app = test_app_with_sessions(vec![], projects.to_vec());
        app.open_project_chooser(ProjectChooserIntent::Manage);

        press(&mut app, KeyCode::Down);
        press(&mut app, KeyCode::Down);
        press(&mut app, KeyCode::Char('/'));
        for c in "beta".chars() {
            press(&mut app, KeyCode::Char(c));
        }
        let PromptState::PickProject { entries, list, .. } = &app.prompt else {
            panic!("expected the project chooser, got {:?}", app.prompt);
        };
        let first_match = entries[list.visible_indices(entries, pick_project_matches)[0]]
            .id
            .clone();
        press(&mut app, KeyCode::Enter);

        match &app.prompt {
            PromptState::ProjectActions(prompt) => assert_eq!(
                prompt.target,
                ProjectActionsTarget::Project { id: first_match }
            ),
            other => panic!("expected the first match's action list, got {other:?}"),
        }
    }

    /// The chooser lists projects by what was touched most recently: the project
    /// holding the newest agent first, then the rest by the date they were added.
    #[test]
    fn project_chooser_entries_come_out_in_recency_order() {
        use chrono::TimeZone;
        let at = |day: u32| chrono::Utc.with_ymd_and_hms(2026, 7, day, 9, 0, 0).unwrap();

        let mut oldest = make_project("oldest", "codex");
        oldest.created_at = Some(at(1));
        let mut newest_added = make_project("newest-added", "codex");
        newest_added.created_at = Some(at(5));
        let mut has_agent = make_project("has-agent", "codex");
        has_agent.created_at = Some(at(2));

        let mut session = make_session("s1", "codex", "/tmp/wt/a");
        session.created_at = at(9);
        session.workspace =
            dux_core::model::AgentWorkspace::Managed(dux_core::model::ManagedWorkspace {
                project_id: "has-agent".to_string(),
                project_path: Some("/tmp/project".to_string()),
                source_branch: "main".to_string(),
                branch_name: "branch-s1".to_string(),
                initial_branch: "branch-s1".to_string(),
                branch_provenance: dux_core::model::BranchProvenance::CreatedByDux,
                worktree_path: "/tmp/wt/a".to_string(),
            });

        let app = test_app_with_sessions(vec![session], vec![oldest, newest_added, has_agent]);
        let ids: Vec<String> = app
            .build_project_chooser_entries()
            .into_iter()
            .map(|entry| entry.id)
            .collect();
        assert_eq!(ids, vec!["has-agent", "newest-added", "oldest"]);
    }

    /// A pull-request reference that matched several projects narrows the
    /// chooser, and the survivors keep the recency order.
    #[test]
    fn a_narrowed_project_chooser_keeps_the_recency_order() {
        use chrono::TimeZone;
        let at = |day: u32| chrono::Utc.with_ymd_and_hms(2026, 7, day, 9, 0, 0).unwrap();

        let mut oldest = make_project("oldest", "codex");
        oldest.created_at = Some(at(1));
        let mut middle = make_project("middle", "codex");
        middle.created_at = Some(at(5));
        let mut newest = make_project("newest", "codex");
        newest.created_at = Some(at(9));

        let mut app = test_app_with_sessions(vec![], vec![oldest, middle, newest]);
        let only = vec!["oldest".to_string(), "middle".to_string()];
        app.open_project_chooser_over(ProjectChooserIntent::FromPr, Some(&only));

        let ids: Vec<String> = match &app.prompt {
            PromptState::PickProject { entries, .. } => {
                entries.iter().map(|entry| entry.id.clone()).collect()
            }
            other => panic!("the chooser must be open, got {other:?}"),
        };
        assert_eq!(ids, vec!["middle", "oldest"]);
    }

    /// Every intent is built from the one entry builder, so a chooser opened for
    /// a project action lists the same recency order the new-agent one does.
    #[test]
    fn the_manage_project_chooser_comes_out_in_recency_order() {
        use chrono::TimeZone;
        let at = |day: u32| chrono::Utc.with_ymd_and_hms(2026, 7, day, 9, 0, 0).unwrap();

        let mut oldest = make_project("oldest", "codex");
        oldest.created_at = Some(at(1));
        let mut newest = make_project("newest", "codex");
        newest.created_at = Some(at(9));

        let mut app = test_app_with_sessions(vec![], vec![oldest, newest]);
        app.open_project_chooser(ProjectChooserIntent::Manage);

        let ids: Vec<String> = match &app.prompt {
            PromptState::PickProject { entries, .. } => {
                entries.iter().map(|entry| entry.id.clone()).collect()
            }
            other => panic!("the chooser must be open, got {other:?}"),
        };
        assert_eq!(ids, vec!["newest", "oldest"]);
    }

    #[test]
    fn detach_finds_conflict_on_same_worktree() {
        let s1 = make_session("s1", "claude", "/tmp/wt/a");
        let s2 = make_session("s2", "codex", "/tmp/wt/a");
        let project = make_project("project-1", "claude");
        let mut app = test_app_with_sessions(vec![s1, s2], vec![project]);
        mark_active(&mut app, "s1");

        let starting = app.engine.session_by_id("s2").cloned().unwrap();
        let label = app
            .engine
            .detach_conflicting_worktree_session(&starting)
            .map(|d| d.label);
        assert!(label.is_some());
        assert!(!app.engine.providers.contains_key(TabIdRef::new("s1-slot")));
    }

    #[test]
    fn detach_no_conflict_different_path() {
        let s1 = make_session("s1", "claude", "/tmp/wt/a");
        let s2 = make_session("s2", "codex", "/tmp/wt/b");
        let project = make_project("project-1", "claude");
        let mut app = test_app_with_sessions(vec![s1, s2], vec![project]);
        mark_active(&mut app, "s1");

        let starting = app.engine.session_by_id("s2").cloned().unwrap();
        let label = app
            .engine
            .detach_conflicting_worktree_session(&starting)
            .map(|d| d.label);
        assert!(label.is_none());
        assert!(app.engine.providers.contains_key(TabIdRef::new("s1-slot")));
    }

    #[test]
    fn detach_excludes_self() {
        let s1 = make_session("s1", "claude", "/tmp/wt/a");
        let project = make_project("project-1", "claude");
        let mut app = test_app_with_sessions(vec![s1], vec![project]);
        mark_active(&mut app, "s1");

        let starting = app.engine.session_by_id("s1").cloned().unwrap();
        let label = app
            .engine
            .detach_conflicting_worktree_session(&starting)
            .map(|d| d.label);
        assert!(label.is_none());
        assert!(app.engine.providers.contains_key(TabIdRef::new("s1-slot")));
    }

    #[test]
    fn detach_conflicting_worktree_session_removes_pty() {
        let s1 = make_session("s1", "claude", "/tmp/wt/a");
        let s2 = make_session("s2", "codex", "/tmp/wt/a");
        let project = make_project("project-1", "codex");
        let mut app = test_app_with_sessions(vec![s1, s2], vec![project]);
        mark_active(&mut app, "s1");

        let starting = app.engine.session_by_id("s2").cloned().unwrap();
        let label = app
            .engine
            .detach_conflicting_worktree_session(&starting)
            .map(|d| d.label);
        assert!(label.is_some());
        assert!(!app.engine.providers.contains_key(TabIdRef::new("s1-slot")));
        let s1_session = app.engine.sessions.iter().find(|s| s.id == "s1").unwrap();
        assert_eq!(s1_session.status, SessionStatus::Detached);
    }

    #[test]
    fn detach_conflicting_returns_none_when_no_conflict() {
        let s1 = make_session("s1", "claude", "/tmp/wt/a");
        let project = make_project("project-1", "claude");
        let mut app = test_app_with_sessions(vec![s1], vec![project]);

        let starting = app.engine.session_by_id("s1").cloned().unwrap();
        let label = app
            .engine
            .detach_conflicting_worktree_session(&starting)
            .map(|d| d.label);
        assert!(label.is_none());
    }

    #[test]
    fn should_resume_only_for_providers_started_on_session() {
        let mut session = make_session("s1", "claude", "/tmp/wt/a");
        session.started_providers = vec!["claude".to_string()];
        let project = make_project("project-1", "claude");
        let mut app = test_app_with_sessions(vec![session.clone()], vec![project]);

        assert!(app.engine.should_resume_session(&session));

        app.engine.sessions[0].provider = ProviderKind::from_str("codex");
        let session = app.engine.sessions[0].clone();
        assert!(!app.engine.should_resume_session(&session));

        app.engine.sessions[0]
            .started_providers
            .push("codex".to_string());
        let session = app.engine.sessions[0].clone();
        assert!(app.engine.should_resume_session(&session));
    }

    #[test]
    fn mark_session_provider_started_persists_history() {
        let session = make_session("s1", "claude", "/tmp/wt/a");
        let project = make_project("project-1", "claude");
        let mut app = test_app_with_sessions(vec![session], vec![project]);

        app.engine
            .mark_session_provider_started("s1", &dux_core::model::ProviderKind::new("claude"));

        assert_eq!(
            app.engine.sessions[0].started_providers,
            vec!["claude".to_string()]
        );
        let persisted = app
            .engine
            .session_store
            .load_sessions()
            .expect("load sessions");
        assert_eq!(persisted[0].started_providers, vec!["claude".to_string()]);
    }

    /// Build a `Project` whose `path` points at a caller-controlled directory,
    /// so tests can decide whether git operations succeed or fail.
    fn make_project_at(id: &str, provider: &str, path: &str) -> Project {
        Project {
            id: id.to_string(),
            name: "demo".to_string(),
            path: path.to_string(),
            explicit_default_provider: Some(ProviderKind::from_str(provider)),
            default_provider: ProviderKind::from_str(provider),
            leading_branch: Some("main".to_string()),
            auto_reopen_agents: None,
            startup_command: None,
            env: BTreeMap::default(),
            current_branch: "main".to_string(),
            branch_status: ProjectBranchStatus::Unknown,
            path_missing: false,
            created_at: None,
        }
    }

    /// With `delete_worktree = false`, the session record is removed but the
    /// worktree on disk is left alone and git is never invoked. The project
    /// path here is not a git repo, so if the code accidentally invoked git it
    /// would return `Err` and this test would catch it.
    #[test]
    fn do_delete_session_preserves_worktree_when_flag_off() {
        let project_dir = tempdir().expect("project tempdir");
        let worktree_dir = tempdir().expect("worktree tempdir");
        let worktree_path = worktree_dir.path().to_string_lossy().to_string();

        let s1 = make_session("s1", "claude", &worktree_path);
        let project = make_project_at("project-1", "claude", &project_dir.path().to_string_lossy());
        let mut app = test_app_with_sessions(vec![s1], vec![project]);

        app.do_delete_session("s1", dux_core::engine::WorktreeOnDelete::Keep, None)
            .expect("delete should succeed without touching git");

        assert!(
            app.engine.sessions.iter().all(|s| s.id != "s1"),
            "session should be removed"
        );
        assert!(
            worktree_dir.path().exists(),
            "worktree directory must be preserved on disk when delete_worktree=false",
        );
    }

    /// Deleting the selected agent leaves nothing selected and the tips screen
    /// in the centre: the row that slid into its place is an agent nobody
    /// picked, and drawing it would attach this surface to it.
    #[test]
    fn deleting_the_selected_agent_here_leaves_nothing_selected() {
        let project = make_project_at("project-1", "codex", "/tmp/project");
        let mut sessions = Vec::new();
        for id in ["s1", "s2", "s3"] {
            let mut s = make_session(id, "codex", &format!("/tmp/worktree-{id}"));
            s.status = SessionStatus::Active;
            sessions.push(s);
        }
        let mut app = test_app_with_sessions(sessions, vec![project]);
        app.rebuild_left_items();

        // Select the middle session (display index 1 == s2).
        app.selected_left = 1;
        assert_eq!(app.selected_session().map(|s| s.id.as_str()), Some("s2"));

        mark_active(&mut app, "s3");

        app.do_delete_session("s2", dux_core::engine::WorktreeOnDelete::Keep, None)
            .expect("delete s2");

        assert_resting_on_the_tips_screen(&mut app);
    }

    /// Deleting a row OTHER than the selected one must not drag the selection
    /// off the still-present selected agent.
    #[test]
    fn delete_unselected_agent_leaves_selection_put() {
        let project = make_project_at("project-1", "codex", "/tmp/project");
        let mut sessions = Vec::new();
        for id in ["s1", "s2", "s3"] {
            let mut s = make_session(id, "codex", &format!("/tmp/worktree-{id}"));
            s.status = SessionStatus::Active;
            sessions.push(s);
        }
        let mut app = test_app_with_sessions(sessions, vec![project]);
        app.rebuild_left_items();

        // Select the first session, then delete the middle (unselected) one.
        app.selected_left = 0;
        assert_eq!(app.selected_session().map(|s| s.id.as_str()), Some("s1"));

        app.do_delete_session("s2", dux_core::engine::WorktreeOnDelete::Keep, None)
            .expect("delete s2");

        assert_eq!(
            app.selected_session().map(|s| s.id.as_str()),
            Some("s1"),
            "deleting a different row must not move the selection",
        );
    }

    /// When another session shares the worktree, the worktree must be
    /// preserved even if the user checked "also delete the worktree": other
    /// sessions still depend on it. Git must not be invoked.
    #[test]
    fn do_delete_session_keeps_shared_worktree_even_when_flag_on() {
        let project_dir = tempdir().expect("project tempdir");
        let worktree_dir = tempdir().expect("worktree tempdir");
        let worktree_path = worktree_dir.path().to_string_lossy().to_string();

        let s1 = make_session("s1", "claude", &worktree_path);
        let s2 = make_session("s2", "codex", &worktree_path);
        let project = make_project_at("project-1", "claude", &project_dir.path().to_string_lossy());
        let mut app = test_app_with_sessions(vec![s1, s2], vec![project]);

        app.do_delete_session("s1", dux_core::engine::WorktreeOnDelete::Remove, None)
            .expect("delete should succeed without touching git for shared worktree");

        assert!(
            app.engine.sessions.iter().all(|s| s.id != "s1"),
            "s1 should be removed"
        );
        assert!(
            app.engine.sessions.iter().any(|s| s.id == "s2"),
            "s2 should remain"
        );
        assert!(
            worktree_dir.path().exists(),
            "shared worktree must be preserved when siblings exist",
        );
    }

    /// If git fails to remove the worktree, the folder is untouched and the
    /// failure is said out loud, naming git and the worktree. (The agent's
    /// record leaves the list at once, as every delete's does; the worktree
    /// stays on disk for the worktree manager.) We force the git call to fail
    /// by pointing the project path at a directory that is not a repository.
    #[test]
    fn do_delete_session_reports_a_git_failure_and_keeps_the_folder() {
        let project_dir = tempdir().expect("project tempdir");
        // Intentionally NOT a git repo, so `git worktree remove` will exit
        // non-zero, which bubbles up as Err from git::remove_worktree.
        let worktree_dir = tempdir().expect("worktree tempdir");
        let worktree_path = worktree_dir.path().to_string_lossy().to_string();

        let s1 = make_session("s1", "claude", &worktree_path);
        let project = make_project_at("project-1", "claude", &project_dir.path().to_string_lossy());
        let mut app = test_app_with_sessions(vec![s1], vec![project]);
        // dux removes only a worktree its records say it made, so git runs only for one.
        dux_core::test_git::record_dux_worktree(
            &app.engine.paths.sessions_db_path,
            "project-1",
            worktree_dir.path(),
            None,
        );

        let err = app
            .do_delete_session("s1", dux_core::engine::WorktreeOnDelete::Remove, None)
            .expect_err("git should fail against a non-git project dir");
        let msg = format!("{err:#}");
        assert!(
            msg.to_lowercase().contains("worktree") || msg.contains("git"),
            "error should mention git/worktree, got: {msg}",
        );

        assert!(
            worktree_dir.path().exists(),
            "worktree directory should be untouched on failure",
        );
    }

    /// Graceful delete vanishes the session immediately: its PTY is `SIGTERMed` and
    /// held for a background reap, and the worktree is removed in the background
    /// only after the agent exits. The session never lingers until the worker
    /// reports, for a snappy, non-blocking delete.
    #[test]
    fn begin_delete_session_vanishes_session_immediately() {
        let project_dir = tempdir().expect("project tempdir");
        let worktree_dir = tempdir().expect("worktree tempdir");
        let worktree_path = worktree_dir.path().to_string_lossy().to_string();

        let s1 = make_session("s1", "claude", &worktree_path);
        let project = make_project_at("project-1", "claude", &project_dir.path().to_string_lossy());
        let mut app = test_app_with_sessions(vec![s1], vec![project]);

        app.begin_delete_session("s1", dux_core::engine::WorktreeOnDelete::Remove, None);

        assert!(
            app.engine.sessions.iter().all(|s| s.id != "s1"),
            "the session vanishes from the UI at once, not after the worktree removal",
        );
    }

    /// When the async path does NOT need to run git (no siblings + flag off),
    /// cleanup is safe to run inline and the session should be gone by the
    /// time `begin_delete_session` returns.
    #[test]
    fn begin_delete_session_completes_inline_when_no_git_needed() {
        let project_dir = tempdir().expect("project tempdir");
        let worktree_dir = tempdir().expect("worktree tempdir");
        let worktree_path = worktree_dir.path().to_string_lossy().to_string();

        let s1 = make_session("s1", "claude", &worktree_path);
        let project = make_project_at("project-1", "claude", &project_dir.path().to_string_lossy());
        let mut app = test_app_with_sessions(vec![s1], vec![project]);

        app.begin_delete_session("s1", dux_core::engine::WorktreeOnDelete::Keep, None);

        assert!(
            app.engine.sessions.iter().all(|s| s.id != "s1"),
            "no-git path should complete immediately",
        );
        assert!(
            worktree_dir.path().exists(),
            "worktree directory must be preserved when the flag is off",
        );
    }

    /// `finish_delete_session` is the handler invoked both inline and from
    /// the worker event. It must be idempotent: if the session has already
    /// been removed (e.g. a duplicate worker event) it should no-op.
    #[test]
    fn finish_delete_session_is_idempotent() {
        let s1 = make_session("s1", "claude", "/tmp/wt/a");
        let project = make_project("project-1", "claude");
        let mut app = test_app_with_sessions(vec![s1], vec![project]);

        app.finish_delete_session(
            "s1",
            WorktreeRemoval::PreservedOrphan,
            DeleteReport::Announce,
        )
        .expect("first finish succeeds");
        // Second call must not panic or return Err even though session is gone.
        app.finish_delete_session(
            "s1",
            WorktreeRemoval::PreservedOrphan,
            DeleteReport::Announce,
        )
        .expect("second finish is a no-op");
    }

    /// Deleting a session must clear its PTY-activity entry (now owned by the
    /// engine) so a stale timestamp can't keep a deleted agent "working".
    #[test]
    fn finish_delete_session_clears_pty_activity_entry() {
        let s1 = make_session("s1", "claude", "/tmp/wt/a");
        let project = make_project("project-1", "claude");
        let mut app = test_app_with_sessions(vec![s1], vec![project]);

        app.engine
            .pty_activity
            .insert("s1-slot".to_string(), std::time::Instant::now());
        app.engine
            .pty_input
            .insert("s1-slot".to_string(), std::time::Instant::now());
        assert!(app.engine.pty_activity.contains_key("s1-slot"));
        assert!(app.engine.pty_input.contains_key("s1-slot"));

        app.finish_delete_session(
            "s1",
            WorktreeRemoval::PreservedOrphan,
            DeleteReport::Announce,
        )
        .expect("finish succeeds");

        assert!(
            !app.engine.pty_activity.contains_key("s1-slot"),
            "deleting a session must drop its pty_activity entry",
        );
        assert!(
            !app.engine.pty_input.contains_key("s1-slot"),
            "deleting a session must drop its pty_input entry",
        );
    }

    /// Kicking off the async delete path should mark the session as
    /// pending so the UI can dim the row.
    #[test]
    fn begin_delete_session_tracks_pending_deletion() {
        let project_dir = tempdir().expect("project tempdir");
        let worktree_dir = tempdir().expect("worktree tempdir");
        let worktree_path = worktree_dir.path().to_string_lossy().to_string();

        let s1 = make_session("s1", "claude", &worktree_path);
        let project = make_project_at("project-1", "claude", &project_dir.path().to_string_lossy());
        let mut app = test_app_with_sessions(vec![s1], vec![project]);

        app.begin_delete_session("s1", dux_core::engine::WorktreeOnDelete::Remove, None);

        assert!(
            app.engine.pending_deletions.contains("s1"),
            "session must be marked pending while async worker runs",
        );
    }

    /// The inline (no-git) path completes immediately, so `pending_deletions`
    /// should never gain the session in the first place.
    #[test]
    fn begin_delete_session_inline_does_not_track() {
        let project_dir = tempdir().expect("project tempdir");
        let worktree_dir = tempdir().expect("worktree tempdir");
        let worktree_path = worktree_dir.path().to_string_lossy().to_string();

        let s1 = make_session("s1", "claude", &worktree_path);
        let project = make_project_at("project-1", "claude", &project_dir.path().to_string_lossy());
        let mut app = test_app_with_sessions(vec![s1], vec![project]);

        app.begin_delete_session("s1", dux_core::engine::WorktreeOnDelete::Keep, None);

        assert!(
            app.engine.pending_deletions.is_empty(),
            "inline path should never populate pending_deletions",
        );
    }

    /// A second delete request for a session that's already being deleted
    /// must be refused with an error, and must NOT spawn another worker
    /// (i.e. the pending-deletions set size stays at 1).
    #[test]
    fn begin_delete_session_rejects_duplicate_request() {
        let project_dir = tempdir().expect("project tempdir");
        let worktree_dir = tempdir().expect("worktree tempdir");
        let worktree_path = worktree_dir.path().to_string_lossy().to_string();

        let s1 = make_session("s1", "claude", &worktree_path);
        let project = make_project_at("project-1", "claude", &project_dir.path().to_string_lossy());
        let mut app = test_app_with_sessions(vec![s1], vec![project]);

        app.begin_delete_session("s1", dux_core::engine::WorktreeOnDelete::Remove, None);
        assert_eq!(
            app.engine.pending_deletions.len(),
            1,
            "first call records pending"
        );

        app.begin_delete_session("s1", dux_core::engine::WorktreeOnDelete::Remove, None);
        assert_eq!(
            app.engine.pending_deletions.len(),
            1,
            "duplicate request must not spawn a second worker",
        );
    }

    /// Every keyed busy still open for `key`.
    fn open_busy(app: &App, key: &str) -> Vec<dux_core::statusline::KeyedWireStatus> {
        app.status
            .snapshot()
            .into_iter()
            .filter(|status| status.key.as_deref() == Some(key) && status.tone == "busy")
            .collect()
    }

    /// A delete whose worktree went but whose session cleanup then failed
    /// still retires its keyed busy and its live key; the failure is the line
    /// that stays.
    #[test]
    fn a_delete_whose_cleanup_fails_retires_its_busy() {
        let project_dir = tempdir().expect("project tempdir");
        let worktree_dir = tempdir().expect("worktree tempdir");
        let worktree_path = worktree_dir.path().to_string_lossy().to_string();
        let s1 = make_session("s1", "claude", &worktree_path);
        let project = make_project_at("project-1", "claude", &project_dir.path().to_string_lossy());
        let mut app = test_app_with_sessions(vec![s1], vec![project]);
        let op = app.build_delete_status_op("s1", "Removing worktree\u{2026}".to_string());
        let key = op.pending_status().key.expect("a keyed op");
        let pending = app.engine.begin_status_op(&op);
        app.apply_reaction(dux_core::engine::EventReaction::Status(pending));
        app.pending_delete_ops.insert("s1".to_string(), op);
        app.engine.pending_deletions.insert("s1".to_string());
        // The cleanup's database write is refused.
        app.engine.session_store.fail_session_deletes_for_tests();
        app.engine
            .worker_tx
            .send(WorkerEvent::WorktreeRemoveCompleted {
                session_id: "s1".to_string(),
                result: Ok(dux_core::engine::RemovedBranches::Deleted(
                    dux_core::git::RemoveResult::default(),
                )),
                kept_reason: None,
            })
            .expect("channel send");
        app.drain_events();
        assert!(
            open_busy(&app, &key).is_empty(),
            "the delete's busy is retired"
        );
        assert!(!app.engine.status_op_is_live(&key), "its key is retired");
        assert!(
            app.status.text().contains("session cleanup failed"),
            "{}",
            app.status.text()
        );
    }

    /// A delete whose first cleanup fails while the worktree is still being
    /// removed keeps its busy open, so the removal's own outcome is reported
    /// when it lands instead of the agent changing with no word.
    #[test]
    fn a_delete_whose_first_cleanup_fails_reports_the_removal_outcome() {
        let project_dir = tempdir().expect("project tempdir");
        let worktree_dir = tempdir().expect("worktree tempdir");
        let worktree_path = worktree_dir.path().to_string_lossy().to_string();
        let s1 = make_session("s1", "claude", &worktree_path);
        let project = make_project_at("project-1", "claude", &project_dir.path().to_string_lossy());
        let mut app = test_app_with_sessions(vec![s1], vec![project]);
        app.engine.session_store.fail_session_deletes_for_tests();
        app.apply_reaction(dux_core::engine::EventReaction::BeginDeleteSessionView(
            Box::new(dux_core::engine::BeginDeleteSessionView {
                session_id: "s1".to_string(),
                outcome: dux_core::engine::BeginDeleteSessionOutcome::AsyncStarted {
                    busy_message: "Removing worktree\u{2026}".to_string().into(),
                },
                asked_by: dux_core::engine::DeleteAskedBy::OtherSurface,
                scope: dux_core::statusline::StatusScope::All,
            }),
        ));
        let key = app
            .pending_delete_ops
            .get("s1")
            .and_then(|op| op.pending_status().key)
            .expect("the delete keeps its op");
        assert_eq!(open_busy(&app, &key).len(), 1, "the removal's busy shows");

        app.engine.pending_deletions.insert("s1".to_string());
        app.engine
            .worker_tx
            .send(WorkerEvent::WorktreeRemoveCompleted {
                session_id: "s1".to_string(),
                result: Err("git refused".into()),
                kept_reason: None,
            })
            .expect("channel send");
        app.drain_events();
        let finals: Vec<_> = app
            .status
            .snapshot()
            .into_iter()
            .filter(|status| status.key.as_deref() == Some(key.as_str()))
            .collect();
        assert!(
            finals.iter().any(|status| status.tone == "error"),
            "the removal's failure is reported: {finals:?}"
        );
    }

    /// Agent `s1` in a folder of its own, open in this surface with a focused
    /// tab and an active terminal.
    fn app_with_an_open_agent(worktree: &std::path::Path, project: &std::path::Path) -> App {
        let s1 = make_session("s1", "claude", &worktree.to_string_lossy());
        let project = make_project_at("project-1", "claude", &project.to_string_lossy());
        let mut app = test_app_with_sessions(vec![s1], vec![project]);
        let client =
            crate::pty::PtyClient::spawn("echo", &[], std::path::Path::new("/tmp"), 24, 80, 1000)
                .expect("spawn echo for the agent's terminal");
        app.engine.companion_terminals.insert(
            "term-s1".to_string(),
            CompanionTerminal {
                owner: TerminalOwner::Session("s1".to_string()),
                label: "Terminal 1".to_string(),
                foreground_cmd: None,
                client,
                sort_order: 0,
                created_at: Utc::now(),
            },
        );
        app.active_terminal_id = Some("term-s1".to_string());
        app.focused_tabs
            .insert("s1".to_string(), "s1-slot".to_string());
        app.rebuild_left_items();
        app
    }

    /// Serve browsers from `app` through a stand-in web layer.
    fn serve_from(
        app: &mut App,
    ) -> std::sync::Arc<std::sync::Mutex<crate::app::background_server::tests::Recorded>> {
        let (companion, recorded) = crate::app::background_server::tests::FakeCompanion::serving();
        app.companion = Some(companion);
        recorded
    }

    /// Drain worker events the way the drain does until `s1`'s look for a mount
    /// answers, with `fanout` standing in for the web layer's share of that answer.
    fn drain_the_look_of_s1(
        app: &mut App,
        recorded: &std::sync::Arc<std::sync::Mutex<crate::app::background_server::tests::Recorded>>,
        fanout: crate::app::background_server::tests::EngineChange,
    ) {
        let mut fanout = Some(fanout);
        while app.engine.delete_is_looking_for_a_mount("s1") {
            let event = app
                .engine
                .worker_rx
                .recv_timeout(std::time::Duration::from_secs(10))
                .expect("the look for a mount answers");
            if matches!(event, WorkerEvent::WorktreeMountsChecked { .. }) {
                recorded.lock().expect("not poisoned").change_in_fanout = fanout.take();
            }
            let reaction = app.engine.process_worker_event(event);
            let routing = app.companion_routing();
            app.notify_companion(&reaction);
            app.apply_routed_reaction(reaction, &routing);
        }
        app.service_companion();
    }

    /// In a terminal UI serving browsers, a delete a browser asked for is the web
    /// layer's to carry on past its look: this surface starts no delete of its
    /// own, and still drops the agent, its terminal and its focused tab.
    #[test]
    fn a_browsers_delete_past_its_look_is_carried_on_by_the_web_layer_alone() {
        let project_dir = tempdir().expect("project tempdir");
        let worktree_dir = tempdir().expect("worktree tempdir");
        let mut app = app_with_an_open_agent(worktree_dir.path(), project_dir.path());
        let recorded = serve_from(&mut app);

        let begun = app
            .engine
            .apply_wire(dux_core::wire::WireCommand::DeleteSession {
                branches: None,
                session_id: "s1".to_string(),
                delete_worktree: true,
                delete_branch: None,
                delete_folder: None,
            })
            .expect("the browser's delete is applied");
        let look = begun.status.expect("the look's busy");
        assert!(
            look.message
                .contains("Checking whether another filesystem is mounted"),
            "{look:?}"
        );
        // What the web layer's own follow-up does with the passed look.
        drain_the_look_of_s1(
            &mut app,
            &recorded,
            Box::new(|engine: &mut dux_core::engine::Engine| {
                let _ = engine.finish_delete_session("s1");
            }),
        );

        assert!(
            app.pending_delete_ops.is_empty(),
            "this surface started a delete of its own"
        );
        let busy: Vec<_> = app
            .status
            .snapshot()
            .into_iter()
            .filter(|status| status.tone == "busy")
            .collect();
        assert!(busy.is_empty(), "{busy:?}");
        assert!(
            !app.left_rows
                .iter()
                .any(|row| *row == crate::app::LeftRow::Agent("s1".to_string())),
            "the agent's row is still drawn"
        );
        assert!(!app.engine.companion_terminals.contains_key("term-s1"));
        assert_eq!(app.active_terminal_id, None);
        assert!(
            !app.focused_tabs.contains_key("s1"),
            "{:?}",
            app.focused_tabs
        );
    }

    /// In a terminal UI serving browsers, a delete this surface asked for is
    /// carried on here past its look, under a busy that names the agent.
    #[test]
    fn a_terminal_ui_delete_past_its_look_is_carried_on_here() {
        let project_dir = tempdir().expect("project tempdir");
        let worktree_dir = tempdir().expect("worktree tempdir");
        let mut app = app_with_an_open_agent(worktree_dir.path(), project_dir.path());

        // Begun before the serve starts: a served row nobody has taken over
        // refuses this surface's change.
        app.begin_delete_session_asking(
            "s1",
            dux_core::engine::WorktreeOnDelete::Remove,
            None,
            None,
            None,
        );
        assert!(
            app.engine.delete_is_looking_for_a_mount("s1"),
            "{}",
            app.status.text()
        );
        let recorded = serve_from(&mut app);
        drain_the_look_of_s1(
            &mut app,
            &recorded,
            Box::new(|_: &mut dux_core::engine::Engine| {}),
        );

        let key = app
            .pending_delete_ops
            .get("s1")
            .and_then(|op| op.pending_status().key)
            .expect("this surface carries its delete on");
        let busy = open_busy(&app, &key);
        assert_eq!(busy.len(), 1, "{busy:?}");
        assert!(busy[0].message.contains("branch-s1"), "{busy:?}");
        assert!(app.engine.sessions.iter().all(|s| s.id != "s1"));
        assert!(
            !app.focused_tabs.contains_key("s1"),
            "{:?}",
            app.focused_tabs
        );
    }

    /// A diff whose worker stops without answering gives its busy a final.
    #[test]
    fn a_diff_whose_worker_stops_gives_its_busy_a_final() {
        let mut app = test_app_with_sessions(Vec::new(), Vec::new());
        let (tx, rx) = mpsc::channel();
        drop(tx);
        app.pending_diff = Some(PendingDiff {
            key: crate::diff::DiffRequestKey {
                worktree_path: "/tmp/wt".to_string(),
                rel_path: "a.rs".to_string(),
                source: crate::diff::DiffSource::Git,
                show_line_numbers: false,
                tab_width: 4,
                seq: 1,
            },
            rx,
            label: "a.rs".to_string(),
            scroll: 0,
            announce_at: Some(Instant::now()),
        });
        app.announce_slow_diff(Instant::now());
        assert_eq!(
            open_busy(&app, DIFF_STATUS_KEY).len(),
            1,
            "the busy is showing"
        );
        assert!(
            app.engine.status_op_is_live(DIFF_STATUS_KEY),
            "a showing busy is live, so it is not called timed out"
        );
        app.drain_pending_diff();
        assert!(
            open_busy(&app, DIFF_STATUS_KEY).is_empty(),
            "the busy got a final"
        );
        assert!(app.pending_diff.is_none());
        assert!(!app.engine.status_op_is_live(DIFF_STATUS_KEY));
    }

    /// A branch rename whose worker never starts retires the key it
    /// registered, and leaves no busy showing.
    #[test]
    fn a_branch_rename_that_never_starts_retires_its_key() {
        let project_dir = tempdir().expect("project tempdir");
        let worktree_dir = tempdir().expect("worktree tempdir");
        let worktree_path = worktree_dir.path().to_string_lossy().to_string();
        let s1 = make_session("s1", "claude", &worktree_path);
        let project = make_project_at("project-1", "claude", &project_dir.path().to_string_lossy());
        let mut app = test_app_with_sessions(vec![s1], vec![project]);
        let live_before = app.engine.live_status_keys.len();
        dux_core::engine::fail_next_worker_spawn();
        app.apply_rename_session(
            "s1",
            "renamed-agent",
            dux_core::engine::BranchRename::AlsoTheBranch,
        );
        assert_eq!(
            app.engine.live_status_keys.len(),
            live_before,
            "the rename's key was retired"
        );
        assert!(
            app.status
                .snapshot()
                .iter()
                .all(|status| status.tone != "busy"),
            "no busy is left showing"
        );
    }

    /// If the session was removed by another code path while the async
    /// delete worker was running, the worker's completion event must still
    /// overwrite the Busy status line when the message matches.
    #[test]
    fn worktree_remove_completed_clears_busy_when_session_already_gone() {
        let project_dir = tempdir().expect("project tempdir");
        let worktree_dir = tempdir().expect("worktree tempdir");
        let worktree_path = worktree_dir.path().to_string_lossy().to_string();

        let s1 = make_session("s1", "claude", &worktree_path);
        let project = make_project_at("project-1", "claude", &project_dir.path().to_string_lossy());
        let mut app = test_app_with_sessions(vec![s1], vec![project]);

        // Simulate the Busy state set by `begin_delete_session`, including the
        // keyed status op stashed in `pending_delete_ops`.
        let busy_msg = "Removing worktree for agent \"branch-s1\"\u{2026}";
        let op = app.build_delete_status_op("s1", busy_msg.to_string());
        app.apply_reaction(dux_core::engine::EventReaction::Status(op.pending_status()));
        app.pending_delete_ops.insert("s1".to_string(), op);
        app.engine.pending_deletions.insert("s1".to_string());

        // Another code path removes the session before the worker replies.
        app.engine.sessions.retain(|s| s.id != "s1");

        // The worker then reports success.
        app.engine
            .worker_tx
            .send(WorkerEvent::WorktreeRemoveCompleted {
                session_id: "s1".to_string(),
                result: Ok(dux_core::engine::RemovedBranches::Deleted(
                    dux_core::git::RemoveResult::default(),
                )),
                kept_reason: None,
            })
            .expect("channel send");
        app.drain_events();

        assert!(
            app.engine.pending_deletions.is_empty(),
            "pending guard must be cleared on completion",
        );
        assert_ne!(
            app.status.tone(),
            crate::statusline::StatusTone::Busy,
            "Busy status must not linger after worker completes, got: {}",
            app.status.text(),
        );
    }

    /// When the session is already gone AND the status line has already been
    /// overwritten by a later Info action (e.g. project deletion), the
    /// worker completion should not clobber the newer message.
    #[test]
    fn worktree_remove_completed_does_not_clobber_newer_info() {
        let project_dir = tempdir().expect("project tempdir");
        let worktree_dir = tempdir().expect("worktree tempdir");
        let worktree_path = worktree_dir.path().to_string_lossy().to_string();

        let s1 = make_session("s1", "claude", &worktree_path);
        let project = make_project_at("project-1", "claude", &project_dir.path().to_string_lossy());
        let mut app = test_app_with_sessions(vec![s1], vec![project]);

        let op = app.build_delete_status_op("s1", "Removing worktree\u{2026}".to_string());
        app.pending_delete_ops.insert("s1".to_string(), op);
        app.engine.pending_deletions.insert("s1".to_string());
        app.engine.sessions.retain(|s| s.id != "s1");

        // Another action already set a non-Busy status.
        app.set_info("Deleted project \"demo\" and all its agents");

        app.engine
            .worker_tx
            .send(WorkerEvent::WorktreeRemoveCompleted {
                session_id: "s1".to_string(),
                result: Ok(dux_core::engine::RemovedBranches::Deleted(
                    dux_core::git::RemoveResult::default(),
                )),
                kept_reason: None,
            })
            .expect("channel send");
        app.drain_events();

        assert_eq!(
            app.status.tone(),
            crate::statusline::StatusTone::Info,
            "tone should remain Info",
        );
        assert!(
            app.status.text().contains("Deleted project"),
            "the project-deletion message must not be clobbered, got: {}",
            app.status.text(),
        );
    }

    /// When the session is already gone AND the status line shows a Busy
    /// message from an *unrelated* operation (push, pull, etc.), the worker
    /// completion should not clobber it: the message text doesn't match
    /// ours, even though the tone is also Busy.
    #[test]
    fn worktree_remove_completed_does_not_clobber_unrelated_busy() {
        let project_dir = tempdir().expect("project tempdir");
        let worktree_dir = tempdir().expect("worktree tempdir");
        let worktree_path = worktree_dir.path().to_string_lossy().to_string();

        let s1 = make_session("s1", "claude", &worktree_path);
        let project = make_project_at("project-1", "claude", &project_dir.path().to_string_lossy());
        let mut app = test_app_with_sessions(vec![s1], vec![project]);

        let op = app.build_delete_status_op(
            "s1",
            "Removing worktree for agent \"branch-s1\"\u{2026}".to_string(),
        );
        app.pending_delete_ops.insert("s1".to_string(), op);
        app.engine.pending_deletions.insert("s1".to_string());
        app.engine.sessions.retain(|s| s.id != "s1");

        // An unrelated operation set its own Busy message.
        app.set_busy("Pushing to remote\u{2026}");

        app.engine
            .worker_tx
            .send(WorkerEvent::WorktreeRemoveCompleted {
                session_id: "s1".to_string(),
                result: Ok(dux_core::engine::RemovedBranches::Deleted(
                    dux_core::git::RemoveResult::default(),
                )),
                kept_reason: None,
            })
            .expect("channel send");
        app.drain_events();

        assert_eq!(
            app.status.tone(),
            crate::statusline::StatusTone::Busy,
            "tone should remain Busy from the push",
        );
        assert_eq!(
            app.status.message(),
            "Pushing to remote\u{2026}",
            "the push message must not be clobbered, got: {}",
            app.status.message(),
        );
    }

    /// A project delete goes ahead while one of its agents' worktree removals
    /// is already running: the cascade no longer removes anything on the UI
    /// thread, so there is nothing to race, and that removal is left to finish
    /// and report on its own rather than run a second time.
    #[test]
    fn delete_selected_project_goes_ahead_past_a_pending_agent_delete() {
        let project_dir = tempdir().expect("project tempdir");
        let worktree_dir = tempdir().expect("worktree tempdir");
        let worktree_path = worktree_dir.path().to_string_lossy().to_string();

        let mut s1 = make_session("s1", "claude", &worktree_path);
        s1.status = SessionStatus::Active;
        let project = make_project_at("project-1", "claude", &project_dir.path().to_string_lossy());
        let mut app = test_app_with_sessions(vec![s1], vec![project]);

        // Simulate an async delete in-flight for this session.
        app.engine.pending_deletions.insert("s1".to_string());

        // Select the agent, so the command acts on its project.
        app.selected_left = app
            .left_items()
            .iter()
            .position(|item| matches!(item, LeftItem::Session(_)))
            .expect("the agent row");

        app.delete_selected_project()
            .expect("open the confirmation");
        wait_for_the_delete_plan(&mut app);
        // The engine's guard answers the confirmed delete.
        app.resolve_confirm_delete_project(ConfirmAnswer::Confirm);
        drain_until(&mut app, "the project to be looked at", |app| {
            app.engine.projects.is_empty()
        });
        assert!(
            app.engine.sessions.iter().all(|s| s.id != "s1"),
            "the agent's record goes with the project",
        );
        assert!(
            app.engine.projects.iter().all(|p| p.id != "project-1"),
            "the project is deleted",
        );
        assert!(
            app.engine.pending_deletions.contains("s1"),
            "the removal already running is left to finish",
        );
    }

    #[test]
    fn delete_selected_project_blocked_when_a_tab_is_launching() {
        let project_dir = tempdir().expect("project tempdir");
        let worktree_dir = tempdir().expect("worktree tempdir");
        let worktree_path = worktree_dir.path().to_string_lossy().to_string();

        let mut s1 = make_session("s1", "claude", &worktree_path);
        s1.status = SessionStatus::Active;
        let project = make_project_at("project-1", "claude", &project_dir.path().to_string_lossy());
        let mut app = test_app_with_sessions(vec![s1], vec![project]);

        // A tab of this project's session has a launch in flight (session-slot tab id ==
        // session id). Deleting the project must be refused up front, not silently
        // skip this session and then falsely claim success.
        app.engine
            .mark_in_flight(dux_core::engine::InFlightKey::AgentLaunch(TabId::new(
                "s1-slot",
            )));
        // Select the agent, so the command acts on its project.
        app.selected_left = app
            .left_items()
            .iter()
            .position(|item| matches!(item, LeftItem::Session(_)))
            .expect("the agent row");

        app.delete_selected_project()
            .expect("open the confirmation");
        wait_for_the_delete_plan(&mut app);
        // The engine's guard answers the confirmed delete.
        app.resolve_confirm_delete_project(ConfirmAnswer::Confirm);

        assert!(
            app.engine.sessions.iter().any(|s| s.id == "s1"),
            "session must not be removed while a tab is launching",
        );
        assert!(
            app.engine.projects.iter().any(|p| p.id == "project-1"),
            "project must not be removed while a tab is launching",
        );
        assert_eq!(app.status.tone(), crate::statusline::StatusTone::Error);
    }

    /// When the worker fails to delete a worktree, the error message should
    /// include the agent label so the user knows which one failed.
    #[test]
    fn worktree_remove_failure_identifies_agent() {
        let project_dir = tempdir().expect("project tempdir");
        let worktree_dir = tempdir().expect("worktree tempdir");
        let worktree_path = worktree_dir.path().to_string_lossy().to_string();

        let s1 = make_session("s1", "claude", &worktree_path);
        let project = make_project_at("project-1", "claude", &project_dir.path().to_string_lossy());
        let mut app = test_app_with_sessions(vec![s1], vec![project]);

        let op = app.build_delete_status_op(
            "s1",
            "Removing worktree for agent \"branch-s1\"\u{2026}".to_string(),
        );
        app.apply_reaction(dux_core::engine::EventReaction::Status(op.pending_status()));
        app.pending_delete_ops.insert("s1".to_string(), op);
        app.engine.pending_deletions.insert("s1".to_string());

        app.engine
            .worker_tx
            .send(WorkerEvent::WorktreeRemoveCompleted {
                session_id: "s1".to_string(),
                result: Err("fatal: not a git repository".into()),
                kept_reason: None,
            })
            .expect("channel send");
        app.drain_events();

        let msg = app.status.text();
        assert!(
            msg.contains("branch-s1"),
            "error should include the agent's branch name, got: {msg}",
        );
        assert!(
            msg.contains("not a git repository"),
            "error should include the git error, got: {msg}",
        );
    }

    /// The two finals a removal that something else was writing into can end
    /// with reach the status line whole: the folder git could not finish (what
    /// is left and how to finish) and the worktree kept because something dux
    /// started would not die (which processes, and what to do).
    #[test]
    fn a_half_finished_or_refused_removal_says_how_to_finish_on_the_status_line() {
        let leftover = dux_core::git::LeftoverWorktreeFolder {
            path: std::path::PathBuf::from("/work/wt-feat"),
            leftovers: vec![".astro/collections".to_string()],
            more: 0,
            git_error: "error: failed to delete '/work/wt-feat': Directory not empty".to_string(),
            kept_branches: vec![dux_core::git::KeptBranch {
                name: "feat".to_string(),
                oid: Some("abc".to_string()),
                provenance: None,
            }],
            gone_branches: Vec::new(),
            unchecked_branches: Vec::new(),
            in_manager: true,
        }
        .to_string();
        let survivors = dux_core::engine::survivors_kept_worktree_message(
            "/work/wt-feat",
            &[dux_core::process_sessions::ProcRow {
                pid: 4242,
                ppid: Some(1),
                sid: Some(4000),
                start_time: 0,
                name: "node".to_string(),
                exited: false,
            }],
        );
        for (message, needles) in [
            (
                leftover,
                &[
                    "kept writing into /work/wt-feat (.astro/collections)",
                    "Stop it, then delete the folder from the project's worktree manager.",
                    "Branch feat was kept because the folder is still on disk",
                ][..],
            ),
            (
                survivors,
                &[
                    "/work/wt-feat was kept, untouched",
                    "node (pid 4242)",
                    "would not stop, even after SIGKILL",
                    "remove the worktree from the worktree manager",
                ][..],
            ),
        ] {
            let project_dir = tempdir().expect("project tempdir");
            let worktree_dir = tempdir().expect("worktree tempdir");
            let s1 = make_session("s1", "claude", &worktree_dir.path().to_string_lossy());
            let project =
                make_project_at("project-1", "claude", &project_dir.path().to_string_lossy());
            let mut app = test_app_with_sessions(vec![s1], vec![project]);
            let op = app.build_delete_status_op(
                "s1",
                "Removing worktree for agent \"branch-s1\"\u{2026}".to_string(),
            );
            app.apply_reaction(dux_core::engine::EventReaction::Status(op.pending_status()));
            app.pending_delete_ops.insert("s1".to_string(), op);
            app.engine.pending_deletions.insert("s1".to_string());

            app.engine
                .worker_tx
                .send(WorkerEvent::WorktreeRemoveCompleted {
                    session_id: "s1".to_string(),
                    result: Err(message.into()),
                    kept_reason: None,
                })
                .expect("channel send");
            app.drain_events();

            let line = app.status.text();
            assert_eq!(app.status.tone(), crate::statusline::StatusTone::Error);
            assert!(line.starts_with("Worktree delete failed for "), "{line}");
            for needle in needles {
                assert!(line.contains(needle), "missing {needle:?} in: {line}");
            }
        }
    }

    /// The async success path (session still present at completion) resolves the
    /// keyed delete op rather than letting `apply_finish_delete_session_outcome`
    /// author the line, and both say what the one core formatter says.
    #[test]
    fn async_delete_success_resolves_op_with_exact_wording() {
        for (branch, expected) in [
            (
                dux_core::git::BranchDeletion::Deleted,
                "Deleted claude agent \"branch-s1\" from project \"demo\", removed its \
                 worktree and deleted its branch \"branch-s1\".",
            ),
            (
                dux_core::git::BranchDeletion::AlreadyGone,
                "Deleted claude agent \"branch-s1\" from project \"demo\" and removed its \
                 worktree. Its branch \"branch-s1\" was already gone.",
            ),
        ] {
            let s1 = make_session("s1", "claude", "/tmp/wt");
            let project = make_project("project-1", "claude");
            let mut app = test_app_with_sessions(vec![s1], vec![project]);

            let op = app.build_delete_status_op(
                "s1",
                "Removing worktree for agent \"branch-s1\"\u{2026}".to_string(),
            );
            app.apply_reaction(dux_core::engine::EventReaction::Status(op.pending_status()));
            app.pending_delete_ops.insert("s1".to_string(), op);
            app.engine.pending_deletions.insert("s1".to_string());

            app.engine
                .worker_tx
                .send(WorkerEvent::WorktreeRemoveCompleted {
                    session_id: "s1".to_string(),
                    result: Ok(dux_core::engine::RemovedBranches::Deleted(
                        dux_core::git::RemoveResult {
                            branch: branch.clone(),
                            initial_branch: None,
                        },
                    )),
                    kept_reason: None,
                })
                .expect("channel send");
            app.drain_events();

            assert_eq!(app.status.message(), expected, "branch outcome {branch:?}");
            assert!(
                !app.engine.sessions.iter().any(|s| s.id == "s1"),
                "session should be cleaned up after async success",
            );
            assert!(
                app.pending_delete_ops.is_empty(),
                "the op must be consumed on resolution",
            );
        }
    }

    /// Deleting an agent must leave no activity, input or pointer entry behind
    /// for ANY of its tabs, not just its first one. Those maps are keyed by tab
    /// id, so an extra tab's entries live under an id the session id never
    /// names; a surviving entry would let a later tab reusing the id read as
    /// working or typing before it had emitted a byte. This pins the whole
    /// delete path rather than one clearing site, so it stays true wherever the
    /// clearing lives.
    #[test]
    fn deleting_an_agent_clears_the_activity_maps_for_every_tab() {
        use dux_core::engine::WorktreeRemoval;
        let session = make_session("s1", "claude", "/tmp/wt");
        let project = make_project("project-1", "claude");
        let mut app = test_app_with_sessions(vec![session], vec![project]);
        app.engine.agent_tabs.insert(
            TabId::new("tab-9"),
            dux_core::model::AgentTab {
                id: "tab-9".to_string(),
                session_id: "s1".to_string(),
                provider: dux_core::model::ProviderKind::new("codex"),
                sort_order: 1,
                created_at: Utc::now(),
            },
        );
        let now = std::time::Instant::now();
        for id in ["s1-slot", "tab-9"] {
            app.engine.pty_activity.insert(id.to_string(), now);
            app.engine.pty_input.insert(id.to_string(), now);
            app.engine.pty_pointer.insert(
                id.to_string(),
                dux_core::engine::PointerStamp {
                    at: now,
                    window: std::time::Duration::from_secs(1),
                },
            );
        }
        app.finish_delete_session(
            "s1",
            WorktreeRemoval::PreservedOrphan,
            DeleteReport::Announce,
        )
        .expect("delete");
        for id in ["s1-slot", "tab-9"] {
            assert!(!app.engine.pty_activity.contains_key(id), "activity {id}");
            assert!(!app.engine.pty_input.contains_key(id), "input {id}");
            assert!(!app.engine.pty_pointer.contains_key(id), "pointer {id}");
        }
    }

    #[test]
    fn finish_delete_messages_match_each_removal_variant() {
        use dux_core::engine::{FinishDeleteSessionOutcome, WorktreeRemoval};

        let cases = [
            (
                WorktreeRemoval::SkippedForSiblings,
                "Deleted claude agent \"branch-s1\" from project \"demo\". Its worktree was \
                 kept even though you asked for it to go, because other agents still use it.",
            ),
            (
                WorktreeRemoval::PreservedShared,
                "Deleted claude agent \"branch-s1\" from project \"demo\". Its worktree was \
                 kept because other agents share it.",
            ),
            (
                WorktreeRemoval::PreservedOrphan,
                "Deleted claude agent \"branch-s1\" from project \"demo\". Its worktree was \
                 left on disk at \"/tmp/wt\"; remove it yourself if you no longer need it.",
            ),
            (
                WorktreeRemoval::Performed {
                    branches: dux_core::engine::RemovedBranches::Deleted(
                        dux_core::git::RemoveResult {
                            branch: dux_core::git::BranchDeletion::AlreadyGone,
                            initial_branch: None,
                        },
                    ),
                },
                "Deleted claude agent \"branch-s1\" from project \"demo\" and removed its \
                 worktree. Its branch \"branch-s1\" was already gone.",
            ),
            (
                WorktreeRemoval::Performed {
                    branches: dux_core::engine::RemovedBranches::Deleted(
                        dux_core::git::RemoveResult::default(),
                    ),
                },
                "Deleted claude agent \"branch-s1\" from project \"demo\", removed its \
                 worktree and deleted its branch \"branch-s1\".",
            ),
        ];

        for (removal, expected) in cases {
            let session = make_session("s1", "claude", "/tmp/wt");
            let project = make_project("project-1", "claude");
            let mut app = test_app_with_sessions(vec![session.clone()], vec![project.clone()]);
            let outcome = FinishDeleteSessionOutcome {
                session,
                project: Some(project),
                other_sessions_on_worktree: matches!(
                    removal,
                    WorktreeRemoval::SkippedForSiblings | WorktreeRemoval::PreservedShared
                ),
                project_still_has_sessions: false,
            };
            app.apply_finish_delete_session_outcome(
                "s1",
                outcome,
                &removal.clone(),
                DeleteReport::Announce,
            );
            assert_eq!(app.status.message(), expected, "variant {removal:?}");
        }
    }

    /// A drifted agent loses TWO branches, so the status line must name the
    /// second one. Saying only "with branch <current>" is not a lie by itself,
    /// but it leaves the user unaware that their original branch is gone.
    #[test]
    fn delete_status_names_the_branch_the_agent_was_born_on_when_it_drifted() {
        let mut session = make_session("s1", "claude", "/tmp/wt");
        session
            .workspace
            .as_managed_mut()
            .expect("managed test session")
            .initial_branch = "born-here".to_string();
        let project = make_project("project-1", "claude");
        let mut app = test_app_with_sessions(vec![session.clone()], vec![project.clone()]);
        let outcome = FinishDeleteSessionOutcome {
            session,
            project: Some(project),
            other_sessions_on_worktree: false,
            project_still_has_sessions: false,
        };

        app.apply_finish_delete_session_outcome(
            "s1",
            outcome,
            &WorktreeRemoval::Performed {
                branches: dux_core::engine::RemovedBranches::Deleted(dux_core::git::RemoveResult {
                    branch: dux_core::git::BranchDeletion::Deleted,
                    initial_branch: Some(dux_core::git::BranchDeletion::Deleted),
                }),
            },
            DeleteReport::Announce,
        );

        assert_eq!(
            app.status.message(),
            "Deleted claude agent \"branch-s1\" from project \"demo\", removed its worktree \
             and deleted its branch \"branch-s1\". Its original branch \"born-here\" was \
             deleted too."
        );
    }

    /// The keep path on the TUI status line: nothing was deleted, so the line
    /// must not claim a deletion. It names the kept branches, why each stayed,
    /// and the manual way to remove one.
    #[test]
    fn delete_status_says_which_branches_were_kept_and_why() {
        let mut session = make_session("s1", "claude", "/tmp/wt");
        session
            .workspace
            .as_managed_mut()
            .expect("managed test session")
            .initial_branch = "develop".to_string();
        session
            .workspace
            .as_managed_mut()
            .expect("managed test session")
            .branch_provenance = dux_core::model::BranchProvenance::AttachedExisting;
        let project = make_project("project-1", "claude");
        let mut app = test_app_with_sessions(vec![session.clone()], vec![project.clone()]);
        let outcome = FinishDeleteSessionOutcome {
            session,
            project: Some(project),
            other_sessions_on_worktree: false,
            project_still_has_sessions: false,
        };

        app.apply_finish_delete_session_outcome(
            "s1",
            outcome,
            &WorktreeRemoval::Performed {
                branches: dux_core::engine::RemovedBranches::Kept(
                    dux_core::model::BranchKeptReason::NotDuxs(
                        dux_core::model::BranchProvenance::AttachedExisting,
                    ),
                ),
            },
            DeleteReport::Announce,
        );

        assert_eq!(
            app.status.message(),
            "Deleted claude agent \"branch-s1\" from project \"demo\" and removed its \
             worktree. Its branch \"branch-s1\" was created inside this agent's worktree and \
             was kept, and its branch \"develop\" existed before this agent and was kept. \
             Delete either yourself with git branch -D 'branch-s1' or git branch -D \
             'develop' if you no longer need them."
        );
    }

    /// The same wording arrives through the ASYNC path, whose resolver captured
    /// the session's facts at dispatch time.
    #[test]
    fn the_async_delete_op_reports_kept_branches_too() {
        let mut session = make_session("s1", "claude", "/tmp/wt");
        session
            .workspace
            .as_managed_mut()
            .expect("managed test session")
            .branch_provenance = dux_core::model::BranchProvenance::Adopted;
        let project = make_project("project-1", "claude");
        let app = test_app_with_sessions(vec![session], vec![project]);

        let op = app.build_delete_status_op("s1", "Removing worktree\u{2026}".to_string());
        let reaction = op
            .resolve(&TuiDeleteOutcome::SucceededPresent {
                branches: dux_core::engine::RemovedBranches::Kept(
                    dux_core::model::BranchKeptReason::NotDuxs(
                        dux_core::model::BranchProvenance::Adopted,
                    ),
                ),
            })
            .into_reaction();
        let dux_core::engine::EventReaction::Status(status) = reaction else {
            panic!("the op must resolve to a status");
        };
        assert_eq!(
            status.message,
            "Deleted claude agent \"branch-s1\" from project \"demo\" and removed its \
             worktree. Its branch \"branch-s1\" came with the worktree this agent adopted and \
             was kept. Delete it yourself with git branch -D 'branch-s1' if you no longer \
             need it."
        );
    }

    #[test]
    fn kill_runtime_targets_agent_clears_in_flight_launch_key() {
        // The Agent branch of `kill_runtime_targets` must route through the
        // shared `clear_tab_runtime`: a hand-rolled clear that misses the
        // in-flight `AgentLaunch` key leaves a stale marker that makes a later
        // `DispatchAgentLaunch` report "already launching" forever.
        let session = make_session("s1", "claude", "/tmp/wt");
        let project = make_project("project-1", "claude");
        let mut app = test_app_with_sessions(vec![session], vec![project]);
        mark_active(&mut app, "s1");
        app.engine
            .mark_in_flight(dux_core::engine::InFlightKey::AgentLaunch(TabId::new(
                "s1-slot",
            )));

        let (killed_agents, _killed_terminals, _already_gone) =
            app.kill_runtime_targets(&[RuntimeTargetId::Agent("s1".to_string())]);

        assert_eq!(killed_agents, 1);
        assert!(
            !app.engine.providers.contains_key(TabIdRef::new("s1-slot")),
            "provider must be dropped"
        );
        assert!(
            !app.engine
                .is_in_flight(&dux_core::engine::InFlightKey::AgentLaunch(TabId::new(
                    "s1-slot"
                ))),
            "killing the agent must clear its in-flight AgentLaunch key"
        );
    }

    #[test]
    fn kill_runtime_targets_tab_clears_in_flight_launch_key() {
        // The same routing as the Agent branch above, for an extra tab.
        let session = make_session("s1", "claude", "/tmp/wt");
        let project = make_project("project-1", "claude");
        let mut app = test_app_with_sessions(vec![session], vec![project]);
        let tab = dux_core::model::AgentTab {
            id: "tab-1".to_string(),
            session_id: "s1".to_string(),
            provider: ProviderKind::from_str("codex"),
            sort_order: 0,
            created_at: Utc::now(),
        };
        app.engine
            .agent_tabs
            .insert(TabId::new(tab.id.clone()), tab);
        mark_active(&mut app, "tab-1");
        app.engine
            .mark_in_flight(dux_core::engine::InFlightKey::AgentLaunch(TabId::new(
                "tab-1",
            )));

        let (killed_agents, _killed_terminals, _already_gone) =
            app.kill_runtime_targets(&[RuntimeTargetId::Tab("tab-1".to_string())]);

        assert_eq!(killed_agents, 1);
        assert!(
            !app.engine.providers.contains_key(TabIdRef::new("tab-1")),
            "provider must be dropped"
        );
        assert!(
            !app.engine
                .is_in_flight(&dux_core::engine::InFlightKey::AgentLaunch(TabId::new(
                    "tab-1"
                ))),
            "killing the tab must clear its in-flight AgentLaunch key"
        );
    }

    #[test]
    fn force_reconnect_agent_clears_in_flight_launch_key() {
        // `force_reconnect_agent` must route through the shared
        // `clear_tab_runtime`: a hand-rolled clear that misses the in-flight
        // `AgentLaunch` key leaves a stale marker, so the relaunch dispatch is
        // refused with "already launching".
        let mut session = make_session("s1", "claude", "");
        let wt = tempdir().expect("worktree tempdir");
        session
            .workspace
            .as_managed_mut()
            .expect("managed test session")
            .worktree_path = wt.path().to_string_lossy().to_string();
        let project = make_project("project-1", "claude");
        let mut app = test_app_with_sessions(vec![session], vec![project]);
        app.rebuild_left_items();
        app.selected_left = 1;
        app.engine
            .mark_in_flight(dux_core::engine::InFlightKey::AgentLaunch(TabId::new(
                "s1-slot",
            )));

        // Refused, naming who, while a browser that was looking at the agent
        // has just lost its connection.
        crate::app::test_support::lost_while_looking_from_a_browser(&app, "s1-slot", "s1");
        app.force_reconnect_agent().expect("force reconnect");
        assert!(
            app.status.message().contains("10.0.0.7"),
            "{}",
            app.status.message()
        );
        crate::app::test_support::sign_out_the_browser(&app);

        app.force_reconnect_agent().expect("force reconnect");

        assert!(
            app.status.message().contains("Starting fresh agent"),
            "force reconnect should have dispatched instead of refusing as \
             already-launching: {}",
            app.status.message()
        );
    }

    // ---- terminal rows under each sort mode ------------------------------------
    //
    // A standalone terminal is a row of the agents list and sorts with the agents
    // under every mode; these pin the terminal rows' relative order.

    /// Insert a standalone terminal with fully controlled sort keys. Spawns a
    /// cheap throwaway PTY (`echo`) for `client`; the list never reads it.
    fn insert_test_terminal(
        app: &mut App,
        id: &str,
        sort_order: u64,
        created_at: chrono::DateTime<Utc>,
        label: &str,
        foreground_cmd: Option<&str>,
    ) {
        let client =
            crate::pty::PtyClient::spawn("echo", &[], std::path::Path::new("/tmp"), 24, 80, 1000)
                .expect("spawn echo for test terminal");
        app.engine.companion_terminals.insert(
            id.to_string(),
            CompanionTerminal {
                owner: TerminalOwner::Standalone,
                label: label.to_string(),
                foreground_cmd: foreground_cmd.map(std::string::ToString::to_string),
                client,
                sort_order,
                created_at,
            },
        );
    }

    fn app_with_one_session() -> App {
        let session = make_session("s1", "claude", "/tmp/wt/a");
        let project = make_project("project-1", "claude");
        test_app_with_sessions(vec![session], vec![project])
    }

    /// The terminal rows of the agents list, top to bottom.
    fn terminal_order(app: &mut App) -> Vec<String> {
        app.rebuild_left_items();
        app.left_rows
            .iter()
            .filter_map(|row| match row {
                crate::app::LeftRow::Terminal(id) => Some(id.clone()),
                crate::app::LeftRow::Agent(_) | crate::app::LeftRow::InactiveToggle => None,
            })
            .collect()
    }

    /// The whole centre pane becomes the terminal, which is the big and
    /// unmistakable change a confirmation is not owed for.
    #[test]
    fn opening_an_existing_terminal_announces_nothing() {
        let mut app = app_with_one_session();
        insert_test_terminal(&mut app, "term-a", 0, Utc::now(), "Terminal 1", None);
        let before = app.status.most_recent_tui().map(|(_, text)| text);

        app.rebuild_left_items();
        app.reselect_left_terminal("term-a");
        app.open_selected_terminal_row();

        assert_eq!(app.active_terminal_id.as_deref(), Some("term-a"));
        assert_eq!(
            app.status.most_recent_tui().map(|(_, text)| text),
            before,
            "opening a terminal announced itself"
        );
    }

    /// The other route onto an existing terminal, from the selected agent
    /// rather than a terminal row, is quiet for the same reason.
    #[test]
    fn reopening_an_agents_first_terminal_announces_nothing() {
        let mut app = app_with_one_session();
        insert_test_terminal(&mut app, "term-a", 0, Utc::now(), "Terminal 1", None);
        app.engine
            .companion_terminals
            .get_mut("term-a")
            .expect("inserted")
            .owner = TerminalOwner::Session("s1".to_string());
        let before = app.status.most_recent_tui().map(|(_, text)| text);

        app.selected_left = app
            .left_items()
            .iter()
            .position(|item| matches!(item, LeftItem::Session(_)))
            .expect("the seeded agent's row");
        app.show_or_open_first_terminal();

        assert_eq!(app.active_terminal_id.as_deref(), Some("term-a"));
        assert_eq!(
            app.status.most_recent_tui().map(|(_, text)| text),
            before,
            "reopening the agent's terminal announced itself"
        );
    }

    /// The themes are read on a worker: the picker is not up when the
    /// command returns, only a busy, and opens with every theme already read,
    /// so a preview needs no file.
    #[test]
    fn the_theme_picker_opens_once_its_themes_are_read() {
        let mut app = app_with_one_session();
        app.open_change_theme_prompt();
        assert!(matches!(app.prompt, PromptState::None));
        assert_eq!(app.status.tone(), crate::statusline::StatusTone::Busy);

        crate::app::test_support::finish_ui_jobs(&mut app);

        let PromptState::ChangeTheme(prompt) = &app.prompt else {
            panic!("expected the picker, got {:?}", app.prompt);
        };
        let previews = app.theme_previews.as_ref().expect("read");
        assert!(
            prompt
                .options
                .iter()
                .all(|option| previews.loaded.contains_key(&option.id))
        );
    }

    /// The picker's sentence names the keys the user bound to saving and to
    /// going back, so a rebind is the key it tells them to press.
    #[test]
    fn the_theme_picker_sentence_names_the_bound_keys() {
        let mut keys = crate::config::KeysConfig::default();
        keys.bindings
            .insert("confirm".to_string(), vec!["ctrl-s".to_string()]);
        keys.bindings
            .insert("close_overlay".to_string(), vec!["ctrl-r".to_string()]);
        let mut app = crate::app::test_support::test_app(RuntimeBindings::from_keys_config(&keys));
        app.show_change_theme_prompt(
            vec![crate::theme::ThemeListing {
                id: "dux_dark".to_string(),
                display_name: "dux dark".to_string(),
                source: dux_core::theme::ThemeSource::Bundled,
            }],
            std::collections::HashMap::new(),
        );
        assert_eq!(
            app.status.text(),
            "Themes preview live as you move. Ctrl-s saves the choice; Ctrl-r reverts to the previous theme."
        );
    }

    /// Every colour on screen changes, which is the biggest visible change dux
    /// makes, so the theme swap says nothing.
    #[test]
    fn changing_the_theme_announces_nothing() {
        let mut app = app_with_one_session();
        let options = crate::theme::discover_available(&app.engine.paths);
        let current = app.engine.config.ui.theme.clone();
        let Some(target) = options.iter().position(|t| t.id != current) else {
            return;
        };
        let before = app.status.most_recent_tui().map(|(_, text)| text);
        // The themes the picker read when it opened.
        app.theme_previews = Some(crate::app::ThemePreviews {
            loaded: options
                .iter()
                .map(|option| {
                    let theme = crate::theme::load(&option.id, &app.engine.paths)
                        .map_err(|err| format!("{err:#}"));
                    (option.id.clone(), theme)
                })
                .collect(),
            original: app.theme,
        });

        app.prompt = PromptState::ChangeTheme(ChangeThemePrompt {
            options,
            selected: target,
            current,
        });
        app.apply_change_theme();

        assert_eq!(
            app.status.most_recent_tui().map(|(_, text)| text),
            before,
            "the theme change announced itself"
        );
    }

    #[test]
    fn terminal_rows_in_manual_order_follow_sort_order() {
        let mut app = app_with_one_session();
        app.engine.config.ui.agent_sort = "manual".to_string();
        let now = Utc::now();
        // Insert out of order; sort_order is the sole tiebreaker.
        insert_test_terminal(&mut app, "term-c", 2, now, "zzz", None);
        insert_test_terminal(&mut app, "term-a", 0, now, "mmm", None);
        insert_test_terminal(&mut app, "term-b", 1, now, "aaa", None);

        assert_eq!(terminal_order(&mut app), vec!["term-a", "term-b", "term-c"]);
    }

    #[test]
    fn terminal_rows_in_created_order_put_the_newest_first() {
        let mut app = app_with_one_session();
        app.engine.config.ui.agent_sort = "created".to_string();
        let t0 = Utc::now();
        insert_test_terminal(&mut app, "term-a", 0, t0, "a", None);
        insert_test_terminal(
            &mut app,
            "term-b",
            1,
            t0 + chrono::Duration::seconds(10),
            "b",
            None,
        );
        insert_test_terminal(
            &mut app,
            "term-c",
            2,
            t0 + chrono::Duration::seconds(20),
            "c",
            None,
        );

        assert_eq!(terminal_order(&mut app), vec!["term-c", "term-b", "term-a"]);
    }

    #[test]
    fn terminal_rows_in_updated_order_follow_recent_pty_activity() {
        let mut app = app_with_one_session();
        app.engine.config.ui.agent_sort = "updated".to_string();
        let now = Utc::now();
        // Identical created_at so ONLY pty_activity distinguishes them.
        insert_test_terminal(&mut app, "term-a", 0, now, "a", None);
        insert_test_terminal(&mut app, "term-b", 1, now, "b", None);
        insert_test_terminal(&mut app, "term-c", 2, now, "c", None);

        // term-b activity is the most recent (smallest elapsed), term-a the oldest.
        app.engine.pty_activity.insert(
            "term-a".to_string(),
            std::time::Instant::now()
                .checked_sub(std::time::Duration::from_secs(30))
                .expect("the monotonic clock reads past the offset a test steps back"),
        );
        app.engine.pty_activity.insert(
            "term-c".to_string(),
            std::time::Instant::now()
                .checked_sub(std::time::Duration::from_secs(15))
                .expect("the monotonic clock reads past the offset a test steps back"),
        );
        app.engine
            .pty_activity
            .insert("term-b".to_string(), std::time::Instant::now());

        assert_eq!(terminal_order(&mut app), vec!["term-b", "term-c", "term-a"]);
    }

    #[test]
    fn terminal_rows_sort_by_the_name_they_were_opened_with_and_reverse() {
        let mut app = app_with_one_session();
        let now = Utc::now();
        // The foreground programs sort the other way round, and the sort_order is
        // anti-alphabetical too: only the opened-with label can produce this
        // order, so a program renaming its window never moves the row.
        insert_test_terminal(&mut app, "term-zsh", 0, now, "zsh", Some("aaa"));
        insert_test_terminal(&mut app, "term-fish", 1, now, "fish", Some("mmm"));
        insert_test_terminal(&mut app, "term-bash", 2, now, "bash", Some("zzz"));

        app.engine.config.ui.agent_sort = "name".to_string();
        assert_eq!(
            terminal_order(&mut app),
            vec!["term-bash", "term-fish", "term-zsh"]
        );

        app.engine.config.ui.agent_sort = "name_desc".to_string();
        assert_eq!(
            terminal_order(&mut app),
            vec!["term-zsh", "term-fish", "term-bash"]
        );
    }

    #[test]
    fn terminal_rows_in_active_order_float_working_or_typing_to_the_top() {
        let mut app = app_with_one_session();
        app.engine.config.ui.agent_sort = "active".to_string();
        let now = Utc::now();
        insert_test_terminal(&mut app, "term-a", 0, now, "a", None);
        insert_test_terminal(&mut app, "term-b", 1, now, "b", None);
        insert_test_terminal(&mut app, "term-c", 2, now, "c", None);
        insert_test_terminal(&mut app, "term-d", 3, now, "d", None);

        // term-c is working (fresh pty_activity, no input); term-b is typing.
        app.engine
            .pty_activity
            .insert("term-c".to_string(), std::time::Instant::now());
        app.engine
            .pty_input
            .insert("term-b".to_string(), std::time::Instant::now());

        // Hot terminals float up keeping base sort_order order (b before c), then
        // the idle rest in base order (a, d).
        assert_eq!(
            terminal_order(&mut app),
            vec!["term-b", "term-c", "term-a", "term-d"]
        );
    }

    /// The TUI's ownership claim is armed on the request's OWN tab id, which is
    /// what makes a promoted slot claim the right PTY: after a promotion the
    /// agent's tab is `t2`, so reconnecting it must claim `t2` and nothing else.
    /// Claiming the session id (or the tab that just left the slot) would leave
    /// the terminal typing into a pty it does not hold.
    #[test]
    fn reconnecting_a_promoted_slot_claims_the_promoted_tabs_pty() {
        let worktree = tempdir().expect("worktree");
        let mut session = make_session("s1", "claude", worktree.path().to_str().unwrap());
        session.started_providers = vec!["claude".to_string(), "codex".to_string()];
        let mut app = test_app_with_sessions(vec![session.clone()], Vec::new());
        app.engine.session_store.create_session(&session).unwrap();
        let tab = dux_core::model::AgentTab {
            id: "t2".to_string(),
            session_id: "s1".to_string(),
            provider: ProviderKind::from_str("codex"),
            sort_order: 1,
            created_at: Utc::now(),
        };
        app.engine.session_store.insert_agent_tab(&tab).unwrap();
        app.engine
            .agent_tabs
            .insert(dux_core::ids::TabId::new("t2"), tab);
        app.engine.close_tab("s1", "s1-slot").expect("promotion");
        // The launch really is dispatched, so point the promoted tab's provider
        // at a command that exists and exits immediately rather than at whatever
        // codex CLI the developer's machine happens to have installed.
        if let Some(cmd) = app.engine.config.providers.commands.get_mut("codex") {
            cmd.command = "/bin/true".to_string();
            cmd.args = Vec::new();
        }

        app.dispatch_reconnect_plan(
            "s1",
            dux_core::engine::ReconnectMode::Normal,
            LaunchView::Minimized,
        )
        .expect("reconnect");

        assert!(
            app.tui_launched_ptys.contains("t2"),
            "the claim is armed on the promoted tab"
        );
        assert!(!app.tui_launched_ptys.contains("s1"));
        assert!(!app.tui_launched_ptys.contains("s1-slot"));
    }

    /// A new conversation the terminal UI starts is driven by it once its
    /// process lands, as every other start it makes.
    #[test]
    fn starting_a_new_conversation_arms_the_claim_on_its_tab() {
        let mut app =
            crate::app::test_support::test_app(crate::app::test_support::default_bindings());
        app.selected_left = 1;
        app.engine.sessions[0].provider = ProviderKind::from_str("copilot");
        app.engine.know_provider_cli_for_tests(
            "copilot",
            dux_core::known_cli::copilot::CLI,
            "1.0.127",
        );

        app.start_new_conversation_in_focused_tab();

        assert!(
            app.tui_launched_ptys.contains("session-1-slot"),
            "the claim is armed on the tab; status: {}",
            app.status.message()
        );
    }

    /// The refusal of a new conversation for a provider whose conversations dux
    /// does not keep names the provider as a chip.
    #[test]
    fn a_refused_new_conversation_names_the_provider_as_a_chip() {
        let mut app =
            crate::app::test_support::test_app(crate::app::test_support::default_bindings());
        app.selected_left = 1;
        app.engine.sessions[0].provider = ProviderKind::from_str("mycli");

        app.start_new_conversation_in_focused_tab();

        assert_eq!(app.status.tone(), dux_core::statusline::StatusTone::Error);
        assert!(
            status_chip_names(&app).contains(&"mycli".to_string()),
            "the provider must be a chip: {}",
            app.status.text()
        );
    }

    /// Activation routes a dormant tab by the slot resolver, not by whether the
    /// id has an extras row: a promoted slot is the agent's own tab, so it takes
    /// the reconnect path, and the extra-tab launch path refuses it outright.
    #[test]
    fn a_promoted_slot_is_not_activated_through_the_extra_tab_launch_path() {
        let worktree = tempdir().expect("worktree");
        let mut session = make_session("s1", "claude", worktree.path().to_str().unwrap());
        session.started_providers = vec!["codex".to_string()];
        let mut app = test_app_with_sessions(vec![session.clone()], Vec::new());
        app.engine.session_store.create_session(&session).unwrap();
        for (id, provider) in [("t2", "codex"), ("t3", "claude")] {
            let tab = dux_core::model::AgentTab {
                id: id.to_string(),
                session_id: "s1".to_string(),
                provider: ProviderKind::from_str(provider),
                sort_order: if id == "t2" { 1 } else { 2 },
                created_at: Utc::now(),
            };
            app.engine.session_store.insert_agent_tab(&tab).unwrap();
            app.engine
                .agent_tabs
                .insert(dux_core::ids::TabId::new(id), tab);
        }
        app.engine.close_tab("s1", "s1-slot").expect("promotion");

        assert!(
            app.engine.is_slot_tab_of(
                dux_core::ids::SessionIdRef::new("s1"),
                dux_core::ids::TabIdRef::new("t2")
            ),
            "the activate branch reads this, and it must say the promoted tab is the slot"
        );
        app.launch_focused_extra_tab("s1", "t2", LaunchView::Minimized);
        assert!(
            app.tui_launched_ptys.is_empty(),
            "the extra-tab launch path must not start the agent's own tab"
        );
    }

    // ── detach-agent (the palette's per-agent shutdown request) ──────

    /// With nothing selected the palette closed onto an unchanged screen, so
    /// the refusal has to say why in words.
    #[test]
    fn detach_agent_refuses_with_no_agent_selected() {
        let mut app = test_app_with_sessions(vec![], vec![make_project("p1", "claude")]);
        app.confirm_detach_selected_session();
        assert!(matches!(app.prompt, PromptState::None));
        assert!(
            app.status.text().contains("Select an agent first"),
            "status: {}",
            app.status.text()
        );
    }

    /// A dormant agent's row already looks exactly as it would after a
    /// successful detach or tab stop, so silence here is indistinguishable
    /// from a failure.
    #[test]
    fn detaching_or_stopping_a_tab_of_a_dormant_agent_says_so_without_a_dialog() {
        let session = make_session("s1", "claude", "/tmp/wt/a");
        let mut app = test_app_with_sessions(vec![session], vec![make_project("p1", "claude")]);
        app.selected_left = 1;
        app.confirm_detach_selected_session();
        assert!(
            matches!(app.prompt, PromptState::None),
            "nothing to confirm, so no dialog"
        );
        assert!(
            app.status
                .text()
                .contains("is not running, and its tabs no longer come back"),
            "status: {}",
            app.status.text()
        );

        app.stop_focused_tab_prompt();
        assert!(
            matches!(app.prompt, PromptState::None),
            "nothing to confirm, so no dialog"
        );
        assert_eq!(
            app.status.text(),
            "The Claude tab is not running. It stays stopped, and it does not come back when \
             dux starts again."
        );
    }

    /// Detaching an agent that no longer runs, as after a crash, stops it as
    /// the engine's own stop does: none of its tabs returns.
    #[test]
    fn detaching_an_agent_that_no_longer_runs_keeps_its_tabs_from_returning() {
        let mut session = make_session("s1", "claude", "/tmp/wt/a");
        session.desired_running = true;
        let mut app = test_app_with_sessions(vec![session], vec![make_project("p1", "claude")]);
        app.selected_left = 1;
        app.engine
            .tabs_wanted_running
            .insert(dux_core::ids::TabId::new("s1-slot"));

        app.confirm_detach_selected_session();
        assert!(matches!(app.prompt, PromptState::None));
        assert!(
            app.engine.tabs_wanted_running.is_empty(),
            "{:?}",
            app.engine.tabs_wanted_running
        );
        assert!(!app.engine.sessions[0].desired_running);
        assert!(
            app.status
                .text()
                .contains("no longer come back when dux starts again"),
            "status: {}",
            app.status.text()
        );
    }

    /// Detaching an agent whose start still waits for dux to learn its CLI
    /// cancels the start and says the agent was stopped before it started.
    #[test]
    fn detaching_an_agent_whose_start_waits_cancels_the_start() {
        let session = make_session("s1", "mine", "/tmp/wt/a");
        let mut app = test_app_with_sessions(vec![session], vec![make_project("p1", "claude")]);
        app.selected_left = 1;
        // Named like Copilot and not asked about yet; the look that would ask
        // is held, so nothing runs a real CLI.
        app.engine.config.providers.commands.insert(
            "mine".to_string(),
            dux_core::config::ProviderCommandConfig {
                command: "copilot".to_string(),
                ..Default::default()
            },
        );
        app.engine.mark_in_flight(InFlightKey::ProviderCommandCheck);
        let request = app.engine.build_agent_launch_request(
            app.engine.sessions[0].clone(),
            dux_core::model::ConversationStart::Resume,
            (24, 80),
            AgentLaunchKind::Reconnect {
                status_message: "Starting".into(),
            },
        );
        app.engine
            .apply(dux_core::engine::Command::DispatchAgentLaunch {
                request: Box::new(request),
            })
            .expect("dispatched");
        let slot = dux_core::ids::TabId::new("s1-slot");
        assert!(
            app.engine
                .is_in_flight(&InFlightKey::AgentLaunch(slot.clone())),
            "the start waits"
        );

        app.confirm_detach_selected_session();
        assert!(matches!(app.prompt, PromptState::None));
        assert!(
            !app.engine.is_in_flight(&InFlightKey::AgentLaunch(slot)),
            "the start was cancelled"
        );
        assert!(
            app.status
                .text()
                .contains("dux cancelled the start that was waiting"),
            "status: {}",
            app.status.text()
        );
    }

    /// The confirmation quotes the CONFIGURED wait, never a fixed number.
    #[test]
    fn detach_agent_confirms_first_and_quotes_the_configured_wait() {
        let session = make_session("s1", "claude", "/tmp/wt/a");
        let mut app = test_app_with_sessions(vec![session], vec![make_project("p1", "claude")]);
        app.selected_left = 1;
        app.engine.config.shutdown_timeout_seconds = 45;
        mark_active(&mut app, "s1");

        app.confirm_detach_selected_session();
        let PromptState::ConfirmDetachAgent {
            session_id,
            label,
            grace_seconds,
            live_tabs,
            focus,
            ..
        } = &app.prompt
        else {
            panic!("a live agent raises the confirmation");
        };
        assert_eq!(session_id, "s1");
        assert_eq!(*grace_seconds, 45);
        assert_eq!(
            *live_tabs, 1,
            "the engine's own live-PTY count, carried into the copy"
        );
        assert_eq!(*focus, ConfirmFocus::Cancel, "Cancel is the safe default");
        // The same sentence the browser's dialog renders.
        let body = dux_core::engine::detach_confirm_body(label, *grace_seconds, *live_tabs);
        assert!(body.contains("wait up to 45 seconds"), "body: {body}");
        assert!(
            body.contains("stays in the list as Detached"),
            "body: {body}"
        );
        assert!(
            !body.contains("stop together"),
            "one running tab needs no sentence about the others: {body}"
        );
        // Still a confirmation: nothing has been asked to stop yet.
        assert!(!app.engine.providers.is_empty());
    }

    /// The palette command moves the pin to the focused tab with no dialog,
    /// leaves focus where it was, confirms naming the tab, and says so when
    /// the tab already was first.
    #[test]
    fn make_first_tab_moves_the_pin_to_the_focused_tab_and_says_so() {
        let session = make_session("s1", "claude", "/tmp/wt/a");
        let mut app = test_app_with_sessions(vec![session], vec![make_project("p1", "claude")]);
        app.selected_left = 1;
        let stored = app.engine.sessions[0].clone();
        app.engine.session_store.create_session(&stored).unwrap();
        let tab = dux_core::model::AgentTab {
            id: "tab-2".to_string(),
            session_id: "s1".to_string(),
            provider: ProviderKind::new("codex"),
            sort_order: 1,
            created_at: chrono::Utc::now(),
        };
        app.engine.session_store.insert_agent_tab(&tab).unwrap();
        app.engine.agent_tabs.insert(TabId::new("tab-2"), tab);
        app.set_focused_tab("s1", "tab-2");

        app.execute_command("make-first-tab").unwrap();

        assert!(
            matches!(app.prompt, PromptState::None),
            "nothing to confirm"
        );
        assert_eq!(app.engine.sessions[0].slot_tab_id().as_str(), "tab-2");
        assert_eq!(app.engine.sessions[0].provider.as_str(), "codex");
        assert_eq!(app.focused_tab_id("s1"), "tab-2");
        assert!(
            app.status
                .text()
                .starts_with("The Codex tab is the first tab of "),
            "{}",
            app.status.text()
        );

        app.execute_command("make-first-tab").unwrap();
        assert!(
            app.status.text().ends_with(", so nothing changed."),
            "{}",
            app.status.text()
        );
    }

    /// Cancelling abandons, exactly as Escape does, and touches nothing. A
    /// tab stop confirms first too, and confirming it ends that tab's process
    /// through the engine and keeps the tab.
    #[test]
    fn detach_or_stop_cancel_leaves_the_agent_running_and_a_confirmed_stop_keeps_the_tab() {
        let session = make_session("s1", "claude", "/tmp/wt/a");
        let mut app = test_app_with_sessions(vec![session], vec![make_project("p1", "claude")]);
        app.selected_left = 1;
        mark_active(&mut app, "s1");
        app.confirm_detach_selected_session();

        app.resolve_confirm_detach_agent(ConfirmAnswer::Cancel);
        assert!(matches!(app.prompt, PromptState::None));
        assert!(!app.engine.providers.is_empty(), "nothing was stopped");
        assert!(app.engine.pending_detachments.is_empty());

        app.stop_focused_tab_prompt();
        let PromptState::ConfirmStopTab {
            session_id,
            provider_label,
            last_running,
            focus,
            ..
        } = &app.prompt
        else {
            panic!("a running tab raises the confirmation");
        };
        assert_eq!(session_id, "s1");
        assert_eq!(provider_label, "Claude");
        assert!(*last_running, "it is the agent's only running tab");
        assert_eq!(*focus, ConfirmFocus::Cancel, "Cancel is the safe default");
        app.resolve_confirm_stop_tab(ConfirmAnswer::Cancel);
        assert!(matches!(app.prompt, PromptState::None));
        assert!(!app.engine.providers.is_empty(), "nothing was stopped");

        // Refused while a browser that was looking at the tab has just lost
        // its connection: the dialog stays open
        // naming who, with focus back on Cancel, and the tab keeps running.
        crate::app::test_support::lost_while_looking_from_a_browser(&app, "s1-slot", "s1");
        app.stop_focused_tab_prompt();
        app.resolve_confirm_stop_tab(ConfirmAnswer::Confirm);
        match &app.prompt {
            PromptState::ConfirmStopTab {
                attached, focus, ..
            } => {
                assert_eq!(attached.len(), 1);
                assert_eq!(attached[0].address.as_deref(), Some("10.0.0.7"));
                assert_eq!(*focus, ConfirmFocus::Cancel);
            }
            other => panic!("the stop dialog stays open, got {other:?}"),
        }
        assert!(!app.engine.providers.is_empty(), "nothing was stopped");

        // Confirming again stops it over them.
        app.resolve_confirm_stop_tab(ConfirmAnswer::Confirm);
        assert!(matches!(app.prompt, PromptState::None));
        assert!(app.engine.providers.is_empty(), "the tab's process ended");
        assert_eq!(app.engine.sessions[0].status, SessionStatus::Detached);
        assert!(
            app.status
                .text()
                .starts_with("Stopped the Claude tab. It was the agent's last running tab"),
            "{}",
            app.status.text()
        );
        let (_, _, status_text) = app
            .status
            .most_recent_tui_status()
            .expect("the stopped tab's status");
        let segments = status_text
            .segments()
            .expect("the status keeps its names as chips");
        assert!(
            segments.contains(&dux_core::prose::ProseSegment::Name {
                name: "Claude".to_string(),
                quoted: false,
            }),
            "the tab's provider must be a chip: {segments:?}"
        );
    }

    /// Hold agent `session_id` from another surface: a followed stop, as a
    /// browser or the command line would leave it, open as `op-held`.
    fn hold_agent_elsewhere(app: &mut App, session_id: &str) {
        app.engine
            .open_operation("op-held", dux_core::operations::OperationKind::AgentStop);
        app.engine
            .operations
            .admit(
                Some("op-held"),
                &[],
                &[dux_core::operations::Hold::exclusive(
                    dux_core::engine::InFlightKey::Agent(session_id.to_string()),
                )],
            )
            .unwrap();
    }

    fn release_agent_elsewhere(app: &mut App) {
        app.engine.operations.finish(
            "op-held",
            dux_core::statusline::StatusTone::Info,
            "",
            None,
            std::time::Instant::now(),
        );
    }

    /// Adding a tab or a terminal to an agent, or starting it, is refused,
    /// naming the operation, while another surface's change holds the agent.
    #[test]
    fn a_tab_a_terminal_or_a_start_is_refused_while_another_surface_holds_the_agent() {
        let session = make_session("s1", "claude", "/tmp/wt/a");
        let mut app = test_app_with_sessions(vec![session], vec![make_project("p1", "claude")]);
        app.selected_left = 1;
        hold_agent_elsewhere(&mut app, "s1");
        let tabs = app.engine.agent_tabs.len();
        let terminals = app.engine.companion_terminals.len();

        app.spawn_tab_with_provider("s1", ProviderKind::new("claude"));
        assert!(
            app.status.text().contains("op-held"),
            "{}",
            app.status.text()
        );
        assert_eq!(app.engine.agent_tabs.len(), tabs, "no tab was added");

        app.set_info("cleared");
        app.show_companion_terminal();
        assert!(
            app.status.text().contains("op-held"),
            "{}",
            app.status.text()
        );
        assert_eq!(
            app.engine.companion_terminals.len(),
            terminals,
            "no terminal was opened"
        );

        app.set_info("cleared");
        let request = app.agent_launch_request(
            app.engine.sessions[0].clone(),
            dux_core::model::ConversationStart::Fresh,
            AgentLaunchKind::Reconnect {
                status_message: "Starting".into(),
            },
        );
        assert!(!app.dispatch_agent_launch(request), "nothing launched");
        assert!(
            app.status.text().contains("op-held"),
            "{}",
            app.status.text()
        );
    }

    /// A tab a working-copy recreate is restarting is dormant while its old
    /// process shuts down, and it is the restart's to start: a start from here
    /// launches nothing, and the status line says why.
    #[test]
    fn a_start_is_refused_while_a_recreate_is_restarting_the_tab() {
        let session = make_session("s1", "claude", "/tmp/wt/a");
        // Its create recorded the worktree dux made, which a recreate puts back.
        let mut app =
            test_app_with_sessions(vec![session], vec![make_project("project-1", "claude")]);
        // In the app's own folder, whose removal waits for the recreate's git.
        let root = app.engine.paths.root.clone();
        app.engine.projects[0].path = root.join("project").to_string_lossy().into_owned();
        app.engine.sessions[0]
            .workspace
            .as_managed_mut()
            .expect("a managed agent")
            .worktree_path = root.join("wt").join("a").to_string_lossy().into_owned();
        app.engine
            .session_store
            .create_session(&app.engine.sessions[0])
            .expect("the agent saved");
        app.selected_left = 1;
        let cwd = tempfile::tempdir().expect("a directory for the stand-in process");
        app.engine
            .folder_repo_statuses
            .insert("s1".to_string(), dux_core::git::FolderRepoStatus::Missing);
        let slot = app.engine.sessions[0].slot_tab_id().to_owned();
        app.engine.providers.insert(
            slot.clone(),
            dux_core::pty::PtyClient::spawn_with_env("cat", &[], cwd.path(), 24, 80, 1000, &[])
                .expect("spawn"),
        );
        app.engine
            .begin_recreate_working_copy("s1", dux_core::engine::TabsAfterRecreate::Restart)
            .expect("the recreate starts");
        app.engine
            .process_worker_event(dux_core::worker::WorkerEvent::WorkingCopyRecreated {
                session_id: "s1".to_string(),
                finished: std::time::Instant::now(),
                identity: None,
                outcome: Ok(dux_core::working_copy::RecreatedBranch::CheckedOut),
            });
        assert!(!app.engine.providers.contains_key(slot.as_ref_id()));

        let request = app.agent_launch_request(
            app.engine.sessions[0].clone(),
            dux_core::model::ConversationStart::Resume,
            AgentLaunchKind::Reconnect {
                status_message: "Starting".into(),
            },
        );
        assert!(!app.dispatch_agent_launch(request), "nothing launched");
        assert!(
            app.status
                .text()
                .contains("is being restarted after its working copy was recreated"),
            "{}",
            app.status.text()
        );
        assert!(!app.engine.tab_is_live(slot.as_ref_id()));
    }

    /// Confirming reaches the shared engine teardown: the provider leaves for
    /// the terminating set (SIGTERM, not a drop), the row goes Detached at once,
    /// and a keyed spinner explains the wait until the reaper replaces it.
    #[test]
    fn detach_agent_confirm_asks_the_engine_and_raises_the_keyed_busy() {
        let session = make_session("s1", "claude", "/tmp/wt/a");
        let mut app = test_app_with_sessions(vec![session], vec![make_project("p1", "claude")]);
        app.selected_left = 1;
        mark_active(&mut app, "s1");

        // Refused, saying which operation, while another surface holds it.
        hold_agent_elsewhere(&mut app, "s1");
        app.confirm_detach_selected_session();
        app.resolve_confirm_detach_agent(ConfirmAnswer::Confirm);
        assert!(
            app.status.text().contains("op-held"),
            "{}",
            app.status.text()
        );
        assert!(!app.engine.providers.is_empty(), "nothing was stopped");
        release_agent_elsewhere(&mut app);

        // Refused while a browser that was looking at it has just lost its
        // connection: the dialog stays open naming
        // who, with focus back on Cancel, and nothing is stopped.
        crate::app::test_support::lost_while_looking_from_a_browser(&app, "s1-slot", "s1");
        app.confirm_detach_selected_session();
        app.resolve_confirm_detach_agent(ConfirmAnswer::Confirm);
        match &app.prompt {
            PromptState::ConfirmDetachAgent {
                attached, focus, ..
            } => {
                assert_eq!(attached.len(), 1);
                assert_eq!(attached[0].address.as_deref(), Some("10.0.0.7"));
                assert_eq!(*focus, ConfirmFocus::Cancel);
            }
            other => panic!("the detach dialog stays open, got {other:?}"),
        }
        assert!(!app.engine.providers.is_empty(), "nothing was stopped");

        // Confirming again goes ahead over them.
        app.resolve_confirm_detach_agent(ConfirmAnswer::Confirm);
        assert!(matches!(app.prompt, PromptState::None));
        assert!(
            app.engine.providers.is_empty(),
            "the provider left for the terminating set"
        );
        assert_eq!(app.engine.terminating_ptys.len(), 1);
        assert_eq!(app.engine.sessions[0].status, SessionStatus::Detached);
        assert!(!app.engine.sessions[0].desired_running);
        assert_eq!(
            app.engine.pending_detachments.len(),
            1,
            "one outcome is owed, and the reaper owes it"
        );
        assert_eq!(app.status.tone(), dux_core::statusline::StatusTone::Busy);
        assert!(
            app.status.text().contains("to shut down"),
            "status: {}",
            app.status.text()
        );

        // Nobody can attach to the agent while it is still shutting down, and
        // can once the stop's final lands.
        let late = || dux_core::attachments::Target {
            kind: dux_core::attachments::TargetKind::Tab,
            id: "s1-slot".to_string(),
            agent: Some("s1".to_string()),
        };
        assert!(
            app.engine
                .attachments
                .attach("late-tab", late(), None, None)
                .is_err(),
            "the stop is still running"
        );
        let key = app
            .status
            .snapshot()
            .into_iter()
            .find_map(|status| (status.tone == "busy").then_some(status.key).flatten())
            .expect("the stop's busy");
        app.apply_reaction(dux_core::engine::EventReaction::Status(
            dux_core::engine::StatusUpdate::keyed(
                key,
                dux_core::statusline::StatusTone::Info,
                "stopped",
            ),
        ));
        assert!(
            app.engine
                .attachments
                .attach("late-tab", late(), None, None)
                .is_ok()
        );
    }

    /// Put the sidebar cursor on the (only) agent row, so a project command acts
    /// on that agent's project.
    fn select_the_agent_row(app: &mut App) {
        app.rebuild_left_items();
        app.selected_left = app
            .left_items()
            .iter()
            .position(|item| matches!(item, LeftItem::Session(_)))
            .expect("an agent row");
    }

    /// Run a project palette command with no agent selected: the project list
    /// opens, and the highlighted project (the only one, in these journeys) is
    /// picked the way a person picks it.
    #[expect(
        clippy::panic_in_result_fn,
        reason = "a test helper: the wrong prompt must fail the test, not read as the command's own error"
    )]
    fn run_via_project_list(app: &mut App, command: &str) -> Result<()> {
        app.execute_command(command)?;
        assert!(
            matches!(app.prompt, PromptState::PickProject { .. }),
            "{command} with no agent selected opens the project list, got {:?}",
            app.prompt
        );
        app.handle_key(key(KeyCode::Enter, KeyModifiers::NONE))?;
        Ok(())
    }

    /// A real project (a clone added through the add-project flow) holding one
    /// real agent whose worktree exists on disk, the agent selected so the
    /// project-scoped palette commands act on its project.
    fn project_with_a_real_agent() -> (dux_core::test_scratch::ScratchDir, App, PathBuf) {
        let (root, _repo, mut app) = project_based_on_develop();
        let worktree = create_agent_worktree(&mut app);
        assert!(worktree.is_dir(), "the agent's worktree is on disk");
        select_the_agent_row(&mut app);
        (root, app, worktree)
    }

    /// The delete-project dialog counts each agent worktree's uncommitted
    /// files on a worker, saying it is still looking until the count lands.
    #[test]
    fn the_delete_project_dialog_counts_each_worktrees_uncommitted_files_on_a_worker() {
        let (_root, mut app, worktree) = project_with_a_real_agent();
        std::fs::write(worktree.join("NOTES.md"), "draft").unwrap();

        app.execute_command("delete-project")
            .expect("open the confirmation");
        let answers = |app: &App| match &app.prompt {
            PromptState::ConfirmDeleteProject { worktree_files, .. } => worktree_files
                .iter()
                .map(|entry| entry.answer.clone())
                .collect::<Vec<_>>(),
            other => panic!("expected the delete-project confirmation, got {other:?}"),
        };
        assert_eq!(
            answers(&app),
            Vec::<Option<dux_core::delete_agent_prose::UncommittedAnswer>>::new(),
            "no worktree is named before git has said which go"
        );
        wait_for_the_delete_plan(&mut app);
        assert_eq!(
            answers(&app),
            vec![None],
            "still looking once git has answered"
        );
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
        while answers(&app) == vec![None] && std::time::Instant::now() < deadline {
            std::thread::sleep(std::time::Duration::from_millis(20));
            app.drain_project_worktree_files();
        }
        assert_eq!(answers(&app), vec![Some(Ok(1))]);
    }

    /// The delete-project dialog asks what the Delete agent dialog asks before it counts an
    /// agent's uncommitted files: in a worktree dux cannot confirm it made, no git runs, so the
    /// file there is not counted, and the answer is the one the Delete agent dialog shows.
    #[test]
    fn the_delete_project_dialog_counts_nothing_in_a_worktree_dux_cannot_confirm() {
        let (_root, mut app, worktree) = project_with_a_real_agent();
        std::fs::write(worktree.join("NOTES.md"), "draft").unwrap();
        let agent = app.engine.sessions[0].clone();
        app.engine.replaced_worktrees.insert(agent.id.clone());

        app.execute_command("delete-project")
            .expect("open the confirmation");
        wait_for_the_delete_plan(&mut app);
        let answers = |app: &App| match &app.prompt {
            PromptState::ConfirmDeleteProject { worktree_files, .. } => worktree_files
                .iter()
                .map(|entry| entry.answer.clone())
                .collect::<Vec<_>>(),
            other => panic!("expected the delete-project confirmation, got {other:?}"),
        };
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
        while answers(&app) == vec![None] && std::time::Instant::now() < deadline {
            std::thread::sleep(std::time::Duration::from_millis(20));
            app.drain_project_worktree_files();
        }

        let unlooked = dux_core::delete_agent_prose::NotLooked {
            folder: dux_core::home_path::shorten_home(&PathBuf::from(agent.directory())),
            why: dux_core::delete_agent_prose::Unlooked::Replaced,
        };
        assert_eq!(
            answers(&app),
            vec![Some(Err(
                dux_core::delete_agent_prose::NotCounted::NotLooked(unlooked)
            ))]
        );
    }

    /// An agent worktree that holds another worktree no agent runs in, which
    /// only git knows, is kept by the delete: once git has been asked, the
    /// dialog says so and no longer counts its files as going.
    #[test]
    fn the_delete_project_dialog_asks_git_which_worktrees_hold_another() {
        let (_root, mut app, worktree) = project_with_a_real_agent();
        let repo = PathBuf::from(&app.engine.projects[0].path);
        let inner = worktree.join("inner");
        crate::app::test_support::run_git(
            &repo,
            &[
                "worktree",
                "add",
                "-q",
                "-b",
                "inner",
                inner.to_str().unwrap(),
            ],
        );

        app.execute_command("delete-project")
            .expect("open the confirmation");
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
        while app.project_delete_worktrees.is_none() {
            assert!(std::time::Instant::now() < deadline, "git never answered");
            std::thread::sleep(std::time::Duration::from_millis(20));
            app.drain_project_delete_worktrees();
        }

        app.drain_project_worktree_files();
        let PromptState::ConfirmDeleteProject {
            project_id,
            worktree_files,
            ..
        } = &app.prompt
        else {
            panic!(
                "expected the delete-project confirmation, got {:?}",
                app.prompt
            );
        };
        assert!(
            worktree_files.is_empty(),
            "no files are said to go: {worktree_files:?}"
        );
        let look = app.project_delete_look(project_id).expect("git answered");
        let kept: Vec<String> =
            dux_core::project_prose::delete_project_kept_entries(&look.worktrees)
                .iter()
                .map(Prose::plain)
                .collect();
        assert!(
            kept.iter()
                .any(|entry| entry.ends_with(", which holds another worktree")),
            "{kept:?}"
        );
    }

    /// The commits only the agent's branch holds go with it: the dialog
    /// counts them once git has answered, in the colour of what is lost.
    #[test]
    fn the_delete_project_dialog_counts_the_commits_the_agents_branch_loses() {
        let (_root, mut app, worktree) = project_with_a_real_agent();
        crate::app::test_support::run_git(
            &worktree,
            &[
                "-c",
                "user.name=t",
                "-c",
                "user.email=t@t",
                "commit",
                "-q",
                "--allow-empty",
                "-m",
                "only here",
            ],
        );

        app.execute_command("delete-project")
            .expect("open the confirmation");
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
        while app.project_delete_worktrees.is_none() {
            assert!(std::time::Instant::now() < deadline, "git never answered");
            std::thread::sleep(std::time::Duration::from_millis(20));
            app.drain_project_delete_worktrees();
        }

        let look = app.project_delete_worktrees.as_ref().expect("git answered");
        let counted: Vec<u32> = look
            .lost_commits
            .iter()
            .map(|agent| agent.lost.as_ref().expect("git counted").count)
            .collect();
        assert_eq!(counted, [1], "{look:?}");
        let buf = crate::app::test_support::render_at(&mut app, 120, 40);
        let shown = crate::app::test_support::screen(&buf);
        let row = (0..buf.area.height)
            .find(|&y| {
                (0..buf.area.width)
                    .map(|x| buf[(x, y)].symbol())
                    .collect::<String>()
                    .contains("1 commit in")
            })
            .unwrap_or_else(|| panic!("no commits line:\n{shown}"));
        let at = (0..buf.area.width)
            .find(|&x| buf[(x, row)].symbol() == "1" && buf[(x + 2, row)].symbol() == "c")
            .expect("on the row");
        assert_eq!(buf[(at, row)].fg, app.theme.button_danger_border, "{shown}");
    }

    /// Cancelling the dialog stops its counter on the next drain, so nothing
    /// is left counting the project's worktrees for a dialog that is gone.
    #[test]
    fn cancelling_the_delete_project_dialog_stops_its_counter() {
        let (_root, mut app, _worktree) = project_with_a_real_agent();
        app.execute_command("delete-project")
            .expect("open the confirmation");
        wait_for_the_delete_plan(&mut app);
        let cancelled = Arc::clone(
            &app.project_worktree_files
                .as_ref()
                .expect("the dialog starts a counter")
                .cancelled,
        );

        app.handle_key(key(KeyCode::Esc, KeyModifiers::NONE))
            .unwrap();
        app.drain_project_worktree_files();

        assert!(app.project_worktree_files.is_none());
        assert!(cancelled.load(std::sync::atomic::Ordering::Acquire));
    }

    /// A dropped counter starts no further count: the one in flight finishes
    /// and every worktree still queued behind it is left alone.
    #[test]
    fn a_dropped_project_worktree_counter_counts_nothing_more() {
        let counted = Arc::new(std::sync::Mutex::new(Vec::new()));
        let (release, gate) = std::sync::mpsc::channel::<()>();
        let gate = std::sync::Mutex::new(gate);
        let seen = Arc::clone(&counted);
        let job = spawn_project_worktree_counter("p", move |probe| {
            seen.lock().unwrap().push(PathBuf::from(&probe.worktree));
            let _ = gate.lock().unwrap().recv();
            Ok(0)
        });
        let app = test_app(default_bindings());
        let probe = app
            .engine
            .rename_pushed_probe("session-1")
            .expect("the test agent's worktree");
        for name in ["a", "b", "c"] {
            let probe = dux_core::engine::PushedProbe {
                worktree: format!("/wt/{name}"),
                ..probe.clone()
            };
            job.queue.send((name.to_string(), probe)).unwrap();
        }
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while counted.lock().unwrap().is_empty() {
            assert!(
                std::time::Instant::now() < deadline,
                "the first count starts"
            );
            std::thread::sleep(std::time::Duration::from_millis(10));
        }

        drop(job);
        release.send(()).unwrap();
        std::thread::sleep(std::time::Duration::from_millis(200));

        assert_eq!(*counted.lock().unwrap(), vec![PathBuf::from("/wt/a")]);
    }

    /// An agent that joins the project while the dialog is open gets a line
    /// and a count of its own, because Delete removes its worktree too, and
    /// one that leaves loses its line, as in the browser's dialog.
    #[test]
    fn the_delete_project_dialog_counts_an_agent_that_joins_while_it_is_open() {
        let (_root, mut app, worktree) = project_with_a_real_agent();
        std::fs::write(worktree.join("NOTES.md"), "draft").unwrap();
        app.execute_command("delete-project")
            .expect("open the confirmation");
        let lines = |app: &App| match &app.prompt {
            PromptState::ConfirmDeleteProject { worktree_files, .. } => worktree_files
                .iter()
                .map(|entry| (entry.session_id.clone(), entry.answer.clone()))
                .collect::<Vec<_>>(),
            other => panic!("expected the delete-project confirmation, got {other:?}"),
        };
        let first = app.engine.sessions[0].id.clone();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
        while lines(&app) != vec![(first.clone(), Some(Ok(1)))] {
            app.drain_project_delete_worktrees();
            assert!(std::time::Instant::now() < deadline, "{:?}", lines(&app));
            std::thread::sleep(std::time::Duration::from_millis(20));
            app.drain_project_worktree_files();
        }

        let mut joiner = app.engine.sessions[0].clone();
        joiner.id = "joined-while-open".to_string();
        app.engine.sessions.push(joiner);
        app.drain_project_worktree_files();
        wait_for_the_delete_plan(&mut app);
        assert_eq!(
            lines(&app),
            vec![
                (first.clone(), Some(Ok(1))),
                ("joined-while-open".to_string(), None),
            ],
            "the joiner is asked about, and the first answer is kept"
        );
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
        while lines(&app)[1].1.is_none() {
            assert!(std::time::Instant::now() < deadline, "{:?}", lines(&app));
            std::thread::sleep(std::time::Duration::from_millis(20));
            app.drain_project_worktree_files();
        }
        assert_eq!(lines(&app)[1].1, Some(Ok(1)));

        app.engine.sessions.retain(|s| s.id != first);
        app.drain_project_worktree_files();
        wait_for_the_delete_plan(&mut app);
        assert_eq!(
            lines(&app),
            vec![("joined-while-open".to_string(), Some(Ok(1)))]
        );
    }

    #[test]
    fn the_delete_project_command_asks_first_and_deletes_nothing() {
        let (_root, mut app, worktree) = project_with_a_real_agent();

        app.execute_command("delete-project")
            .expect("open the confirmation");

        match &app.prompt {
            PromptState::ConfirmDeleteProject {
                project_name,
                agent_count,
                focus,
                ..
            } => {
                assert_eq!(project_name, "repo");
                assert_eq!(*agent_count, 1);
                assert_eq!(*focus, ConfirmFocus::Cancel, "Cancel is the safe default");
            }
            other => panic!("expected the delete-project confirmation, got {other:?}"),
        }
        assert_eq!(app.engine.projects.len(), 1, "nothing is deleted yet");
        assert_eq!(app.engine.sessions.len(), 1, "nothing is deleted yet");
        assert!(worktree.is_dir(), "the worktree is untouched");
    }

    #[test]
    fn escape_cancels_the_project_delete_and_keeps_the_worktree() {
        let (_root, mut app, worktree) = project_with_a_real_agent();
        app.execute_command("delete-project")
            .expect("open the confirmation");

        app.handle_key(key(KeyCode::Esc, KeyModifiers::NONE))
            .unwrap();
        std::thread::sleep(std::time::Duration::from_millis(100));
        app.drain_events();

        assert!(matches!(app.prompt, PromptState::None));
        assert_eq!(app.engine.projects.len(), 1);
        assert_eq!(app.engine.sessions.len(), 1);
        assert!(worktree.is_dir(), "the worktree is still on disk");
        assert_eq!(
            app.status.text(),
            "Cancelled deleting project \"repo\". Nothing was deleted: its agent and its \
             worktree are still here."
        );
    }

    #[test]
    fn pressing_cancel_on_the_project_delete_deletes_nothing_either() {
        let (_root, mut app, worktree) = project_with_a_real_agent();
        app.execute_command("delete-project")
            .expect("open the confirmation");

        // Cancel has focus; activating it is the same answer as Escape.
        app.handle_key(key(KeyCode::Char(' '), KeyModifiers::NONE))
            .unwrap();
        std::thread::sleep(std::time::Duration::from_millis(100));
        app.drain_events();

        assert!(matches!(app.prompt, PromptState::None));
        assert_eq!(app.engine.projects.len(), 1);
        assert_eq!(app.engine.sessions.len(), 1);
        assert!(worktree.is_dir(), "the worktree is still on disk");
        assert!(
            app.status.text().starts_with("Cancelled deleting project"),
            "{}",
            app.status.text()
        );
    }

    #[test]
    fn confirming_the_project_delete_runs_the_cascade_and_removes_the_worktree() {
        let (_root, mut app, worktree) = project_with_a_real_agent();
        app.execute_command("delete-project")
            .expect("open the confirmation");
        let agent = app.engine.sessions[0].id.clone();
        let tab = app.engine.sessions[0].slot_tab_id().to_string();
        crate::app::test_support::lost_while_looking_from_a_browser(&app, &tab, &agent);
        wait_for_the_delete_plan(&mut app);

        // Move focus from Cancel to Delete, then press it: refused while a
        // browser that was looking at the agent has just lost its connection,
        // naming who, with focus back on Cancel.
        app.handle_key(key(KeyCode::Tab, KeyModifiers::NONE))
            .unwrap();
        app.handle_key(key(KeyCode::Enter, KeyModifiers::NONE))
            .unwrap();
        match &app.prompt {
            PromptState::ConfirmDeleteProject {
                attached, focus, ..
            } => {
                assert_eq!(attached.len(), 1);
                assert_eq!(*focus, ConfirmFocus::Cancel);
            }
            other => panic!("the delete dialog stays open naming who, got {other:?}"),
        }
        assert_eq!(app.engine.sessions.len(), 1, "nothing is deleted yet");

        // The override deletes it over them.
        app.handle_key(key(KeyCode::Tab, KeyModifiers::NONE))
            .unwrap();
        app.handle_key(key(KeyCode::Enter, KeyModifiers::NONE))
            .unwrap();

        assert!(matches!(app.prompt, PromptState::None));
        drain_until(&mut app, "the project to be looked at", |app| {
            app.engine.projects.is_empty()
        });
        assert!(app.engine.projects.is_empty(), "the project is gone");
        assert!(app.engine.sessions.is_empty(), "its agent is gone");
        assert!(
            app.engine.session_store.load_projects().unwrap().is_empty(),
            "the project record is gone"
        );
        wait_for_the_worktree_removal(&mut app, &worktree);
    }

    #[test]
    fn confirming_the_project_delete_after_the_project_is_gone_says_so() {
        let (_root, mut app, worktree) = project_with_a_real_agent();
        app.execute_command("delete-project")
            .expect("open the confirmation");
        // The project leaves behind the open dialog (the browser removed it).
        app.engine.projects.clear();

        app.resolve_confirm_delete_project(ConfirmAnswer::Confirm);

        assert!(matches!(app.prompt, PromptState::None));
        assert_eq!(app.engine.sessions.len(), 1, "nothing is cascaded");
        assert!(worktree.is_dir(), "the worktree is untouched");
        assert_eq!(
            app.status.text(),
            "Project \"repo\" is gone, so there was nothing to delete."
        );
    }

    /// Click the middle of `rect` the way a person does: press, then release.
    fn click(app: &mut App, rect: ratatui::layout::Rect) {
        use crossterm::event::{MouseButton, MouseEvent, MouseEventKind};
        let (column, row) = (rect.x + rect.width / 2, rect.y + rect.height / 2);
        for kind in [
            MouseEventKind::Down(MouseButton::Left),
            MouseEventKind::Up(MouseButton::Left),
        ] {
            app.handle_mouse(MouseEvent {
                kind,
                column,
                row,
                modifiers: KeyModifiers::NONE,
            });
        }
    }

    fn render_once(app: &mut App) {
        let mut terminal =
            ratatui::Terminal::new(ratatui::backend::TestBackend::new(120, 40)).expect("terminal");
        terminal.draw(|frame| app.render(frame)).expect("render");
    }

    #[test]
    fn clicking_the_project_delete_buttons_cancels_and_confirms() {
        let (_root, mut app, worktree) = project_with_a_real_agent();

        app.execute_command("delete-project")
            .expect("open the confirmation");
        render_once(&mut app);
        let OverlayMouseLayout::ConfirmDeleteProject { cancel_button, .. } =
            app.overlay_layout.active
        else {
            panic!("the dialog must publish its buttons for the mouse");
        };
        click(&mut app, cancel_button);
        assert!(matches!(app.prompt, PromptState::None));
        assert_eq!(app.engine.projects.len(), 1, "Cancel deletes nothing");
        assert!(worktree.is_dir());

        app.execute_command("delete-project")
            .expect("open the confirmation");
        wait_for_the_delete_plan(&mut app);
        render_once(&mut app);
        let OverlayMouseLayout::ConfirmDeleteProject { confirm_button, .. } =
            app.overlay_layout.active
        else {
            panic!("the dialog must publish its buttons for the mouse");
        };
        click(&mut app, confirm_button);
        drain_until(&mut app, "the project to be looked at", |app| {
            app.engine.projects.is_empty()
        });
        assert!(app.engine.projects.is_empty(), "Delete runs the cascade");
        wait_for_the_worktree_removal(&mut app, &worktree);
    }

    /// A second real agent in the first project, created the way the palette
    /// creates one, while whatever dialog is open stays open.
    fn add_second_agent(app: &mut App) {
        let project = app.engine.projects[0].clone();
        app.dispatch_create_agent_request(
            CreateAgentRequest::NewProject {
                project,
                custom_name: Some("agent-two".to_string()),
                use_existing_branch: false,
                pull_before_create: true,
                copy_uncommitted_changes: false,
                cloned: None,
            },
            "Creating an agent...".to_string(),
        )
        .expect("dispatch the create");
        drain_until(app, "the second agent", |app| {
            app.engine.sessions.len() == 2
        });
    }

    /// Every cell of one frame, row by row, as text.
    fn rendered_text(app: &mut App) -> String {
        let mut terminal =
            ratatui::Terminal::new(ratatui::backend::TestBackend::new(120, 40)).expect("terminal");
        terminal.draw(|frame| app.render(frame)).expect("render");
        let buffer = terminal.backend().buffer();
        (0..buffer.area.height)
            .map(|y| {
                (0..buffer.area.width)
                    .map(|x| buffer[(x, y)].symbol())
                    .collect::<String>()
            })
            .collect::<Vec<_>>()
            .join("\n")
    }

    /// The count is the one number the user agrees to, so it must be the
    /// project's count at the moment it is painted, not when the dialog opened.
    #[test]
    fn the_project_delete_dialog_counts_an_agent_added_while_it_is_open() {
        let (_root, mut app, _worktree) = project_with_a_real_agent();
        app.execute_command("delete-project")
            .expect("open the confirmation");
        wait_for_the_delete_plan(&mut app);
        assert!(rendered_text(&mut app).contains("its 1 agent,"));

        add_second_agent(&mut app);
        wait_for_the_delete_plan(&mut app);

        let text = rendered_text(&mut app);
        assert!(
            text.contains("its 2 agents,"),
            "the dialog must count the agent that arrived: {text}"
        );
        match &app.prompt {
            PromptState::ConfirmDeleteProject { agent_count, .. } => assert_eq!(*agent_count, 2),
            other => panic!("expected the delete-project confirmation, got {other:?}"),
        }
    }

    /// Consent was given for the agents the dialog showed. An agent that
    /// arrived after the last paint was never on screen, so the cascade must not
    /// take it on that consent: the dialog stays, Cancel regains focus, and the
    /// status line says why.
    #[test]
    fn confirming_after_the_project_gained_an_agent_deletes_nothing_and_asks_again() {
        let (_root, mut app, worktree) = project_with_a_real_agent();
        app.execute_command("delete-project")
            .expect("open the confirmation");
        wait_for_the_delete_plan(&mut app);
        rendered_text(&mut app);
        if let PromptState::ConfirmDeleteProject { focus, .. } = &mut app.prompt {
            *focus = ConfirmFocus::Confirm;
        }

        add_second_agent(&mut app);
        wait_for_the_delete_plan(&mut app);
        app.resolve_confirm_delete_project(ConfirmAnswer::Confirm);

        assert_eq!(app.engine.projects.len(), 1, "the project is kept");
        assert_eq!(app.engine.sessions.len(), 2, "no agent is deleted");
        assert!(worktree.is_dir(), "the first worktree is untouched");
        match &app.prompt {
            PromptState::ConfirmDeleteProject { focus, .. } => {
                assert_eq!(*focus, ConfirmFocus::Cancel, "Cancel regains focus");
            }
            other => panic!("the dialog must stay open to ask again, got {other:?}"),
        }
        assert_eq!(
            app.status.text(),
            "Project \"repo\" gained an agent while the dialog was open, so nothing was \
             deleted. It now has 2 agents; confirm again to delete them."
        );
        assert!(rendered_text(&mut app).contains("its 2 agents,"));

        // Asked again with the true count on screen, the answer stands.
        app.resolve_confirm_delete_project(ConfirmAnswer::Confirm);
        drain_until(&mut app, "the project to be looked at", |app| {
            app.engine.projects.is_empty()
        });
        assert!(app.engine.projects.is_empty(), "the second answer deletes");
    }

    #[test]
    fn confirming_an_orphan_removal_after_the_group_grew_asks_again() {
        let (_root, mut app, _worktree) = project_with_a_real_agent();
        app.engine.projects.clear();
        app.rebuild_left_items();
        app.selected_left = app
            .left_items()
            .iter()
            .position(|item| matches!(item, LeftItem::Session(_)))
            .expect("the orphaned agent's row");
        app.execute_command("remove-project")
            .expect("open the confirmation");
        rendered_text(&mut app);

        // A second record for the same missing project arrives behind the dialog.
        let mut extra = app.engine.sessions[0].clone();
        extra.id = "orphan-two".into();
        app.engine.sessions.push(extra);
        app.resolve_confirm_remove_project(ConfirmAnswer::Confirm);

        assert_eq!(app.engine.sessions.len(), 2, "no record is cleared");
        assert!(matches!(
            app.prompt,
            PromptState::ConfirmRemoveProject {
                focus: ConfirmFocus::Cancel,
                ..
            }
        ));
        assert!(
            app.status
                .text()
                .contains("gained an agent while the dialog was open"),
            "{}",
            app.status.text()
        );
    }

    /// A real project with no agents, which the project commands reach through
    /// the project list.
    fn agentless_project() -> (dux_core::test_scratch::ScratchDir, App) {
        let (root, _repo, app) = project_based_on_develop();
        (root, app)
    }

    #[test]
    fn the_remove_project_command_asks_first_and_removes_nothing() {
        let (_root, mut app) = agentless_project();

        run_via_project_list(&mut app, "remove-project").expect("open the confirmation");

        match &app.prompt {
            PromptState::ConfirmRemoveProject {
                project_name,
                agent_count,
                focus,
                ..
            } => {
                assert_eq!(project_name, "repo");
                assert_eq!(*agent_count, 0);
                assert_eq!(*focus, ConfirmFocus::Cancel, "Cancel is the safe default");
            }
            other => panic!("expected the remove-project confirmation, got {other:?}"),
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
        app.drain_events();
        assert_eq!(app.engine.projects.len(), 1, "nothing is removed yet");
        assert_eq!(app.engine.session_store.load_projects().unwrap().len(), 1);
    }

    #[test]
    fn escape_cancels_the_project_removal() {
        let (_root, mut app) = agentless_project();
        run_via_project_list(&mut app, "remove-project").expect("open the confirmation");

        app.handle_key(key(KeyCode::Esc, KeyModifiers::NONE))
            .unwrap();
        std::thread::sleep(std::time::Duration::from_millis(100));
        app.drain_events();

        assert!(matches!(app.prompt, PromptState::None));
        assert_eq!(app.engine.projects.len(), 1);
        assert_eq!(app.engine.session_store.load_projects().unwrap().len(), 1);
        assert_eq!(
            app.status.text(),
            "Cancelled removing project \"repo\". Nothing was removed."
        );
    }

    #[test]
    fn confirming_the_project_removal_removes_the_record_and_keeps_the_folder() {
        let (_root, mut app) = agentless_project();
        let folder = PathBuf::from(&app.engine.projects[0].path);
        let project = app.engine.projects[0].clone();
        app.show_project_terminal(&project);
        let terminal = app
            .engine
            .companion_terminals
            .keys()
            .next()
            .cloned()
            .expect("the project terminal");
        let watched = || dux_core::attachments::Target {
            kind: dux_core::attachments::TargetKind::Terminal,
            id: terminal.clone(),
            agent: None,
        };

        // Refused, naming who, while a browser that was looking at the
        // project's terminal has just lost its connection.
        app.engine.attachments.register(
            "browser-tab",
            dux_core::attachments::ConnectionFacts {
                surface: dux_core::attachments::Surface::Browser,
                device: Some("Firefox".to_string()),
                address: Some("10.0.0.7".parse().unwrap()),
                verified: false,
                events: true,
                browser: None,
            },
            None,
        );
        crate::app::test_support::lose_a_driver(&app, "browser-tab", watched());
        run_via_project_list(&mut app, "remove-project").expect("open the confirmation");
        app.handle_key(key(KeyCode::Tab, KeyModifiers::NONE))
            .unwrap();
        app.handle_key(key(KeyCode::Enter, KeyModifiers::NONE))
            .unwrap();
        match &app.prompt {
            PromptState::ConfirmRemoveProject {
                attached, focus, ..
            } => {
                assert_eq!(attached.len(), 1);
                assert_eq!(attached[0].address.as_deref(), Some("10.0.0.7"));
                assert_eq!(*focus, ConfirmFocus::Cancel);
            }
            other => panic!("the removal dialog stays open naming who, got {other:?}"),
        }
        assert_eq!(app.engine.projects.len(), 1);
        // A refusal leaves no operation behind it.
        assert!(app.pending_persist_ops.is_empty());
        assert_eq!(app.engine.live_status_keys.len(), 0);

        // The override goes ahead over them.
        app.handle_key(key(KeyCode::Tab, KeyModifiers::NONE))
            .unwrap();
        app.handle_key(key(KeyCode::Enter, KeyModifiers::NONE))
            .unwrap();
        // Nobody attaches to what the removal is ending until it has finished.
        assert!(
            app.engine
                .attachments
                .attach("late-tab", watched(), None, None)
                .is_err()
        );
        drain_until(&mut app, "the project to be removed", |app| {
            app.engine.projects.is_empty()
        });
        assert!(
            app.engine
                .attachments
                .attach("late-tab", watched(), None, None)
                .is_ok()
        );

        assert!(matches!(app.prompt, PromptState::None));
        assert_eq!(
            app.engine.session_store.load_projects().unwrap(),
            Vec::<dux_core::config::ProjectConfig>::new()
        );
        assert!(folder.is_dir(), "the source checkout stays on disk");
    }

    /// Hold a change to `project_id` that started elsewhere, so a project
    /// setting here is refused before anything runs.
    fn hold_project_setting_elsewhere(app: &mut App, project_id: &str) {
        app.engine
            .open_operation("op-held", dux_core::operations::OperationKind::SidebarSort);
        app.engine
            .operations
            .admit(
                Some("op-held"),
                &[],
                &[dux_core::operations::Hold::exclusive(
                    dux_core::engine::InFlightKey::ProjectEntry(project_id.to_string()),
                )],
            )
            .unwrap();
    }

    /// Hold `config.toml` and begin a followed save that holds the project's
    /// setting, so a change here is refused by a write still running.
    fn hold_project_write(
        app: &mut App,
        project_id: &str,
        subject: &str,
    ) -> dux_core::config_write::ConfigFileLock {
        app.engine
            .config_writer
            .set_eager_wait(Duration::from_millis(50));
        let held = dux_core::config_write::ConfigFileLock::acquire(&app.engine.paths.config_path)
            .expect("hold the write");
        let candidate = app.engine.config.clone();
        let pending = match app.engine.config_writer.save_eager(candidate.clone()) {
            Err(dux_core::config_queue::EagerSaveError::StillWriting(pending)) => pending,
            other => panic!("expected a save still running, got {other:?}"),
        };
        let holds = [dux_core::operations::Hold::exclusive(
            dux_core::engine::InFlightKey::ProjectEntry(project_id.to_string()),
        )];
        app.engine.follow_config_save(
            pending,
            subject,
            dux_core::engine::LateSaveFollowUp::Reload,
            candidate,
            &holds,
        );
        held
    }

    fn assert_no_refused_project_change_was_left_behind(app: &App) {
        assert!(app.pending_persist_ops.is_empty(), "no save is waiting");
        assert_eq!(app.engine.live_status_keys.len(), 0, "no busy is left");
    }

    #[test]
    fn a_refused_auto_reopen_toggle_leaves_no_operation_or_status_key() {
        let (_root, _repo, mut app) = project_based_on_develop();
        let project = app.engine.projects[0].clone();
        hold_project_setting_elsewhere(&mut app, &project.id);

        app.toggle_project_auto_reopen_agents_for(&project)
            .expect("the refusal is shown on the status line");

        assert_no_refused_project_change_was_left_behind(&app);
    }

    #[test]
    fn a_refused_startup_command_change_leaves_no_operation_or_status_key() {
        let (_root, _repo, mut app) = project_based_on_develop();
        let id = app.engine.projects[0].id.clone();
        open_from_actions(&mut app, &id, ProjectAction::StartupCommand);
        hold_project_setting_elsewhere(&mut app, &id);

        app.apply_configure_startup_command()
            .expect("the refusal is shown on the status line");

        assert_no_refused_project_change_was_left_behind(&app);
    }

    #[test]
    fn a_refused_project_environment_change_leaves_no_operation_or_status_key() {
        let (_root, _repo, mut app) = project_based_on_develop();
        let id = app.engine.projects[0].id.clone();
        open_from_actions(&mut app, &id, ProjectAction::Environment);
        hold_project_setting_elsewhere(&mut app, &id);

        app.apply_configure_project_env()
            .expect("the refusal is shown on the status line");

        assert_no_refused_project_change_was_left_behind(&app);
    }

    #[test]
    fn a_project_change_refused_by_a_write_names_what_is_still_being_written() {
        let (_root, _repo, mut app) = project_based_on_develop();
        let project = app.engine.projects[0].clone();
        let subject = "the startup setting for project \"repo\"";
        let held = hold_project_write(&mut app, &project.id, subject);

        app.toggle_project_auto_reopen_agents_for(&project)
            .expect("the refusal is shown on the status line");

        let status = app.status.text();
        assert!(!status.contains("operation "), "{status}");
        assert!(!status.contains("op-"), "{status}");
        assert!(status.contains(subject), "{status}");
        assert!(status.contains("status line"), "{status}");
        drop(held);
    }

    #[test]
    fn a_theme_refused_by_a_write_in_the_way_leaves_the_running_theme_on_screen() {
        use std::collections::HashMap;

        let mut app = app_with_one_session();
        let options = crate::theme::discover_available(&app.engine.paths);
        let current = app.engine.config.ui.theme.clone();
        let target = options.iter().position(|theme| theme.id != current).expect(
            "this test needs a second theme besides the one dux runs with, and this machine \
                 has none",
        );
        let loaded: HashMap<_, _> = options
            .iter()
            .map(|option| {
                let theme = crate::theme::load(&option.id, &app.engine.paths)
                    .map_err(|err| format!("{err:#}"));
                (option.id.clone(), theme)
            })
            .collect();
        let original = app.theme;
        let preview = *loaded
            .get(&options[target].id)
            .and_then(|theme| theme.as_ref().ok())
            .expect("the preview theme");
        app.theme_previews = Some(crate::app::ThemePreviews { loaded, original });
        app.theme = preview;

        app.engine
            .open_operation("op-held", dux_core::operations::OperationKind::SidebarSort);
        app.engine
            .operations
            .admit(
                Some("op-held"),
                &[],
                &[dux_core::operations::Hold::exclusive(
                    dux_core::engine::InFlightKey::ConfigSetting("ui.theme".to_string()),
                )],
            )
            .unwrap();

        app.prompt = PromptState::ChangeTheme(ChangeThemePrompt {
            options,
            selected: target,
            current,
        });
        app.apply_change_theme();

        assert_eq!(
            app.theme.app_bg, original.app_bg,
            "the screen keeps the theme dux runs with"
        );
        assert_eq!(app.theme.text_fg, original.text_fg);
    }

    #[test]
    fn removing_a_project_that_still_has_agents_is_refused_without_asking() {
        let (_root, mut app, worktree) = project_with_a_real_agent();

        app.execute_command("remove-project").expect("refuse");

        assert!(matches!(app.prompt, PromptState::None));
        assert_eq!(
            app.status.text(),
            "Delete all agents in this project first."
        );
        assert_eq!(app.engine.projects.len(), 1);
        assert!(worktree.is_dir());
    }

    #[test]
    fn removing_an_orphaned_group_asks_first_and_keeps_the_worktrees() {
        let (_root, mut app, worktree) = project_with_a_real_agent();
        // The project record goes, leaving its agent as an orphan.
        app.engine.projects.clear();
        app.rebuild_left_items();
        app.selected_left = app
            .left_items()
            .iter()
            .position(|item| matches!(item, LeftItem::Session(_)))
            .expect("the orphaned agent's row");

        app.execute_command("remove-project")
            .expect("open the confirmation");
        match &app.prompt {
            PromptState::ConfirmRemoveProject { agent_count, .. } => {
                assert_eq!(*agent_count, 1);
            }
            other => panic!("expected the remove-project confirmation, got {other:?}"),
        }
        assert_eq!(app.engine.sessions.len(), 1, "nothing is removed yet");

        app.resolve_confirm_remove_project(ConfirmAnswer::Confirm);

        assert!(app.engine.sessions.is_empty(), "the orphan record is gone");
        assert!(worktree.is_dir(), "its worktree stays on disk");
    }

    /// A clone of a bare local `origin` whose HEAD names `main`, checked out on
    /// `feature`, which carries one pushed commit `main` does not have. Returns
    /// the holder, the clone's path and that commit.
    fn clone_on_a_feature_branch() -> (dux_core::test_scratch::ScratchDir, PathBuf, String) {
        let root = dux_core::test_scratch::ScratchDir::new();
        let seed = root.path().join("seed");
        std::fs::create_dir_all(&seed).unwrap();
        crate::app::test_support::run_git_output(&seed, &["init", "-q", "-b", "main"]);
        crate::app::test_support::run_git_output(&seed, &["config", "user.email", "t@example.com"]);
        crate::app::test_support::run_git_output(&seed, &["config", "user.name", "Test"]);
        std::fs::write(seed.join("README.md"), "base\n").unwrap();
        crate::app::test_support::run_git_output(&seed, &["add", "README.md"]);
        crate::app::test_support::run_git_output(&seed, &["commit", "-q", "-m", "base"]);
        let origin = root.path().join("origin.git");
        crate::app::test_support::run_git_output(
            root.path(),
            &[
                "clone",
                "-q",
                "--bare",
                seed.to_string_lossy().as_ref(),
                origin.to_string_lossy().as_ref(),
            ],
        );
        let repo = root.path().join("repo");
        crate::app::test_support::run_git_output(
            root.path(),
            &[
                "clone",
                "-q",
                origin.to_string_lossy().as_ref(),
                repo.to_string_lossy().as_ref(),
            ],
        );
        crate::app::test_support::run_git_output(&repo, &["config", "user.email", "t@example.com"]);
        crate::app::test_support::run_git_output(&repo, &["config", "user.name", "Test"]);
        crate::app::test_support::run_git_output(&repo, &["switch", "-q", "-c", "feature"]);
        std::fs::write(repo.join("feature.txt"), "only on feature\n").unwrap();
        crate::app::test_support::run_git_output(&repo, &["add", "feature.txt"]);
        crate::app::test_support::run_git_output(&repo, &["commit", "-q", "-m", "feature work"]);
        crate::app::test_support::run_git_output(&repo, &["push", "-q", "-u", "origin", "feature"]);
        let commit = crate::app::test_support::run_git_output(&repo, &["rev-parse", "HEAD"]);
        (root, repo, commit)
    }

    /// An app whose default provider runs `cat`, the one stand-in: the agent
    /// CLI is the only part of the journey that cannot run here.
    fn journey_app() -> App {
        let mut app = test_app_with_sessions(Vec::new(), Vec::new());
        let provider = app.engine.config.default_provider();
        app.engine.config.providers.commands.insert(
            provider.as_str().to_string(),
            dux_core::config::ProviderCommandConfig {
                command: "cat".to_string(),
                args: vec![],
                resume_args: None,
                ..Default::default()
            },
        );
        app
    }

    fn key(code: KeyCode, modifiers: KeyModifiers) -> KeyEvent {
        KeyEvent::new(code, modifiers)
    }

    /// Answer the non-default-branch dialog the way a person does: move focus
    /// to the checkbox, set it, then press the confirm button.
    fn answer_branch_dialog(app: &mut App, checkout: dux_core::add_project_plan::DefaultCheckout) {
        let PromptState::ConfirmNonDefaultBranch {
            checkout_default, ..
        } = &app.prompt
        else {
            panic!(
                "expected the non-default-branch dialog, got {:?}",
                app.prompt
            );
        };
        let starts_checked = *checkout_default;
        // Cancel -> Add -> Checkbox.
        app.handle_key(key(KeyCode::Tab, KeyModifiers::NONE))
            .unwrap();
        app.handle_key(key(KeyCode::Tab, KeyModifiers::NONE))
            .unwrap();
        if starts_checked
            != (checkout == dux_core::add_project_plan::DefaultCheckout::CheckOutDefault)
        {
            app.handle_key(key(KeyCode::Char(' '), KeyModifiers::NONE))
                .unwrap();
        }
        // Checkbox -> Add.
        app.handle_key(key(KeyCode::Tab, KeyModifiers::SHIFT))
            .unwrap();
        app.handle_key(key(KeyCode::Enter, KeyModifiers::NONE))
            .unwrap();
        assert!(
            matches!(app.prompt, PromptState::None),
            "confirming closes the dialog, got {:?}",
            app.prompt
        );
    }

    fn drain_until(app: &mut App, what: &str, mut done: impl FnMut(&App) -> bool) {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
        while !done(app) {
            assert!(
                std::time::Instant::now() < deadline,
                "timed out waiting for {what}; status: {}",
                app.status.text()
            );
            app.drain_events();
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
    }

    /// Wait for git's answer about the open Delete Project dialog, which its
    /// confirm waits for.
    fn wait_for_the_delete_plan(app: &mut App) {
        drain_until(
            app,
            "git's answer about the project delete",
            |app| match &app.prompt {
                PromptState::ConfirmDeleteProject { project_id, .. } => {
                    app.project_delete_look(project_id).is_some()
                }
                _ => true,
            },
        );
    }

    /// Wait for the removal of an agent's worktree to end. It runs on a worker
    /// once the agent has exited: the folder goes first and the worker then
    /// deletes the agent's branch in the project's repository, so a test that
    /// ends at the folder lets its scratch directory be removed under the
    /// worker. The engine drops the agent from `pending_deletions` when the
    /// worker reports, and it has put it there before the folder can go.
    fn wait_for_the_worktree_removal(app: &mut App, worktree: &Path) {
        drain_until(app, "the worktree removal", |app| {
            !worktree.exists() && app.engine.pending_deletions.is_empty()
        });
    }

    /// Create an agent in the only project the way the new-agent flow does and
    /// return its worktree once it exists on disk.
    fn create_agent_worktree(app: &mut App) -> PathBuf {
        let project = app.engine.projects[0].clone();
        app.dispatch_create_agent_request(
            CreateAgentRequest::NewProject {
                project,
                custom_name: Some("agent-one".to_string()),
                use_existing_branch: false,
                pull_before_create: true,
                copy_uncommitted_changes: false,
                cloned: None,
            },
            "Creating an agent...".to_string(),
        )
        .expect("dispatch the create");
        drain_until(app, "the agent's worktree", |app| {
            app.engine.sessions.iter().any(|s| {
                s.managed_worktree()
                    .is_some_and(|p| Path::new(p).join(".git").exists())
            })
        });
        PathBuf::from(
            app.engine
                .sessions
                .iter()
                .find_map(|s| s.managed_worktree())
                .unwrap(),
        )
    }

    /// Drain the worker channel one event at a time until `done` holds,
    /// recording what the status line shows after every event, so a status that
    /// is set and replaced within one drain is still seen.
    fn drain_recording_statuses(
        app: &mut App,
        what: &str,
        mut done: impl FnMut(&App) -> bool,
    ) -> Vec<(StatusTone, String)> {
        fn record(app: &App, seen: &mut Vec<(StatusTone, String)>) {
            let now = (app.status.tone(), app.status.message());
            if !now.1.is_empty() && seen.last() != Some(&now) {
                seen.push(now);
            }
        }
        let mut seen = Vec::new();
        record(app, &mut seen);
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
        while !done(app) {
            assert!(
                std::time::Instant::now() < deadline,
                "timed out waiting for {what}; statuses so far: {seen:?}"
            );
            while let Ok(event) = app.engine.worker_rx.try_recv() {
                let reaction = app.engine.process_worker_event(event);
                app.apply_reaction(reaction);
                record(app, &mut seen);
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        seen
    }

    /// Create an agent called `name` in the only project the way a user does:
    /// the palette's New agent, the project row, the name prompt, Enter.
    fn create_agent_through_the_name_prompt(app: &mut App, name: &str) {
        run_via_project_list(app, "new-agent").expect("pick the project");
        drain_until(app, "the name prompt", |app| {
            matches!(app.prompt, PromptState::NameNewAgent { .. })
        });
        for c in name.chars() {
            app.handle_key(key(KeyCode::Char(c), KeyModifiers::NONE))
                .unwrap();
        }
        app.handle_key(key(KeyCode::Enter, KeyModifiers::NONE))
            .unwrap();
        assert!(
            matches!(app.prompt, PromptState::None),
            "Enter dispatches the create and closes the prompt, got {:?}",
            app.prompt
        );
        // Whether the name is taken is asked on a worker first.
        crate::app::test_support::finish_ui_jobs(app);
    }

    const CREATED_SENTENCE: &str = "Created claude agent \"agent-one\" in project \"repo\". The new worktree is ready in a fresh session.";

    /// Creating an agent on the terminal UI must say so for its whole life: a
    /// spinner the moment it is dispatched, the worker's progress while the
    /// worktree is made, and a sentence when it lands.
    #[test]
    fn creating_an_agent_shows_its_busy_progress_and_final_on_the_status_line() {
        let (_root, _repo, mut app) = project_based_on_develop();
        create_agent_through_the_name_prompt(&mut app, "agent-one");
        let seen = drain_recording_statuses(&mut app, "the agent", |app| {
            !app.engine
                .is_in_flight(&dux_core::engine::InFlightKey::CreateAgent)
        });
        assert!(
            seen.iter().any(|(tone, text)| *tone == StatusTone::Busy
                && text.starts_with("Creating a new agent worktree \"agent-one\"")),
            "the dispatch busy must reach the line: {seen:?}"
        );
        assert!(
            seen.iter().any(|(tone, text)| *tone == StatusTone::Busy
                && text.starts_with("Pulling latest changes")),
            "the worker's progress must reach the line: {seen:?}"
        );
        assert_eq!(
            seen.last(),
            Some(&(StatusTone::Info, CREATED_SENTENCE.to_string())),
            "the create must end on a sentence, not a blank line: {seen:?}"
        );
    }

    /// A fast create can finish inside one poll of the run loop, so one drain
    /// applies everything it posted and only what is left after that drain is
    /// drawn. The create's busy rides the worker channel too (the dispatch
    /// posts it there rather than setting it on the line), so it is among the
    /// events held here. Whatever the spinner managed to show, the line must
    /// end on the sentence, not blank.
    #[test]
    fn a_create_that_finishes_inside_one_drain_still_leaves_a_sentence() {
        let (_root, _repo, mut app) = project_based_on_develop();
        create_agent_through_the_name_prompt(&mut app, "agent-one");

        // Hold every event the create posts until it has posted its last, then
        // hand them all back for ONE drain, which is a create faster than a
        // frame.
        let mut held = Vec::new();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
        loop {
            assert!(
                std::time::Instant::now() < deadline,
                "timed out waiting for the create's worker"
            );
            match app.engine.worker_rx.try_recv() {
                Ok(event) => {
                    let last = matches!(
                        event,
                        WorkerEvent::AgentLaunchReady(_)
                            | WorkerEvent::AgentLaunchFailed(_)
                            | WorkerEvent::CreateAgentFailed { .. }
                    );
                    held.push(event);
                    if last {
                        break;
                    }
                }
                Err(_) => std::thread::sleep(std::time::Duration::from_millis(5)),
            }
        }
        for event in held {
            app.engine.worker_tx.send(event).unwrap();
        }
        app.drain_events();

        assert_eq!(app.engine.sessions.len(), 1, "the agent was created");
        assert_eq!(
            (app.status.tone(), app.status.message()),
            (StatusTone::Info, CREATED_SENTENCE.to_string()),
            "a create the line never got to show a spinner for must still say it happened"
        );
    }

    fn worktree_has_commit(worktree: &Path, commit: &str) -> bool {
        dux_core::test_git::fixture_git()
            .args(["merge-base", "--is-ancestor", commit, "HEAD"])
            .current_dir(worktree)
            .status()
            .unwrap()
            .success()
    }

    fn stored_project_base(app: &App) -> Option<String> {
        app.engine
            .session_store
            .load_projects()
            .unwrap()
            .into_iter()
            .next()
            .and_then(|p| p.leading_branch)
    }

    #[test]
    fn adding_with_the_box_unticked_branches_new_worktrees_from_the_current_branch() {
        let (_root, repo, feature_commit) = clone_on_a_feature_branch();
        let mut app = journey_app();

        app.add_project(repo.to_string_lossy().as_ref(), "repo".to_string());

        crate::app::test_support::finish_ui_jobs(&mut app);
        answer_branch_dialog(
            &mut app,
            dux_core::add_project_plan::DefaultCheckout::StayOnCurrent,
        );
        drain_until(&mut app, "the project", |app| {
            !app.engine.projects.is_empty() && stored_project_base(app).is_some()
        });

        assert_eq!(
            app.engine.projects[0].leading_branch.as_deref(),
            Some("feature")
        );
        assert_eq!(stored_project_base(&app).as_deref(), Some("feature"));
        let worktree = create_agent_worktree(&mut app);
        assert!(
            worktree_has_commit(&worktree, &feature_commit),
            "the dialog said new worktrees branch from \"feature\""
        );
        assert_eq!(
            crate::app::test_support::run_git_output(&repo, &["symbolic-ref", "--short", "HEAD"]),
            "feature",
            "the user's folder stays where it was"
        );
    }

    #[test]
    fn adding_with_the_box_ticked_branches_new_worktrees_from_the_default_branch() {
        let (_root, repo, feature_commit) = clone_on_a_feature_branch();
        let mut app = journey_app();

        app.add_project(repo.to_string_lossy().as_ref(), "repo".to_string());

        crate::app::test_support::finish_ui_jobs(&mut app);
        answer_branch_dialog(
            &mut app,
            dux_core::add_project_plan::DefaultCheckout::CheckOutDefault,
        );
        drain_until(&mut app, "the project", |app| {
            !app.engine.projects.is_empty() && stored_project_base(app).is_some()
        });

        assert_eq!(
            crate::app::test_support::run_git_output(&repo, &["symbolic-ref", "--short", "HEAD"]),
            "main"
        );
        assert_eq!(stored_project_base(&app).as_deref(), Some("main"));
        let worktree = create_agent_worktree(&mut app);
        assert!(
            !worktree_has_commit(&worktree, &feature_commit),
            "new worktrees branch from \"main\", which lacks the feature commit"
        );
    }

    /// A real project whose folder is on `develop` and whose recorded base is
    /// `develop` (added with the checkout box unticked). It has no agent, so a
    /// project command reaches it through the project list. origin's default
    /// is `main`.
    fn project_based_on_develop() -> (dux_core::test_scratch::ScratchDir, PathBuf, App) {
        let (root, repo, _) = clone_on_a_feature_branch();
        crate::app::test_support::run_git_output(&repo, &["switch", "-q", "-c", "develop"]);
        let mut app = journey_app();
        app.add_project(repo.to_string_lossy().as_ref(), "repo".to_string());
        crate::app::test_support::finish_ui_jobs(&mut app);
        answer_branch_dialog(
            &mut app,
            dux_core::add_project_plan::DefaultCheckout::StayOnCurrent,
        );
        drain_until(&mut app, "the project", |app| {
            !app.engine.projects.is_empty() && stored_project_base(app).is_some()
        });
        assert_eq!(stored_project_base(&app).as_deref(), Some("develop"));
        (root, repo, app)
    }

    fn folder_branch(repo: &Path) -> String {
        crate::app::test_support::run_git_output(repo, &["symbolic-ref", "--short", "HEAD"])
    }

    #[test]
    fn checking_out_the_default_branch_asks_before_anything_runs() {
        let (_root, repo, mut app) = project_based_on_develop();

        run_via_project_list(&mut app, "checkout-project-default-branch")
            .expect("open the confirmation");

        match &app.prompt {
            PromptState::ConfirmCheckoutDefaultBranch {
                project_name,
                stored_base,
                focus,
                ..
            } => {
                assert_eq!(project_name, "repo");
                assert_eq!(stored_base.as_deref(), Some("develop"));
                assert_eq!(*focus, ConfirmFocus::Cancel, "Cancel is the safe default");
            }
            other => panic!("expected the checkout confirmation, got {other:?}"),
        }
        assert!(
            app.pending_checkout_inspect_ops.is_empty(),
            "nothing may run until the user confirms"
        );
        assert_eq!(folder_branch(&repo), "develop");
    }

    #[test]
    fn escape_cancels_the_default_branch_checkout_and_says_nothing_changed() {
        let (_root, repo, mut app) = project_based_on_develop();
        run_via_project_list(&mut app, "checkout-project-default-branch")
            .expect("open the confirmation");

        app.handle_key(key(KeyCode::Esc, KeyModifiers::NONE))
            .unwrap();
        // Give a stray worker every chance to have run.
        std::thread::sleep(std::time::Duration::from_millis(100));
        app.drain_events();

        assert!(matches!(app.prompt, PromptState::None));
        assert!(app.pending_checkout_inspect_ops.is_empty());
        assert_eq!(folder_branch(&repo), "develop", "nothing was checked out");
        assert_eq!(stored_project_base(&app).as_deref(), Some("develop"));
        assert_eq!(
            app.engine.projects[0].leading_branch.as_deref(),
            Some("develop")
        );
        assert_eq!(
            app.status.text(),
            "Cancelled checking out the default branch for project \"repo\". Nothing was \
             checked out, and new worktrees still branch from \"develop\"."
        );
    }

    #[test]
    fn pressing_cancel_runs_nothing_either() {
        let (_root, repo, mut app) = project_based_on_develop();
        run_via_project_list(&mut app, "checkout-project-default-branch")
            .expect("open the confirmation");

        // Cancel has focus; activating it is the same answer as Escape.
        app.handle_key(key(KeyCode::Char(' '), KeyModifiers::NONE))
            .unwrap();
        std::thread::sleep(std::time::Duration::from_millis(100));
        app.drain_events();

        assert!(matches!(app.prompt, PromptState::None));
        assert!(app.pending_checkout_inspect_ops.is_empty());
        assert_eq!(folder_branch(&repo), "develop");
        assert_eq!(stored_project_base(&app).as_deref(), Some("develop"));
    }

    #[test]
    fn confirming_checks_out_the_default_and_makes_it_the_project_base() {
        let (_root, repo, mut app) = project_based_on_develop();
        run_via_project_list(&mut app, "checkout-project-default-branch")
            .expect("open the confirmation");

        // Move focus from Cancel to the confirm button, then press it.
        app.handle_key(key(KeyCode::Tab, KeyModifiers::NONE))
            .unwrap();
        app.handle_key(key(KeyCode::Enter, KeyModifiers::NONE))
            .unwrap();
        assert!(matches!(app.prompt, PromptState::None));
        drain_until(&mut app, "the base to move to main", |app| {
            stored_project_base(app).as_deref() == Some("main")
        });

        assert_eq!(folder_branch(&repo), "main");
        assert_eq!(
            app.engine.projects[0].leading_branch.as_deref(),
            Some("main")
        );
        assert_eq!(
            app.status.text(),
            "Checked out \"main\" for project \"repo\". New worktrees branch from \"main\" now."
        );
    }

    /// The cancel line names the base new worktrees branch from NOW, not the
    /// one captured when the dialog opened: the base can move underneath an
    /// open dialog (the browser checked out the default meanwhile).
    #[test]
    fn cancelling_names_the_base_as_it_is_when_the_dialog_closes() {
        let (_root, _repo, mut app) = project_based_on_develop();
        run_via_project_list(&mut app, "checkout-project-default-branch")
            .expect("open the confirmation");
        app.engine.projects[0].leading_branch = Some("main".to_string());

        app.handle_key(key(KeyCode::Esc, KeyModifiers::NONE))
            .unwrap();

        assert_eq!(
            app.status.text(),
            "Cancelled checking out the default branch for project \"repo\". Nothing was \
             checked out, and new worktrees still branch from \"main\"."
        );
    }

    /// A project removed while its dialog was open is said to be gone, rather
    /// than described by a base it no longer has.
    #[test]
    fn cancelling_after_the_project_is_gone_says_so() {
        let (_root, _repo, mut app) = project_based_on_develop();
        run_via_project_list(&mut app, "checkout-project-default-branch")
            .expect("open the confirmation");
        app.engine.projects.clear();

        app.handle_key(key(KeyCode::Esc, KeyModifiers::NONE))
            .unwrap();

        assert_eq!(
            app.status.text(),
            "Cancelled checking out the default branch for project \"repo\". The project has \
             been removed from dux since the dialog opened, so there is nothing to check out."
        );
    }

    /// One checkout per repository at a time, from either surface: a second
    /// confirmation while one runs is refused with an ordinary warning and
    /// starts nothing, and every ending hands the repository back.
    #[test]
    fn a_second_checkout_while_one_runs_is_refused_and_the_repository_is_released_after() {
        let (_root, repo, mut app) = project_based_on_develop();
        let project = app.engine.projects[0].clone();
        let folder = project.path.clone();

        app.dispatch_checkout_project_default_branch(project.clone());
        assert_eq!(app.pending_checkout_inspect_ops.len(), 1);
        app.dispatch_checkout_project_default_branch(project.clone());
        assert_eq!(
            app.pending_checkout_inspect_ops.len(),
            1,
            "the refusal must not start a second chain"
        );
        let (tone, message) = app.status.most_recent_tui().expect("the refusal");
        assert_eq!(tone, dux_core::statusline::StatusTone::Warning);
        assert_eq!(
            message,
            "dux is already checking out the default branch for project \"repo\". Wait for it \
             to finish; its result will say where the project's worktrees branch from."
        );

        // Ending one: the switch succeeded.
        drain_until(&mut app, "the base to move to main", |app| {
            stored_project_base(app).as_deref() == Some("main")
        });
        drain_until(&mut app, "the chain to finish", |app| {
            app.pending_checkout_inspect_ops.is_empty()
        });
        assert_eq!(
            app.engine.project_folder_action(&folder),
            None,
            "success releases it"
        );
        assert_eq!(folder_branch(&repo), "main");

        // Ending two: the folder is already on the default branch.
        app.dispatch_checkout_project_default_branch(project);
        assert_eq!(app.pending_checkout_inspect_ops.len(), 1, "accepted again");
        drain_until(&mut app, "the already-there answer", |app| {
            app.pending_checkout_inspect_ops.is_empty()
        });
        assert_eq!(
            app.engine.project_folder_action(&folder),
            None,
            "already being there releases it"
        );
    }

    // ── manage-projects: a project's action list ───────────────────────────

    /// Open `manage-projects` and pick the project whose id is `id` the way a
    /// person does: move down to it and press Enter.
    fn manage_project(app: &mut App, id: &str) {
        app.execute_command("manage-projects")
            .expect("open the project list");
        let row = match &app.prompt {
            PromptState::PickProject {
                intent,
                entries,
                list,
            } => {
                assert_eq!(*intent, ProjectChooserIntent::Manage);
                let visible = list.visible_indices(entries, pick_project_matches);
                visible
                    .iter()
                    .position(|index| entries[*index].id == id)
                    .unwrap_or_else(|| panic!("{id} is listed in {entries:?}"))
            }
            other => panic!("expected the project list, got {other:?}"),
        };
        for _ in 0..row {
            app.handle_key(key(KeyCode::Down, KeyModifiers::NONE))
                .unwrap();
        }
        app.handle_key(key(KeyCode::Enter, KeyModifiers::NONE))
            .unwrap();
        assert!(
            matches!(app.prompt, PromptState::ProjectActions(_)),
            "Enter on a project opens its actions, got {:?}",
            app.prompt
        );
    }

    /// Move the action list's cursor onto `action`'s row and press Enter.
    fn pick_project_action(app: &mut App, action: ProjectAction) {
        let (rows, selected) = match &app.prompt {
            PromptState::ProjectActions(prompt) => {
                (app.project_action_rows(&prompt.target), prompt.selected)
            }
            other => panic!("expected the action list, got {other:?}"),
        };
        let row = rows
            .iter()
            .position(|row| row.action == action)
            .unwrap_or_else(|| panic!("{action:?} is a row of {rows:?}"));
        for _ in 0..row.saturating_sub(selected) {
            app.handle_key(key(KeyCode::Down, KeyModifiers::NONE))
                .unwrap();
        }
        for _ in 0..selected.saturating_sub(row) {
            app.handle_key(key(KeyCode::Up, KeyModifiers::NONE))
                .unwrap();
        }
        app.handle_key(key(KeyCode::Enter, KeyModifiers::NONE))
            .unwrap();
    }

    #[test]
    fn managing_a_project_then_delete_asks_first_and_cancelling_returns_to_its_actions() {
        let (_root, mut app, worktree) = project_with_a_real_agent();
        let id = app.engine.projects[0].id.clone();

        manage_project(&mut app, &id);
        let text = rendered_text(&mut app);
        assert!(text.contains("Manage Project"), "{text}");
        assert!(text.contains("Delete project…"), "{text}");
        pick_project_action(&mut app, ProjectAction::Delete);

        match &app.prompt {
            PromptState::ConfirmDeleteProject {
                project_name,
                agent_count,
                focus,
                ..
            } => {
                assert_eq!(project_name, "repo");
                assert_eq!(*agent_count, 1);
                assert_eq!(*focus, ConfirmFocus::Cancel, "Cancel is the safe default");
            }
            other => panic!("expected the delete-project confirmation, got {other:?}"),
        }

        // Escape cancels, and the list the question came from comes back.
        app.handle_key(key(KeyCode::Esc, KeyModifiers::NONE))
            .unwrap();
        match &app.prompt {
            PromptState::ProjectActions(prompt) => {
                assert_eq!(
                    prompt.target,
                    ProjectActionsTarget::Project { id: id.clone() }
                );
                let rows = app.project_action_rows(&prompt.target);
                assert_eq!(
                    rows[prompt.selected].action,
                    ProjectAction::Delete,
                    "the cursor is still on the row that asked"
                );
            }
            other => panic!("cancelling returns to the action list, got {other:?}"),
        }
        assert_eq!(
            app.status.text(),
            "Cancelled deleting project \"repo\". Nothing was deleted: its agent and its \
             worktree are still here."
        );
        assert_eq!(app.engine.projects.len(), 1, "nothing is deleted");
        assert!(worktree.is_dir(), "the worktree is untouched");

        // The Cancel button is the same answer as Escape.
        pick_project_action(&mut app, ProjectAction::Delete);
        app.handle_key(key(KeyCode::Char(' '), KeyModifiers::NONE))
            .unwrap();
        assert!(matches!(app.prompt, PromptState::ProjectActions(_)));

        // Confirming runs the existing cascade and leaves nothing to go back to.
        pick_project_action(&mut app, ProjectAction::Delete);
        wait_for_the_delete_plan(&mut app);
        app.handle_key(key(KeyCode::Tab, KeyModifiers::NONE))
            .unwrap();
        app.handle_key(key(KeyCode::Enter, KeyModifiers::NONE))
            .unwrap();
        assert!(matches!(app.prompt, PromptState::None));
        drain_until(&mut app, "the project to be looked at", |app| {
            app.engine.projects.is_empty()
        });
        assert!(app.engine.projects.is_empty(), "the project is gone");
        wait_for_the_worktree_removal(&mut app, &worktree);
    }

    /// Every row of a project's action list runs its own flow, and runs it for
    /// the project the list was opened on, never for whatever agent happens to
    /// be selected.
    #[test]
    #[expect(
        clippy::too_many_lines,
        reason = "one scenario walked in order on one app, each step asserting on the state the previous step left"
    )]
    fn every_project_action_row_runs_its_flow_for_the_picked_project() {
        let (_root, _repo, mut app) = project_based_on_develop();
        // A project terminal is a plain PTY; `cat` stands in for the shell.
        app.engine.config.terminal.command = "cat".to_string();
        app.engine.config.terminal.args = Vec::new();
        let id = app.engine.projects[0].id.clone();

        let rows: Vec<ProjectAction> = app
            .project_action_rows(&ProjectActionsTarget::Project { id: id.clone() })
            .into_iter()
            .map(|row| row.action)
            .collect();
        let mut expected: Vec<ProjectAction> = ProjectAction::ROWS.to_vec();
        if !app.github_pr_agent_command_available() {
            // Where GitHub is unavailable the browser hides the row too.
            expected.retain(|action| *action != ProjectAction::NewAgentFromPr);
        }
        assert_eq!(rows, expected, "the rows follow the browser menu's order");

        for action in rows {
            manage_project(&mut app, &id);
            pick_project_action(&mut app, action);
            let prompt = &app.prompt;
            match action {
                ProjectAction::NewAgent => {
                    drain_until(&mut app, "the new-agent name prompt", |app| {
                        matches!(app.prompt, PromptState::NameNewAgent { .. })
                    });
                    match &app.prompt {
                        PromptState::NameNewAgent {
                            request: CreateAgentRequest::NewProject { project, .. },
                            ..
                        } => assert_eq!(project.id, id),
                        other => panic!("{action:?}: expected the name prompt, got {other:?}"),
                    }
                }
                ProjectAction::NewAgentFromPr => match prompt {
                    PromptState::PullRequestInput {
                        project: Some(project),
                        ..
                    } => assert_eq!(project.id, id),
                    other => panic!("{action:?}: got {other:?}"),
                },
                ProjectAction::Worktrees => match prompt {
                    PromptState::ManageWorktrees(manager) => assert_eq!(manager.project.id, id),
                    other => panic!("{action:?}: got {other:?}"),
                },
                ProjectAction::NewTerminal => {
                    assert!(
                        matches!(prompt, PromptState::None),
                        "{action:?}: {prompt:?}"
                    );
                    assert!(
                        app.engine
                            .companion_terminals
                            .values()
                            .any(|t| t.owner == TerminalOwner::Project(id.clone())),
                        "a terminal owned by the project was opened"
                    );
                }
                ProjectAction::Pull => {
                    assert!(
                        matches!(prompt, PromptState::ProjectActions(_)),
                        "{action:?}: the list stays, like the browser's: {prompt:?}"
                    );
                    // The pull holds the project folder until it ends.
                    let path = app.engine.projects[0].path.clone();
                    assert_eq!(
                        app.engine.project_folder_action(&path),
                        Some(dux_core::engine::ProjectFolderAction::Pull),
                        "{action:?}: the project's pull is running"
                    );
                    drain_until(&mut app, "the pull to finish", |app| {
                        app.engine.project_folder_action(&path).is_none()
                    });
                }
                ProjectAction::CheckoutDefaultBranch => match prompt {
                    PromptState::ConfirmCheckoutDefaultBranch { project_id, .. } => {
                        assert_eq!(project_id, &id);
                    }
                    other => panic!("{action:?}: got {other:?}"),
                },
                ProjectAction::ChangeBaseBranch => {
                    match prompt {
                        PromptState::ChangeBaseBranch(picker) => {
                            assert_eq!(picker.project_id, id);
                        }
                        other => panic!("{action:?}: got {other:?}"),
                    }
                    drain_until(&mut app, "the branch listing", |app| {
                        app.pending_branch_listing.is_none()
                    });
                }
                ProjectAction::Info => match prompt {
                    PromptState::ProjectInfo(info) => assert_eq!(info.project_name, "repo"),
                    other => panic!("{action:?}: got {other:?}"),
                },
                ProjectAction::DefaultProvider => match prompt {
                    PromptState::ChangeProjectDefaultProvider(picker) => {
                        assert_eq!(picker.project_id, id);
                    }
                    other => panic!("{action:?}: got {other:?}"),
                },
                ProjectAction::AutoReopen => {
                    assert!(app.engine.project_allows_auto_reopen(&id));
                    drain_until(&mut app, "the auto-reopen change to save", |app| {
                        !app.engine
                            .project_allows_auto_reopen(&app.engine.projects[0].id)
                    });
                }
                ProjectAction::StartupCommand => match prompt {
                    PromptState::ConfigureStartupCommand { project_id, .. } => {
                        assert_eq!(project_id, &id);
                    }
                    other => panic!("{action:?}: got {other:?}"),
                },
                ProjectAction::Environment => match prompt {
                    PromptState::ConfigureProjectEnv { project_id, .. } => {
                        assert_eq!(project_id, &id);
                    }
                    other => panic!("{action:?}: got {other:?}"),
                },
                ProjectAction::StartupLogs => {
                    assert!(
                        matches!(prompt, PromptState::ProjectActions(_)),
                        "{action:?}: the list stays while the logs are read: {prompt:?}"
                    );
                    drain_until(&mut app, "the startup logs answer", |app| {
                        app.status.text().contains("project \"repo\"")
                    });
                }
                ProjectAction::Delete => match prompt {
                    PromptState::ConfirmDeleteProject { project_id, .. } => {
                        assert_eq!(project_id, &id);
                    }
                    other => panic!("{action:?}: got {other:?}"),
                },
                ProjectAction::Remove => match prompt {
                    PromptState::ConfirmRemoveProject {
                        project_id,
                        orphaned,
                        ..
                    } => {
                        assert_eq!(project_id, &id);
                        assert!(!orphaned);
                    }
                    other => panic!("{action:?}: got {other:?}"),
                },
                ProjectAction::CopyPath => unreachable!("never a row"),
            }
            app.prompt = PromptState::None;
        }
    }

    /// An agent whose project record is gone shows up in `manage-projects` as
    /// an orphaned group, offers Remove project… and nothing else, and removing
    /// it clears the ghost records while the worktree stays on disk.
    #[test]
    fn an_orphaned_group_is_listed_offers_only_remove_and_removing_it_clears_its_agents() {
        let (_root, mut app, worktree) = project_with_a_real_agent();
        let ghost = app.engine.projects[0].id.clone();
        app.engine.projects.clear();
        app.rebuild_left_items();

        app.execute_command("manage-projects")
            .expect("open the project list");
        match &app.prompt {
            PromptState::PickProject { entries, .. } => {
                assert_eq!(entries.len(), 1);
                assert!(entries[0].orphaned, "{entries:?}");
                assert_eq!(entries[0].id, ghost);
                assert_eq!(entries[0].name, dux_core::sidebar::short_project_id(&ghost));
                assert_eq!(entries[0].agent_count, 1);
            }
            other => panic!("expected the project list, got {other:?}"),
        }
        let text = rendered_text(&mut app);
        assert!(text.contains("orphaned"), "{text}");
        assert!(text.contains("its project record is gone"), "{text}");

        app.handle_key(key(KeyCode::Enter, KeyModifiers::NONE))
            .unwrap();
        match &app.prompt {
            PromptState::ProjectActions(prompt) => {
                let rows = app.project_action_rows(&prompt.target);
                assert_eq!(
                    rows.iter().map(|row| row.action).collect::<Vec<_>>(),
                    vec![ProjectAction::Remove]
                );
            }
            other => panic!("expected the group's actions, got {other:?}"),
        }

        pick_project_action(&mut app, ProjectAction::Remove);
        match &app.prompt {
            PromptState::ConfirmRemoveProject {
                orphaned,
                agent_count,
                ..
            } => {
                assert!(orphaned);
                assert_eq!(*agent_count, 1);
            }
            other => panic!("expected the removal question, got {other:?}"),
        }
        // Cancelling steps back to the group's actions.
        app.handle_key(key(KeyCode::Esc, KeyModifiers::NONE))
            .unwrap();
        assert!(matches!(app.prompt, PromptState::ProjectActions(_)));

        pick_project_action(&mut app, ProjectAction::Remove);
        app.handle_key(key(KeyCode::Tab, KeyModifiers::NONE))
            .unwrap();
        app.handle_key(key(KeyCode::Enter, KeyModifiers::NONE))
            .unwrap();
        assert!(app.engine.sessions.is_empty(), "the ghost record is gone");
        assert!(worktree.is_dir(), "its worktree stays on disk");
        assert!(matches!(app.prompt, PromptState::None));
    }

    /// With the project's folder gone, the rows that need it are shown but
    /// unavailable, say why on screen, and picking one says why again and runs
    /// nothing.
    #[test]
    fn with_the_folder_missing_the_folder_bound_rows_are_unavailable_and_say_why() {
        let (_root, _repo, mut app) = project_based_on_develop();
        app.engine.config.terminal.command = "cat".to_string();
        app.engine.config.terminal.args = Vec::new();
        // A short path that really is missing: the header row clips at the
        // dialog's edge, and the temp folder's path (long on macOS) would push
        // the missing marker past it.
        app.engine.projects[0].path = "/gone/repo".to_string();
        app.engine.projects[0].path_missing = true;
        let id = app.engine.projects[0].id.clone();
        let path = app.engine.projects[0].path.clone();

        manage_project(&mut app, &id);
        let rows = app.project_action_rows(&ProjectActionsTarget::Project { id: id.clone() });
        let unavailable: Vec<ProjectAction> = rows
            .iter()
            .filter(|row| row.unavailable.is_some())
            .map(|row| row.action)
            .collect();
        assert_eq!(
            unavailable,
            vec![
                ProjectAction::NewAgent,
                ProjectAction::NewTerminal,
                ProjectAction::ChangeBaseBranch
            ],
            "exactly where the browser disables a row"
        );
        let text = rendered_text(&mut app);
        assert_eq!(
            text.matches("unavailable: the folder is missing").count(),
            3,
            "{text}"
        );
        assert!(text.contains("⚠ missing"), "{text}");

        pick_project_action(&mut app, ProjectAction::NewTerminal);
        assert!(
            matches!(app.prompt, PromptState::ProjectActions(_)),
            "an unavailable row runs nothing and keeps the list: {:?}",
            app.prompt
        );
        assert_eq!(app.status.tone(), crate::statusline::StatusTone::Warning);
        assert_eq!(
            app.status.text(),
            format!(
                "New terminal at the project root is unavailable: the folder of project \
                 \"repo\" is missing at {path}."
            )
        );
        assert!(
            app.engine.companion_terminals.is_empty(),
            "no terminal opened"
        );

        pick_project_action(&mut app, ProjectAction::ChangeBaseBranch);
        assert!(matches!(app.prompt, PromptState::ProjectActions(_)));
        assert!(
            app.status
                .text()
                .starts_with("Change base branch is unavailable"),
            "{}",
            app.status.text()
        );
        assert!(app.pending_branch_listing.is_none(), "nothing was listed");
    }

    /// Change base branch, end to end on a real repository: the listing marks
    /// the base, names the agent holding its own branch, offers a branch only
    /// origin has; the held branch cannot be picked, and the origin-only one is
    /// created locally, checked out in the folder and saved as the base.
    #[test]
    #[expect(
        clippy::too_many_lines,
        reason = "one scenario walked in order on one app, each step asserting on the state the previous step left"
    )]
    fn changing_the_base_branch_runs_end_to_end_including_an_origin_only_branch() {
        let (root, mut app, _worktree) = project_with_a_real_agent();
        let id = app.engine.projects[0].id.clone();
        let repo = PathBuf::from(&app.engine.projects[0].path);
        let held = app.engine.sessions[0]
            .workspace
            .as_managed()
            .expect("managed agent")
            .branch_name
            .clone();
        // A branch only origin has, pushed from a second clone.
        let other = root.path().join("other");
        let origin = root.path().join("origin.git");
        crate::app::test_support::run_git_output(
            root.path(),
            &[
                "clone",
                "-q",
                origin.to_string_lossy().as_ref(),
                other.to_string_lossy().as_ref(),
            ],
        );
        crate::app::test_support::run_git_output(
            &other,
            &["config", "user.email", "t@example.com"],
        );
        crate::app::test_support::run_git_output(&other, &["config", "user.name", "Test"]);
        crate::app::test_support::run_git_output(&other, &["switch", "-q", "-c", "release"]);
        std::fs::write(other.join("release.txt"), "release\n").unwrap();
        crate::app::test_support::run_git_output(&other, &["add", "release.txt"]);
        crate::app::test_support::run_git_output(&other, &["commit", "-q", "-m", "release"]);
        crate::app::test_support::run_git_output(&other, &["push", "-q", "origin", "release"]);
        let release_commit =
            crate::app::test_support::run_git_output(&other, &["rev-parse", "HEAD"]);

        manage_project(&mut app, &id);
        pick_project_action(&mut app, ProjectAction::ChangeBaseBranch);
        match &app.prompt {
            PromptState::ChangeBaseBranch(picker) => assert!(picker.loading),
            other => panic!("expected the branch picker, got {other:?}"),
        }
        assert!(
            rendered_text(&mut app).contains("Fetching origin and listing branches…"),
            "the picker shows a loading row while the worker runs"
        );
        assert_eq!(app.status.tone(), crate::statusline::StatusTone::Busy);
        drain_until(&mut app, "the branch listing", |app| {
            app.pending_branch_listing.is_none()
        });

        let branches = match &app.prompt {
            PromptState::ChangeBaseBranch(picker) => {
                assert!(!picker.loading);
                assert_eq!(picker.fetch_note, None, "origin was fetched");
                assert_eq!(picker.current_base.as_deref(), Some("develop"));
                picker.branches.clone()
            }
            other => panic!("expected the loaded picker, got {other:?}"),
        };
        let release = branches
            .iter()
            .find(|branch| branch.name == "release")
            .expect("the origin-only branch is listed");
        assert_eq!(release.location, dux_core::git::BranchLocation::Remote);
        assert!(
            branches
                .iter()
                .find(|branch| branch.name == held)
                .is_some_and(|branch| branch.held_by.is_some()),
            "the agent's branch is listed as held: {branches:?}"
        );
        let text = rendered_text(&mut app);
        assert!(text.contains("Change Base Branch"), "{text}");
        assert!(text.contains("unavailable: checked out by agent"), "{text}");
        assert!(text.contains("on origin only"), "{text}");

        // Search narrows to the held branch; picking it is refused out loud.
        app.handle_key(key(KeyCode::Char('/'), KeyModifiers::NONE))
            .unwrap();
        for c in held.chars() {
            app.handle_key(key(KeyCode::Char(c), KeyModifiers::NONE))
                .unwrap();
        }
        app.handle_key(key(KeyCode::Enter, KeyModifiers::NONE))
            .unwrap();
        assert!(
            matches!(app.prompt, PromptState::ChangeBaseBranch(_)),
            "a held branch cannot be picked: {:?}",
            app.prompt
        );
        assert_eq!(app.status.tone(), crate::statusline::StatusTone::Warning);
        assert!(
            app.status.text().contains("it is checked out by agent"),
            "{}",
            app.status.text()
        );

        // Escape clears the search, then pick the origin-only branch.
        app.handle_key(key(KeyCode::Esc, KeyModifiers::NONE))
            .unwrap();
        app.handle_key(key(KeyCode::Char('/'), KeyModifiers::NONE))
            .unwrap();
        for c in "release".chars() {
            app.handle_key(key(KeyCode::Char(c), KeyModifiers::NONE))
                .unwrap();
        }
        app.handle_key(key(KeyCode::Enter, KeyModifiers::NONE))
            .unwrap();
        match &app.prompt {
            PromptState::ConfirmChangeBaseBranch(confirm) => {
                assert_eq!(confirm.branch, "release");
                assert_eq!(
                    confirm.focus,
                    ConfirmFocus::Cancel,
                    "Cancel is the safe default"
                );
            }
            other => panic!("expected the confirmation, got {other:?}"),
        }
        let text = rendered_text(&mut app);
        assert!(
            text.contains("This switches the source checkout for")
                && text.contains("After the switch,"),
            "the shared prose is the body: {text}"
        );

        // Cancelling steps back to the picker and says nothing moved.
        app.handle_key(key(KeyCode::Esc, KeyModifiers::NONE))
            .unwrap();
        assert!(matches!(app.prompt, PromptState::ChangeBaseBranch(_)));
        assert_eq!(
            app.status.text(),
            "Cancelled changing the base branch of project \"repo\". Nothing was checked out, \
             and new worktrees still branch from \"develop\"."
        );
        assert_eq!(folder_branch(&repo), "develop");

        // Confirm for real.
        app.handle_key(key(KeyCode::Enter, KeyModifiers::NONE))
            .unwrap();
        app.handle_key(key(KeyCode::Tab, KeyModifiers::NONE))
            .unwrap();
        app.handle_key(key(KeyCode::Enter, KeyModifiers::NONE))
            .unwrap();
        assert!(matches!(app.prompt, PromptState::None));
        drain_until(&mut app, "the base to move to release", |app| {
            stored_project_base(app).as_deref() == Some("release")
        });
        assert_eq!(folder_branch(&repo), "release");
        assert_eq!(
            crate::app::test_support::run_git_output(&repo, &["rev-parse", "refs/heads/release"]),
            release_commit,
            "the local branch was created from origin's"
        );
        assert_eq!(
            app.engine.projects[0].leading_branch.as_deref(),
            Some("release")
        );
        drain_until(&mut app, "the final", |app| {
            app.status
                .text()
                .contains("New worktrees branch from \"release\" now.")
        });
    }

    /// A project command with no agent selected reaches Change base branch too.
    #[test]
    fn change_project_base_branch_with_no_agent_selected_opens_the_project_list_first() {
        let (_root, _repo, mut app) = project_based_on_develop();
        run_via_project_list(&mut app, "change-project-base-branch").expect("open the picker");
        match &app.prompt {
            PromptState::ChangeBaseBranch(picker) => {
                assert_eq!(picker.project_name, "repo");
                assert!(picker.return_to.is_none(), "nothing to step back to");
            }
            other => panic!("expected the branch picker, got {other:?}"),
        }
        drain_until(&mut app, "the branch listing", |app| {
            app.pending_branch_listing.is_none()
        });
        // Escape with nothing behind it closes the picker.
        app.handle_key(key(KeyCode::Esc, KeyModifiers::NONE))
            .unwrap();
        assert!(matches!(app.prompt, PromptState::None));
    }

    /// Project info shows the browser dialog's facts, and closing it returns to
    /// the action list it was opened from.
    #[test]
    fn project_info_shows_the_projects_facts_and_closes_back_onto_its_actions() {
        let (_root, _repo, mut app) = project_based_on_develop();
        let id = app.engine.projects[0].id.clone();
        manage_project(&mut app, &id);
        pick_project_action(&mut app, ProjectAction::Info);
        let text = rendered_text(&mut app);
        for fact in [
            "Project Info",
            "Path:",
            "Current branch:",
            "Base branch:",
            "develop",
            "Added:",
            "Default provider:",
            "Auto-reopen:",
            "Inherit",
            "Startup command:",
            "Environment:",
            "0 variables",
            "Live agents:",
            "0 agents",
            "Companion terminals:",
            "0 terminals",
        ] {
            assert!(text.contains(fact), "{fact} is on screen:\n{text}");
        }
        app.handle_key(key(KeyCode::Esc, KeyModifiers::NONE))
            .unwrap();
        assert!(matches!(app.prompt, PromptState::ProjectActions(_)));
    }

    // ── manage-projects ─────────────────────────────────────────────────────

    /// The holder of a held branch is named from what the listing worker
    /// resolved, not from a lookup on every paint: the label survives the
    /// agent's record changing after the list landed.
    #[test]
    fn a_held_branch_names_its_agent_from_the_listing_not_from_a_lookup_at_paint() {
        let (_root, mut app, _worktree) = project_with_a_real_agent();
        let id = app.engine.projects[0].id.clone();
        manage_project(&mut app, &id);
        pick_project_action(&mut app, ProjectAction::ChangeBaseBranch);
        drain_until(&mut app, "the branch listing", |app| {
            app.pending_branch_listing.is_none()
        });
        // A paint-time lookup would no longer find the agent at the holder.
        app.engine.sessions[0]
            .workspace
            .as_managed_mut()
            .expect("managed agent")
            .worktree_path = "/nonexistent/elsewhere".to_string();
        let text = rendered_text(&mut app);
        assert!(
            text.contains("checked out by agent  agent-one "),
            "the holder is named from the listing: {text}"
        );
    }

    /// A project whose folder is missing offers New agent… as unavailable too,
    /// and the new-agent flow itself says why instead of closing silently.
    #[test]
    fn new_agent_on_a_project_whose_folder_is_missing_says_why() {
        let (_root, _repo, mut app) = project_based_on_develop();
        app.engine.projects[0].path_missing = true;
        let path = app.engine.projects[0].path.clone();
        run_via_project_list(&mut app, "new-agent").expect("pick the project");
        assert!(matches!(app.prompt, PromptState::None));
        assert_eq!(app.status.tone(), crate::statusline::StatusTone::Warning);
        assert_eq!(
            app.status.text(),
            format!("Cannot create an agent in project \"repo\": its folder is missing at {path}.")
        );
    }

    /// Cancelling the change-base confirmation after the project was removed
    /// behind it closes the stack and says why, instead of restoring a picker
    /// for a project that no longer exists.
    #[test]
    fn cancelling_the_change_base_confirmation_after_the_project_is_gone_closes_and_says_so() {
        let (_root, _repo, mut app) = project_based_on_develop();
        let id = app.engine.projects[0].id.clone();
        manage_project(&mut app, &id);
        pick_project_action(&mut app, ProjectAction::ChangeBaseBranch);
        drain_until(&mut app, "the branch listing", |app| {
            app.pending_branch_listing.is_none()
        });
        app.pick_change_base_branch_row();
        assert!(matches!(
            app.prompt,
            PromptState::ConfirmChangeBaseBranch(_)
        ));
        app.engine.projects.clear();

        app.handle_key(key(KeyCode::Esc, KeyModifiers::NONE))
            .unwrap();
        assert!(
            matches!(app.prompt, PromptState::None),
            "nothing to step back to: {:?}",
            app.prompt
        );
        assert_eq!(
            app.status.text(),
            "Project \"repo\" is gone, so there is no base branch to change."
        );
    }

    /// Open `action` from `id`'s action list and return the prompt it opened.
    fn open_from_actions(app: &mut App, id: &str, action: ProjectAction) {
        manage_project(app, id);
        pick_project_action(app, action);
    }

    fn assert_back_on_the_action_list(app: &App, what: &str) {
        assert!(
            matches!(app.prompt, PromptState::ProjectActions(_)),
            "{what} returns to the action list, got {:?}",
            app.prompt
        );
    }

    #[test]
    fn the_default_provider_picker_opened_from_the_list_returns_to_it() {
        let (_root, _repo, mut app) = project_based_on_develop();
        let id = app.engine.projects[0].id.clone();
        open_from_actions(&mut app, &id, ProjectAction::DefaultProvider);
        assert!(matches!(
            app.prompt,
            PromptState::ChangeProjectDefaultProvider(_)
        ));
        app.handle_key(key(KeyCode::Esc, KeyModifiers::NONE))
            .unwrap();
        assert_back_on_the_action_list(&app, "Escape on the provider picker");

        pick_project_action(&mut app, ProjectAction::DefaultProvider);
        app.handle_key(key(KeyCode::Enter, KeyModifiers::NONE))
            .unwrap();
        assert_back_on_the_action_list(&app, "picking a provider");
    }

    #[test]
    fn the_startup_command_editor_opened_from_the_list_returns_to_it() {
        let (_root, _repo, mut app) = project_based_on_develop();
        let id = app.engine.projects[0].id.clone();
        open_from_actions(&mut app, &id, ProjectAction::StartupCommand);
        assert!(matches!(
            app.prompt,
            PromptState::ConfigureStartupCommand { .. }
        ));
        app.handle_key(key(KeyCode::Esc, KeyModifiers::NONE))
            .unwrap();
        assert_back_on_the_action_list(&app, "Escape on the startup-command editor");

        pick_project_action(&mut app, ProjectAction::StartupCommand);
        app.apply_configure_startup_command().expect("save");
        assert_back_on_the_action_list(&app, "saving the startup command");
    }

    #[test]
    fn the_environment_editor_opened_from_the_list_returns_to_it() {
        let (_root, _repo, mut app) = project_based_on_develop();
        let id = app.engine.projects[0].id.clone();
        open_from_actions(&mut app, &id, ProjectAction::Environment);
        assert!(matches!(
            app.prompt,
            PromptState::ConfigureProjectEnv { .. }
        ));
        app.handle_key(key(KeyCode::Esc, KeyModifiers::NONE))
            .unwrap();
        assert_back_on_the_action_list(&app, "Escape on the environment editor");

        pick_project_action(&mut app, ProjectAction::Environment);
        app.apply_configure_project_env().expect("save");
        assert_back_on_the_action_list(&app, "saving the environment");
    }

    /// Wait until the only project's variables in memory are `expected`.
    fn wait_for_project_env(app: &mut App, expected: &[(&str, &str)]) {
        let expected: BTreeMap<String, String> = expected
            .iter()
            .map(|(name, value)| ((*name).to_string(), (*value).to_string()))
            .collect();
        drain_until(app, "the project's variables", |app| {
            app.engine.projects[0].env == expected
        });
    }

    /// The editor saves only the variables edited in it, so one set elsewhere
    /// (the command line) while it was open survives its save.
    #[test]
    fn the_environment_editor_saves_only_what_was_edited_in_it() {
        let mut app =
            crate::app::test_support::test_app(crate::app::test_support::default_bindings());
        let project = app.engine.projects[0].clone();
        let change_elsewhere = |app: &mut App, name: &str, value: &str| {
            let reaction = app
                .engine
                .apply(Command::PersistProject {
                    action: Box::new(ProjectPersistenceAction::ChangeEnv {
                        project_id: project.id.clone(),
                        project_name: project.name.clone(),
                        changes: BTreeMap::from([(name.to_string(), Some(value.to_string()))]),
                    }),
                    status_op_id: None,
                })
                .expect("change one variable");
            app.apply_reaction(reaction);
        };
        change_elsewhere(&mut app, "A", "1");
        wait_for_project_env(&mut app, &[("A", "1")]);
        change_elsewhere(&mut app, "B", "2");
        wait_for_project_env(&mut app, &[("A", "1"), ("B", "2")]);

        let opened = app.engine.projects[0].clone();
        app.open_configure_project_env_for(&opened, None);
        change_elsewhere(&mut app, "X", "from-the-shell");
        wait_for_project_env(&mut app, &[("A", "1"), ("B", "2"), ("X", "from-the-shell")]);
        match &mut app.prompt {
            PromptState::ConfigureProjectEnv { input, .. } => input.set_text("B=3".to_string()),
            other => panic!("expected the environment editor, got {other:?}"),
        }
        app.apply_configure_project_env().expect("save");

        wait_for_project_env(&mut app, &[("B", "3"), ("X", "from-the-shell")]);
        let stored = app.engine.session_store.load_projects().expect("load");
        assert_eq!(
            stored[0].env,
            BTreeMap::from([
                ("B".to_string(), "3".to_string()),
                ("X".to_string(), "from-the-shell".to_string()),
            ])
        );
    }

    /// Set variable `name` of the only project the way another client does.
    fn change_env_elsewhere(app: &mut App, name: &str, value: &str) {
        try_change_env_elsewhere(app, name, value).expect("change one variable");
    }

    /// [`change_env_elsewhere`], answering the engine's refusal instead of failing.
    fn try_change_env_elsewhere(app: &mut App, name: &str, value: &str) -> anyhow::Result<()> {
        let project = app.engine.projects[0].clone();
        let reaction = app.engine.apply(Command::PersistProject {
            action: Box::new(ProjectPersistenceAction::ChangeEnv {
                project_id: project.id.clone(),
                project_name: project.name.clone(),
                changes: BTreeMap::from([(name.to_string(), Some(value.to_string()))]),
            }),
            status_op_id: None,
        })?;
        app.apply_reaction(reaction);
        Ok(())
    }

    /// Replace the open environment editor's text with `text` and save it.
    fn save_env_editor_text(app: &mut App, text: impl FnOnce(&str) -> String) {
        match &mut app.prompt {
            PromptState::ConfigureProjectEnv { input, .. } => {
                let text = text(&input.text);
                input.set_text(text);
            }
            other => panic!("expected the environment editor, got {other:?}"),
        }
        app.apply_configure_project_env().expect("save");
    }

    /// The status after a save says what the save changed, never that the
    /// project's variables were cleared or that agents get only the saved ones
    /// while one set elsewhere remains.
    #[test]
    fn the_environment_editor_says_what_its_save_changed() {
        let mut app =
            crate::app::test_support::test_app(crate::app::test_support::default_bindings());
        change_env_elsewhere(&mut app, "A", "1");
        wait_for_project_env(&mut app, &[("A", "1")]);
        change_env_elsewhere(&mut app, "B", "2");
        wait_for_project_env(&mut app, &[("A", "1"), ("B", "2")]);
        let name = app.engine.projects[0].name.clone();

        let opened = app.engine.projects[0].clone();
        app.open_configure_project_env_for(&opened, None);
        change_env_elsewhere(&mut app, "X", "from-the-shell");
        wait_for_project_env(&mut app, &[("A", "1"), ("B", "2"), ("X", "from-the-shell")]);
        save_env_editor_text(&mut app, |_| String::new());
        wait_for_project_env(&mut app, &[("X", "from-the-shell")]);
        assert_eq!(
            app.status.text(),
            format!(
                "Removed 2 environment variables from project \"{name}\". Agents and terminals \
                 started from now on get the variables the project sets now; running ones keep \
                 what they started with."
            )
        );

        let opened = app.engine.projects[0].clone();
        app.open_configure_project_env_for(&opened, None);
        change_env_elsewhere(&mut app, "Y", "also-from-the-shell");
        wait_for_project_env(
            &mut app,
            &[("X", "from-the-shell"), ("Y", "also-from-the-shell")],
        );
        save_env_editor_text(&mut app, |_| "B=3".to_string());
        wait_for_project_env(&mut app, &[("B", "3"), ("Y", "also-from-the-shell")]);
        assert_eq!(
            app.status.text(),
            format!(
                "Set 1 environment variable and removed 1 in project \"{name}\". Agents and \
                 terminals started from now on get the variables the project sets now; running \
                 ones keep what they started with."
            )
        );
    }

    /// A value ending in spaces or tabs, as the command line can set it, is
    /// left alone by a save that did not edit its line.
    #[test]
    fn the_environment_editor_leaves_a_value_ending_in_whitespace_alone() {
        let mut app =
            crate::app::test_support::test_app(crate::app::test_support::default_bindings());
        let wanted = [("B", "2"), ("TOKEN", "tok "), ("TABBED", "x\t")];
        // Sent without waiting, the first lands and each one sent while it is
        // still being saved is refused with that sentence and saves nothing.
        let mut refused = Vec::new();
        for (name, value) in wanted {
            if let Err(error) = try_change_env_elsewhere(&mut app, name, value) {
                assert!(
                    error
                        .to_string()
                        .contains("an earlier change to this project is still being saved"),
                    "{error:#}"
                );
                refused.push((name, value));
            }
        }
        assert_ne!(refused.len(), wanted.len(), "at least one change lands");
        let landed: Vec<(&str, &str)> = wanted
            .iter()
            .copied()
            .filter(|change| !refused.contains(change))
            .collect();
        wait_for_project_env(&mut app, &landed);
        // Sent again one after the other, each lands next to the others.
        for (name, value) in refused {
            let mut after: Vec<(String, String)> = app.engine.projects[0]
                .env
                .iter()
                .map(|(name, value)| (name.clone(), value.clone()))
                .collect();
            after.push((name.to_string(), value.to_string()));
            change_env_elsewhere(&mut app, name, value);
            let after: Vec<(&str, &str)> = after
                .iter()
                .map(|(name, value)| (name.as_str(), value.as_str()))
                .collect();
            wait_for_project_env(&mut app, &after);
        }
        wait_for_project_env(
            &mut app,
            &[("B", "2"), ("TABBED", "x\t"), ("TOKEN", "tok ")],
        );

        let opened = app.engine.projects[0].clone();
        app.open_configure_project_env_for(&opened, None);
        save_env_editor_text(&mut app, |text| text.replace("B=2", "B=3"));

        wait_for_project_env(
            &mut app,
            &[("B", "3"), ("TABBED", "x\t"), ("TOKEN", "tok ")],
        );
        let stored = app.engine.session_store.load_projects().expect("load");
        assert_eq!(stored[0].env.get("TOKEN").map(String::as_str), Some("tok "));
    }

    #[test]
    fn the_worktree_manager_opened_from_the_list_returns_to_it() {
        let (_root, _repo, mut app) = project_based_on_develop();
        let id = app.engine.projects[0].id.clone();
        open_from_actions(&mut app, &id, ProjectAction::Worktrees);
        assert!(matches!(app.prompt, PromptState::ManageWorktrees(_)));
        drain_until(
            &mut app,
            "the worktree listing",
            |app| matches!(&app.prompt, PromptState::ManageWorktrees(m) if !m.loading),
        );
        app.handle_key(key(KeyCode::Esc, KeyModifiers::NONE))
            .unwrap();
        assert_back_on_the_action_list(&app, "Escape on the worktree manager");
    }

    #[test]
    fn the_startup_logs_opened_from_the_list_return_to_it() {
        let (_root, _repo, mut app) = project_based_on_develop();
        let id = app.engine.projects[0].id.clone();
        open_from_actions(&mut app, &id, ProjectAction::StartupLogs);
        assert_back_on_the_action_list(&app, "the list while the logs are read");
        // The logs land the way the reader's worker delivers them.
        app.apply_reaction(dux_core::engine::EventReaction::StartupLogsArrived {
            scope_label: dux_core::prose::Prose::new().text("project ").name("repo"),
            listing: crate::startup::StartupCommandLogListing {
                entries: vec![crate::startup::StartupCommandLogEntry {
                    path: PathBuf::from("/nonexistent/run.log"),
                    display_name: "run.log".to_string(),
                    modified_at: None,
                }],
                content: "ran\n".to_string(),
            },
        });
        assert!(matches!(app.prompt, PromptState::StartupCommandLogs(_)));
        app.handle_key(key(KeyCode::Esc, KeyModifiers::NONE))
            .unwrap();
        assert_back_on_the_action_list(&app, "Escape on the startup logs");
    }

    /// Nothing is selected, the centre shows the dux tips screen, and this
    /// surface is attached to no agent, though the agent that took the gone
    /// one's row is running.
    fn assert_resting_on_the_tips_screen(app: &mut App) {
        let _ = rendered_text(app);
        assert_eq!(app.selected_session().map(|s| s.id.clone()), None);
        assert!(app.welcome_logo.visible, "the centre shows the tips screen");
        let attached: Vec<String> = app
            .engine
            .attachments
            .connections(std::time::Instant::now())
            .into_iter()
            .filter(|c| c.surface == dux_core::attachments::Surface::TerminalUi)
            .flat_map(|c| c.attachments)
            .map(|a| a.target.id)
            .collect();
        assert!(attached.is_empty(), "attached to {attached:?}");
    }

    /// Three running agents in manual order, the middle one in `middle_project`
    /// and under the cursor, the other two in project-1.
    fn three_running_agents_cursor_on_the_middle(middle_project: &str) -> App {
        let mut sessions = Vec::new();
        for id in ["s1", "s2", "s3"] {
            let mut s = make_session(id, "codex", &format!("/tmp/worktree-{id}"));
            s.workspace
                .as_managed_mut()
                .expect("managed test session")
                .project_id = if id == "s2" {
                middle_project.to_string()
            } else {
                "project-1".to_string()
            };
            s.status = SessionStatus::Active;
            sessions.push(s);
        }
        let mut app = test_app_with_sessions(
            sessions,
            vec![
                make_project_at("project-1", "codex", "/tmp/project"),
                make_project_at("project-2", "codex", "/tmp/project-2"),
            ],
        );
        app.engine.config.ui.agent_sort = "manual".to_string();
        for session in app.engine.sessions.clone() {
            app.engine
                .session_store
                .create_session(&session)
                .expect("store the agent");
        }
        for id in ["s1", "s2", "s3"] {
            mark_active(&mut app, id);
        }
        app.rebuild_left_items();
        app.reselect_left_session("s2");
        assert_eq!(app.selected_session().map(|s| s.id.as_str()), Some("s2"));
        app
    }

    /// Detaching the agent under the cursor from here sends it to the collapsed
    /// Inactive tail and leaves nothing selected.
    #[test]
    fn detaching_the_selected_agent_here_leaves_nothing_selected() {
        let mut app = three_running_agents_cursor_on_the_middle("project-1");

        app.confirm_detach_selected_session();
        app.resolve_confirm_detach_agent(ConfirmAnswer::Confirm);

        assert_eq!(app.engine.sessions[1].status, SessionStatus::Detached);
        assert_resting_on_the_tips_screen(&mut app);
    }

    /// Removing the orphaned group the cursor's agent is in, from here, leaves
    /// nothing selected.
    #[test]
    fn removing_a_project_here_leaves_nothing_selected() {
        let mut app = three_running_agents_cursor_on_the_middle("gone-project");

        app.run_remove_orphaned_project("gone-project".to_string(), "gone".to_string())
            .expect("remove the orphaned group");

        assert!(
            app.engine.sessions.iter().all(|s| s.id != "s2"),
            "{}",
            app.status.text()
        );
        assert_resting_on_the_tips_screen(&mut app);
    }

    /// Stopping the only running tab of the agent under the cursor, from here,
    /// sends it to the collapsed Inactive tail and leaves nothing selected.
    #[test]
    fn stopping_the_selected_agents_tab_here_leaves_nothing_selected() {
        let mut app = three_running_agents_cursor_on_the_middle("project-1");

        app.stop_focused_tab_prompt();
        assert!(matches!(app.prompt, PromptState::ConfirmStopTab { .. }));
        app.resolve_confirm_stop_tab(ConfirmAnswer::Confirm);

        assert_eq!(app.engine.sessions[1].status, SessionStatus::Detached);
        assert_resting_on_the_tips_screen(&mut app);
    }

    fn open_provider_picker_and_read_marks(app: &mut App, expected_tab_id: &str) -> Vec<String> {
        app.open_change_agent_provider_prompt();
        match &app.prompt {
            PromptState::ChangeAgentProvider(prompt) => {
                assert_eq!(prompt.tab_id, expected_tab_id);
                prompt
                    .options
                    .iter()
                    .filter(|o| o.is_current)
                    .map(|o| o.provider.as_str().to_string())
                    .collect()
            }
            other => panic!("expected ChangeAgentProvider prompt, got {other:?}"),
        }
    }

    fn select_provider_in_open_picker(app: &mut App, provider: &str) {
        match &mut app.prompt {
            PromptState::ChangeAgentProvider(prompt) => {
                prompt.selected = prompt
                    .options
                    .iter()
                    .position(|o| o.provider.as_str() == provider)
                    .expect("provider option");
            }
            other => panic!("expected ChangeAgentProvider prompt, got {other:?}"),
        }
        app.apply_change_agent_provider();
    }

    #[test]
    fn change_agent_provider_picker_marks_and_retargets_extra_tab_against_its_own_provider() {
        let mut app =
            test_app_with_sessions(vec![make_session("s1", "claude", "/tmp/w1")], Vec::new());
        let session = app.engine.sessions[0].clone();
        app.engine
            .session_store
            .create_session(&session)
            .expect("persist session");
        seed_tab(&mut app, "t1", "s1", "codex", 1);
        let tab = app
            .engine
            .agent_tabs
            .get(TabIdRef::new("t1"))
            .expect("seeded extra tab")
            .clone();
        app.engine
            .session_store
            .insert_agent_tab(&tab)
            .expect("persist extra tab");
        app.rebuild_left_items();
        app.selected_left = app
            .left_items()
            .iter()
            .position(|item| matches!(item, LeftItem::Session(0)))
            .expect("select s1");

        app.set_focused_tab("s1", "s1-slot");
        assert_eq!(
            open_provider_picker_and_read_marks(&mut app, "s1-slot"),
            vec!["claude"]
        );

        app.set_focused_tab("s1", "t1");
        assert_eq!(
            open_provider_picker_and_read_marks(&mut app, "t1"),
            vec!["codex"],
            "extra tab picker must mark the extra tab's provider as current"
        );
        select_provider_in_open_picker(&mut app, "codex");
        assert!(
            app.status.text().contains("already uses codex"),
            "confirming extra tab's current provider must refuse: {}",
            app.status.text()
        );
        assert_eq!(
            app.engine.agent_tabs[TabIdRef::new("t1")].provider.as_str(),
            "codex"
        );

        app.open_change_agent_provider_prompt();
        select_provider_in_open_picker(&mut app, "claude");
        assert!(
            app.status.text().contains("will use claude next launch"),
            "switching extra tab to first tab's provider must succeed: {}",
            app.status.text()
        );
        assert_eq!(
            app.engine.agent_tabs[TabIdRef::new("t1")].provider.as_str(),
            "claude"
        );
        let persisted_tabs = app
            .engine
            .session_store
            .load_extra_agent_tabs()
            .expect("load extra tabs");
        let persisted_t1 = persisted_tabs
            .iter()
            .find(|t| t.id == "t1")
            .expect("persisted t1");
        assert_eq!(persisted_t1.provider.as_str(), "claude");
    }

    /// Killing the agent under the cursor from the running-processes list sends
    /// it to the collapsed Inactive tail and leaves nothing selected.
    #[test]
    fn killing_the_selected_agent_here_leaves_nothing_selected() {
        let mut app = three_running_agents_cursor_on_the_middle("project-1");

        let (agents, _, _) = app.kill_runtime_targets(&[RuntimeTargetId::Agent("s2".to_string())]);

        assert_eq!(agents, 1);
        assert_eq!(app.engine.sessions[1].status, SessionStatus::Detached);
        assert_resting_on_the_tips_screen(&mut app);
    }

    /// Deleting the project the cursor's agent is in, from here, leaves nothing
    /// selected.
    #[test]
    fn deleting_a_project_here_leaves_nothing_selected() {
        let mut app = three_running_agents_cursor_on_the_middle("project-2");
        let project = app
            .engine
            .projects
            .iter()
            .find(|p| p.id == "project-2")
            .cloned()
            .expect("project-2");

        app.run_delete_project(&project).expect("delete project-2");
        drain_until(&mut app, "the project to be looked at", |app| {
            app.engine.sessions.iter().all(|s| s.id != "s2")
        });

        assert!(
            app.engine.sessions.iter().all(|s| s.id != "s2"),
            "{}",
            app.status.text()
        );
        assert_resting_on_the_tips_screen(&mut app);
    }

    #[test]
    fn do_delete_terminal_and_row_show_engine_refusals_through_set_engine_error() {
        use crate::app::test_support::{default_bindings, test_app};
        use dux_core::operations::{Hold, OperationKind, OperationPolicy};

        let mut app = test_app(default_bindings());
        app.engine.config.terminal.command = "cat".to_string();
        app.engine.config.terminal.args = vec![];
        let (tid, _label) = app
            .engine
            .create_standalone_terminal(24, 80)
            .expect("standalone terminal");
        let row_id = app
            .engine
            .terminal_rows
            .row_of(&tid)
            .expect("terminal row")
            .0
            .to_string();
        let now = std::time::Instant::now();
        app.engine.operations.open(
            "op-cfg-term",
            OperationKind::ConfigWrite,
            OperationPolicy {
                unknown_after: std::time::Duration::from_secs(60),
                retention: std::time::Duration::from_secs(60),
            },
            now,
        );
        app.engine
            .operations
            .admit(
                Some("op-cfg-term"),
                &[],
                &[Hold::exclusive(dux_core::engine::InFlightKey::Terminal(
                    tid.clone(),
                ))],
            )
            .expect("hold terminal");

        assert!(app.do_delete_terminal(&tid).is_none());
        assert_eq!(app.status.tone(), crate::statusline::StatusTone::Error);
        assert!(
            !app.status.text().contains("op-cfg-term")
                && app
                    .status
                    .text()
                    .contains("still being written to config.toml"),
            "do_delete_terminal must route InTheWay through set_engine_error: {}",
            app.status.text()
        );

        app.status
            .set(now, None, crate::statusline::StatusTone::Info, "");
        assert!(
            app.do_delete_terminal_row(&crate::app::WholeTerminalRow {
                row_id: row_id.clone(),
                open: 1,
                closing: 0,
            })
            .is_none()
        );
        assert_eq!(app.status.tone(), crate::statusline::StatusTone::Error);
        assert!(
            !app.status.text().contains("op-cfg-term")
                && app
                    .status
                    .text()
                    .contains("still being written to config.toml"),
            "do_delete_terminal_row must route InTheWay through set_engine_error: {}",
            app.status.text()
        );
    }

    /// The three sentences that tell the user which key acts name the keys bound
    /// to those actions, so a user who rebinds them is told what they press.
    #[test]
    fn the_dialog_sentences_name_the_keys_the_user_bound() {
        let mut config = crate::config::KeysConfig::default();
        for (action, key) in [
            ("confirm", "ctrl-x"),
            ("close_overlay", "ctrl-q"),
            ("toggle_marked", "ctrl-y"),
        ] {
            config
                .bindings
                .insert(action.to_string(), vec![key.to_string()]);
        }
        let mut app = test_app_with_sessions(Vec::new(), Vec::new());
        app.bindings = RuntimeBindings::from_keys_config(&config);
        let confirm = app.bindings.label_for(Action::Confirm);
        let close = app.bindings.label_for(Action::CloseOverlay);
        let select = app.bindings.label_for(Action::ToggleMarked);
        for (label, key) in [
            (&confirm, "ctrl-x"),
            (&close, "ctrl-q"),
            (&select, "ctrl-y"),
        ] {
            assert_eq!(
                label.to_lowercase(),
                key,
                "the test rebinds every key it reads"
            );
        }

        // The editor picker's instruction to open the highlighted editor.
        app.open_editor_picker_with(
            "/tmp/worktree".to_string(),
            "agent".to_string(),
            vec![dux_core::editor::DetectedEditor {
                kind: dux_core::editor::EditorKind::VsCode,
                label: "Visual Studio Code",
                config_key: "vscode",
                command: "true".to_string(),
            }],
        );
        let hint = app.status.message();
        assert!(
            hint.contains(&format!("press {confirm} to open the selected worktree")),
            "the picker must name the bound confirm key: {hint}"
        );

        // Kill Running's refusal with nothing marked.
        app.prompt = PromptState::KillRunning(KillRunningPrompt {
            runtimes: Vec::new(),
            list: SearchableList::new(),
            selected_ids: HashSet::new(),
            focus: KillRunningFocus::List,
        });
        app.open_confirm_kill_running_action(KillRunningAction::Selected);
        let refusal = app.status.message();
        assert!(
            refusal.contains(&format!("Press {select} to select one or more runtimes")),
            "the refusal must name the bound select key: {refusal}"
        );

        // Kill Running's warning once something is marked.
        let runtime = KillableRuntime {
            id: RuntimeTargetId::Agent("a".to_string()),
            kind: KillableRuntimeKind::Agent,
            label: "agent".to_string(),
            context: Prose::new().text("in /tmp/worktree"),
            search_text: "agent".to_string(),
        };
        app.prompt = PromptState::KillRunning(KillRunningPrompt {
            runtimes: vec![runtime.clone()],
            list: SearchableList::new(),
            selected_ids: HashSet::from([runtime.id.clone()]),
            focus: KillRunningFocus::List,
        });
        app.open_confirm_kill_running_action(KillRunningAction::Selected);
        let warning = app.status.message();
        assert!(
            warning.contains(&format!(
                "press {confirm} to confirm, or {close} to keep your running sessions alive"
            )),
            "the warning must name the bound confirm and cancel keys: {warning}"
        );
    }

    /// The three initial-commit refusals name a folder dux did not write, so
    /// the status line draws it as a chip and the plain text keeps its quotes.
    #[test]
    fn the_initial_commit_statuses_name_their_folder_as_a_chip() {
        let mut app =
            crate::app::test_support::test_app(crate::app::test_support::default_bindings());
        let path = "/tmp/standalone-folder";
        let name = "notes".to_string();
        let assert_chip = |app: &App, expected: &str| {
            let Some((_, _, text)) = app.status.most_recent_tui_status() else {
                panic!("the status line holds the refusal");
            };
            let chips: Vec<String> = text.prose().map_or_default(|prose| {
                prose
                    .segments()
                    .iter()
                    .filter_map(|segment| match segment {
                        dux_core::prose::ProseSegment::Name { name, .. } => Some(name.clone()),
                        dux_core::prose::ProseSegment::Text(_) => None,
                    })
                    .collect()
            });
            assert!(
                chips.iter().any(|chip| chip == expected),
                "the folder must be a chip, got {chips:?} in {:?}",
                text.message()
            );
            assert!(
                text.message().contains(&format!("\"{expected}\"")),
                "the plain text keeps its quotes: {}",
                text.message()
            );
        };

        app.continue_create_initial_commit(
            path,
            name.clone(),
            "main".to_string(),
            "main".to_string(),
            git::CommitState::Indeterminate,
        );
        assert_chip(&app, path);

        assert!(
            app.engine
                .mark_in_flight(dux_core::engine::InFlightKey::InitialCommit(
                    path.to_string()
                )),
            "the folder is marked in flight"
        );
        app.continue_create_initial_commit(
            path,
            name.clone(),
            "main".to_string(),
            "main".to_string(),
            git::CommitState::Unborn,
        );
        assert_chip(&app, path);

        app.dispatch_init_repo(path, name);
        assert_chip(&app, path);
    }

    fn set_remote_default(path: &std::path::Path, branch: &str) {
        run_git(
            path,
            &[
                "update-ref",
                &format!("refs/remotes/origin/{branch}"),
                "HEAD",
            ],
        );
        run_git(
            path,
            &[
                "symbolic-ref",
                "refs/remotes/origin/HEAD",
                &format!("refs/remotes/origin/{branch}"),
            ],
        );
    }

    #[test]
    fn rename_session_prompt_accepts_text_before_agent_input() {
        let mut app = test_app(default_bindings());
        app.prompt = PromptState::RenameSession {
            session_id: "session-1".to_string(),
            input: TextInput::with_text("agent".to_string()),
            rename_branch: false,
            focus: RenameSessionFocus::Input,
            branch_named: true,
            open_pr: None,
            pushed: false,
        };
        app.input_target = InputTarget::Agent;

        app.handle_key(KeyEvent::new(KeyCode::Char('x'), KeyModifiers::NONE))
            .unwrap();

        match &app.prompt {
            PromptState::RenameSession { input, .. } => {
                assert_eq!(input.text, "agentx");
                assert_eq!(input.cursor, 6);
            }
            other => panic!("expected rename prompt, got {other:?}"),
        }
    }

    #[test]
    fn rename_session_text_ignores_printable_close_overlay_binding() {
        let mut app = test_app(bindings_with_overrides(&[(Action::CloseOverlay, &["x"])]));
        app.prompt = PromptState::RenameSession {
            session_id: "session-1".to_string(),
            input: TextInput::with_text("agent".to_string()),
            rename_branch: false,
            focus: RenameSessionFocus::Input,
            branch_named: true,
            open_pr: None,
            pushed: false,
        };

        app.handle_key(KeyEvent::new(KeyCode::Char('x'), KeyModifiers::NONE))
            .unwrap();

        match &app.prompt {
            PromptState::RenameSession { input, .. } => {
                assert_eq!(input.text, "agentx");
                assert_eq!(input.cursor, 6);
            }
            other => panic!("expected rename prompt, got {other:?}"),
        }
    }

    /// Confirming the branch's own name with the branch box unticked leaves no
    /// custom title behind, in memory or in the database, so the label keeps
    /// following the branch.
    #[test]
    fn renaming_to_the_branch_name_stores_no_title() {
        let mut app = test_app(default_bindings());
        app.engine.sessions[0].title = Some("shiny".to_string());
        app.engine
            .session_store
            .upsert_session(&app.engine.sessions[0])
            .unwrap();
        let branch = app.engine.sessions[0]
            .branch_name()
            .expect("a managed agent")
            .to_string();
        app.prompt = PromptState::RenameSession {
            session_id: "session-1".to_string(),
            input: TextInput::with_text(branch.clone()),
            rename_branch: false,
            focus: RenameSessionFocus::Input,
            branch_named: true,
            open_pr: None,
            pushed: false,
        };

        app.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE))
            .unwrap();

        assert!(matches!(app.prompt, PromptState::None));
        assert_eq!(app.engine.sessions[0].title, None);
        assert_eq!(app.engine.sessions[0].display_label(), branch);
        let stored = app.engine.session_store.load_sessions().unwrap();
        assert_eq!(stored[0].title, None, "persisted");
    }

    #[test]
    fn open_rename_session_clears_interactive_target() {
        let mut app = test_app(default_bindings());
        app.input_target = InputTarget::Agent;
        app.fullscreen_overlay = FullscreenOverlay::Agent;

        app.open_rename_session();

        assert!(matches!(app.prompt, PromptState::RenameSession { .. }));
        assert_eq!(app.input_target, InputTarget::None);
        assert_eq!(app.fullscreen_overlay, FullscreenOverlay::None);
    }

    #[test]
    fn rename_title_only_does_not_change_branch_name() {
        let mut app = test_app(default_bindings());
        let original_branch = app.engine.sessions[0]
            .branch_name()
            .expect("managed test session")
            .to_string();

        app.apply_rename_session(
            "session-1",
            "new-title",
            dux_core::engine::BranchRename::NameOnly,
        );

        assert_eq!(
            app.engine.sessions[0].title.as_deref(),
            Some("new-title"),
            "title should be updated"
        );
        assert_eq!(
            app.engine.sessions[0]
                .branch_name()
                .expect("managed test session"),
            original_branch,
            "branch_name should remain unchanged when rename_branch is false"
        );
    }

    #[test]
    fn rename_space_types_into_the_field_when_it_has_focus() {
        let mut app = test_app(default_bindings());
        app.prompt = PromptState::RenameSession {
            session_id: "session-1".to_string(),
            input: TextInput::with_text("a".to_string()),
            rename_branch: true,
            focus: RenameSessionFocus::Input,
            branch_named: true,
            open_pr: None,
            pushed: false,
        };

        app.handle_key(KeyEvent::new(KeyCode::Char(' '), KeyModifiers::NONE))
            .unwrap();

        match &app.prompt {
            PromptState::RenameSession {
                input,
                rename_branch,
                ..
            } => {
                assert!(
                    *rename_branch,
                    "Space in the field must not touch the checkbox"
                );
                assert_eq!(
                    input.text.chars().count(),
                    2,
                    "Space should have typed into the field, got {:?}",
                    input.text
                );
            }
            other => panic!("expected RenameSession, got {other:?}"),
        }
    }

    #[test]
    fn rename_h_and_l_still_type_into_the_field() {
        let mut app = test_app(default_bindings());
        app.prompt = PromptState::RenameSession {
            session_id: "session-1".to_string(),
            input: TextInput::with_text(String::new()),
            rename_branch: true,
            focus: RenameSessionFocus::Input,
            branch_named: true,
            open_pr: None,
            pushed: false,
        };

        for c in ['h', 'l'] {
            app.handle_key(KeyEvent::new(KeyCode::Char(c), KeyModifiers::NONE))
                .unwrap();
        }

        match &app.prompt {
            PromptState::RenameSession {
                input,
                rename_branch,
                ..
            } => {
                assert_eq!(input.text, "hl");
                assert!(*rename_branch, "typing must not touch the checkbox");
            }
            other => panic!("expected RenameSession, got {other:?}"),
        }
    }

    /// The dialog opens with the branch box UNTICKED, the field holding the
    /// custom name (empty when there is none) and the branch name as the
    /// placeholder an empty name falls back to.
    #[test]
    fn open_rename_session_starts_unticked_with_the_custom_name() {
        let mut app = test_app(default_bindings());

        app.open_rename_session();
        match &app.prompt {
            PromptState::RenameSession {
                rename_branch,
                input,
                ..
            } => {
                assert!(!*rename_branch, "the branch box starts unticked");
                assert_eq!(input.text, "", "no custom name, so nothing to edit");
                assert_eq!(input.placeholder(), Some("agent-branch"));
            }
            other => panic!("expected RenameSession, got {other:?}"),
        }

        app.engine.sessions[0].title = Some("shiny".to_string());
        app.open_rename_session();
        match &app.prompt {
            PromptState::RenameSession { input, .. } => assert_eq!(input.text, "shiny"),
            other => panic!("expected RenameSession, got {other:?}"),
        }
    }

    /// An agent in a worktree the person made is renamed by name alone: the
    /// dialog offers no box to rename its branch, which is the person's.
    #[test]
    fn the_rename_dialog_offers_no_branch_box_for_a_persons_worktree() {
        let mut app = test_app(default_bindings());
        let managed = app.engine.sessions[0]
            .workspace
            .as_managed()
            .unwrap()
            .clone();
        app.engine.sessions[0].workspace =
            dux_core::model::AgentWorkspace::External(dux_core::model::ExternalWorkspace {
                project_id: managed.project_id,
                project_path: managed.project_path,
                source_branch: managed.source_branch,
                branch_name: managed.branch_name,
                initial_branch: managed.initial_branch,
                worktree_path: managed.worktree_path,
            });

        app.open_rename_session();

        match &app.prompt {
            PromptState::RenameSession { branch_named, .. } => {
                assert!(!*branch_named, "the branch box is offered");
            }
            other => panic!("expected RenameSession, got {other:?}"),
        }
    }

    /// An empty name confirms as a reset: the custom name is cleared and the
    /// label is the branch name again.
    #[test]
    fn an_empty_rename_resets_the_label_to_the_branch() {
        let mut app = test_app(default_bindings());
        app.engine.sessions[0].title = Some("shiny".to_string());
        app.open_rename_session();
        if let PromptState::RenameSession { input, .. } = &mut app.prompt {
            *input = TextInput::with_text(String::new());
        }

        app.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE))
            .unwrap();

        assert!(matches!(app.prompt, PromptState::None), "the dialog closed");
        assert_eq!(app.engine.sessions[0].title, None);
        assert_eq!(app.engine.sessions[0].display_label(), "agent-branch");
        assert!(
            app.status.text().contains("branch name \"agent-branch\""),
            "the status names what the label fell back to: {}",
            app.status.text()
        );
    }

    /// An empty name cannot confirm a new agent either: the dialog stays up
    /// with the request, the pet-name setting, the copy-changes choice and the
    /// answered review-copy question, and the status line says what is wrong.
    #[test]
    fn an_empty_create_agent_name_keeps_the_dialog_and_what_was_entered() {
        let mut app = test_app(default_bindings());
        app.prompt = PromptState::NameNewAgent {
            request: CreateAgentRequest::ForkSession {
                project: app.engine.projects[0].clone(),
                source_session: Box::new(app.engine.sessions[0].clone()),
                source_label: "agent-branch".to_string(),
                custom_name: None,
            },
            input: TextInput::with_text(String::new()),
            randomize_name: true,
            randomized_name: Some("pet-name".to_string()),
            copy_changes: true,
            uncommitted_files: None,
            copy_start_warning: None,
            review_copy: Some(crate::app::ReviewCopyQuestion {
                warned: "diverged:pr-head-review".to_string(),
                warning: dux_core::prose::Prose::new()
                    .text("Pushes from this agent would land on ")
                    .name("pr-head-review")
                    .text(", not on the pull request."),
                agreed: true,
            }),
            focus: NameNewAgentFocus::Input,
        };

        app.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE))
            .unwrap();

        let PromptState::NameNewAgent {
            request,
            input,
            randomize_name,
            randomized_name,
            copy_changes,
            review_copy,
            ..
        } = &app.prompt
        else {
            panic!("the dialog must stay open, got {:?}", app.prompt);
        };
        assert!(
            matches!(request, CreateAgentRequest::ForkSession { .. }),
            "the fork request must survive the refusal"
        );
        assert_eq!(input.text, "", "the field keeps what was typed");
        assert!(*randomize_name);
        assert_eq!(randomized_name.as_deref(), Some("pet-name"));
        assert!(*copy_changes);
        assert_eq!(
            review_copy.as_ref().map(|question| question.agreed),
            Some(true)
        );
        assert_eq!(app.status.text(), "Agent name cannot be empty.");
    }

    #[test]
    fn apply_rename_session_says_so_when_the_name_cannot_be_saved() {
        let mut app = test_app(default_bindings());
        let sid = app.engine.sessions[0].id.clone();
        let original_title = app.engine.sessions[0].title.clone();
        app.engine
            .session_store
            .upsert_session(&app.engine.sessions[0])
            .unwrap();
        rusqlite::Connection::open(&app.engine.paths.sessions_db_path)
            .unwrap()
            .execute_batch(
                "create trigger refuse_session_update before update on agent_sessions \
                 begin select raise(abort, 'disk is full'); end",
            )
            .unwrap();

        app.apply_rename_session(
            &sid,
            "brand-new-name",
            dux_core::engine::BranchRename::NameOnly,
        );

        assert_eq!(app.engine.sessions[0].title, original_title);
        assert_eq!(app.status.tone(), crate::statusline::StatusTone::Error);
        assert!(
            app.status.text().contains("disk is full"),
            "{}",
            app.status.text()
        );
    }

    #[test]
    fn fork_selected_session_sets_busy_state_and_keeps_fresh_create_flow() {
        let mut app = test_app(default_bindings());

        app.fork_selected_session();

        match &app.prompt {
            PromptState::NameNewAgent {
                request,
                input,
                randomize_name,
                focus,
                ..
            } => {
                assert!(matches!(request, CreateAgentRequest::ForkSession { .. }));
                assert_eq!(input.text, "");
                assert!(!*randomize_name);
                assert_eq!(*focus, NameNewAgentFocus::Input);
            }
            other => panic!("expected name-new-agent prompt, got {other:?}"),
        }
        assert!(!app.engine.is_in_flight(&InFlightKey::CreateAgent));
    }

    /// The save writes the detected base and nothing else: a change made to
    /// the project's row meanwhile stays.
    #[test]
    fn saving_the_inspected_branch_leaves_the_rest_of_the_project_alone() {
        let mut app = test_app(default_bindings());
        let project = inspect_and_hold_the_save(&mut app);
        app.engine
            .session_store
            .update_project_default_provider(&project.id, Some("codex"))
            .unwrap();

        crate::app::test_support::finish_ui_jobs(&mut app);

        let stored = app.engine.session_store.load_projects().unwrap();
        let row = stored.iter().find(|p| p.id == project.id).expect("row");
        assert_eq!(row.default_provider.as_deref(), Some("codex"));
        assert_eq!(row.leading_branch.as_deref(), Some("main"));
    }

    /// A project removed while its base was being saved is not written back,
    /// and no create goes on for it.
    #[test]
    fn saving_the_inspected_branch_skips_a_project_removed_meanwhile() {
        let mut app = test_app(default_bindings());
        let project = inspect_and_hold_the_save(&mut app);
        app.engine.projects.retain(|p| p.id != project.id);
        rusqlite::Connection::open(&app.engine.paths.sessions_db_path)
            .unwrap()
            .execute("delete from projects where id = ?1", [&project.id])
            .unwrap();

        crate::app::test_support::finish_ui_jobs(&mut app);

        let stored = app.engine.session_store.load_projects().unwrap();
        assert!(stored.iter().all(|p| p.id != project.id), "written back");
        assert!(matches!(app.prompt, PromptState::None));
    }

    #[test]
    fn the_inspected_branch_is_saved_before_the_create_goes_on() {
        let mut app = test_app(default_bindings());
        let project = app.selected_project().cloned().expect("selected project");
        app.begin_new_agent_for_project(project.clone());
        app.engine
            .worker_tx
            .send(WorkerEvent::CreateAgentBranchInspected {
                project,
                result: Ok(CreateAgentBranchInspection {
                    current_branch: "main".to_string(),
                    leading_branch: "main".to_string(),
                    copy_start_warning: None,
                }),
                status_op_id: None,
            })
            .unwrap();
        app.drain_events();
        assert!(matches!(app.prompt, PromptState::None), "{:?}", app.prompt);
        assert_eq!(app.status.tone(), crate::statusline::StatusTone::Busy);

        crate::app::test_support::finish_ui_jobs(&mut app);
        assert!(matches!(app.prompt, PromptState::NameNewAgent { .. }));
    }

    #[test]
    fn create_agent_known_non_default_branch_opens_name_prompt_with_leading_branch() {
        let mut app = test_app(default_bindings());
        let repo_path = PathBuf::from(&app.engine.projects[0].path);
        set_remote_default(&repo_path, "main");
        run_git(&repo_path, &["switch", "-c", "feature"]);

        let project = app.selected_project().cloned().expect("selected project");
        app.begin_new_agent_for_project(project);
        complete_create_agent_branch_inspection(&mut app, "feature", "main");

        match &app.prompt {
            PromptState::NameNewAgent { request, .. } => match request {
                CreateAgentRequest::NewProject { project, .. } => {
                    assert_eq!(project.current_branch, "feature");
                    assert_eq!(project.leading_branch.as_deref(), Some("main"));
                }
                other => panic!("expected new project request, got {other:?}"),
            },
            other => panic!("expected name-new-agent prompt, got {other:?}"),
        }
    }

    #[test]
    fn create_agent_heuristic_feature_opens_name_prompt_with_stored_branch() {
        let mut app = test_app(default_bindings());
        let repo_path = PathBuf::from(&app.engine.projects[0].path);
        run_git(&repo_path, &["switch", "-c", "feature"]);

        let project = app.selected_project().cloned().expect("selected project");
        app.begin_new_agent_for_project(project);
        complete_create_agent_branch_inspection(&mut app, "feature", "main");

        assert!(matches!(app.prompt, PromptState::NameNewAgent { .. }));
    }

    #[test]
    fn create_agent_unknown_default_on_main_opens_name_prompt() {
        let mut app = test_app(default_bindings());

        let project = app.selected_project().cloned().expect("selected project");
        app.begin_new_agent_for_project(project);
        complete_create_agent_branch_inspection(&mut app, "main", "main");

        assert!(matches!(app.prompt, PromptState::NameNewAgent { .. }));
    }

    #[test]
    fn new_project_agent_existing_branch_opens_use_existing_prompt() {
        let mut app = test_app(default_bindings());
        let repo_path = PathBuf::from(&app.engine.projects[0].path);
        run_git(&repo_path, &["branch", "reuse-me"]);

        app.prompt = PromptState::NameNewAgent {
            request: CreateAgentRequest::NewProject {
                project: app.engine.projects[0].clone(),
                custom_name: None,
                use_existing_branch: false,
                pull_before_create: false,
                copy_uncommitted_changes: false,
                cloned: None,
            },
            input: TextInput::with_text("reuse-me".to_string()),
            randomize_name: false,
            randomized_name: None,
            copy_changes: false,
            uncommitted_files: None,
            copy_start_warning: None,
            review_copy: None,
            focus: NameNewAgentFocus::Input,
        };

        app.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE))
            .unwrap();
        // Git is asked on a worker: the key returns with the dialog closed and
        // a busy, and the question follows the answer.
        assert!(matches!(app.prompt, PromptState::None));
        assert_eq!(app.status.tone(), crate::statusline::StatusTone::Busy);
        drain_until(&mut app, "confirm-use-existing-branch prompt", |app| {
            matches!(app.prompt, PromptState::ConfirmUseExistingBranch { .. })
        });

        match &app.prompt {
            PromptState::ConfirmUseExistingBranch {
                request,
                branch_name,
                location,
                focus,
            } => {
                assert!(matches!(request, CreateAgentRequest::NewProject { .. }));
                assert_eq!(branch_name, "reuse-me");
                assert_eq!(*location, crate::git::BranchLocation::Local);
                assert_eq!(*focus, ConfirmFocus::Cancel);
            }
            other => panic!("expected use-existing-branch prompt, got {other:?}"),
        }
    }

    #[test]
    fn name_new_agent_arrows_move_the_caret_and_leave_focus_alone() {
        // Left/Right belong to the shared ToggleSelection key set, which this
        // modal reads as "cycle focus". The field is a single-line text input,
        // so the arrows must reach it instead.
        let mut app = test_app(default_bindings());
        app.prompt = PromptState::NameNewAgent {
            request: CreateAgentRequest::NewProject {
                project: app.engine.projects[0].clone(),
                custom_name: None,
                use_existing_branch: false,
                pull_before_create: false,
                copy_uncommitted_changes: false,
                cloned: None,
            },
            input: TextInput::with_text("agent".to_string()),
            randomize_name: false,
            randomized_name: None,
            copy_changes: false,
            uncommitted_files: None,
            copy_start_warning: None,
            review_copy: None,
            focus: NameNewAgentFocus::Input,
        };

        app.handle_key(KeyEvent::new(KeyCode::Left, KeyModifiers::NONE))
            .unwrap();

        match &app.prompt {
            PromptState::NameNewAgent { input, focus, .. } => {
                assert_eq!(input.cursor, 4, "Left should move the caret one char back");
                assert_eq!(
                    *focus,
                    NameNewAgentFocus::Input,
                    "Left must not move focus off the field"
                );
            }
            other => panic!("expected NameNewAgent, got {other:?}"),
        }

        app.handle_key(KeyEvent::new(KeyCode::Right, KeyModifiers::NONE))
            .unwrap();

        match &app.prompt {
            PromptState::NameNewAgent { input, focus, .. } => {
                assert_eq!(input.cursor, 5, "Right should move the caret forward");
                assert_eq!(
                    *focus,
                    NameNewAgentFocus::Input,
                    "Right must not move focus off the field"
                );
            }
            other => panic!("expected NameNewAgent, got {other:?}"),
        }
    }

    #[test]
    fn name_new_agent_h_and_l_still_type_into_the_field() {
        let mut app = test_app(default_bindings());
        app.prompt = PromptState::NameNewAgent {
            request: CreateAgentRequest::NewProject {
                project: app.engine.projects[0].clone(),
                custom_name: None,
                use_existing_branch: false,
                pull_before_create: false,
                copy_uncommitted_changes: false,
                cloned: None,
            },
            input: TextInput::with_text(String::new()),
            randomize_name: false,
            randomized_name: None,
            copy_changes: false,
            uncommitted_files: None,
            copy_start_warning: None,
            review_copy: None,
            focus: NameNewAgentFocus::Input,
        };

        for c in ['h', 'l'] {
            app.handle_key(KeyEvent::new(KeyCode::Char(c), KeyModifiers::NONE))
                .unwrap();
        }

        match &app.prompt {
            PromptState::NameNewAgent { input, focus, .. } => {
                assert_eq!(input.text, "hl");
                assert_eq!(*focus, NameNewAgentFocus::Input);
            }
            other => panic!("expected NameNewAgent, got {other:?}"),
        }
    }

    #[test]
    fn create_agent_missing_leading_branch_sets_error_without_name_prompt() {
        let mut app = test_app(default_bindings());
        app.engine.projects[0].leading_branch = Some("missing-main".to_string());

        let project = app.selected_project().cloned().expect("selected project");
        app.begin_new_agent_for_project(project);
        drain_until(&mut app, "missing leading branch error status", |app| {
            app.status
                .text()
                .contains("leading branch \"missing-main\"")
        });

        assert!(matches!(app.prompt, PromptState::None));
        assert_eq!(app.status.tone(), crate::statusline::StatusTone::Error);
        assert!(
            app.status
                .text()
                .contains("Restore that branch or re-add the project")
        );
    }

    #[test]
    fn project_branch_status_ready_marks_project_not_leading() {
        let mut app = test_app(default_bindings());

        app.engine
            .worker_tx
            .send(WorkerEvent::ProjectBranchStatusReady {
                project_id: app.engine.projects[0].id.clone(),
                result: Ok(("feature".to_string(), ProjectBranchStatus::NotLeading)),
            })
            .unwrap();

        app.drain_events();

        assert_eq!(app.engine.projects[0].current_branch, "feature");
        assert_eq!(
            app.engine.projects[0].branch_status,
            ProjectBranchStatus::NotLeading
        );
    }

    #[test]
    fn checkout_project_default_success_marks_project_leading() {
        let mut app = test_app(default_bindings());
        let mut project = app.engine.projects[0].clone();
        project.current_branch = "feature".to_string();
        project.branch_status = ProjectBranchStatus::NotLeading;
        app.engine.projects[0] = project.clone();

        app.engine
            .worker_tx
            .send(WorkerEvent::NonDefaultBranchCheckoutCompleted {
                action: NonDefaultBranchAction::CheckoutProjectDefault { project },
                target_branch: "main".to_string(),
                result: Ok(()),
                status_op_id: None,
            })
            .unwrap();

        app.drain_events();

        assert_eq!(app.engine.projects[0].current_branch, "main");
        assert_eq!(
            app.engine.projects[0].branch_status,
            ProjectBranchStatus::Leading
        );
        assert!(app.status.text().contains("Checked out \"main\""));
    }

    #[test]
    fn create_agent_prefills_name_when_randomized_default_enabled() {
        let mut app = test_app(default_bindings());
        app.engine
            .config
            .defaults
            .enable_randomized_pet_name_by_default = true;

        let project = app.selected_project().cloned().expect("selected project");
        app.begin_new_agent_for_project(project);
        complete_create_agent_branch_inspection(&mut app, "main", "main");

        match &app.prompt {
            PromptState::NameNewAgent {
                input,
                randomize_name,
                randomized_name,
                ..
            } => {
                assert!(*randomize_name);
                assert_ne!(input.text, "");
                assert_eq!(randomized_name.as_deref(), Some(input.text.as_str()));
            }
            other => panic!("expected name-new-agent prompt, got {other:?}"),
        }
    }

    #[test]
    fn fork_agent_prefills_name_when_randomized_default_enabled() {
        let mut app = test_app(default_bindings());
        app.engine
            .config
            .defaults
            .enable_randomized_pet_name_by_default = true;

        app.fork_selected_session();

        match &app.prompt {
            PromptState::NameNewAgent {
                request,
                input,
                randomize_name,
                randomized_name,
                ..
            } => {
                assert!(matches!(request, CreateAgentRequest::ForkSession { .. }));
                assert!(*randomize_name);
                assert_ne!(input.text, "");
                assert_eq!(randomized_name.as_deref(), Some(input.text.as_str()));
            }
            other => panic!("expected name-new-agent prompt, got {other:?}"),
        }
        assert!(!app.engine.is_in_flight(&InFlightKey::CreateAgent));
    }

    #[test]
    fn new_agent_with_no_projects_sets_error_and_opens_no_modal() {
        let mut app = test_app(default_bindings());
        app.engine.sessions.clear();
        app.engine.projects.clear();
        app.rebuild_left_items();

        app.execute_command("new-agent").unwrap();

        assert!(matches!(app.prompt, PromptState::None));
        assert_eq!(app.status.tone(), crate::statusline::StatusTone::Error);
        assert!(app.status.text().contains("No projects yet"));
    }

    #[test]
    fn fresh_agent_request_uses_pull_before_create_config_default() {
        let mut app = test_app(default_bindings());
        app.engine
            .config
            .defaults
            .pull_before_creating_agent_by_default = true;

        let project = app.selected_project().cloned().expect("selected project");
        app.begin_new_agent_for_project(project);
        complete_create_agent_branch_inspection(&mut app, "main", "main");

        match &app.prompt {
            PromptState::NameNewAgent { request, .. } => match request {
                CreateAgentRequest::NewProject {
                    pull_before_create, ..
                } => assert!(*pull_before_create),
                other => panic!("expected NewProject request, got {other:?}"),
            },
            other => panic!("expected NameNewAgent prompt, got {other:?}"),
        }
    }

    #[test]
    fn name_prompt_toggle_randomized_name_fills_and_clears_input() {
        let mut app = test_app(default_bindings());
        let project = app.selected_project().cloned().expect("selected project");
        app.begin_new_agent_for_project(project);
        complete_create_agent_branch_inspection(&mut app, "main", "main");

        app.handle_key(KeyEvent::new(KeyCode::Tab, KeyModifiers::NONE))
            .unwrap();
        app.handle_key(KeyEvent::new(KeyCode::Char(' '), KeyModifiers::NONE))
            .unwrap();

        let generated = match &app.prompt {
            PromptState::NameNewAgent {
                input,
                randomize_name,
                randomized_name,
                focus,
                ..
            } => {
                assert!(*randomize_name);
                assert_eq!(*focus, NameNewAgentFocus::RandomizedNameCheckbox);
                assert_ne!(input.text, "");
                assert_eq!(randomized_name.as_deref(), Some(input.text.as_str()));
                input.text.clone()
            }
            other => panic!("expected name-new-agent prompt, got {other:?}"),
        };

        app.handle_key(KeyEvent::new(KeyCode::Tab, KeyModifiers::NONE))
            .unwrap();
        app.handle_key(KeyEvent::new(KeyCode::BackTab, KeyModifiers::SHIFT))
            .unwrap();
        app.handle_key(KeyEvent::new(KeyCode::Char(' '), KeyModifiers::NONE))
            .unwrap();

        match &app.prompt {
            PromptState::NameNewAgent {
                input,
                randomize_name,
                randomized_name,
                ..
            } => {
                assert!(!*randomize_name);
                assert!(input.text.is_empty(), "generated name was {generated}");
                assert!(randomized_name.is_none());
            }
            other => panic!("expected name-new-agent prompt, got {other:?}"),
        }
    }

    #[test]
    fn fork_action_requires_selected_session() {
        let mut app = test_app(default_bindings());
        app.selected_left = 0;

        app.handle_key(KeyEvent::new(KeyCode::Char('f'), KeyModifiers::NONE))
            .unwrap();

        assert_eq!(app.status.tone(), crate::statusline::StatusTone::Error);
        assert!(
            app.status
                .text()
                .contains("Select an agent session first to fork.")
        );
    }

    #[test]
    fn fork_uses_source_session_project_not_manage_context() {
        let mut app = test_app(default_bindings());
        // A second project the fork could wrongly pick up.
        let mut other = app.engine.projects[0].clone();
        other.id = "project-2".to_string();
        other.name = "other".to_string();
        app.engine.projects.push(other);
        // Select the seeded session, which belongs to project-1.
        app.selected_left = app
            .left_items()
            .iter()
            .position(|i| matches!(i, LeftItem::Session(_)))
            .expect("session row");

        app.fork_selected_session();

        match &app.prompt {
            PromptState::NameNewAgent {
                request: CreateAgentRequest::ForkSession { project, .. },
                ..
            } => {
                assert_eq!(
                    project.id, "project-1",
                    "fork must use the source agent's project"
                );
            }
            other => panic!("expected a fork naming prompt, got {other:?}"),
        }
    }

    /// An earlier lookup that answers after the later one already answered
    /// still opens nothing, whether the later one failed or its prompt was
    /// opened and closed.
    #[test]
    fn an_earlier_lookup_answering_after_the_later_one_opens_nothing() {
        let endings: [(&str, bool); 2] = [
            ("the later lookup failed", false),
            ("the later lookup's prompt was closed", true),
        ];
        for (what, later_succeeds) in endings {
            let mut app = test_app(default_bindings());
            let project = app.engine.projects[0].clone();
            let earlier = register_pr_lookup_op(&mut app, &project.name);
            let later = register_pr_lookup_op(&mut app, &project.name);

            let later_result = if later_succeeds {
                Ok(resolved_pull_request(&project, 43, "feature/later"))
            } else {
                Err("gh pr view failed".into())
            };
            app.engine
                .worker_tx
                .send(WorkerEvent::PullRequestResolved {
                    result: later_result,
                    status_op_id: Some(later),
                })
                .expect("send the later answer");
            app.drain_events();
            if later_succeeds {
                assert!(
                    matches!(app.prompt, PromptState::NameNewAgent { .. }),
                    "test premise: the later lookup opened its prompt, got {:?}",
                    app.prompt
                );
                app.handle_key(crate::app::test_support::key(KeyCode::Esc))
                    .expect("close the prompt");
            }
            assert!(
                matches!(app.prompt, PromptState::None),
                "test premise: nothing is open when {what}, got {:?}",
                app.prompt
            );

            app.engine
                .worker_tx
                .send(WorkerEvent::PullRequestResolved {
                    result: Ok(resolved_pull_request(&project, 41, "feature/earlier")),
                    status_op_id: Some(earlier),
                })
                .expect("send the earlier answer");
            app.drain_events();

            assert!(
                matches!(app.prompt, PromptState::None),
                "the earlier lookup must not open its prompt after {what}, got {:?}",
                app.prompt
            );
        }
    }

    /// A lookup that answers after the user opened another dialog leaves that
    /// dialog alone: the prompt is not theirs to open over any more.
    #[test]
    fn a_lookup_that_answers_over_a_dialog_leaves_it_alone() {
        let mut app = test_app(default_bindings());
        let project = app.engine.projects[0].clone();
        let op_id = register_pr_lookup_op(&mut app, &project.name);
        app.prompt = PromptState::Command {
            input: TextInput::with_text("help".to_string()),
            selected: 0,
        };

        app.engine
            .worker_tx
            .send(WorkerEvent::PullRequestResolved {
                result: Ok(resolved_pull_request(&project, 42, "feature/second")),
                status_op_id: Some(op_id),
            })
            .expect("send the resolution");
        app.drain_events();

        assert!(
            matches!(app.prompt, PromptState::Command { .. }),
            "the dialog the user opened must stay, got {:?}",
            app.prompt
        );
    }

    /// A lookup that answers over the help overlay, the macro bar or a
    /// full-screen view leaves it alone: the prompt is not theirs to open.
    #[test]
    fn a_lookup_that_answers_over_an_overlay_leaves_it_alone() {
        type OpenOverlay = fn(&mut App);
        let overlays: [(&str, OpenOverlay); 3] = [
            ("the help overlay", |app| app.help_scroll = Some(0)),
            ("the macro bar", |app| {
                app.macro_bar = Some(crate::app::MacroBarState {
                    input: TextInput::new(),
                    selected: 0,
                    previous_input_target: InputTarget::None,
                });
            }),
            ("a full-screen view", |app| {
                app.fullscreen_overlay = crate::app::FullscreenOverlay::Terminal;
            }),
        ];
        for (what, open) in overlays {
            let mut app = test_app(default_bindings());
            let project = app.engine.projects[0].clone();
            let op_id = register_pr_lookup_op(&mut app, &project.name);
            open(&mut app);

            app.engine
                .worker_tx
                .send(WorkerEvent::PullRequestResolved {
                    result: Ok(resolved_pull_request(&project, 42, "feature/second")),
                    status_op_id: Some(op_id),
                })
                .expect("send the resolution");
            app.drain_events();

            assert!(
                matches!(app.prompt, PromptState::None),
                "the answer must not open its prompt over {what}, got {:?}",
                app.prompt
            );
        }
    }

    /// The record of the lookup this screen started last is spent once its own
    /// answer has been handled, so it never outlives what it describes.
    #[test]
    fn the_lookup_an_answer_belongs_to_is_forgotten_once_handled() {
        let mut app = test_app(default_bindings());
        let project = app.engine.projects[0].clone();
        let op_id = register_pr_lookup_op(&mut app, &project.name);
        assert_eq!(
            app.pending_pr_lookup_op,
            crate::app::PrLookupWait::ThisScreen(op_id.clone())
        );

        app.engine
            .worker_tx
            .send(WorkerEvent::PullRequestResolved {
                result: Err("gh pr view failed".into()),
                status_op_id: Some(op_id),
            })
            .expect("send the failure");
        app.drain_events();

        assert_eq!(
            app.pending_pr_lookup_op,
            crate::app::PrLookupWait::Nothing,
            "the lookup that answered must not stay the one awaited: {:?}",
            app.pending_pr_lookup_op
        );
    }

    /// The new agent's create follows the project as it is when git answers,
    /// not as it was when the name was confirmed.
    #[test]
    fn a_new_agent_create_reads_the_project_again_when_git_answers() {
        let mut app = test_app(default_bindings());
        let repo_path = PathBuf::from(&app.engine.projects[0].path);
        run_git(&repo_path, &["branch", "reuse-me"]);
        app.prompt = name_new_agent_prompt(&app, "reuse-me");

        app.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE))
            .unwrap();
        app.engine.projects[0].leading_branch = Some("changed-meanwhile".to_string());
        crate::app::test_support::finish_ui_jobs(&mut app);

        let PromptState::ConfirmUseExistingBranch {
            request: CreateAgentRequest::NewProject { project, .. },
            ..
        } = &app.prompt
        else {
            panic!("expected the attach question, got {:?}", app.prompt);
        };
        assert_eq!(project.leading_branch.as_deref(), Some("changed-meanwhile"));
    }

    /// A project removed while git was asked takes the create with it, out
    /// loud.
    #[test]
    fn a_new_agent_create_for_a_project_since_removed_says_so() {
        let mut app = test_app(default_bindings());
        app.prompt = name_new_agent_prompt(&app, "fresh-name");

        app.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE))
            .unwrap();
        app.engine.projects.clear();
        crate::app::test_support::finish_ui_jobs(&mut app);

        assert!(
            app.status.text().contains("is no longer in the workspace"),
            "{}",
            app.status.text()
        );
    }

    #[test]
    fn mouse_click_rename_input_moves_cursor() {
        let mut app = test_app(default_bindings());
        let sid = app.engine.sessions[0].id.clone();
        app.prompt = PromptState::RenameSession {
            session_id: sid,
            input: TextInput::with_text("rename me".to_string()),
            rename_branch: false,
            focus: RenameSessionFocus::Input,
            branch_named: true,
            open_pr: None,
            pushed: false,
        };
        install_rename_overlay(&mut app);

        app.handle_mouse(mouse(MouseEventKind::Down(MouseButton::Left), 29, 10));

        // The synthetic rect starts at column 24 and the field renders one
        // leading space, so column 29 sits on text character 4.
        match &app.prompt {
            PromptState::RenameSession { input, .. } => assert_eq!(input.cursor, 4),
            _ => panic!("expected rename prompt"),
        }
    }

    #[test]
    fn resume_fallback_retries_with_fresh_session_on_quick_exit() {
        let mut app = test_app(default_bindings());
        // Override the "codex" provider to use /bin/sh so the fallback spawn
        // works on CI where codex is not installed.
        app.engine.config.providers.commands.insert(
            "codex".to_string(),
            crate::config::ProviderCommandConfig {
                command: "/bin/sh".to_string(),
                ..Default::default()
            },
        );
        let session_id = app.engine.sessions[0].id.clone();
        let slot_tab = app.engine.sessions[0].slot_tab_id().to_string();
        let worktree = std::path::Path::new(
            app.engine.sessions[0]
                .managed_worktree()
                .expect("managed test session"),
        );
        // Spawn a process that exits immediately without producing output.
        let args = vec!["-c".to_string(), "exit 1".to_string()];
        let client =
            PtyClient::spawn("/bin/sh", &args, worktree, 24, 80, 1_000).expect("spawn quick-exit");
        app.engine
            .providers
            .insert(TabId::new(slot_tab.clone()), client);
        app.engine
            .mark_session_status(&session_id, SessionStatus::Active);
        app.engine
            .resume_fallback_candidates
            .insert(TabId::new(slot_tab.clone()), std::time::Instant::now());
        // The resumed launch was started here, so its fallback is this surface's.
        app.tui_fallback_tabs.insert(slot_tab.clone());
        app.selected_left = 1;
        app.session_surface = SessionSurface::Agent;

        // Wait for the process to exit.
        std::thread::sleep(std::time::Duration::from_millis(200));
        drain_until(&mut app, "resume fallback relaunch", |app| {
            app.engine.providers.contains_key(TabIdRef::new(&slot_tab))
                && !app
                    .engine
                    .is_in_flight(&InFlightKey::AgentLaunch(TabId::new(slot_tab.clone())))
                && app.status.text().contains("No prior session to resume")
        });

        assert!(
            app.engine.providers.contains_key(TabIdRef::new(&slot_tab)),
            "provider should still be present after fallback retry"
        );
        assert_eq!(app.engine.sessions[0].status, SessionStatus::Active);
        // The engine-initiated fallback relaunch is never
        // fullscreen-seeking, so it lands focused-but-minimized.
        assert_eq!(app.input_target, InputTarget::None);
        assert_eq!(app.fullscreen_overlay, FullscreenOverlay::None);
        assert_eq!(app.focus, FocusPane::Center);
        assert!(
            !app.engine
                .resume_fallback_candidates
                .contains_key(TabIdRef::new(&slot_tab)),
            "candidate should have been removed after fallback"
        );
        assert!(
            app.status.text().contains("No prior session to resume"),
            "status should inform user about fallback: {:?}",
            app.status.text()
        );
    }

    #[test]
    fn no_fallback_for_non_candidate_sessions() {
        let mut app = test_app(default_bindings());
        let session_id = app.engine.sessions[0].id.clone();
        let slot_tab = app.engine.sessions[0].slot_tab_id().to_string();
        let worktree = std::path::Path::new(
            app.engine.sessions[0]
                .managed_worktree()
                .expect("managed test session"),
        );
        // Spawn a process that exits immediately, but do NOT add it as a candidate.
        let args = vec!["-c".to_string(), "exit 1".to_string()];
        let client =
            PtyClient::spawn("/bin/sh", &args, worktree, 24, 80, 1_000).expect("spawn quick-exit");
        app.engine
            .providers
            .insert(TabId::new(slot_tab.clone()), client);
        app.engine
            .mark_session_status(&session_id, SessionStatus::Active);
        // Deliberately not adding to resume_fallback_candidates.
        app.selected_left = 1;
        app.session_surface = SessionSurface::Agent;

        std::thread::sleep(std::time::Duration::from_millis(200));
        drain_until(&mut app, "provider to exit and clear", |app| {
            !app.engine.providers.contains_key(TabIdRef::new(&slot_tab))
        });

        // Without being a candidate, the session should just go to detached.
        assert!(
            !app.engine.providers.contains_key(TabIdRef::new(&slot_tab)),
            "provider should have been removed"
        );
        assert_eq!(app.engine.sessions[0].status, SessionStatus::Detached);
    }

    #[test]
    fn zero_exit_clears_desired_running() {
        let mut app = test_app(default_bindings());
        let session_id = app.engine.sessions[0].id.clone();
        let slot_tab = app.engine.sessions[0].slot_tab_id().to_string();
        let worktree = std::path::Path::new(
            app.engine.sessions[0]
                .managed_worktree()
                .expect("managed test session"),
        );
        let args = vec!["-c".to_string(), "exit 0".to_string()];
        let client =
            PtyClient::spawn("/bin/sh", &args, worktree, 24, 80, 1_000).expect("spawn zero-exit");
        app.engine
            .providers
            .insert(TabId::new(slot_tab.clone()), client);
        app.engine
            .mark_session_desired_running(&session_id, dux_core::model::DesiredRunning::Running);
        app.engine
            .mark_session_status(&session_id, SessionStatus::Active);

        std::thread::sleep(std::time::Duration::from_millis(200));
        drain_until(&mut app, "provider to exit and clear", |app| {
            !app.engine.providers.contains_key(TabIdRef::new(&slot_tab))
        });

        assert!(!app.engine.sessions[0].desired_running);
        let loaded = app
            .engine
            .session_store
            .load_sessions()
            .expect("load sessions");
        assert!(!loaded[0].desired_running);
    }

    #[test]
    fn nonzero_exit_keeps_desired_running() {
        let mut app = test_app(default_bindings());
        let session_id = app.engine.sessions[0].id.clone();
        let slot_tab = app.engine.sessions[0].slot_tab_id().to_string();
        let worktree = std::path::Path::new(
            app.engine.sessions[0]
                .managed_worktree()
                .expect("managed test session"),
        );
        let args = vec!["-c".to_string(), "exit 1".to_string()];
        let client = PtyClient::spawn("/bin/sh", &args, worktree, 24, 80, 1_000)
            .expect("spawn nonzero-exit");
        app.engine
            .providers
            .insert(TabId::new(slot_tab.clone()), client);
        app.engine
            .mark_session_desired_running(&session_id, dux_core::model::DesiredRunning::Running);
        app.engine
            .mark_session_status(&session_id, SessionStatus::Active);

        std::thread::sleep(std::time::Duration::from_millis(200));
        drain_until(&mut app, "provider to exit and clear", |app| {
            !app.engine.providers.contains_key(TabIdRef::new(&slot_tab))
        });

        assert!(app.engine.sessions[0].desired_running);
        let loaded = app
            .engine
            .session_store
            .load_sessions()
            .expect("load sessions");
        assert!(loaded[0].desired_running);
    }

    #[test]
    fn quick_nonzero_exit_reports_minimal_output() {
        let mut app = test_app(default_bindings());
        let session_id = app.engine.sessions[0].id.clone();
        let slot_tab = app.engine.sessions[0].slot_tab_id().to_string();
        let worktree = std::path::Path::new(
            app.engine.sessions[0]
                .managed_worktree()
                .expect("managed test session"),
        );
        let args = vec![
            "-c".to_string(),
            "echo 'custom provider failed'; exit 1".to_string(),
        ];
        let client = PtyClient::spawn("/bin/sh", &args, worktree, 24, 80, 1_000)
            .expect("spawn nonzero-output");
        app.engine
            .providers
            .insert(TabId::new(slot_tab.clone()), client);
        app.engine
            .mark_session_desired_running(&session_id, dux_core::model::DesiredRunning::Running);
        app.engine
            .mark_session_status(&session_id, SessionStatus::Active);
        app.selected_left = 1;
        app.session_surface = SessionSurface::Agent;

        std::thread::sleep(std::time::Duration::from_millis(200));
        drain_until(&mut app, "quick nonzero exit error status", |app| {
            app.status.text().contains("custom provider failed")
        });

        assert_eq!(app.status.tone(), crate::statusline::StatusTone::Error);
        assert!(
            app.status.text().contains("custom provider failed"),
            "status should include provider output, got: {:?}",
            app.status.text()
        );
    }

    #[test]
    fn startup_auto_reopens_eligible_sessions() {
        let mut app = test_app(default_bindings());
        let slot_tab = app.engine.sessions[0].slot_tab_id().to_string();
        app.engine.config.providers.commands.insert(
            "codex".to_string(),
            crate::config::ProviderCommandConfig {
                command: "/bin/sh".to_string(),
                args: Vec::new(),
                resume_args: Some(vec!["-c".to_string(), "sleep 5".to_string()]),
                ..Default::default()
            },
        );
        app.engine.config.ui.auto_reopen_agents = true;
        app.engine.sessions[0].desired_running = true;
        app.engine
            .tabs_wanted_running
            .insert(TabId::new(slot_tab.clone()));

        app.restore_sessions();
        drain_until(&mut app, "startup auto-reopen agent launch", |app| {
            app.engine.providers.contains_key(TabIdRef::new(&slot_tab))
                && !app
                    .engine
                    .is_in_flight(&InFlightKey::AgentLaunch(TabId::new(slot_tab.clone())))
                && app.engine.sessions[0].status == SessionStatus::Active
        });

        assert!(app.engine.providers.contains_key(TabIdRef::new(&slot_tab)));
        assert_eq!(app.engine.sessions[0].status, SessionStatus::Active);
    }

    /// The terminal UI's start reads each agent's worktree record once, however many agents
    /// it restores.
    #[test]
    fn a_start_reads_each_agents_worktree_record_once() {
        let mut app = test_app(default_bindings());
        let template = app.engine.sessions[0].clone();
        let mut sessions = Vec::new();
        for id in ["s-one", "s-two", "s-three"] {
            let folder = app.engine.paths.root.join(id);
            std::fs::create_dir_all(&folder).unwrap();
            let mut session = template.clone();
            session.id = id.to_string();
            session.slot_tab_id = format!("{id}-slot");
            session
                .workspace
                .as_managed_mut()
                .expect("managed test session")
                .worktree_path = folder.to_string_lossy().into_owned();
            app.engine.session_store.create_session(&session).unwrap();
            sessions.push(session);
        }
        app.engine.sessions = sessions;
        let scratch = std::mem::replace(
            &mut app.test_scratch_dirs,
            dux_core::test_scratch::ScratchDirs::new(),
        );
        let engine = app.into_engine();
        let reads = engine.session_store.count_agent_record_reads_for_tests();
        let bindings = default_bindings();
        let interactive_patterns = bindings.interactive_byte_patterns();
        let signals = crate::app::SignalHandles {
            sigwinch_flag: Arc::new(std::sync::atomic::AtomicBool::new(false)),
            sigwinch_sig_id: None,
            resize_wake: None,
            shutdown_flag: Arc::new(std::sync::atomic::AtomicBool::new(false)),
            shutdown_sig_ids: Vec::new(),
        };

        let mut app = App::assemble(
            engine,
            bindings,
            interactive_patterns,
            signals,
            crate::statusline::KeyedStatusController::with_clear_after(Duration::from_secs(5)),
            &crate::theme::Theme::fallback(),
            &crate::app::SessionRestore::Restore,
        );
        app.test_scratch_dirs = scratch;

        assert_eq!(reads.load(std::sync::atomic::Ordering::SeqCst), 3);
    }

    /// The terminal UI's start reads each agent's worktree record before it reopens anything:
    /// an agent whose record reads reopens, and one whose record cannot be read is left alone,
    /// alone, saying why.
    #[test]
    fn startup_reopens_all_but_an_agent_whose_record_cannot_be_read() {
        let mut app = test_app(default_bindings());
        app.engine.config.providers.commands.insert(
            "codex".to_string(),
            crate::config::ProviderCommandConfig {
                command: "/bin/sh".to_string(),
                resume_args: Some(vec!["-c".to_string(), "sleep 5".to_string()]),
                ..Default::default()
            },
        );
        app.engine.config.ui.auto_reopen_agents = true;
        let template = app.engine.sessions[0].clone();
        let mut sessions = Vec::new();
        for id in ["s-read", "s-unread"] {
            let folder = app.engine.paths.root.join(id);
            std::fs::create_dir_all(&folder).unwrap();
            let mut session = template.clone();
            session.id = id.to_string();
            session.slot_tab_id = format!("{id}-slot");
            session.desired_running = true;
            session
                .workspace
                .as_managed_mut()
                .expect("managed test session")
                .worktree_path = folder.to_string_lossy().into_owned();
            app.engine.session_store.create_session(&session).unwrap();
            app.engine
                .tabs_wanted_running
                .insert(TabId::new(session.slot_tab_id.clone()));
            sessions.push(session);
        }
        app.engine.sessions = sessions;
        let unreadable = rusqlite::Connection::open(&app.engine.paths.sessions_db_path)
            .unwrap()
            .execute(
                "update worktree_records set dev = 'not a number' where id = \
                 (select worktree_id from agent_records where agent_id = 's-unread')",
                [],
            )
            .unwrap();
        assert_eq!(unreadable, 1, "the agent's worktree has a record");
        let running =
            |app: &App, slot: &str| app.engine.providers.contains_key(TabIdRef::new(slot));

        app.restore_sessions();
        drain_until(&mut app, "the readable agent's reopen", |app| {
            running(app, "s-read-slot")
                && !app
                    .engine
                    .is_in_flight(&InFlightKey::AgentLaunch(TabId::new("s-read-slot")))
        });

        assert!(!running(&app, "s-unread-slot"));
        assert_eq!(app.engine.worktree_unconfirmed_prose("s-read"), None);
        let said = app
            .engine
            .worktree_unconfirmed_prose("s-unread")
            .expect("the agent whose record cannot be read is out of reach")
            .plain();
        assert!(
            said.contains("could not read its record of this agent's worktree"),
            "{said}"
        );
    }

    /// The terminal UI starts while one agent's worktree sits on a drive that
    /// stopped answering: the other agent reopens, the silent one stays listed
    /// and the status line says why, and it reopens once its folder answers.
    /// The drive is a stand-in that holds dux's own question about the folder.
    #[test]
    fn startup_goes_on_without_an_agent_folder_that_does_not_answer() {
        let mut app = test_app(default_bindings());
        app.engine.config.providers.commands.insert(
            "codex".to_string(),
            crate::config::ProviderCommandConfig {
                command: "/bin/sh".to_string(),
                resume_args: Some(vec!["-c".to_string(), "sleep 5".to_string()]),
                ..Default::default()
            },
        );
        app.engine.config.ui.auto_reopen_agents = true;
        let dead = app.engine.paths.root.join("dead");
        std::fs::create_dir_all(&dead).unwrap();
        let mut silent = app.engine.sessions[0].clone();
        silent.id = "session-2".to_string();
        silent.slot_tab_id = "session-2-slot".to_string();
        silent
            .workspace
            .as_managed_mut()
            .expect("managed test session")
            .worktree_path = dead.to_string_lossy().into_owned();
        app.engine.sessions.push(silent);
        for session in &mut app.engine.sessions {
            session.desired_running = true;
        }
        let slots: Vec<String> = app
            .engine
            .sessions
            .iter()
            .map(|session| session.slot_tab_id().to_string())
            .collect();
        for slot in &slots {
            app.engine
                .tabs_wanted_running
                .insert(TabId::new(slot.clone()));
        }
        let running =
            |app: &App, slot: &str| app.engine.providers.contains_key(TabIdRef::new(slot));

        let silenced = dux_core::folder_wait::silence(&dead);
        let started = std::time::Instant::now();
        app.restore_sessions();
        assert!(
            started.elapsed() < std::time::Duration::from_secs(5),
            "the start waited for the folder that does not answer"
        );
        drain_until(&mut app, "the answering agent's reopen", |app| {
            running(app, &slots[0])
        });
        assert!(!running(&app, &slots[1]));
        assert_eq!(app.engine.sessions[1].status, SessionStatus::Detached);
        app.run_tick_work();
        assert!(
            !app.status.text().contains("did not answer"),
            "too early to call the drive silent"
        );
        silenced.pass_the_wait();
        app.run_tick_work();
        assert!(
            app.status.text().contains("did not answer"),
            "{:?}",
            app.status.text()
        );

        // The late agent opens at the size a start would give it now.
        let focused = app
            .selected_terminal_surface_id()
            .expect("a part has the focus");
        app.pty_sizes.insert(focused, (31, 101));
        assert_eq!(app.pty_size_for_launch(), (31, 101));

        drop(silenced);
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while !running(&app, &slots[1]) {
            assert!(
                std::time::Instant::now() < deadline,
                "the agent never reopened once its folder answered"
            );
            app.run_tick_work();
            app.drain_events();
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        let late = app
            .engine
            .providers
            .get(TabIdRef::new(&slots[1]))
            .expect("running");
        assert_eq!(late.grid_size(), Some((31, 101)));
        assert!(
            !app.status.text().contains("did not answer"),
            "the message on screen goes once the folder answers: {:?}",
            app.status.text()
        );
    }

    #[test]
    fn startup_auto_reopen_respects_global_project_and_agent_opt_outs() {
        let mut app = test_app(default_bindings());
        app.engine.config.providers.commands.insert(
            "codex".to_string(),
            crate::config::ProviderCommandConfig {
                command: "/bin/sh".to_string(),
                resume_args: Some(vec!["-c".to_string(), "sleep 5".to_string()]),
                ..Default::default()
            },
        );
        app.engine.sessions[0].desired_running = true;
        let slot_tab = app.engine.sessions[0].slot_tab_id().to_owned();
        app.engine.tabs_wanted_running.insert(slot_tab);

        app.engine.config.ui.auto_reopen_agents = false;
        app.restore_sessions();
        assert!(app.engine.providers.is_empty());

        app.engine.config.ui.auto_reopen_agents = true;
        app.engine.projects[0].auto_reopen_agents = Some(false);
        app.restore_sessions();
        assert!(app.engine.providers.is_empty());

        app.engine.projects[0].auto_reopen_agents = None;
        app.engine.sessions[0].auto_reopen_enabled = false;
        app.restore_sessions();
        assert!(app.engine.providers.is_empty());
    }

    #[test]
    fn hung_resume_falls_back_to_fresh_session_once() {
        let mut app = test_app(default_bindings());
        app.engine.config.providers.commands.insert(
            "opencode".to_string(),
            crate::config::ProviderCommandConfig {
                command: "/bin/sh".to_string(),
                args: vec!["-c".to_string(), "sleep 5".to_string()],
                resume_args: Some(vec!["-c".to_string(), "sleep 5".to_string()]),
                resume_wait_timeout_ms: Some(10),
                ..Default::default()
            },
        );
        app.engine.sessions[0].provider = ProviderKind::from_str("opencode");
        let session_id = app.engine.sessions[0].id.clone();
        let slot_tab = app.engine.sessions[0].slot_tab_id().to_string();
        let worktree = std::path::Path::new(
            app.engine.sessions[0]
                .managed_worktree()
                .expect("managed test session"),
        );
        let args = vec!["-c".to_string(), "sleep 5".to_string()];
        let client =
            PtyClient::spawn("/bin/sh", &args, worktree, 24, 80, 1_000).expect("spawn hung resume");
        app.engine
            .providers
            .insert(TabId::new(slot_tab.clone()), client);
        app.engine
            .mark_session_status(&session_id, SessionStatus::Active);
        app.engine.resume_fallback_candidates.insert(
            TabId::new(slot_tab.clone()),
            std::time::Instant::now()
                .checked_sub(std::time::Duration::from_millis(20))
                .expect("the monotonic clock reads past the offset a test steps back"),
        );
        app.selected_left = 1;
        app.session_surface = SessionSurface::Agent;

        drain_until(&mut app, "hung resume timeout fallback relaunch", |app| {
            app.engine.providers.contains_key(TabIdRef::new(&slot_tab))
                && !app
                    .engine
                    .is_in_flight(&InFlightKey::AgentLaunch(TabId::new(slot_tab.clone())))
                && app.status.text().contains("Resume timed out")
        });

        assert!(
            app.engine.providers.contains_key(TabIdRef::new(&slot_tab)),
            "provider should still be present after timeout fallback"
        );
        assert_eq!(app.engine.sessions[0].status, SessionStatus::Active);
        assert!(
            !app.engine
                .resume_fallback_candidates
                .contains_key(TabIdRef::new(&slot_tab)),
            "candidate should have been removed after timeout fallback"
        );
        assert!(
            app.status.text().contains("Resume timed out"),
            "status should inform user about timeout fallback: {:?}",
            app.status.text()
        );
    }

    #[test]
    fn hung_fresh_session_does_not_retry_forever() {
        let mut app = test_app(default_bindings());
        app.engine.config.providers.commands.insert(
            "opencode".to_string(),
            crate::config::ProviderCommandConfig {
                command: "/bin/sh".to_string(),
                args: vec!["-c".to_string(), "sleep 5".to_string()],
                resume_args: Some(vec!["-c".to_string(), "sleep 5".to_string()]),
                resume_wait_timeout_ms: Some(10),
                ..Default::default()
            },
        );
        app.engine.sessions[0].provider = ProviderKind::from_str("opencode");
        let session_id = app.engine.sessions[0].id.clone();
        let slot_tab = app.engine.sessions[0].slot_tab_id().to_string();
        let worktree = std::path::Path::new(
            app.engine.sessions[0]
                .managed_worktree()
                .expect("managed test session"),
        );
        let args = vec!["-c".to_string(), "sleep 5".to_string()];
        let client =
            PtyClient::spawn("/bin/sh", &args, worktree, 24, 80, 1_000).expect("spawn fresh hang");
        app.engine
            .providers
            .insert(TabId::new(slot_tab.clone()), client);
        app.engine
            .mark_session_status(&session_id, SessionStatus::Active);

        app.drain_events();
        std::thread::sleep(std::time::Duration::from_millis(30));
        app.drain_events();

        assert!(app.engine.providers.contains_key(TabIdRef::new(&slot_tab)));
        assert!(app.engine.resume_fallback_candidates.is_empty());
    }

    #[test]
    fn toggle_project_auto_reopen_persists_opt_out() {
        let mut app = test_app(default_bindings());
        // Flat model: resolves the selected agent's project (projects[0]).

        app.execute_command("toggle-project-auto-reopen-agents")
            .expect("toggle project auto-reopen");
        drain_until(&mut app, "project auto-reopen disabled status", |app| {
            app.status
                .text()
                .contains("Startup auto-reopen disabled for project")
        });

        assert_eq!(app.engine.projects[0].auto_reopen_agents, Some(false));
        let persisted = app
            .engine
            .session_store
            .load_projects()
            .expect("load projects");
        assert_eq!(persisted[0].auto_reopen_agents, Some(false));
        assert!(
            app.status
                .text()
                .contains("Startup auto-reopen disabled for project")
        );
    }

    #[test]
    fn toggle_agent_auto_reopen_persists_session_opt_out() {
        let mut app = test_app(default_bindings());

        app.execute_command("toggle-agent-auto-reopen")
            .expect("toggle agent auto-reopen");

        assert!(!app.engine.sessions[0].auto_reopen_enabled);
        let loaded = app
            .engine
            .session_store
            .load_sessions()
            .expect("load sessions");
        assert_eq!(loaded.len(), 1);
        assert!(!loaded[0].auto_reopen_enabled);
        assert!(
            app.status
                .text()
                .contains("Startup auto-reopen disabled for agent")
        );
    }

    #[test]
    fn name_new_agent_printable_types_while_input_focused() {
        let mut app = test_app(default_bindings());
        app.prompt = name_new_agent_prompt_with_focus(&app, NameNewAgentFocus::Input);

        app.handle_key(KeyEvent::new(KeyCode::Char('y'), KeyModifiers::NONE))
            .unwrap();

        match &app.prompt {
            PromptState::NameNewAgent { input, .. } => assert_eq!(input.text, "agenty"),
            other => panic!("expected NameNewAgent, got {other:?}"),
        }
    }

    #[test]
    fn one_matching_project_goes_straight_to_the_lookup() {
        let mut app = test_app(default_bindings());
        let project = app.engine.projects[0].clone();
        app.apply_pull_request_reference_resolution(
            "acme/widget#7".to_string(),
            "acme/widget",
            Ok(resolved(vec![project.clone()])),
            None,
            None,
        );
        assert!(
            matches!(app.prompt, PromptState::None),
            "one match proceeds with no further question, got {:?}",
            app.prompt
        );
        // The prompt going away proves nothing on its own: a cancel does that
        // too. What matters is that the lookup was handed THIS project and the
        // reference the user actually typed.
        assert_eq!(
            app.dispatched_pr_lookups,
            vec![(project.id, "acme/widget#7".to_string())]
        );
    }

    #[test]
    fn a_resolution_that_failed_says_so_rather_than_reporting_no_project() {
        let mut app = test_app(default_bindings());
        app.apply_pull_request_reference_resolution(
            "acme/widget#7".to_string(),
            "acme/widget",
            Err("worker panicked: boom".to_string()),
            None,
            None,
        );

        let status = app.status.text();
        assert!(
            status.contains("could not work out"),
            "a worker that fell over must be reported as a failure: {status}"
        );
        assert!(
            !status.contains("No project"),
            "dux never found out whether a project has it, so it must not say none does: {status}"
        );
        assert_eq!(app.dispatched_pr_lookups, Vec::<(String, String)>::new());
    }

    #[test]
    fn several_matching_projects_ask_which_one() {
        let mut app = test_app(default_bindings());
        let first = app.engine.projects[0].clone();
        let mut second = first.clone();
        second.id = "second".to_string();
        second.name = "widget-review".to_string();
        app.engine.projects.push(second.clone());

        app.apply_pull_request_reference_resolution(
            "acme/widget#7".to_string(),
            "acme/widget",
            Ok(resolved(vec![first.clone(), second.clone()])),
            None,
            None,
        );

        match &app.prompt {
            PromptState::PickProject {
                intent, entries, ..
            } => {
                assert_eq!(*intent, ProjectChooserIntent::FromPrReference);
                assert_eq!(
                    entries.len(),
                    2,
                    "only the two checkouts of that repository are worth showing"
                );
            }
            other => panic!("expected the project chooser, got {other:?}"),
        }
        assert!(app.status.text().contains("acme/widget"));
        assert_eq!(app.pending_pr_reference.as_deref(), Some("acme/widget#7"));
    }

    #[test]
    fn picking_a_project_after_resolution_completes_the_reference_already_typed() {
        let mut app = test_app(default_bindings());
        let project = app.engine.projects[0].clone();
        app.apply_pull_request_reference_resolution(
            "acme/widget#7".to_string(),
            "acme/widget",
            Ok(resolved(Vec::new())),
            None,
            None,
        );
        assert_eq!(app.pending_pr_reference.as_deref(), Some("acme/widget#7"));

        app.confirm_project_chooser_selection().expect("pick");
        assert_eq!(
            app.pending_pr_reference, None,
            "the reference is consumed by the pick rather than left to be inherited"
        );
        assert!(matches!(app.prompt, PromptState::None));
        // The pick has to COMPLETE the reference: the project the user chose,
        // and the text they typed, handed to the lookup together.
        assert_eq!(
            app.dispatched_pr_lookups,
            vec![(project.id.clone(), "acme/widget#7".to_string())]
        );

        // From the clone offer's form the picker is one stop away and keeps the
        // reference the user typed.
        let start = tempdir().expect("start folder");
        app.engine.config.defaults.start_directory = Some(start.path().display().to_string());
        open_pr_clone_form(
            &mut app,
            pr_offer(
                "fix-docs",
                dux_core::status_text::ReviewCopyOutlook::NotNeeded,
            ),
        );
        tap(&mut app, KeyCode::Tab);
        tap(&mut app, KeyCode::Tab);
        assert_eq!(
            clone_prompt_fields(&app).3,
            CloneProjectFocus::ChooseExisting
        );
        tap(&mut app, KeyCode::Enter);
        assert!(matches!(
            app.prompt,
            PromptState::PickProject {
                intent: ProjectChooserIntent::FromPrReference,
                ..
            }
        ));
        assert_eq!(app.pending_pr_reference.as_deref(), Some(PR_REFERENCE));
        app.confirm_project_chooser_selection().expect("pick");
        assert_eq!(
            app.dispatched_pr_lookups.last(),
            Some(&(project.id, PR_REFERENCE.to_string()))
        );
    }

    #[test]
    fn the_current_resolution_is_the_one_that_acts() {
        // The mirror image of the test above: the guard must not be so strict
        // that the answer the user IS waiting for is thrown away too. The
        // generation is stamped by hand rather than by a real submit, because a
        // real submit also spawns the real worker, whose own reply would race
        // this one down the same channel.
        let mut app = test_app(default_bindings());
        let project = app.engine.projects[0].clone();
        app.pending_pr_reference_op = Some("generation-1".to_string());

        app.engine
            .worker_tx
            .send(WorkerEvent::PullRequestReferenceResolved {
                raw_input: "acme/widget#1".to_string(),
                repository: "acme/widget".to_string(),
                result: Ok(resolved(vec![project.clone()])),
                offer: None,
                clone_unavailable: None,
                status_op_id: Some("generation-1".to_string()),
            })
            .expect("queue the reply");
        app.drain_events();

        assert_eq!(
            app.dispatched_pr_lookups,
            vec![(project.id, "acme/widget#1".to_string())]
        );
        assert!(
            app.pending_pr_reference_op.is_none(),
            "and the generation is spent, so a duplicate reply cannot act twice"
        );
    }

    #[test]
    fn a_reply_carrying_no_generation_at_all_acts_on_nothing() {
        let mut app = test_app(default_bindings());
        let project = app.engine.projects[0].clone();
        app.pending_pr_reference_op = None;

        app.engine
            .worker_tx
            .send(WorkerEvent::PullRequestReferenceResolved {
                raw_input: "acme/widget#1".to_string(),
                repository: "acme/widget".to_string(),
                result: Ok(resolved(vec![project])),
                offer: None,
                clone_unavailable: None,
                status_op_id: None,
            })
            .expect("queue the reply");
        app.drain_events();

        assert!(
            app.dispatched_pr_lookups.is_empty(),
            "an unstamped reply matches no generation, so it matches nothing"
        );
    }

    #[test]
    fn mouse_click_rename_input_lands_on_the_character_under_the_cursor() {
        use ratatui::Terminal;
        use ratatui::backend::TestBackend;

        let mut app = test_app(default_bindings());
        let sid = app.engine.sessions[0].id.clone();
        app.prompt = PromptState::RenameSession {
            session_id: sid,
            input: TextInput::with_text("abcdef".to_string()),
            rename_branch: false,
            focus: RenameSessionFocus::Input,
            branch_named: true,
            open_pr: None,
            pushed: false,
        };
        let backend = TestBackend::new(120, 40);
        let mut terminal = Terminal::new(backend).expect("terminal");
        terminal
            .draw(|frame| app.render(frame))
            .expect("render frame");
        let OverlayMouseLayout::RenameSession { input, .. } = app.overlay_layout.active else {
            panic!("rename modal must publish its input rect");
        };

        // The field renders one leading space, so 'c' is drawn at inner.x + 1 + 2.
        app.handle_mouse(mouse(
            MouseEventKind::Down(MouseButton::Left),
            input.x + 1 + 2,
            input.y,
        ));

        match &app.prompt {
            PromptState::RenameSession { input, .. } => assert_eq!(input.cursor, 2),
            other => panic!("expected rename prompt, got {other:?}"),
        }
    }

    #[test]
    fn mouse_click_name_new_agent_input_lands_on_the_character_under_the_cursor() {
        use ratatui::Terminal;
        use ratatui::backend::TestBackend;

        let mut app = test_app(default_bindings());
        app.prompt = PromptState::NameNewAgent {
            request: CreateAgentRequest::NewProject {
                project: app.engine.projects[0].clone(),
                custom_name: None,
                use_existing_branch: false,
                pull_before_create: false,
                copy_uncommitted_changes: false,
                cloned: None,
            },
            input: TextInput::with_text("abcdef".to_string()),
            randomize_name: false,
            randomized_name: None,
            copy_changes: false,
            uncommitted_files: None,
            copy_start_warning: None,
            review_copy: None,
            focus: NameNewAgentFocus::Input,
        };
        let backend = TestBackend::new(120, 40);
        let mut terminal = Terminal::new(backend).expect("terminal");
        terminal
            .draw(|frame| app.render(frame))
            .expect("render frame");
        let OverlayMouseLayout::NameNewAgent { input, .. } = app.overlay_layout.active else {
            panic!("new-agent modal must publish its input rect");
        };

        app.handle_mouse(mouse(
            MouseEventKind::Down(MouseButton::Left),
            input.x + 1 + 2,
            input.y,
        ));

        match &app.prompt {
            PromptState::NameNewAgent { input, .. } => assert_eq!(input.cursor, 2),
            other => panic!("expected name-new-agent prompt, got {other:?}"),
        }
    }

    /// The refusals a create meets before it starts, and every busy sentence it
    /// shows, name the agent and project as chips.
    #[test]
    fn create_statuses_draw_agent_and_project_names_as_chips() {
        // The project the create was for is gone.
        let mut app = test_app(default_bindings());
        let mut gone = app.engine.projects[0].clone();
        gone.id = "project-gone".to_string();
        app.continue_create_agent_after_preflight(
            CreateAgentRequest::NewProject {
                project: gone,
                custom_name: None,
                use_existing_branch: false,
                pull_before_create: false,
                copy_uncommitted_changes: false,
                cloned: None,
            },
            "feature".to_string(),
            dux_core::git::CreateAgentBranchPlan::Fresh,
        );
        assert!(
            crate::app::test_support::status_chip_names(&app, "create for a gone project")
                .contains(&"feature".to_string()),
            "{}",
            app.status.text()
        );

        let mut app = test_app(default_bindings());
        app.input_target = InputTarget::MacroText;
        app.continue_create_agent_after_preflight(
            CreateAgentRequest::NewProject {
                project: app.engine.projects[0].clone(),
                custom_name: None,
                use_existing_branch: false,
                pull_before_create: false,
                copy_uncommitted_changes: false,
                cloned: None,
            },
            "feature".to_string(),
            dux_core::git::CreateAgentBranchPlan::ExistingBranch {
                location: dux_core::git::BranchLocation::Local,
            },
        );
        assert!(
            crate::app::test_support::status_chip_names(&app, "existing branch create")
                .contains(&"feature".to_string()),
            "{}",
            app.status.text()
        );

        // Every busy sentence a create shows names every name its request
        // carries: the agent, the project, the source agent, the folder and the
        // pull request.
        for request in every_create_request() {
            let busy = App::create_agent_request_message(&request, "feature");
            assert!(
                busy.segments().is_some(),
                "busy was built from a flattened string: {:?}",
                busy.message()
            );
            let names = status_text_chip_names(&busy);
            for expected in create_request_chip_names(&request) {
                assert!(
                    names.contains(&expected),
                    "{expected:?} must be a chip in {busy:?}"
                );
            }
        }

        // The busy keeps every chip it carries from the dispatch to the line.
        let mut app = test_app(default_bindings());
        let request = CreateAgentRequest::NewProject {
            project: app.engine.projects[0].clone(),
            custom_name: Some("feature".to_string()),
            use_existing_branch: false,
            pull_before_create: false,
            copy_uncommitted_changes: false,
            cloned: None,
        };
        let busy = App::create_agent_request_message(&request, "feature");
        app.dispatch_create_agent_request(request, busy.clone())
            .expect("dispatch the create");
        drain_worker_events_until(&mut app, "the dispatched busy", |app| {
            app.status.text().contains("Creating a new agent worktree")
        });
        let (_, _, shown) = app
            .status
            .most_recent_tui_status()
            .expect("the dispatched busy is on the line");
        assert!(
            shown.message().contains("Creating a new agent worktree"),
            "{}",
            shown.message()
        );
        let busy_names = status_text_chip_names(&busy);
        let shown_names = status_text_chip_names(&shown);
        for name in busy_names {
            assert!(
                shown_names.contains(&name),
                "{name:?} left the busy on its way to the line: {shown:?}"
            );
        }
    }

    /// The check whether a new agent's name is already a branch, when its worker
    /// stops, says so and names the branch as a chip.
    #[test]
    fn a_stopped_branch_name_check_chips_the_branch() {
        let mut app = test_app(default_bindings());
        let mut input = crate::app::text_input::TextInput::new();
        input.set_text("feature".to_string());
        app.prompt = PromptState::NameNewAgent {
            request: CreateAgentRequest::NewProject {
                project: app.engine.projects[0].clone(),
                custom_name: None,
                use_existing_branch: false,
                pull_before_create: false,
                copy_uncommitted_changes: false,
                cloned: None,
            },
            input,
            randomize_name: false,
            randomized_name: None,
            copy_changes: false,
            uncommitted_files: None,
            copy_start_warning: None,
            review_copy: None,
            focus: NameNewAgentFocus::Input,
        };
        crate::app::ui_jobs::fail_next_ui_job_worker();
        app.confirm_name_new_agent_prompt()
            .expect("confirm the agent name");

        drain_until(&mut app, "the stopped branch check", |app| {
            app.status
                .text()
                .contains("could not check whether a branch named")
        });
        assert_eq!(app.status.tone(), crate::statusline::StatusTone::Error);
        let names = crate::app::test_support::status_chip_names(&app, "the stopped branch check");
        assert!(
            names.contains(&"feature".to_string()),
            "the branch must be a chip: {}",
            app.status.text()
        );
    }

    /// Every name a create request carries that its busy sentence must draw as
    /// a chip, under the agent name "feature".
    fn create_request_chip_names(request: &CreateAgentRequest) -> Vec<String> {
        match request {
            CreateAgentRequest::NewProject { project, .. } => {
                vec!["feature".to_string(), project.name.clone()]
            }
            CreateAgentRequest::PullRequest {
                project, number, ..
            } => vec![
                "feature".to_string(),
                format!("PR #{number}"),
                project.name.clone(),
            ],
            CreateAgentRequest::Standalone { folder, .. } => vec![
                "feature".to_string(),
                dux_core::home_path::shorten_home(folder),
            ],
            CreateAgentRequest::StandaloneInNewFolder { root, .. } => vec![
                "feature".to_string(),
                dux_core::home_path::shorten_home(&dux_core::agent_folders::folder_path_for(
                    root, "feature",
                )),
            ],
            CreateAgentRequest::ForkSession { source_label, .. } => {
                vec!["feature".to_string(), source_label.clone()]
            }
            CreateAgentRequest::ExistingManagedWorktree {
                project,
                worktree_path,
                ..
            }
            | CreateAgentRequest::ExternalWorktree {
                project,
                worktree_path,
                ..
            } => vec![
                "feature".to_string(),
                worktree_path.display().to_string(),
                project.name.clone(),
            ],
        }
    }

    /// One create of every kind, for the busy-sentence test below.
    fn every_create_request() -> Vec<CreateAgentRequest> {
        let app = test_app(default_bindings());
        let project = app.engine.projects[0].clone();
        let session = app.engine.sessions[0].clone();
        let provider = ProviderKind::from_str("codex");
        let folder = std::path::PathBuf::from("/tmp/demo");
        vec![
            CreateAgentRequest::NewProject {
                project: project.clone(),
                custom_name: None,
                use_existing_branch: false,
                pull_before_create: false,
                copy_uncommitted_changes: false,
                cloned: None,
            },
            CreateAgentRequest::PullRequest {
                project: project.clone(),
                host: "github.com".to_string(),
                owner_repo: "octo/hello".to_string(),
                number: 42,
                title: "Fix".to_string(),
                state: "OPEN".to_string(),
                head_branch: "pr-head".to_string(),
                custom_name: None,
                use_existing_branch: false,
                review_copy: ReviewCopyConsent::default(),
                ask_id: None,
                agents: Vec::new(),
                cloned: None,
            },
            CreateAgentRequest::Standalone {
                folder: folder.clone(),
                title: "feature".to_string(),
                provider: provider.clone(),
                working_copies: Vec::new(),
            },
            CreateAgentRequest::StandaloneInNewFolder {
                root: folder.clone(),
                title: "feature".to_string(),
                provider,
            },
            CreateAgentRequest::ForkSession {
                project: project.clone(),
                source_session: Box::new(session),
                source_label: "source".to_string(),
                custom_name: None,
            },
            CreateAgentRequest::ExistingManagedWorktree {
                project: project.clone(),
                worktree_path: folder.clone(),
                branch_name: "source".to_string(),
                custom_name: None,
            },
            CreateAgentRequest::ExternalWorktree {
                project,
                worktree_path: folder,
                branch_name: "source".to_string(),
                custom_name: None,
                agents: Vec::new(),
                projects: Vec::new(),
            },
        ]
    }

    /// The names a status text carries as chips.
    fn status_text_chip_names(status: &dux_core::status_text::StatusText) -> Vec<String> {
        let prose = status
            .prose()
            .unwrap_or_else(|| panic!("flattened status {:?}", status.message()));
        prose
            .segments()
            .iter()
            .filter_map(|segment| match segment {
                dux_core::prose::ProseSegment::Name { name, .. } => Some(name.clone()),
                dux_core::prose::ProseSegment::Text(_) => None,
            })
            .collect()
    }
    /// Opening a DIFF is a git read, and it goes through the same folder gate.
    /// Ungated it is worse than broken: the base version of every file comes
    /// back empty in a folder with no repository, which the diff renders as a
    /// fully added file.
    #[test]
    fn opening_a_diff_refuses_a_folder_with_no_repository_in_its_own_words() {
        let folder = tempfile::tempdir().expect("folder");
        std::fs::write(folder.path().join("notes.md"), "hello\n").expect("a file to diff");
        let mut app = test_app(default_bindings());
        select_standalone_agent(&mut app, folder.path());
        app.engine.folder_repo_statuses.insert(
            app.engine.sessions[0].id.clone(),
            dux_core::git::FolderRepoStatus::NoRepo,
        );
        app.engine.unstaged_files = vec![changed_file("notes.md", "M", 1, 0)];
        app.right_section = RightSection::Unstaged;
        app.files_index = 0;

        app.open_diff_for_selected_file();

        assert!(
            !matches!(app.center_mode, CenterMode::Diff { .. }),
            "no diff is opened for a folder git cannot answer for"
        );
        assert_eq!(app.status.tone(), crate::statusline::StatusTone::Error);
        assert!(
            app.status.text().contains("no git repository"),
            "got {}",
            app.status.text()
        );
    }

    /// Opening a diff must not compute it. Everything expensive rides a worker,
    /// so the call returns with the pane switched, empty, and a request in
    /// flight; the lines arrive on a later tick.
    #[test]
    fn opening_a_diff_returns_before_the_diff_is_computed() {
        let repo = tempfile::tempdir().expect("repo");
        let mut app = test_app(default_bindings());
        select_a_modified_file_in_a_repo(&mut app, repo.path());

        app.open_diff_for_selected_file();

        let CenterMode::Diff { ref lines, .. } = app.center_mode else {
            panic!("the pane switched to the diff view");
        };
        assert!(
            lines.is_empty(),
            "nothing is rendered until the worker answers"
        );
        let pending = app.pending_diff.as_ref().expect("a request is in flight");
        assert_eq!(pending.key.rel_path, "notes.md");

        // The worker's answer fills the pane on a later drain.
        let answer = pending
            .rx
            .recv_timeout(std::time::Duration::from_secs(30))
            .expect("the worker answers");
        let (tx, rx) = std::sync::mpsc::channel();
        tx.send(answer).expect("hand it back for the drain");
        app.pending_diff.as_mut().expect("pending").rx = rx;
        app.drain_pending_diff();

        let CenterMode::Diff { ref lines, .. } = app.center_mode else {
            panic!("still the diff view");
        };
        assert!(
            lines.iter().any(|line| line.to_string().contains("+world")),
            "the computed diff landed"
        );
        assert!(app.pending_diff.is_none(), "the request is retired");
    }

    /// A diff of a big file can easily outlast the user's interest in it. An
    /// answer whose request is no longer the pending one is dropped: painting
    /// it would show one file's diff under another file's name.
    #[test]
    fn a_superseded_diff_answer_is_dropped() {
        let repo = tempfile::tempdir().expect("repo");
        let mut app = test_app(default_bindings());
        select_a_modified_file_in_a_repo(&mut app, repo.path());

        app.open_diff_for_selected_file();
        let stale_key = app.pending_diff.as_ref().expect("pending").key.clone();
        let real_answer = app
            .pending_diff
            .as_ref()
            .expect("pending")
            .rx
            .recv_timeout(std::time::Duration::from_secs(30))
            .expect("the worker answers");
        assert_eq!(real_answer.key, stale_key);

        // The user asked again (a line-numbers toggle, say) before the first
        // answer was drained, so the pending key moved on.
        app.view_prefs.show_diff_line_numbers = !app.view_prefs.show_diff_line_numbers;
        app.refresh_current_diff();
        let live_key = app.pending_diff.as_ref().expect("pending").key.clone();
        assert_ne!(live_key, stale_key);

        // Deliver the stale answer on the live channel.
        let (tx, rx) = std::sync::mpsc::channel();
        tx.send(real_answer).expect("send the stale answer");
        app.pending_diff.as_mut().expect("pending").rx = rx;
        app.drain_pending_diff();

        let CenterMode::Diff { ref lines, .. } = app.center_mode else {
            panic!("still the diff view");
        };
        assert!(
            lines.is_empty(),
            "the superseded answer never reaches the pane"
        );
    }

    #[test]
    fn rename_session_uses_custom_dialog_confirm_binding() {
        let mut app = test_app(bindings_with_overrides(&[(Action::Confirm, &["tab"])]));
        app.prompt = PromptState::RenameSession {
            session_id: "session-1".to_string(),
            input: TextInput::with_text("agent-label".to_string()),
            rename_branch: false,
            focus: RenameSessionFocus::Input,
            branch_named: true,
            open_pr: None,
            pushed: false,
        };

        app.handle_key(KeyEvent::new(KeyCode::Tab, KeyModifiers::NONE))
            .unwrap();

        assert!(matches!(app.prompt, PromptState::None));
        assert_eq!(
            app.engine.sessions[0].title.as_deref(),
            Some("agent-label"),
            "custom confirm binding should apply the rename"
        );
    }

    #[test]
    fn rename_tab_cycles_focus_and_only_space_flips_the_checkbox() {
        let mut app = test_app(default_bindings());
        app.prompt = PromptState::RenameSession {
            session_id: "session-1".to_string(),
            input: TextInput::with_text("test".to_string()),
            rename_branch: true,
            focus: RenameSessionFocus::Input,
            branch_named: true,
            open_pr: None,
            pushed: false,
        };

        // Tab moves focus onto the checkbox, leaving its value alone.
        app.handle_key(KeyEvent::new(KeyCode::Tab, KeyModifiers::NONE))
            .unwrap();

        match &app.prompt {
            PromptState::RenameSession {
                rename_branch,
                focus,
                ..
            } => {
                assert_eq!(*focus, RenameSessionFocus::RenameBranchCheckbox);
                assert!(*rename_branch, "Tab must not change the value");
            }
            other => panic!("expected RenameSession, got {other:?}"),
        }

        // Space acts on the focused control.
        app.handle_key(KeyEvent::new(KeyCode::Char(' '), KeyModifiers::NONE))
            .unwrap();

        match &app.prompt {
            PromptState::RenameSession {
                rename_branch,
                input,
                focus,
                ..
            } => {
                assert!(!*rename_branch, "Space should toggle the focused checkbox");
                assert_eq!(*focus, RenameSessionFocus::RenameBranchCheckbox);
                assert_eq!(input.text, "test", "Space must not reach the name field");
            }
            other => panic!("expected RenameSession, got {other:?}"),
        }

        // Tab again returns focus to the field, still without touching it.
        app.handle_key(KeyEvent::new(KeyCode::Tab, KeyModifiers::NONE))
            .unwrap();

        match &app.prompt {
            PromptState::RenameSession {
                rename_branch,
                focus,
                ..
            } => {
                assert_eq!(*focus, RenameSessionFocus::Input);
                assert!(!*rename_branch, "the second Tab must not change the value");
            }
            other => panic!("expected RenameSession, got {other:?}"),
        }
    }

    #[test]
    fn rename_shift_tab_moves_focus_backwards_without_changing_the_checkbox() {
        let mut app = test_app(default_bindings());
        app.prompt = PromptState::RenameSession {
            session_id: "session-1".to_string(),
            input: TextInput::with_text("test".to_string()),
            rename_branch: true,
            focus: RenameSessionFocus::Input,
            branch_named: true,
            open_pr: None,
            pushed: false,
        };

        app.handle_key(KeyEvent::new(KeyCode::BackTab, KeyModifiers::SHIFT))
            .unwrap();

        match &app.prompt {
            PromptState::RenameSession {
                rename_branch,
                focus,
                ..
            } => {
                assert_eq!(*focus, RenameSessionFocus::RenameBranchCheckbox);
                assert!(*rename_branch, "Shift-Tab must not change the value");
            }
            other => panic!("expected RenameSession, got {other:?}"),
        }
    }

    #[test]
    fn rename_movement_keys_navigate_while_the_checkbox_has_focus() {
        // `h`/`l` and the horizontal arrows belong to the field only while the
        // field has focus. On the checkbox there is no caret to move, so they
        // navigate back to the field and never change the value.
        for code in [
            KeyCode::Char('h'),
            KeyCode::Char('l'),
            KeyCode::Left,
            KeyCode::Right,
        ] {
            let mut app = test_app(default_bindings());
            app.prompt = PromptState::RenameSession {
                session_id: "session-1".to_string(),
                input: TextInput::with_text("agent".to_string()),
                rename_branch: true,
                focus: RenameSessionFocus::RenameBranchCheckbox,
                branch_named: true,
                open_pr: None,
                pushed: false,
            };

            app.handle_key(KeyEvent::new(code, KeyModifiers::NONE))
                .unwrap();

            match &app.prompt {
                PromptState::RenameSession {
                    input,
                    rename_branch,
                    focus,
                    ..
                } => {
                    assert_eq!(
                        *focus,
                        RenameSessionFocus::Input,
                        "{code:?} should navigate off the checkbox"
                    );
                    assert!(*rename_branch, "{code:?} must not change the value");
                    assert_eq!(input.text, "agent", "{code:?} must not edit the field");
                }
                other => panic!("expected RenameSession, got {other:?}"),
            }
        }
    }

    #[test]
    fn rename_arrows_move_the_caret_and_leave_the_checkbox_alone() {
        // Left/Right are part of the shared ToggleSelection key set, but this
        // modal owns a single-line text field: the arrows must reach it.
        let mut app = test_app(default_bindings());
        app.prompt = PromptState::RenameSession {
            session_id: "session-1".to_string(),
            input: TextInput::with_text("agent".to_string()),
            rename_branch: true,
            focus: RenameSessionFocus::Input,
            branch_named: true,
            open_pr: None,
            pushed: false,
        };

        app.handle_key(KeyEvent::new(KeyCode::Left, KeyModifiers::NONE))
            .unwrap();

        match &app.prompt {
            PromptState::RenameSession {
                input,
                rename_branch,
                ..
            } => {
                assert_eq!(input.cursor, 4, "Left should move the caret one char back");
                assert!(
                    *rename_branch,
                    "Left must not toggle the rename-branch checkbox"
                );
            }
            other => panic!("expected RenameSession, got {other:?}"),
        }

        app.handle_key(KeyEvent::new(KeyCode::Right, KeyModifiers::NONE))
            .unwrap();

        match &app.prompt {
            PromptState::RenameSession {
                input,
                rename_branch,
                ..
            } => {
                assert_eq!(input.cursor, 5, "Right should move the caret forward");
                assert!(
                    *rename_branch,
                    "Right must not toggle the rename-branch checkbox"
                );
            }
            other => panic!("expected RenameSession, got {other:?}"),
        }
    }

    /// With the branch box ticked an empty name cannot confirm: the dialog
    /// stays up and the status line says why, and nothing is renamed.
    #[test]
    fn an_empty_name_with_the_branch_box_ticked_keeps_the_dialog_open() {
        let mut app = test_app(default_bindings());
        app.engine.sessions[0].title = Some("shiny".to_string());
        app.prompt = PromptState::RenameSession {
            session_id: "session-1".to_string(),
            input: TextInput::with_text(String::new()),
            rename_branch: true,
            focus: RenameSessionFocus::Input,
            branch_named: true,
            open_pr: None,
            pushed: false,
        };

        app.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE))
            .unwrap();

        assert!(
            matches!(app.prompt, PromptState::RenameSession { .. }),
            "the dialog stays open"
        );
        assert_eq!(
            app.status.text(),
            dux_core::engine::branch_rename_refusal(
                &dux_core::engine::BranchRenameRejection::EmptyName
            )
        );
        assert_eq!(app.engine.sessions[0].title.as_deref(), Some("shiny"));
    }

    /// Any refusal keeps the dialog open with the name as typed, so it can be
    /// fixed rather than typed again, and the status line says why.
    #[test]
    fn a_refused_name_keeps_the_dialog_open_with_what_was_typed() {
        let mut app = test_app(default_bindings());
        app.engine.sessions[0].title = Some("shiny".to_string());
        app.prompt = PromptState::RenameSession {
            session_id: "session-1".to_string(),
            input: TextInput::with_text("-bad".to_string()),
            rename_branch: false,
            focus: RenameSessionFocus::Input,
            branch_named: true,
            open_pr: None,
            pushed: false,
        };

        app.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE))
            .unwrap();

        let PromptState::RenameSession { input, .. } = &app.prompt else {
            panic!("the dialog stays open")
        };
        assert_eq!(input.text, "-bad");
        assert_eq!(
            app.status.text(),
            dux_core::engine::branch_rename_refusal(
                &dux_core::engine::BranchRenameRejection::MalformedName
            )
        );
        assert_eq!(app.engine.sessions[0].title.as_deref(), Some("shiny"));
    }

    #[test]
    fn create_agent_always_opens_name_prompt_empty_by_default() {
        let mut app = test_app(default_bindings());

        let project = app.selected_project().cloned().expect("selected project");
        app.begin_new_agent_for_project(project);
        assert_eq!(app.status.tone(), crate::statusline::StatusTone::Busy);
        complete_create_agent_branch_inspection(&mut app, "main", "main");

        match &app.prompt {
            PromptState::NameNewAgent {
                request,
                input,
                randomize_name,
                focus,
                ..
            } => {
                assert!(matches!(request, CreateAgentRequest::NewProject { .. }));
                assert_eq!(input.text, "");
                assert!(!*randomize_name);
                assert_eq!(*focus, NameNewAgentFocus::Input);
            }
            other => panic!("expected name-new-agent prompt, got {other:?}"),
        }
        // Read the outcome from the status set, not the line: on a slow
        // machine the deferred "still reading changed files" spinner can take
        // the line first, which the queue allows, and the outcome waits behind it.
        let outcome =
            "Branch check complete for \"demo\". Confirm or edit the agent name to continue.";
        assert!(
            app.status
                .snapshot()
                .iter()
                .any(|s| s.tone == "info" && s.message == outcome),
            "the branch-check outcome must be recorded; got {:?}",
            app.status.snapshot()
        );
    }

    #[test]
    fn name_new_agent_tab_cycles_forward_and_shift_tab_cycles_backward() {
        let mut app = test_app(default_bindings());
        app.prompt = PromptState::NameNewAgent {
            request: CreateAgentRequest::NewProject {
                project: app.engine.projects[0].clone(),
                custom_name: None,
                use_existing_branch: false,
                pull_before_create: false,
                copy_uncommitted_changes: false,
                cloned: None,
            },
            input: TextInput::with_text("agent".to_string()),
            randomize_name: false,
            randomized_name: None,
            copy_changes: false,
            uncommitted_files: None,
            copy_start_warning: None,
            review_copy: None,
            focus: NameNewAgentFocus::Input,
        };

        let focus_now = |app: &App| match &app.prompt {
            PromptState::NameNewAgent { focus, .. } => *focus,
            other => panic!("expected NameNewAgent, got {other:?}"),
        };

        app.handle_key(KeyEvent::new(KeyCode::Tab, KeyModifiers::NONE))
            .unwrap();
        assert_eq!(focus_now(&app), NameNewAgentFocus::RandomizedNameCheckbox);
        app.handle_key(KeyEvent::new(KeyCode::Tab, KeyModifiers::NONE))
            .unwrap();
        assert_eq!(focus_now(&app), NameNewAgentFocus::CopyChangesCheckbox);
        app.handle_key(KeyEvent::new(KeyCode::Tab, KeyModifiers::NONE))
            .unwrap();
        assert_eq!(focus_now(&app), NameNewAgentFocus::Input);

        app.handle_key(KeyEvent::new(KeyCode::BackTab, KeyModifiers::SHIFT))
            .unwrap();
        assert_eq!(
            focus_now(&app),
            NameNewAgentFocus::CopyChangesCheckbox,
            "Shift-Tab should cycle backward"
        );
        app.handle_key(KeyEvent::new(KeyCode::BackTab, KeyModifiers::SHIFT))
            .unwrap();
        assert_eq!(focus_now(&app), NameNewAgentFocus::RandomizedNameCheckbox);
    }

    #[test]
    fn pull_request_agent_existing_branch_skips_use_existing_prompt() {
        let mut app = test_app(default_bindings());
        let repo_path = PathBuf::from(&app.engine.projects[0].path);
        run_git(&repo_path, &["branch", "feature/pr-42"]);
        app.engine.mark_in_flight(InFlightKey::CreateAgent);

        app.prompt = PromptState::NameNewAgent {
            request: CreateAgentRequest::PullRequest {
                project: app.engine.projects[0].clone(),
                host: "github.com".to_string(),
                owner_repo: "octocat/Hello-World".to_string(),
                number: 42,
                title: "Fix issue".to_string(),
                state: "OPEN".to_string(),
                head_branch: "feature/pr-42".to_string(),
                custom_name: Some("feature/pr-42".to_string()),
                use_existing_branch: false,
                agents: Vec::new(),
                review_copy: ReviewCopyConsent::default(),
                ask_id: None,
                cloned: None,
            },
            input: TextInput::with_text("feature/pr-42".to_string()),
            randomize_name: false,
            randomized_name: None,
            copy_changes: false,
            uncommitted_files: None,
            copy_start_warning: None,
            review_copy: None,
            focus: NameNewAgentFocus::Input,
        };

        app.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE))
            .unwrap();

        assert!(matches!(app.prompt, PromptState::None));
        assert_eq!(app.status.tone(), crate::statusline::StatusTone::Error);
        assert!(
            app.status
                .text()
                .contains("An agent is already being created or forked.")
        );
    }

    #[test]
    fn new_agent_from_chooser_opens_naming_modal_honoring_randomize_config() {
        // Creating a new agent from the project chooser must always open the
        // naming modal, and that modal must follow the user's
        // `enable_randomized_pet_name_by_default` config (never force a pet name).
        for randomize in [true, false] {
            let mut app = test_app(default_bindings());
            app.engine
                .config
                .defaults
                .enable_randomized_pet_name_by_default = randomize;
            let project = app.engine.projects[0].clone();
            let inspection = dux_core::worker::CreateAgentBranchInspection {
                current_branch: "main".to_string(),
                leading_branch: "main".to_string(),
                copy_start_warning: None,
            };
            // This is the branch-inspection completion the chooser's new-agent
            // path dispatches into; it is what opens the naming prompt.
            app.continue_create_agent_after_branch_inspection(project, inspection);
            match &app.prompt {
                PromptState::NameNewAgent {
                    request,
                    randomize_name,
                    input,
                    ..
                } => {
                    assert!(matches!(request, CreateAgentRequest::NewProject { .. }));
                    assert_eq!(
                        *randomize_name, randomize,
                        "the naming modal's randomize toggle must follow config",
                    );
                    if randomize {
                        assert!(!input.text.is_empty(), "a pet name is prefilled when on");
                    } else {
                        assert!(input.text.is_empty(), "no pet name is forced when off");
                    }
                }
                other => panic!("expected name-new-agent prompt, got {other:?}"),
            }
        }
    }

    /// The prompt shows the core's warning under the copy box while it is ticked, and
    /// drops it when the box is unticked.
    #[test]
    fn the_new_agent_prompt_warns_of_a_local_start_only_while_the_copy_box_is_ticked() {
        let mut app = test_app(default_bindings());
        app.engine
            .config
            .defaults
            .copy_uncommitted_changes_by_default = true;
        let project = app.engine.projects[0].clone();
        app.continue_create_agent_after_branch_inspection(
            project,
            dux_core::worker::CreateAgentBranchInspection {
                current_branch: "main".to_string(),
                leading_branch: "main".to_string(),
                copy_start_warning: Some(
                    dux_core::prose::Prose::new()
                        .text("The agent will start from the local ")
                        .quoted("main")
                        .text(", behind origin."),
                ),
            },
        );
        let frame = |app: &mut App| {
            let mut terminal = ratatui::Terminal::new(ratatui::backend::TestBackend::new(120, 40))
                .expect("terminal");
            terminal.draw(|frame| app.render(frame)).expect("render");
            let buffer = terminal.backend().buffer();
            (0..buffer.area.height)
                .map(|y| {
                    (0..buffer.area.width)
                        .map(|x| buffer[(x, y)].symbol())
                        .collect::<String>()
                })
                .collect::<Vec<_>>()
                .join("\n")
        };

        assert!(
            frame(&mut app).contains("The agent will start from the local"),
            "{}",
            frame(&mut app)
        );
        if let PromptState::NameNewAgent { copy_changes, .. } = &mut app.prompt {
            *copy_changes = false;
        }
        assert!(!frame(&mut app).contains("The agent will start from the local"));
    }

    #[test]
    fn new_agent_opens_chooser_listing_all_projects_with_agent_counts() {
        let mut app = test_app(default_bindings());
        // The fixture seeds one project ("demo") with one session; add a second,
        // agent-less project so the chooser must surface both.
        add_agentless_project(&mut app, "project-2", "empty");

        app.execute_command("new-agent").unwrap();

        match &app.prompt {
            PromptState::PickProject {
                intent, entries, ..
            } => {
                assert_eq!(*intent, ProjectChooserIntent::NewAgent);
                assert_eq!(entries.len(), 2);
                let demo = entries.iter().find(|e| e.id == "project-1").unwrap();
                assert_eq!(demo.agent_count, 1);
                let empty = entries.iter().find(|e| e.id == "project-2").unwrap();
                assert_eq!(empty.agent_count, 0);
            }
            other => panic!("expected PickProject prompt, got {other:?}"),
        }
    }

    #[test]
    fn chooser_new_agent_on_agentless_project_proceeds_to_branch_inspection() {
        let mut app = test_app(default_bindings());
        // Point the second project at a real repo so branch inspection can run.
        let scratch = tempfile::tempdir().expect("tempdir");
        let repo = scratch.path().join("second-repo");
        app.test_scratch_dirs.push(scratch);
        std::fs::create_dir_all(&repo).unwrap();
        init_test_repo(&repo);
        app.engine.projects.push(Project {
            id: "project-2".to_string(),
            name: "second".to_string(),
            path: repo.to_string_lossy().to_string(),
            explicit_default_provider: None,
            default_provider: ProviderKind::from_str("codex"),
            leading_branch: Some("main".to_string()),
            auto_reopen_agents: None,
            startup_command: None,
            env: BTreeMap::default(),
            current_branch: "main".to_string(),
            branch_status: ProjectBranchStatus::Unknown,
            path_missing: false,
            created_at: None,
        });

        app.execute_command("new-agent").unwrap();
        // Move to the agent-less second project and confirm.
        app.handle_key(KeyEvent::new(KeyCode::Down, KeyModifiers::NONE))
            .unwrap();
        app.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE))
            .unwrap();

        assert_eq!(app.status.tone(), crate::statusline::StatusTone::Busy);
        // Simulate the branch-inspection worker returning for the chosen project.
        let project = app.engine.projects[1].clone();
        assert_eq!(project.id, "project-2");
        app.engine
            .worker_tx
            .send(WorkerEvent::CreateAgentBranchInspected {
                project,
                result: Ok(CreateAgentBranchInspection {
                    current_branch: "main".to_string(),
                    leading_branch: "main".to_string(),
                    copy_start_warning: None,
                }),
                status_op_id: None,
            })
            .unwrap();
        app.drain_events();
        crate::app::test_support::finish_ui_jobs(&mut app);

        match &app.prompt {
            PromptState::NameNewAgent { request, .. } => match request {
                CreateAgentRequest::NewProject { project, .. } => {
                    assert_eq!(project.id, "project-2");
                }
                other => panic!("expected NewProject request, got {other:?}"),
            },
            other => panic!("expected NameNewAgent prompt, got {other:?}"),
        }
    }

    #[test]
    fn pr_chooser_respects_gh_gate() {
        let mut app = test_app(default_bindings());
        // gh integration is disabled in the fixture, so the command must fail
        // fast without opening the chooser.
        assert!(!app.github_pr_agent_command_available());

        app.execute_command("new-agent-from-pr").unwrap();

        assert!(matches!(app.prompt, PromptState::None));
        assert_eq!(app.status.tone(), crate::statusline::StatusTone::Error);
        assert!(
            app.status
                .text()
                .contains("GitHub PR agent creation requires")
        );
    }

    /// Escape from a project's action list steps back to the project list,
    /// with the same project under the cursor, and a second Escape closes it.
    #[test]
    fn esc_closes_the_project_chooser() {
        let mut app = test_app(default_bindings());
        let other = add_agentless_project(&mut app, "project-2", "empty");
        app.execute_command("manage-projects").unwrap();
        assert!(matches!(app.prompt, PromptState::PickProject { .. }));
        let row_of_other = match &app.prompt {
            PromptState::PickProject { entries, .. } => entries
                .iter()
                .position(|entry| entry.id == other)
                .expect("the agent-less project is listed"),
            _ => unreachable!(),
        };
        for _ in 0..row_of_other {
            app.handle_key(KeyEvent::new(KeyCode::Down, KeyModifiers::NONE))
                .unwrap();
        }

        app.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE))
            .unwrap();
        assert!(
            matches!(app.prompt, PromptState::ProjectActions(_)),
            "Enter opens the project's actions, got {:?}",
            app.prompt
        );

        app.handle_key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE))
            .unwrap();
        match &app.prompt {
            PromptState::PickProject {
                intent,
                entries,
                list,
            } => {
                assert_eq!(*intent, ProjectChooserIntent::Manage);
                let visible = list.visible_indices(entries, pick_project_matches);
                assert_eq!(
                    entries[visible[list.selected]].id, other,
                    "the project list comes back on the project it left from"
                );
            }
            other => panic!("Escape steps back to the project list, got {other:?}"),
        }

        app.handle_key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE))
            .unwrap();
        assert!(matches!(app.prompt, PromptState::None));
    }

    /// The fresh-agent prompt has exactly three focus stops (input, pet-name
    /// checkbox, copy checkbox) and no pull-before-create checkbox.
    #[test]
    fn fresh_agent_prompt_does_not_expose_pull_before_create_checkbox() {
        let mut app = test_app(default_bindings());
        app.engine
            .config
            .defaults
            .pull_before_creating_agent_by_default = true;

        let project = app.selected_project().cloned().expect("selected project");
        app.begin_new_agent_for_project(project);
        complete_create_agent_branch_inspection(&mut app, "main", "main");

        let expect_focus = |app: &App, expected: NameNewAgentFocus| match &app.prompt {
            PromptState::NameNewAgent { focus, .. } => assert_eq!(*focus, expected),
            other => panic!("expected NameNewAgent prompt, got {other:?}"),
        };

        app.handle_key(KeyEvent::new(KeyCode::Tab, KeyModifiers::NONE))
            .unwrap();
        expect_focus(&app, NameNewAgentFocus::RandomizedNameCheckbox);

        app.handle_key(KeyEvent::new(KeyCode::Tab, KeyModifiers::NONE))
            .unwrap();
        expect_focus(&app, NameNewAgentFocus::CopyChangesCheckbox);

        app.handle_key(KeyEvent::new(KeyCode::Tab, KeyModifiers::NONE))
            .unwrap();
        expect_focus(&app, NameNewAgentFocus::Input);
    }

    /// Fork prompts never show the copy checkbox: forks always copy, so the
    /// focus cycle stays two stops.
    #[test]
    fn fork_prompt_has_no_copy_checkbox_focus_stop() {
        let mut app = test_app(default_bindings());
        app.fork_selected_session();
        assert!(matches!(
            &app.prompt,
            PromptState::NameNewAgent {
                request: CreateAgentRequest::ForkSession { .. },
                ..
            }
        ));

        app.handle_key(KeyEvent::new(KeyCode::Tab, KeyModifiers::NONE))
            .unwrap();
        match &app.prompt {
            PromptState::NameNewAgent { focus, .. } => {
                assert_eq!(*focus, NameNewAgentFocus::RandomizedNameCheckbox);
            }
            other => panic!("expected NameNewAgent prompt, got {other:?}"),
        }

        app.handle_key(KeyEvent::new(KeyCode::Tab, KeyModifiers::NONE))
            .unwrap();
        match &app.prompt {
            PromptState::NameNewAgent { focus, .. } => assert_eq!(*focus, NameNewAgentFocus::Input),
            other => panic!("expected NameNewAgent prompt, got {other:?}"),
        }
    }

    /// Confirming the prompt writes the checkbox value into the `NewProject`
    /// request (verified via the use-existing-branch detour, which carries the
    /// finished request without dispatching a worker).
    #[test]
    fn name_prompt_confirm_writes_copy_checkbox_into_request() {
        let mut app = test_app(default_bindings());
        let repo_path = PathBuf::from(&app.engine.projects[0].path);
        run_git(&repo_path, &["branch", "reuse-me"]);

        app.prompt = PromptState::NameNewAgent {
            request: CreateAgentRequest::NewProject {
                project: app.engine.projects[0].clone(),
                custom_name: None,
                use_existing_branch: false,
                pull_before_create: false,
                // Deliberately stale: the checkbox value must overwrite it.
                copy_uncommitted_changes: false,
                cloned: None,
            },
            input: TextInput::with_text("reuse-me".to_string()),
            randomize_name: false,
            randomized_name: None,
            copy_changes: true,
            uncommitted_files: None,
            copy_start_warning: None,
            review_copy: None,
            focus: NameNewAgentFocus::Input,
        };

        app.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE))
            .unwrap();
        crate::app::test_support::finish_ui_jobs(&mut app);

        match &app.prompt {
            PromptState::ConfirmUseExistingBranch { request, .. } => match request {
                CreateAgentRequest::NewProject {
                    copy_uncommitted_changes,
                    ..
                } => assert!(
                    *copy_uncommitted_changes,
                    "the checkbox value must be written into the request"
                ),
                other => panic!("expected NewProject request, got {other:?}"),
            },
            other => panic!("expected use-existing-branch prompt, got {other:?}"),
        }
    }

    #[test]
    fn copy_path_copies_selected_session_worktree() {
        let mut app = test_app(default_bindings());
        let _worktree_path = app.engine.sessions[0]
            .managed_worktree()
            .expect("managed test session")
            .to_string();
        app.clipboard = Clipboard::from_fn(|_| Ok(()));

        app.copy_selected_path().unwrap();
        // Result arrives via WorkerEvent; wait for it.
        drain_until(&mut app, "agent path clipboard copy status", |app| {
            app.status.text() == "Agent's path copied to clipboard."
        });

        assert_eq!(app.status.tone(), crate::statusline::StatusTone::Info);
        assert_eq!(app.status.text(), "Agent's path copied to clipboard.");
    }

    #[test]
    fn copy_path_copies_selected_agent_path() {
        let mut app = test_app(default_bindings());
        // Flat model: copy-path acts on the selected agent's worktree path.
        app.clipboard = Clipboard::from_fn(|_| Ok(()));

        app.copy_selected_path().unwrap();
        drain_until(&mut app, "agent path clipboard copy status", |app| {
            app.status.text() == "Agent's path copied to clipboard."
        });

        assert_eq!(app.status.tone(), crate::statusline::StatusTone::Info);
        assert_eq!(app.status.text(), "Agent's path copied to clipboard.");
    }

    #[test]
    fn copy_path_with_no_agent_selected_copies_the_project_picked_from_the_list() {
        let mut app = test_app(default_bindings());
        app.clipboard = Clipboard::from_fn(|_| Ok(()));

        // An agent-less project has no row of its own to select.
        let mut agentless = app.engine.projects[0].clone();
        agentless.id = "project-empty".to_string();
        agentless.name = "empty".to_string();
        agentless.path = "/tmp/agentless-project".to_string();
        app.engine.projects.push(agentless);

        // Select a NON-agent row (the InactiveToggle) so there is no agent path.
        app.selected_left = app
            .left_items()
            .iter()
            .position(|item| matches!(item, LeftItem::InactiveToggle))
            .expect("inactive toggle row");
        assert!(app.selected_session().is_none());

        app.execute_command("copy-path").unwrap();
        let row = match &app.prompt {
            PromptState::PickProject {
                intent, entries, ..
            } => {
                assert_eq!(
                    *intent,
                    ProjectChooserIntent::Action(crate::app::ProjectAction::CopyPath)
                );
                entries
                    .iter()
                    .position(|entry| entry.id == "project-empty")
                    .expect("the agent-less project is listed")
            }
            other => panic!("copy-path with no agent opens the project list, got {other:?}"),
        };
        for _ in 0..row {
            app.handle_key(KeyEvent::new(KeyCode::Down, KeyModifiers::NONE))
                .unwrap();
        }
        app.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE))
            .unwrap();
        drain_until(&mut app, "project path clipboard copy status", |app| {
            app.status.text() == "Project's path copied to clipboard."
        });

        assert_eq!(app.status.tone(), crate::statusline::StatusTone::Info);
        assert!(matches!(app.prompt, PromptState::None));
    }

    #[test]
    fn copy_path_with_no_agent_and_no_projects_says_there_is_nothing_to_pick() {
        let mut app = test_app(default_bindings());
        app.engine.projects.clear();
        app.left_items_cache.clear();
        app.selected_left = 0;

        app.copy_selected_path().unwrap();

        assert_eq!(app.status.tone(), crate::statusline::StatusTone::Error);
        assert_eq!(app.status.text(), "No projects yet. Add one first.");
        assert!(matches!(app.prompt, PromptState::None));
    }

    #[test]
    fn a_copy_the_clipboard_worker_cannot_take_says_so() {
        let mut app = test_app(default_bindings());
        app.clipboard = Clipboard::without_worker();
        app.copy_to_clipboard("selected text", "Terminal text copied to clipboard.");
        assert_eq!(app.status.tone(), crate::statusline::StatusTone::Error);
        assert!(
            app.status
                .text()
                .contains("clipboard worker is not running"),
            "{}",
            app.status.text()
        );
    }

    /// A copy that outlasts the busy timeout keeps saying it is copying: its
    /// operation is still running, so it must not be replaced by the warning
    /// that says it timed out.
    #[test]
    fn a_copy_still_at_work_past_the_busy_timeout_keeps_saying_it_is_copying() {
        let mut app = test_app(default_bindings());
        // The answer is never drained, so the copy stays at work for the test.
        app.clipboard = Clipboard::from_fn(|_| Ok(()));
        app.copy_to_clipboard("selected text", "Terminal text copied to clipboard.");
        let copying = app.status.text();
        assert!(
            copying.contains("Copying to the clipboard"),
            "the copy starts as a busy: {copying}"
        );

        app.status.tick(
            std::time::Instant::now() + dux_core::statusline::BUSY_TIMEOUT * 2,
            dux_core::statusline::BUSY_TIMEOUT,
        );

        assert_eq!(
            app.status.tone(),
            crate::statusline::StatusTone::Busy,
            "a copy at work must not read as a timeout: {}",
            app.status.text()
        );
        assert_eq!(app.status.text(), copying);
    }

    #[test]
    fn copy_path_failure_sets_error_status() {
        let mut app = test_app(default_bindings());
        app.clipboard = Clipboard::from_fn(clipboard_fail);

        app.copy_selected_path().unwrap();
        drain_until(&mut app, "clipboard copy failure status", |app| {
            app.status.text().contains("Clipboard copy failed")
        });

        assert_eq!(app.status.tone(), crate::statusline::StatusTone::Error);
        assert!(app.status.text().contains("Clipboard copy failed"));
        assert!(app.status.text().contains("linux clipboard unavailable"));
    }

    // -- The opener seam --

    /// Opening a pull request in the browser names the address while it opens
    /// and the pull request once it has opened, each as a chip.
    #[test]
    fn a_pull_request_opened_in_the_browser_draws_its_names_as_chips() {
        let mut app = test_app(default_bindings());
        let _opened = recording_opener(&mut app);
        let url = install_pr_banner(&mut app);
        app.open_current_pr_in_browser();
        assert!(
            crate::app::test_support::status_chip_names(&app, "the opening busy").contains(&url),
            "{}",
            app.status.text()
        );
        let _ = wait_for_status(&mut app, "Opened PR");
        assert!(
            crate::app::test_support::status_chip_names(&app, "the opened pull request")
                .contains(&"owner/repo#42".to_string()),
            "{}",
            app.status.text()
        );
    }

    /// A question a worker's answer would raise is not put over a pane the
    /// user is typing into: it is dropped, and the status line says so.
    #[test]
    fn a_workers_question_does_not_open_over_an_interactive_pane() {
        let mut app = test_app(default_bindings());
        let repo_path = PathBuf::from(&app.engine.projects[0].path);
        run_git(&repo_path, &["branch", "reuse-me"]);
        app.prompt = name_new_agent_prompt(&app, "reuse-me");

        app.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE))
            .unwrap();
        app.input_target = InputTarget::Agent;
        crate::app::test_support::finish_ui_jobs(&mut app);

        assert!(matches!(app.prompt, PromptState::None), "{:?}", app.prompt);
        assert!(
            app.status
                .text()
                .contains("a pane is taking your keystrokes"),
            "{}",
            app.status.text()
        );
    }

    #[test]
    fn new_tab_picker_opens_modal_with_project_default_preselected() {
        let mut app = test_app(default_bindings());
        // test_app seeds project-1 with default_provider "codex".
        app.open_new_tab_provider_prompt()
            .expect("open new-agent-tab picker");
        match &app.prompt {
            PromptState::ChangeAgentProvider(prompt) => {
                assert_eq!(prompt.mode, ChangeAgentProviderMode::NewTab);
                let preselected = &prompt.options[prompt.selected];
                assert_eq!(preselected.provider.as_str(), "codex");
            }
            other => panic!("expected new-agent-tab picker prompt, got {other:?}"),
        }
    }

    #[test]
    fn new_tab_picker_at_cap_reports_and_does_not_open() {
        let mut app = test_app(default_bindings());
        // The slot tab is a row like any other, so the agent starts at one tab
        // of the cap. Persist it the way a real creation does, or the count the
        // picker reads is a zero no agent ever has.
        let session = app.engine.sessions[0].clone();
        app.engine.session_store.create_session(&session).unwrap();

        // Under the cap: one stored tab against a cap of two leaves room, so the
        // picker opens.
        app.engine.config.ui.agent_tabs_max = 2;
        app.open_new_tab_provider_prompt()
            .expect("open handler below the cap");
        assert!(
            matches!(app.prompt, PromptState::ChangeAgentProvider(_)),
            "one tab against a cap of two leaves room for another"
        );
        app.prompt = PromptState::None;

        // At the cap: a second stored tab against the same cap of two refuses,
        // and says the true count.
        app.engine
            .session_store
            .insert_agent_tab(&dux_core::model::AgentTab {
                id: "tab-2".to_string(),
                session_id: session.id.clone(),
                provider: dux_core::model::ProviderKind::new("codex"),
                sort_order: 1,
                created_at: chrono::Utc::now(),
            })
            .expect("store the second tab");
        assert_eq!(
            app.engine
                .session_store
                .count_agent_tabs(&session.id)
                .unwrap(),
            2
        );

        app.open_new_tab_provider_prompt()
            .expect("open handler returns Ok even when it refuses");

        assert!(matches!(app.prompt, PromptState::None));
        assert!(
            app.status.text().contains("maximum") && app.status.text().contains('2'),
            "expected a keyed cap-reached error, got: {}",
            app.status.text()
        );
    }

    #[test]
    fn launch_companion_terminal_sets_runtime_state_and_opens_the_dock() {
        let mut app = test_app(default_bindings());
        let before = app.status.most_recent_tui().map(|(_, text)| text);

        app.show_companion_terminal();

        // The pane launches the shell and streams its prompt, which is the big
        // and unmistakable change a confirmation is not owed for.
        assert_eq!(
            app.status.most_recent_tui().map(|(_, text)| text),
            before,
            "the launch announced itself"
        );
        assert_eq!(
            app.selected_companion_terminal_status(),
            CompanionTerminalStatus::Running
        );
        assert_eq!(app.engine.companion_terminals.len(), 1);
        assert!(app.active_terminal_id.is_some());
        assert_eq!(app.session_surface, SessionSurface::Terminal);
        assert_eq!(app.focus, FocusPane::Center);
        assert_eq!(
            app.fullscreen_overlay,
            FullscreenOverlay::None,
            "the terminal opens windowed in the agent's dock"
        );
    }

    #[test]
    fn multiple_terminals_per_session() {
        let mut app = test_app(default_bindings());
        let before = app.status.most_recent_tui().map(|(_, text)| text);

        app.show_companion_terminal();
        let first_id = app.active_terminal_id.clone().unwrap();

        // Close overlay, launch another.
        app.fullscreen_overlay = FullscreenOverlay::None;
        app.input_target = InputTarget::None;
        app.session_surface = SessionSurface::Agent;

        app.show_companion_terminal();
        let second_id = app.active_terminal_id.clone().unwrap();

        // Neither launch announces itself: both stream into the pane.
        assert_eq!(
            app.status.most_recent_tui().map(|(_, text)| text),
            before,
            "a launch announced itself"
        );
        assert_ne!(first_id, second_id);
        assert_eq!(
            app.dock_terminal_ids("session-1"),
            vec![first_id, second_id],
            "both terminals sit in the agent's dock, in the order they opened"
        );
        assert!(
            app.left_terminals.is_empty(),
            "an agent's own terminals are not rows of the agents list"
        );
    }

    #[test]
    fn show_or_open_first_terminal_spawns_when_none_exist() {
        let mut app = test_app(default_bindings());

        assert!(app.engine.companion_terminals.is_empty());

        app.show_or_open_first_terminal();

        assert_eq!(app.engine.companion_terminals.len(), 1);
        assert!(app.active_terminal_id.is_some());
        assert_eq!(app.session_surface, SessionSurface::Terminal);
        assert_eq!(
            app.fullscreen_overlay,
            FullscreenOverlay::None,
            "the terminal opens windowed in the agent's dock"
        );
        assert_eq!(app.focus, FocusPane::Center);
    }

    #[test]
    fn show_or_open_first_terminal_reuses_existing() {
        let mut app = test_app(default_bindings());

        app.show_companion_terminal();
        let first_id = app.active_terminal_id.clone().unwrap();
        assert_eq!(app.engine.companion_terminals.len(), 1);

        // Close overlay to simulate returning to normal view.
        app.fullscreen_overlay = FullscreenOverlay::None;
        app.input_target = InputTarget::None;
        app.session_surface = SessionSurface::Agent;

        // Now use the "open first" method: it should reuse, not spawn.
        app.show_or_open_first_terminal();

        assert_eq!(
            app.engine.companion_terminals.len(),
            1,
            "no new terminal spawned"
        );
        assert_eq!(app.active_terminal_id.as_deref(), Some(first_id.as_str()));
        assert_eq!(app.session_surface, SessionSurface::Terminal);
        assert_eq!(app.fullscreen_overlay, FullscreenOverlay::None);
        assert_eq!(app.focus, FocusPane::Center);
    }

    #[test]
    fn show_or_open_first_terminal_returns_to_the_docks_active_terminal() {
        let mut app = test_app(default_bindings());

        app.show_companion_terminal();
        let first_id = app.active_terminal_id.clone().unwrap();
        app.show_companion_terminal();
        let second_id = app.active_terminal_id.clone().unwrap();
        assert_ne!(first_id, second_id);

        // Back on the agent: the dock comes back on the terminal it last showed.
        app.session_surface = SessionSurface::Agent;
        app.show_or_open_first_terminal();
        assert_eq!(app.active_terminal_id.as_deref(), Some(second_id.as_str()));

        // With no terminal remembered, the dock opens on its first terminal.
        app.dock_active.clear();
        app.session_surface = SessionSurface::Agent;
        app.show_or_open_first_terminal();
        assert_eq!(app.active_terminal_id.as_deref(), Some(first_id.as_str()));
        assert_eq!(
            app.engine.companion_terminals.len(),
            2,
            "still two terminals"
        );
    }

    #[test]
    fn spawn_terminal_for_selected_terminal_creates_a_sibling_for_its_owner() {
        let mut app = test_app(default_bindings());
        add_terminal(
            &mut app,
            "term-project",
            dux_core::model::TerminalOwner::Project("project-1".to_string()),
        );
        app.focus = FocusPane::Left;
        app.reselect_left_terminal("term-project");

        app.spawn_terminal_for_selected_terminal();

        let new_id = app
            .active_terminal_id
            .clone()
            .expect("a terminal on screen");
        assert_ne!(new_id, "term-project", "a new terminal was created");
        assert_eq!(
            app.engine.companion_terminals[&new_id].owner,
            dux_core::model::TerminalOwner::Project("project-1".to_string()),
            "the sibling belongs to the selected terminal's project"
        );
        assert_eq!(app.session_surface, SessionSurface::Terminal);
    }

    #[test]
    fn new_companion_terminal_warns_with_nothing_selected() {
        let mut app = test_app(default_bindings());

        // Deselect everything: no left item at this index.
        app.selected_left = usize::MAX;

        app.new_companion_terminal();

        assert_eq!(
            app.status.tone(),
            crate::statusline::StatusTone::Warning,
            "should show yellow warning, not red error"
        );
        assert!(app.status.text().contains("Select an agent first"));
        assert!(
            app.engine.companion_terminals.is_empty(),
            "no terminal should be spawned"
        );
    }

    /// `new_companion_terminal` is agent-scoped: with a NON-agent row (the
    /// Inactive toggle) selected it warns and spawns nothing, rather than
    /// guessing a project terminal.
    #[test]
    fn new_companion_terminal_warns_on_inactive_toggle_row() {
        let mut app = test_app(default_bindings());
        // The seeded session is Detached, so the list has an Inactive toggle row.
        app.selected_left = app
            .left_items()
            .iter()
            .position(|item| matches!(item, LeftItem::InactiveToggle))
            .expect("inactive toggle row");
        assert!(app.selected_session().is_none());

        app.new_companion_terminal();

        assert_eq!(app.status.tone(), crate::statusline::StatusTone::Warning);
        assert!(app.status.text().contains("Select an agent first"));
        assert!(
            app.engine.companion_terminals.is_empty(),
            "no terminal should be spawned from a non-agent row",
        );
    }

    /// `new-terminal-for-project` opens the chooser with the `ProjectTerminal`
    /// intent even while an agent is selected; confirming a project spawns a
    /// PROJECT-owned terminal.
    #[test]
    fn new_terminal_for_project_opens_chooser_and_spawns_project_terminal() {
        let mut app = test_app(default_bindings());
        // An agent is selected (default fixture selects the session row's index).
        app.selected_left = 1;

        app.execute_command("new-terminal-for-project")
            .expect("open project chooser");

        match &app.prompt {
            PromptState::PickProject { intent, .. } => {
                assert_eq!(*intent, ProjectChooserIntent::ProjectTerminal);
            }
            other => panic!("expected PickProject prompt, got {other:?}"),
        }

        // Select the (only) project and confirm.
        if let PromptState::PickProject { list, .. } = &mut app.prompt {
            list.selected = 0;
        }
        app.confirm_project_chooser_selection()
            .expect("confirm spawns project terminal");

        assert_eq!(app.engine.companion_terminals.len(), 1);
        let owner = app
            .engine
            .companion_terminals
            .values()
            .next()
            .map(|t| t.owner.clone())
            .expect("one terminal");
        assert!(
            matches!(owner, dux_core::model::TerminalOwner::Project(_)),
            "the spawned terminal must be project-owned, got {owner:?}",
        );
    }

    #[test]
    fn new_companion_terminal_spawns_when_session_selected() {
        let mut app = test_app(default_bindings());

        app.new_companion_terminal();

        assert_eq!(app.engine.companion_terminals.len(), 1);
        assert!(app.active_terminal_id.is_some());
        assert_eq!(app.session_surface, SessionSurface::Terminal);
        assert_eq!(app.focus, FocusPane::Center);
    }

    /// TUI terminal spawn routes through the shared core creator, so every
    /// terminal gets a DISTINCT monotonic `sort_order` (not a hardcoded `1`,
    /// which would leave the default drag order at the mercy of `HashMap`
    /// iteration order) and the canonical "Terminal N" identity label.
    #[test]
    fn tui_terminal_spawn_stamps_distinct_sort_order_and_identity_label() {
        let mut app = test_app(default_bindings());

        app.new_companion_terminal();
        app.new_companion_terminal();

        assert_eq!(app.engine.companion_terminals.len(), 2);
        let mut orders: Vec<u64> = app
            .engine
            .companion_terminals
            .values()
            .map(|t| t.sort_order)
            .collect();
        orders.sort_unstable();
        assert_eq!(
            orders,
            vec![1, 2],
            "each spawned terminal must get a distinct, monotonic sort_order",
        );
        let mut labels: Vec<String> = app
            .engine
            .companion_terminals
            .values()
            .map(|t| t.label.clone())
            .collect();
        labels.sort();
        assert_eq!(
            labels,
            vec!["Terminal 1".to_string(), "Terminal 2".to_string()],
            "each terminal must carry the canonical Terminal N identity label",
        );
    }

    /// The journey: the user runs `new-standalone-agent` from the palette with
    /// nothing selected and no project in sight, and lands in the folder
    /// browser. The browser is the SAME one adding a project uses; what differs
    /// is that picking a folder here goes nowhere near the add-project
    /// validator, which rejects exactly the plain folder that is the ordinary
    /// case for a standalone agent.
    #[test]
    fn new_standalone_agent_command_opens_the_folder_browser_in_pick_a_folder_mode() {
        let mut app = test_app(default_bindings());
        app.engine.sessions.clear();
        app.engine.projects.clear();

        app.execute_command("new-standalone-agent")
            .expect("should open the name step");
        assert_in_the_standalone_name_step(&app, "palette");
        use_existing_folder(&mut app);

        match &app.prompt {
            PromptState::BrowseProjects { purpose, .. } => {
                assert_eq!(*purpose, crate::app::BrowsePurpose::StandaloneAgent);
            }
            other => panic!("expected the folder browser, got {other:?}"),
        }
    }

    /// From the name step, move to its button and press it: the folder browser
    /// for a folder the user already has.
    fn use_existing_folder(app: &mut App) {
        for _ in 0..2 {
            app.handle_key(KeyEvent::new(KeyCode::Tab, KeyModifiers::NONE))
                .expect("the focus key must be handled");
        }
        app.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE))
            .expect("the confirm key must be handled");
    }

    /// Inside the project chooser, with the search idle, both keys fire:
    /// nothing is typing, so the letter is a command like every other row key.
    #[test]
    fn the_idle_project_chooser_starts_a_standalone_agent_on_either_key() {
        for key in [
            KeyEvent::new(KeyCode::Char('s'), KeyModifiers::NONE),
            KeyEvent::new(KeyCode::Char('s'), KeyModifiers::CONTROL),
        ] {
            let mut app = test_app(default_bindings());
            app.execute_command("new-agent")
                .expect("the chooser must open");
            assert!(matches!(app.prompt, PromptState::PickProject { .. }));

            app.handle_key(key).expect("the key must be handled");

            assert_in_the_standalone_name_step(&app, &format!("{key:?}"));
        }
    }

    /// The same modal also asks which project to manage, which one a pull
    /// request is in, and which one to open a terminal in. "Start a standalone
    /// agent instead" answers none of those, so the key is inert and the
    /// chooser stays open.
    #[test]
    fn the_standalone_key_is_inert_in_the_choosers_other_intents() {
        for intent in [
            ProjectChooserIntent::Manage,
            ProjectChooserIntent::FromPrReference,
            ProjectChooserIntent::ProjectTerminal,
        ] {
            for key in [
                KeyEvent::new(KeyCode::Char('s'), KeyModifiers::NONE),
                KeyEvent::new(KeyCode::Char('s'), KeyModifiers::CONTROL),
            ] {
                let mut app = test_app(default_bindings());
                app.open_project_chooser(intent);

                app.handle_key(key).expect("the key must be handled");

                match &app.prompt {
                    PromptState::PickProject {
                        intent: still_open, ..
                    } => assert_eq!(*still_open, intent, "{key:?}"),
                    other => {
                        panic!(
                            "{intent:?} with {key:?} must stay on its own question, got {other:?}"
                        )
                    }
                }
            }
        }
    }

    /// With the search engaged the letter belongs to the filter, and the chord
    /// is what still reaches dux. This is the whole reason the action carries
    /// two keys.
    #[test]
    fn the_searching_project_chooser_types_the_letter_and_fires_on_the_chord() {
        let mut app = test_app(default_bindings());
        app.execute_command("new-agent")
            .expect("the chooser must open");
        app.handle_key(KeyEvent::new(KeyCode::Char('/'), KeyModifiers::NONE))
            .expect("search engages");
        app.handle_key(KeyEvent::new(KeyCode::Char('s'), KeyModifiers::NONE))
            .expect("the letter types");

        match &app.prompt {
            PromptState::PickProject { list, .. } => {
                assert_eq!(
                    list.filter.text, "s",
                    "the letter must land in the filter, not start an agent"
                );
            }
            other => panic!("expected the chooser to still be open, got {other:?}"),
        }

        app.handle_key(KeyEvent::new(KeyCode::Char('s'), KeyModifiers::CONTROL))
            .expect("the chord must be handled");

        assert_in_the_standalone_name_step(&app, "searching chooser");
    }

    /// The new key must not have taken the chooser's own confirm with it: the
    /// highlighted project is still what Enter picks.
    #[test]
    fn the_project_chooser_confirm_key_still_picks_the_highlighted_project() {
        let mut app = test_app(default_bindings());
        app.execute_command("new-agent")
            .expect("the chooser must open");

        app.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE))
            .expect("the confirm key must be handled");

        assert!(
            !matches!(app.prompt, PromptState::BrowseProjects { .. }),
            "confirming a project must never land in the standalone folder browser"
        );
        assert!(
            !matches!(app.prompt, PromptState::PickProject { .. }),
            "the chooser must have closed onto the project it picked"
        );
    }

    /// The key opens the new-folder name step with its field focused, so a name
    /// typed straight after the key lands whole.
    #[test]
    fn a_name_typed_straight_after_the_standalone_key_lands_whole() {
        let mut app = test_app(default_bindings());
        app.engine
            .config
            .defaults
            .enable_randomized_pet_name_by_default = false;
        app.focus = FocusPane::Left;

        for ch in "stui-chosen".chars() {
            app.handle_key(KeyEvent::new(KeyCode::Char(ch), KeyModifiers::NONE))
                .expect("the key must be handled");
        }

        match &app.prompt {
            PromptState::NameStandaloneAgent { input, .. } => assert_eq!(input.text, "tui-chosen"),
            other => panic!("expected the standalone name step, got {other:?}"),
        }
    }

    /// The typed path reaches the same engine plan the navigated one does, so
    /// the shared refusals (a managed agent's working copy here) answer both
    /// identically.
    #[test]
    fn a_typed_standalone_path_goes_through_the_shared_refusals() {
        let mut app = test_app(default_bindings());
        let folder = tempfile::tempdir().expect("folder");
        app.engine.sessions[0]
            .workspace
            .as_managed_mut()
            .expect("a managed agent")
            .worktree_path = folder.path().to_string_lossy().to_string();

        app.open_standalone_agent_browser();
        type_path_and_confirm(&mut app, folder.path());
        app.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE))
            .expect("the confirm key must be handled");

        assert_eq!(
            app.status.tone(),
            crate::statusline::StatusTone::Error,
            "the shared refusal must be reported: {}",
            app.status.text()
        );
        assert!(
            app.status.text().contains("is the working copy of agent"),
            "the refusal must be the shared working-copy one, got: {}",
            app.status.text()
        );
        assert!(
            !app.engine.is_in_flight(&InFlightKey::CreateAgent),
            "a refused create must not have dispatched anything"
        );
    }

    /// The title the open name prompt would create, or a panic naming what is
    /// open instead. Asks the same function the confirm key asks, so the two
    /// cannot answer differently.
    fn planned_standalone_title(app: &App) -> String {
        match app
            .planned_standalone_agent_create()
            .expect("the name prompt must be open")
            .expect("the plan must be accepted")
            .0
        {
            dux_core::worker::CreateAgentRequest::Standalone { title, .. } => title,
            other => panic!("expected a standalone create, got {other:?}"),
        }
    }

    /// An empty field is the ordinary case: the agent is named after the
    /// folder, converted into a valid agent name, exactly as the web dialog's
    /// placeholder promises.
    #[test]
    fn an_empty_standalone_name_creates_the_agent_named_after_the_folder() {
        let mut app = test_app(default_bindings());
        let parent = tempfile::tempdir().expect("folder");
        let folder = parent.path().join("My Notes");
        std::fs::create_dir(&folder).expect("named folder");

        pick_standalone_folder(&mut app, &folder);
        assert_eq!(planned_standalone_title(&app), "My-Notes");

        // The name, then the provider question, left on the default.
        app.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE))
            .expect("the confirm key must be handled");
        assert_eq!(planned_standalone_title(&app), "My-Notes");
        app.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE))
            .expect("the confirm key must be handled");

        assert!(
            matches!(app.prompt, PromptState::None),
            "confirming must close the prompt"
        );
        assert!(
            app.engine.is_in_flight(&InFlightKey::CreateAgent),
            "confirming must have dispatched the create: {}",
            app.status.text()
        );
    }

    /// No branch is created here, but the field is the New agent prompt's: a
    /// space types a dash and a character a name cannot hold is refused. The
    /// one invalid name it lets through mid-typing, a trailing slash, keeps
    /// the prompt open with the refusal, as the New agent prompt does.
    #[test]
    fn a_typed_standalone_agent_name_follows_the_agent_name_rules() {
        let mut app = test_app(default_bindings());
        let folder = tempfile::tempdir().expect("folder");

        pick_standalone_folder(&mut app, folder.path());
        for ch in "notes for q3?/".chars() {
            app.handle_key(KeyEvent::new(KeyCode::Char(ch), KeyModifiers::NONE))
                .expect("the letter must type into the field");
        }
        app.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE))
            .expect("the confirm key must be handled");
        assert!(
            matches!(app.prompt, PromptState::NameStandaloneAgent { .. }),
            "an invalid name keeps the prompt open"
        );
        assert_eq!(
            app.status.text(),
            dux_core::git::invalid_agent_name_refusal("notes-for-q3/").plain()
        );

        app.handle_key(KeyEvent::new(KeyCode::Backspace, KeyModifiers::NONE))
            .expect("the backspace must be handled");
        assert_eq!(planned_standalone_title(&app), "notes-for-q3");
        app.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE))
            .expect("the confirm key must be handled");
        assert!(
            matches!(app.prompt, PromptState::ChangeAgentProvider(_)),
            "a valid name moves on to the provider question"
        );
    }

    /// The working-copy refusal still runs on submit, and it is the engine's,
    /// shared with the web. The name step stays open on it with what was
    /// typed, so nothing the user entered is lost to the refusal.
    #[test]
    fn confirming_a_managed_agents_working_copy_is_refused() {
        let mut app = test_app(default_bindings());
        let folder = tempfile::tempdir().expect("folder");
        app.engine.sessions[0]
            .workspace
            .as_managed_mut()
            .expect("a managed agent")
            .worktree_path = folder.path().to_string_lossy().to_string();

        pick_standalone_folder(&mut app, folder.path());
        app.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE))
            .expect("the confirm key must be handled");

        assert!(
            matches!(app.prompt, PromptState::NameStandaloneAgent { .. }),
            "the refusal must keep the name step open: {:?}",
            app.prompt
        );
        assert_eq!(
            app.status.tone(),
            crate::statusline::StatusTone::Error,
            "the refusal must be reported: {}",
            app.status.text()
        );
        assert!(
            app.status.text().contains("is the working copy of agent"),
            "the refusal must be the shared working-copy one, got: {}",
            app.status.text()
        );
        assert!(
            !app.engine.is_in_flight(&InFlightKey::CreateAgent),
            "a refused create must not have dispatched anything"
        );
    }

    /// Escape abandons the creation the way the web dialog's Cancel does: no
    /// agent, nothing written into the folder, and the workspace back.
    #[test]
    fn escaping_the_standalone_name_prompt_creates_nothing() {
        let mut app = test_app(default_bindings());
        let folder = tempfile::tempdir().expect("folder");
        let before: Vec<_> = std::fs::read_dir(folder.path())
            .unwrap()
            .filter_map(|e| e.ok().map(|e| e.file_name()))
            .collect();

        pick_standalone_folder(&mut app, folder.path());
        app.handle_key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE))
            .expect("the close key must be handled");

        assert!(
            matches!(app.prompt, PromptState::None),
            "escape must return to the workspace"
        );
        assert!(
            !app.engine.is_in_flight(&InFlightKey::CreateAgent),
            "escape must not create an agent"
        );
        let after: Vec<_> = std::fs::read_dir(folder.path())
            .unwrap()
            .filter_map(|e| e.ok().map(|e| e.file_name()))
            .collect();
        assert_eq!(before, after, "escape must not touch the folder");
    }

    /// Every entry point ends in the same prompt: the palette command, both
    /// agents-pane keys and the project chooser's chord reach the folder
    /// browser, and picking there asks for a name.
    #[test]
    fn every_standalone_entry_point_ends_in_the_name_prompt() {
        let folder = tempfile::tempdir().expect("folder");
        let mut palette = test_app(default_bindings());
        palette
            .execute_command("new-standalone-agent")
            .expect("the palette command must open the browser");
        use_existing_folder(&mut palette);
        aim_and_pick(&mut palette, folder.path());
        assert!(
            matches!(palette.prompt, PromptState::NameStandaloneAgent { .. }),
            "the palette command must reach the name prompt"
        );

        for key in [
            KeyEvent::new(KeyCode::Char('s'), KeyModifiers::NONE),
            KeyEvent::new(KeyCode::Char('s'), KeyModifiers::CONTROL),
        ] {
            let mut app = test_app(default_bindings());
            app.focus = FocusPane::Left;
            app.handle_key(key).expect("the key must be handled");
            use_existing_folder(&mut app);
            aim_and_pick(&mut app, folder.path());
            assert!(
                matches!(app.prompt, PromptState::NameStandaloneAgent { .. }),
                "{key:?} must reach the name prompt"
            );
        }

        // And the way out of the "New agent in project" chooser, for someone
        // who is already there and finds that no project fits. The chord is
        // the key that works there whether or not the search is engaged.
        let mut chooser = test_app(default_bindings());
        chooser
            .execute_command("new-agent")
            .expect("the chooser must open");
        chooser
            .handle_key(KeyEvent::new(KeyCode::Char('s'), KeyModifiers::CONTROL))
            .expect("the chord must be handled");
        use_existing_folder(&mut chooser);
        aim_and_pick(&mut chooser, folder.path());
        assert!(
            matches!(chooser.prompt, PromptState::NameStandaloneAgent { .. }),
            "the project chooser must reach the name prompt too"
        );
    }

    /// The journey: the user runs `new-standalone-terminal` from the palette with
    /// nothing selected and no project in sight. A terminal opens, owned by
    /// nothing, and it becomes the surface they are typing into.
    #[test]
    fn new_standalone_terminal_command_opens_a_terminal_owned_by_nothing() {
        let mut app = test_app(default_bindings());
        // Nothing selected, and the command still works: that is the whole point
        // of the kind (the agent and project commands both refuse here).
        app.engine.sessions.clear();
        app.engine.projects.clear();

        app.execute_command("new-standalone-terminal")
            .expect("should spawn a standalone terminal");

        assert_eq!(app.engine.companion_terminals.len(), 1);
        let terminal = app.engine.companion_terminals.values().next().unwrap();
        assert_eq!(terminal.owner, dux_core::model::TerminalOwner::Standalone);
        assert!(app.active_terminal_id.is_some());
        assert_eq!(app.focus, FocusPane::Center);
        // The lifetime it promises has to be the one dux keeps: shutdown closes
        // every terminal, so a message saying nothing but the user closes it
        // would be wrong on the one event that always happens.
        assert!(
            app.status.text().contains("dux shuts down"),
            "the status must name every way the terminal ends; got {:?}",
            app.status.text()
        );
    }

    /// The "open in the OS" actions resolve their path from the picker's own
    /// selection, not from the fullscreen VIEWER: with the picker open and a run
    /// highlighted they must not report "No startup command log is selected."
    #[test]
    fn the_open_actions_resolve_the_pickers_own_selection() {
        let mut app = test_app(default_bindings());
        app.prompt = PromptState::StartupCommandLogs(startup_command_logs_prompt());
        assert!(
            app.startup_log_viewer.is_none(),
            "the picker is the only surface open, which is the bug's setup"
        );

        app.select_startup_command_log(1);

        assert_eq!(
            app.selected_startup_command_log_path(),
            Some(PathBuf::from("/tmp/install.log")),
            "the picker's highlighted run is what the open actions act on"
        );
        assert_eq!(
            app.selected_startup_command_log_path()
                .as_deref()
                .and_then(std::path::Path::parent),
            Some(std::path::Path::new("/tmp")),
            "and the folder action reaches its directory"
        );
    }

    /// The viewer keeps answering when it is the surface that is open, so the
    /// fix adds the picker rather than swapping one surface for the other.
    #[test]
    fn the_open_actions_still_resolve_the_viewers_path_when_no_picker_is_open() {
        let mut app = test_app(default_bindings());
        app.startup_log_viewer = Some(StartupLogViewer {
            scope_label: dux_core::prose::Prose::new()
                .text("project ")
                .quoted("demo"),
            path: Some(PathBuf::from("/tmp/viewer.log")),
            display_name: "viewer.log".to_string(),
            content: String::new(),
            scroll_offset: 0,
            wrap_width: 0,
            wrapped: Vec::new(),
            search: TextInput::new(),
            searching: false,
            return_to: None,
        });

        assert_eq!(
            app.selected_startup_command_log_path(),
            Some(PathBuf::from("/tmp/viewer.log"))
        );
    }

    /// The fullscreen viewer is kept, promoted from the picker for full-screen
    /// reading of whichever run is selected.
    #[test]
    fn the_picker_promotes_the_selected_run_to_the_fullscreen_viewer() {
        let mut app = test_app(default_bindings());
        let (older, _) = seed_two_startup_runs(&app);
        app.open_startup_command_logs().expect("open logs");
        drain_until(&mut app, "startup command logs picker to open", |app| {
            matches!(app.prompt, PromptState::StartupCommandLogs(_))
        });
        tap(&mut app, KeyCode::Down);
        drain_until(&mut app, "older startup log preview", |app| {
            startup_logs_prompt(app).content == "old log"
        });

        tap(&mut app, KeyCode::Enter);

        assert!(
            matches!(app.prompt, PromptState::None),
            "promoting closes the picker"
        );
        assert_eq!(app.fullscreen_overlay, FullscreenOverlay::StartupLog);
        let viewer = app.startup_log_viewer.as_ref().expect("log viewer");
        assert_eq!(viewer.display_name, older);
        assert_eq!(
            viewer.content, "old log",
            "the viewer shows the run the picker had selected, not the newest"
        );
    }

    /// An empty scope opens nothing. It reports through the same keyed status
    /// API every other outcome of this load reports through.
    #[test]
    fn a_scope_with_no_runs_reports_instead_of_opening_an_empty_picker() {
        let mut app = test_app(default_bindings());

        app.open_startup_command_logs().expect("open logs");
        drain_until(&mut app, "empty startup command logs status", |app| {
            app.status.message().contains("No startup command")
        });

        assert!(
            matches!(app.prompt, PromptState::None),
            "an empty picker is not a useful surface"
        );
        assert_eq!(app.fullscreen_overlay, FullscreenOverlay::None);
        assert!(
            app.status.message().contains("No startup command"),
            "the empty case is reported, not silent: {:?}",
            app.status.message()
        );
        let session = app.selected_session().expect("selected agent").clone();
        assert_eq!(
            crate::app::test_support::status_chip_names(&app, "the empty case"),
            [
                session.display_label(),
                app.engine.project_name_for_session(&session)
            ],
            "the agent and the project are chips"
        );
    }

    #[test]
    fn closing_the_selected_terminal_row_leaves_the_cursor_off_it_once_its_shell_exits() {
        let mut app = test_app(default_bindings());
        add_terminal(
            &mut app,
            "term-1",
            dux_core::model::TerminalOwner::Standalone,
        );
        app.focus = FocusPane::Left;
        app.reselect_left_terminal("term-1");

        app.do_delete_terminal("term-1");

        assert!(
            !app.engine.companion_terminals.contains_key("term-1"),
            "the terminal is closed"
        );
        assert_eq!(
            app.selected_terminal_row().as_deref(),
            Some("term-1"),
            "the row stays under the cursor while its shell exits"
        );
        let deadline = Instant::now() + std::time::Duration::from_secs(10);
        while app.engine.closing_state("term-1").is_some() {
            assert!(Instant::now() < deadline, "term-1 was never reaped");
            app.drain_events();
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        assert!(
            !app.left_rows
                .contains(&LeftRow::Terminal("term-1".to_string()))
        );
        assert_eq!(app.selected_terminal_row(), None);
    }

    #[test]
    fn change_default_provider_rejects_current_selection_without_mutating_config() {
        let mut app = test_app(default_bindings());
        app.engine.config.defaults.provider = "codex".to_string();

        app.open_change_default_provider_prompt();
        match &mut app.prompt {
            PromptState::ChangeDefaultProvider(prompt) => {
                prompt.selected = prompt
                    .options
                    .iter()
                    .position(|option| option.is_current)
                    .expect("current option present");
            }
            other => panic!("expected change-default-provider prompt, got {other:?}"),
        }

        app.apply_change_default_provider();

        assert_eq!(app.engine.config.defaults.provider, "codex");
        assert!(matches!(app.prompt, PromptState::None));
        assert!(
            app.status
                .text()
                .contains("is already the global default provider")
        );
    }

    /// The close gesture on the agent's FIRST tab confirms like any other, and
    /// the confirmation names the tab that will take the session slot.
    #[test]
    fn close_gesture_on_the_first_tab_confirms_and_names_its_successor() {
        let mut app = test_app(default_bindings());
        let session_id = app.engine.sessions[0].id.clone();
        let slot_tab = app.engine.sessions[0].slot_tab_id().to_string();
        insert_extra_tab(&mut app, &session_id, "tab-1");
        app.selected_left = app
            .left_items()
            .iter()
            .position(|item| matches!(item, LeftItem::Session(_)))
            .expect("a session row");
        app.set_focused_tab(&session_id, &slot_tab);

        app.close_focused_tab_prompt();

        assert!(
            matches!(
                &app.prompt,
                PromptState::ConfirmCloseTab {
                    tab_id,
                    promoted_label: Some(label),
                    focus,
                    ..
                } if tab_id == &slot_tab
                    // Both tabs run codex here, so the successor wears the
                    // strip's own disambiguating suffix: "Codex" would name
                    // either pill, "Codex 2" names the one taking over.
                    && label == "Codex 2"
                    && matches!(focus, ConfirmFocus::Cancel)
            ),
            "the first tab confirms and names its successor, got {:?}",
            app.prompt
        );
    }

    /// The close dialog promises the command that opens a conversation only when
    /// dux has one to show, read when the dialog opens; the engine's own test
    /// covers the used conversation, whose row this crate cannot write.
    #[test]
    fn the_close_dialog_promises_a_command_only_for_a_used_conversation() {
        let mut app = test_app(default_bindings());
        let session_id = app.engine.sessions[0].id.clone();
        app.engine.know_provider_cli_for_tests(
            "copilot",
            dux_core::known_cli::copilot::CLI,
            "1.0.127",
        );
        app.engine.agent_tabs.insert(
            TabId::new("tab-1"),
            dux_core::model::AgentTab {
                id: "tab-1".to_string(),
                session_id: session_id.clone(),
                provider: ProviderKind::new("copilot"),
                sort_order: 1,
                created_at: chrono::Utc::now(),
            },
        );
        app.selected_left = app
            .left_items()
            .iter()
            .position(|item| matches!(item, LeftItem::Session(_)))
            .expect("a session row");
        app.set_focused_tab(&session_id, "tab-1");
        app.close_focused_tab_prompt();
        let PromptState::ConfirmCloseTab { on_close, .. } = &app.prompt else {
            panic!("expected the close dialog, got {:?}", app.prompt);
        };
        assert_eq!(
            *on_close,
            ConversationOnClose::CliHistoryOnly,
            "a tracked CLI's tab with no used conversation has no command to promise"
        );
    }

    /// An agent's ONLY tab still cannot be closed: the engine refuses it, so
    /// the gesture says so on the status line rather than raising a
    /// confirmation for something that cannot happen.
    #[test]
    fn close_gesture_on_the_only_tab_refuses_on_the_status_line() {
        let mut app = test_app(default_bindings());
        let session_id = app.engine.sessions[0].id.clone();
        let slot_tab = app.engine.sessions[0].slot_tab_id().to_string();
        let worktree = std::path::PathBuf::from(
            &app.engine.sessions[0]
                .managed_worktree()
                .expect("managed test session"),
        );
        app.engine
            .providers
            .insert(TabId::new(slot_tab.clone()), spawn_test_provider(&worktree));
        app.selected_left = app
            .left_items()
            .iter()
            .position(|item| matches!(item, LeftItem::Session(_)))
            .expect("a session row");
        app.set_focused_tab(&session_id, &slot_tab);

        app.close_focused_tab_prompt();

        assert!(matches!(app.prompt, PromptState::None), "no dialog opens");
        let status = app
            .status
            .most_recent_tui()
            .map_or_default(|(_, text)| text);
        assert!(
            status == dux_core::agent_tabs::ONLY_TAB_CLOSE_REFUSAL,
            "the refusal is the one core-owned sentence, verbatim: {status}"
        );
        assert!(
            app.engine.providers.contains_key(TabIdRef::new(&slot_tab)),
            "the tab's PTY must survive the refused gesture"
        );
    }

    /// The close gesture on an EXTRA tab opens the destructive confirmation,
    /// focused on Cancel.
    #[test]
    fn close_gesture_on_an_extra_tab_still_confirms() {
        let mut app = test_app(default_bindings());
        let session_id = app.engine.sessions[0].id.clone();
        let tab_id = "tab-1".to_string();
        insert_extra_tab(&mut app, &session_id, &tab_id);
        app.selected_left = app
            .left_items()
            .iter()
            .position(|item| matches!(item, LeftItem::Session(_)))
            .expect("a session row");
        app.set_focused_tab(&session_id, &tab_id);

        app.close_focused_tab_prompt();

        assert!(matches!(
            &app.prompt,
            PromptState::ConfirmCloseTab { tab_id: t, focus, .. }
                if t == "tab-1" && matches!(focus, ConfirmFocus::Cancel)
        ));
    }

    #[test]
    fn kill_running_lists_live_extra_tab_and_keeps_its_row() {
        let mut app = test_app(default_bindings());
        let session_id = app.engine.sessions[0].id.clone();
        let worktree = std::path::PathBuf::from(
            &app.engine.sessions[0]
                .managed_worktree()
                .expect("managed test session"),
        );
        let tab_id = "tab-1".to_string();
        insert_extra_tab(&mut app, &session_id, &tab_id);
        app.engine
            .providers
            .insert(TabId::new(tab_id.clone()), spawn_test_provider(&worktree));

        let snapshot = app.running_runtime_snapshot();
        assert!(
            snapshot
                .iter()
                .any(|r| r.id == RuntimeTargetId::Tab(tab_id.clone())),
            "a live extra tab should be a killable runtime"
        );

        let (agents, _terminals, _already_gone) =
            app.kill_runtime_targets(&[RuntimeTargetId::Tab(tab_id.clone())]);
        assert_eq!(agents, 1, "killing the extra tab counts as an agent kill");
        assert!(
            !app.engine.providers.contains_key(TabIdRef::new(&tab_id)),
            "killing an extra tab stops its process"
        );
        assert!(
            app.engine.agent_tabs.contains_key(TabIdRef::new(&tab_id)),
            "killing an extra tab keeps its row (it becomes dormant)"
        );
    }

    #[test]
    fn name_new_agent_printable_does_not_edit_field_while_checkbox_focused() {
        // A focused checkbox draws no caret, so a keystroke there must not
        // silently append to the (unfocused) name field.
        for focus in [
            NameNewAgentFocus::RandomizedNameCheckbox,
            NameNewAgentFocus::CopyChangesCheckbox,
        ] {
            let mut app = test_app(default_bindings());
            app.prompt = name_new_agent_prompt_with_focus(&app, focus);

            app.handle_key(KeyEvent::new(KeyCode::Char('y'), KeyModifiers::NONE))
                .unwrap();

            match &app.prompt {
                PromptState::NameNewAgent {
                    input,
                    focus: current,
                    ..
                } => {
                    assert_eq!(input.text, "agent", "printable must not edit the field");
                    assert_eq!(*current, focus, "printable must not move focus");
                }
                other => panic!("expected NameNewAgent, got {other:?}"),
            }
        }
    }

    #[test]
    fn a_create_the_engine_refuses_as_already_running_keeps_the_question_of_the_one_running() {
        let mut app = test_app(default_bindings());
        let project = app.engine.projects[0].clone();
        let request = |name: &str| CreateAgentRequest::PullRequest {
            project: project.clone(),
            host: "github.com".to_string(),
            owner_repo: "octo/hello".to_string(),
            number: 42,
            title: "Fix".to_string(),
            state: "OPEN".to_string(),
            head_branch: "pr-head".to_string(),
            custom_name: Some(name.to_string()),
            use_existing_branch: false,
            review_copy: ReviewCopyConsent::default(),
            ask_id: None,
            agents: Vec::new(),
            cloned: None,
        };
        app.dispatch_create_agent_request(request("first"), "Creating first".to_string())
            .unwrap();
        let (key, _) = app.pull_request_create.clone().expect("the first is armed");

        // The engine allows one create at a time and refuses this one.
        app.dispatch_create_agent_request(request("second"), "Creating second".to_string())
            .unwrap();
        let Some((still, CreateAgentRequest::PullRequest { custom_name, .. })) =
            &app.pull_request_create
        else {
            panic!(
                "the first create's question was lost: {:?}",
                app.pull_request_create
            );
        };
        assert_eq!(*still, key);
        assert_eq!(custom_name.as_deref(), Some("first"));
    }

    #[test]
    fn name_new_agent_space_toggles_focused_checkbox_and_types_in_the_field() {
        let mut app = test_app(default_bindings());
        app.prompt = name_new_agent_prompt_with_focus(&app, NameNewAgentFocus::CopyChangesCheckbox);

        app.handle_key(KeyEvent::new(KeyCode::Char(' '), KeyModifiers::NONE))
            .unwrap();

        match &app.prompt {
            PromptState::NameNewAgent {
                input,
                copy_changes,
                ..
            } => {
                assert!(*copy_changes, "Space should toggle the focused checkbox");
                assert_eq!(input.text, "agent", "Space must not reach the field");
            }
            other => panic!("expected NameNewAgent, got {other:?}"),
        }

        app.prompt = name_new_agent_prompt_with_focus(&app, NameNewAgentFocus::Input);
        app.handle_key(KeyEvent::new(KeyCode::Char(' '), KeyModifiers::NONE))
            .unwrap();

        match &app.prompt {
            PromptState::NameNewAgent { input, .. } => {
                assert_eq!(
                    input.text, "agent ",
                    "Space should type when the field owns focus"
                );
            }
            other => panic!("expected NameNewAgent, got {other:?}"),
        }
    }

    #[test]
    fn name_new_agent_movement_keys_navigate_while_a_checkbox_has_focus() {
        // With both checkboxes present the walk is
        // Input → Randomized → Copy → Input, and its mirror backwards. None of
        // these keys may edit the field or change a checkbox value.
        let cases = [
            (
                KeyCode::Char('l'),
                NameNewAgentFocus::RandomizedNameCheckbox,
                NameNewAgentFocus::CopyChangesCheckbox,
            ),
            (
                KeyCode::Right,
                NameNewAgentFocus::RandomizedNameCheckbox,
                NameNewAgentFocus::CopyChangesCheckbox,
            ),
            (
                KeyCode::Char('h'),
                NameNewAgentFocus::CopyChangesCheckbox,
                NameNewAgentFocus::RandomizedNameCheckbox,
            ),
            (
                KeyCode::Left,
                NameNewAgentFocus::CopyChangesCheckbox,
                NameNewAgentFocus::RandomizedNameCheckbox,
            ),
        ];

        for (code, from, expected) in cases {
            let mut app = test_app(default_bindings());
            app.prompt = name_new_agent_prompt_with_focus(&app, from);

            app.handle_key(KeyEvent::new(code, KeyModifiers::NONE))
                .unwrap();

            match &app.prompt {
                PromptState::NameNewAgent {
                    input,
                    focus,
                    randomize_name,
                    copy_changes,
                    ..
                } => {
                    assert_eq!(*focus, expected, "{code:?} from {from:?} should navigate");
                    assert!(!*randomize_name, "{code:?} must not change a value");
                    assert!(!*copy_changes, "{code:?} must not change a value");
                    assert_eq!(input.text, "agent", "{code:?} must not edit the field");
                }
                other => panic!("expected NameNewAgent, got {other:?}"),
            }
        }
    }

    #[test]
    fn the_pr_modal_opens_with_no_project_and_asks_for_none() {
        let mut app = test_app(default_bindings());
        // The command is gated on gh being usable; that gate has its own tests.
        // What is being checked here is what opens once it passes.
        app.engine.github_integration_enabled = true;
        app.engine.gh_status = dux_core::model::GhStatus::Available;
        app.open_new_agent_from_pr_prompt();
        match &app.prompt {
            PromptState::PullRequestInput { project, focus, .. } => {
                assert!(
                    project.is_none(),
                    "the global command must not bake a project into the modal"
                );
                assert_eq!(*focus, crate::app::PullRequestInputFocus::Input);
            }
            other => panic!("expected the PR modal, got {other:?}"),
        }
    }

    #[test]
    fn an_incomplete_answer_does_not_claim_there_is_no_checkout() {
        let mut app = test_app(default_bindings());
        app.apply_pull_request_reference_resolution(
            "acme/widget#7".to_string(),
            "acme/widget",
            Ok(dux_core::pr_reference::ReferenceResolution {
                matches: Vec::new(),
                uninspected: vec![dux_core::pr_reference::UninspectedProject {
                    name: "mirror".to_string(),
                    reason: dux_core::pr_reference::Uninspectable::HostNotAllowed,
                }],
            }),
            None,
            None,
        );

        let status = app.status.text();
        assert!(
            status.contains("could not check every project"),
            "the one project that mattered may be exactly the one dux could not read: {status}"
        );
        assert!(
            status.contains("host dux may not ask about"),
            "and it must say why: {status}"
        );
        let lowered = status.to_ascii_lowercase();
        assert!(
            !lowered.contains("clone") && !lowered.contains("download"),
            "{status}"
        );
    }

    #[test]
    fn no_matching_project_offers_the_clone_and_keeps_the_picker_for_when_it_cannot() {
        // No offer is possible (no number, a host dux may not ask): the
        // message names the repository and the picker opens.
        let mut app = test_app(default_bindings());
        app.apply_pull_request_reference_resolution(
            "https://github.com/acme/unknown/pull/3".to_string(),
            "github.com/acme/unknown",
            Ok(resolved(Vec::new())),
            None,
            None,
        );
        assert_eq!(
            app.status.text(),
            "No project in dux is a checkout of github.com/acme/unknown. Choose a project that \
             already has it, or add one from a directory on disk."
        );
        assert!(
            matches!(
                app.prompt,
                PromptState::PickProject {
                    intent: ProjectChooserIntent::FromPrReference,
                    ..
                }
            ),
            "the picker is offered so the user can point at a checkout they have, got {:?}",
            app.prompt
        );

        // An offer was possible but the lookup failed: the same message with
        // the lookup's own sentence, and the picker.
        let mut app = test_app(default_bindings());
        app.apply_pull_request_reference_resolution(
            "https://github.com/acme/unknown/pull/3".to_string(),
            "github.com/acme/unknown",
            Ok(resolved(Vec::new())),
            None,
            Some("Failed to resolve PR #3 from acme/unknown: not found".to_string()),
        );
        assert_eq!(
            app.status.text(),
            "No project in dux is a checkout of github.com/acme/unknown. Choose a project that \
             already has it, or add one from a directory on disk. dux could not look the pull \
             request up to offer a clone: Failed to resolve PR #3 from acme/unknown: not found"
        );
        assert!(matches!(
            app.prompt,
            PromptState::PickProject {
                intent: ProjectChooserIntent::FromPrReference,
                ..
            }
        ));

        // An offer: the form opens in place of the message and the picker,
        // with projects and with none.
        let start = tempdir().expect("start folder");
        let mut app = app_with_start_folder(start.path());
        open_pr_clone_form(
            &mut app,
            pr_offer(
                "fix-docs",
                dux_core::status_text::ReviewCopyOutlook::NotNeeded,
            ),
        );
        let form = pr_form(&app);
        assert_eq!(
            form.body().plain(),
            "github.com/acme/widget isn't a dux project yet. dux will clone it, add it as a \
             project, and create the agent from pull request #3."
        );
        assert!(form.has_projects);

        let mut app = app_with_start_folder(start.path());
        app.engine.projects.clear();
        open_pr_clone_form(
            &mut app,
            pr_offer(
                "fix-docs",
                dux_core::status_text::ReviewCopyOutlook::NotNeeded,
            ),
        );
        assert!(!pr_form(&app).has_projects);

        // Some projects could not be checked: the incomplete wording.
        let mut app = app_with_start_folder(start.path());
        app.apply_pull_request_reference_resolution(
            PR_REFERENCE.to_string(),
            "github.com/acme/widget",
            Ok(dux_core::pr_reference::ReferenceResolution {
                matches: Vec::new(),
                uninspected: vec![dux_core::pr_reference::UninspectedProject {
                    name: "stale".to_string(),
                    reason: dux_core::pr_reference::Uninspectable::AddressUnreadable,
                }],
            }),
            Some(pr_offer(
                "fix-docs",
                dux_core::status_text::ReviewCopyOutlook::NotNeeded,
            )),
            None,
        );
        assert_eq!(
            pr_form(&app).body().plain(),
            "dux could not find a checked project for github.com/acme/widget. dux could not \
             check every project (1 has an address dux could not read), so one of them may \
             already be a checkout of it. dux will clone it, add it as a project, and create \
             the agent from pull request #3."
        );
    }

    // ── One search behaviour everywhere ─────────────────────────────────────
    //
    // Type to filter, the movement keys walk the filtered results, the confirm
    // key acts on the highlighted one, the close key leaves search and clears
    // the query in the same press, and a second close key shuts the modal.
    //
    // Every test below drives real keys through `handle_key` rather than
    // poking the prompt, because the bug class these guard is a key falling
    // through the wrong branch.

    fn pick_project_state(app: &App) -> (bool, String, usize, usize) {
        let PromptState::PickProject { entries, list, .. } = &app.prompt else {
            panic!("expected the project chooser, got {:?}", app.prompt);
        };
        (
            list.searching,
            list.filter.text.clone(),
            list.selected,
            list.visible_indices(entries, pick_project_matches).len(),
        )
    }

    #[test]
    fn pick_project_search_moves_picks_and_escapes_in_one_press() {
        let mut app = pick_project_app();
        begin_search(&mut app);
        type_text(&mut app, "beta");
        let (searching, filter, selected, visible) = pick_project_state(&app);
        assert!(searching && filter == "beta" && selected == 0);
        assert_eq!(visible, 2, "the query must actually narrow the list");

        // The movement keys walk the FILTERED results while search is on.
        tap(&mut app, KeyCode::Down);
        let (_, _, selected, _) = pick_project_state(&app);
        assert_eq!(selected, 1, "Down must move through the filtered results");
        tap(&mut app, KeyCode::Up);
        let (_, _, selected, _) = pick_project_state(&app);
        assert_eq!(selected, 0, "Up must move through the filtered results");

        // One close key leaves search AND clears the query, in the same press,
        // and the modal stays open showing everything.
        tap(&mut app, KeyCode::Esc);
        let (searching, filter, _, visible) = pick_project_state(&app);
        assert!(!searching, "the first close key leaves search mode");
        assert!(filter.is_empty(), "and clears the query in the same press");
        assert_eq!(visible, 3, "so every row is visible again");

        // The second one closes.
        tap(&mut app, KeyCode::Esc);
        assert!(matches!(app.prompt, PromptState::None));
    }

    #[test]
    fn pick_project_confirm_picks_the_highlighted_row_while_searching() {
        let mut app = pick_project_app();
        begin_search(&mut app);
        type_text(&mut app, "beta");
        tap(&mut app, KeyCode::Down);
        tap(&mut app, KeyCode::Enter);
        assert!(
            !matches!(app.prompt, PromptState::PickProject { .. }),
            "the confirm key must pick the highlighted row, not merely end search"
        );
    }
    /// Resolve the persistence op `start` leaves pending with each outcome it can
    /// end on, on a fresh app each time, and return the names each sentence
    /// carries as chips: the busy, then the final.
    fn persist_sentences_chips(
        start: impl Fn(&mut App, &Project),
    ) -> Vec<(&'static str, Vec<String>, Vec<String>)> {
        [
            ("saved", PersistFinalOutcome::Saved),
            (
                "db failed",
                PersistFinalOutcome::DbFailed("disk full".into()),
            ),
            (
                "config failed",
                PersistFinalOutcome::ConfigWriteFailed("read-only".into()),
            ),
        ]
        .into_iter()
        .map(|(what, outcome)| {
            let mut app = test_app(default_bindings());
            let project = app.engine.projects[0].clone();
            start(&mut app, &project);
            let busy = crate::app::test_support::status_chip_names(&app, "busy");
            let ops: Vec<_> = app.pending_persist_ops.drain().collect();
            let [(_, op)] = <[_; 1]>::try_from(ops).expect("one operation is pending");
            app.apply_reaction(op.resolve(&outcome).into_reaction());
            // The removal's config failure names no project, so its final is
            // a plain sentence with no names to carry.
            let last = app
                .status
                .most_recent_tui_status()
                .and_then(|(_, _, text)| text.segments().map(chip_names_of))
                .unwrap_or_default();
            (what, busy, last)
        })
        .collect()
    }

    fn chip_names_of(segments: &[dux_core::prose::ProseSegment]) -> Vec<String> {
        segments
            .iter()
            .filter_map(|segment| match segment {
                dux_core::prose::ProseSegment::Name { name, .. } => Some(name.clone()),
                dux_core::prose::ProseSegment::Text(_) => None,
            })
            .collect()
    }

    /// Every flow's busy names `name` as a chip, and so does its final unless the
    /// flow is in `final_names_nothing`.
    fn assert_named_as_a_chip(
        flows: Vec<(&'static str, Vec<String>, Vec<String>)>,
        name: &str,
        final_names_nothing: &[&str],
    ) {
        for (what, busy, last) in flows {
            assert_eq!(busy, [name], "{what}: the busy");
            if !final_names_nothing.contains(&what) {
                assert_eq!(last, [name], "{what}: the final");
            }
        }
    }

    #[test]
    fn project_setting_saves_name_the_project_as_a_chip() {
        let name = test_app(default_bindings()).engine.projects[0].name.clone();
        assert_named_as_a_chip(
            persist_sentences_chips(|app, project| {
                app.toggle_project_auto_reopen_agents_for(project)
                    .expect("asked for");
            }),
            &name,
            &[],
        );
        assert_named_as_a_chip(
            persist_sentences_chips(|app, project| {
                let mut prompt =
                    project_default_provider_prompt(project.id.clone(), project.name.clone());
                prompt.selected = 1;
                app.prompt = PromptState::ChangeProjectDefaultProvider(prompt);
                app.apply_change_project_default_provider_now();
            }),
            &name,
            &[],
        );
        for command in ["", "make build"] {
            assert_named_as_a_chip(
                persist_sentences_chips(|app, project| {
                    open_from_actions(app, &project.id, ProjectAction::StartupCommand);
                    if let PromptState::ConfigureStartupCommand { input, .. } = &mut app.prompt {
                        input.set_text(command.to_string());
                    }
                    app.apply_configure_startup_command().expect("asked for");
                }),
                &name,
                &[],
            );
        }
        assert_named_as_a_chip(
            persist_sentences_chips(|app, project| {
                open_from_actions(app, &project.id, ProjectAction::Environment);
                if let PromptState::ConfigureProjectEnv { input, .. } = &mut app.prompt {
                    input.set_text("A=1".to_string());
                }
                app.apply_configure_project_env().expect("asked for");
            }),
            &name,
            &[],
        );
        assert_named_as_a_chip(
            persist_sentences_chips(|app, _| {
                add_agentless_project(app, "gone", "gone-project");
                let project = app.engine.projects.last().cloned().expect("just added");
                app.run_remove_project(&project).expect("asked for");
            }),
            "gone-project",
            &["config failed"],
        );
    }

    #[test]
    fn refusals_about_a_project_whose_folder_is_gone_name_it_as_a_chip() {
        type Refused = fn(&mut App, Project);
        let cases: [(&str, Refused); 5] = [
            ("Cannot create an agent in project", |app, project| {
                app.begin_new_agent_for_project(project);
            }),
            ("Cannot create an agent from a PR", |app, project| {
                app.begin_pr_agent_for_project_with(project, String::new());
            }),
            ("Cannot check out default branch", |app, project| {
                app.ask_checkout_project_default_branch(&project, None);
            }),
            ("Cannot open a project terminal", |app, project| {
                app.show_project_terminal(&project);
            }),
            ("Cannot refresh", |app, project| {
                app.pull_project(&project).expect("refused in words");
            }),
        ];
        for (said, act) in cases {
            let mut app = test_app(default_bindings());
            app.engine.projects[0].path_missing = true;
            let project = app.engine.projects[0].clone();
            act(&mut app, project.clone());
            assert_eq!(chips_of_status_saying(&app, said), [project.name], "{said}");
        }
    }

    #[test]
    fn a_launched_project_terminal_names_the_project_as_a_chip() {
        let mut app = test_app(default_bindings());
        let project = app.engine.projects[0].clone();
        app.show_project_terminal(&project);
        assert_eq!(
            chips_of_status_saying(&app, "Launched project terminal"),
            std::slice::from_ref(&project.name)
        );
    }

    #[test]
    fn checkout_and_resolve_busies_name_the_project_as_a_chip() {
        let mut app = test_app(default_bindings());
        let project = app.engine.projects[0].clone();
        app.dispatch_pull_request_lookup(project.clone(), "#1".to_string());
        assert_eq!(
            chips_of_status_saying(&app, "Resolving PR for project"),
            std::slice::from_ref(&project.name)
        );
        let mut app = test_app(default_bindings());
        app.dispatch_create_agent_branch_inspection(project.clone());
        assert_eq!(
            chips_of_status_saying(&app, "Checking the current branch for project"),
            std::slice::from_ref(&project.name)
        );
        let mut app = test_app(default_bindings());
        app.dispatch_checkout_project_default_branch(project.clone());
        assert_eq!(
            chips_of_status_saying(&app, "Checking the default branch for project"),
            [project.name]
        );
    }

    #[test]
    fn provider_choices_name_the_agent_and_the_project_as_chips() {
        let mut app = test_app(default_bindings());
        let project = app.engine.projects[0].clone();
        let prompt = || {
            let mut prompt =
                project_default_provider_prompt(project.id.clone(), project.name.clone());
            prompt.selected = 0;
            prompt
        };
        app.prompt = PromptState::ChangeProjectDefaultProvider(prompt());
        app.apply_change_project_default_provider_now();
        assert_eq!(
            chips_of_status_saying(&app, "is already inheriting"),
            std::slice::from_ref(&project.name)
        );
        let mut app = test_app(default_bindings());
        let mut current = prompt();
        current.inherits_global_default = false;
        current.options[0].provider = Some(dux_core::model::ProviderKind::new("claude"));
        app.prompt = PromptState::ChangeProjectDefaultProvider(current);
        app.apply_change_project_default_provider_now();
        assert_eq!(
            chips_of_status_saying(&app, "is already the project provider for"),
            std::slice::from_ref(&project.name)
        );
        let mut app = test_app(default_bindings());
        let mut gone = prompt();
        gone.project_id = "no-such-project".to_string();
        gone.selected = 1;
        app.prompt = PromptState::ChangeProjectDefaultProvider(gone);
        app.apply_change_project_default_provider_now();
        assert_eq!(
            chips_of_status_saying(&app, "Could not find project"),
            [project.name]
        );
    }

    #[test]
    fn an_agent_provider_swap_names_the_worktree_as_a_chip() {
        let current_prompt = |app: &App, selected: usize| {
            let mut prompt = agent_provider_prompt();
            prompt.session_id = app.engine.sessions[0].id.clone();
            prompt.tab_id = app.engine.sessions[0].slot_tab_id().to_string();
            prompt.selected = selected;
            prompt
        };
        let mut app = test_app(default_bindings());
        let prompt = current_prompt(&app, 0);
        app.prompt = PromptState::ChangeAgentProvider(prompt);
        app.apply_change_agent_provider();
        assert_eq!(
            chips_of_status_saying(&app, "already uses"),
            ["agent".to_string()]
        );
        let mut app = test_app(default_bindings());
        let prompt = current_prompt(&app, 1);
        app.prompt = PromptState::ChangeAgentProvider(prompt);
        app.apply_change_agent_provider();
        assert_eq!(
            chips_of_status_saying(&app, "next launch"),
            ["agent".to_string()]
        );
        let mut app = test_app(default_bindings());
        install_cat_pty(&mut app);
        let prompt = current_prompt(&app, 1);
        app.prompt = PromptState::ChangeAgentProvider(prompt);
        app.apply_change_agent_provider();
        assert_eq!(
            chips_of_status_saying(&app, "is still running"),
            ["agent".to_string()]
        );
    }

    #[test]
    fn editor_statuses_name_the_agent_as_a_chip() {
        let mut app = test_app(default_bindings());
        let editors = crate::editor::detect_installed_editors();
        let editor = crate::editor::preferred_editor(&editors, &app.engine.config.editor.default)
            .expect("the fixture always has a stand-in editor");
        app.open_worktree_in_editor("/tmp", "the-agent", &editor)
            .expect("the stand-in launches");
        assert_eq!(
            chips_of_status_saying(&app, "Opened agent"),
            ["the-agent".to_string()]
        );

        let mut app = test_app(default_bindings());
        app.prompt = PromptState::Command {
            input: crate::app::text_input::TextInput::new(),
            selected: 0,
        };
        app.open_editor_picker_with("/tmp".to_string(), "the-agent".to_string(), editors.clone());
        assert_eq!(
            chips_of_status_saying(&app, "was not opened because"),
            ["the-agent".to_string()]
        );

        let mut app = test_app(default_bindings());
        app.engine.config.editor.default = "not-installed-anywhere".to_string();
        app.open_in_preferred_editor("/tmp", "the-agent", &editors);
        assert_eq!(
            chips_of_status_saying(&app, "was not found on PATH"),
            [
                "the-agent".to_string(),
                "not-installed-anywhere".to_string()
            ]
        );
    }

    #[test]
    fn a_startup_command_refusal_and_rerun_name_the_project_and_the_agent_as_chips() {
        let app = test_app(default_bindings());
        let project = app.engine.projects[0].clone();
        let Err(refusal) = app.startup_rerun_inputs(&project.id) else {
            panic!("the fixture project has no startup command");
        };
        assert_eq!(
            refusal.message(),
            format!(
                "Project \"{}\" does not have a startup command.",
                project.name
            )
        );
        assert_eq!(
            refusal.segments().map_or(0, <[_]>::len),
            3,
            "the project is a chip: {refusal:?}"
        );

        let mut app = app;
        for (what, result) in [
            ("completed", Ok(())),
            (
                "failed",
                Err(crate::startup::StartupRunFailed {
                    said: dux_core::status_text::StatusText::plain("it exited 1"),
                    log_kept: true,
                }),
            ),
        ] {
            let op = app.startup_rerun_op("fix-it", &project.name);
            let pending = app.engine.begin_status_op(&op);
            app.apply_reaction(dux_core::engine::EventReaction::Status(pending));
            assert_eq!(
                crate::app::test_support::status_chip_names(&app, "the rerun's busy"),
                ["fix-it"]
            );
            app.apply_reaction(op.resolve(&result).into_reaction());
            assert_eq!(
                crate::app::test_support::status_chip_names(&app, what),
                std::slice::from_ref(&project.name),
                "the rerun's ending when it {what}"
            );
        }
    }

    /// A rerun that kept no log ends on its own sentence and sends nobody to
    /// the logs.
    #[test]
    fn a_startup_rerun_that_kept_no_log_points_at_none() {
        let mut app = test_app(default_bindings());
        let project = app.engine.projects[0].clone();
        let op = app.startup_rerun_op("fix-it", &project.name);
        let pending = app.engine.begin_status_op(&op);
        app.apply_reaction(dux_core::engine::EventReaction::Status(pending));

        app.apply_reaction(
            op.resolve(&Err(crate::startup::StartupRunFailed {
                said: dux_core::status_text::StatusText::plain(
                    "it exited 1, and its log was not kept",
                ),
                log_kept: false,
            }))
            .into_reaction(),
        );

        let (_, _, shown) = app
            .status
            .most_recent_tui_status()
            .expect("the rerun's ending is on the line");
        assert_eq!(shown.message(), "it exited 1, and its log was not kept");
    }

    fn clipboard_fail(_: &str) -> anyhow::Result<()> {
        Err(anyhow::anyhow!("linux clipboard unavailable"))
    }
}
