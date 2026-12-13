//! An agent's pull requests on the terminal UI: the band, the key that steps it,
//! and the Pull requests modal. Every list is read from engine memory in
//! `dux_core::pr_list`'s order, so the band, the badge, the modal and the web agree.

use dux_core::engine::EventReaction;
use dux_core::pr_list::{MoveTo, OrderedPrs, PrSortMode, Step};
use dux_core::viewmodel::{PrBranchesView, PrKeyView};
use ratatui::Frame;
use ratatui::layout::{Constraint, Direction, Layout};
use ratatui::prelude::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, ListItem, Paragraph};

use super::PaneLayout;
use super::components::ellipsis::{ellipsize_spans, fit_to_width, pad_to_width};
use super::components::{FocusStep, Hint, PickerList, labelled_name, modal_hint_line, next_focus};
use super::modal::{ModalKeyStep, binding_lookup_is_suppressed, modal_key_step};
use super::mouse_targets::{contains_point, cursor_from_single_line_click};
use super::{
    App, MouseClickTarget, OverlayMouseLayout, ProjectChooserIntent, PromptState,
    PullRequestInputFocus, PullRequestsPrompt, PullRequestsView,
};
use crate::keybindings::{Action, BindingScope};
use crate::model::{AgentPr, PrKey, PrState};
use crossterm::event::{KeyEvent, MouseButton, MouseEvent, MouseEventKind};

/// The pull request the band shows, with where it sits in the agent's order.
pub(crate) struct BandPr<'a> {
    pub(crate) pr: &'a AgentPr,
    /// Zero-based place in the visible list.
    pub(crate) index: usize,
    /// How many pull requests the agent shows.
    pub(crate) count: usize,
}

/// One row of the Pull requests modal's list.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum ModalRow {
    Heading(&'static str),
    Blank,
    /// The folded Hidden section: how many it holds.
    HiddenSummary(usize),
    Pr(PrKey),
    /// A branch, by its place in the branch list.
    Branch(usize),
}

impl ModalRow {
    fn selectable(&self) -> bool {
        matches!(self, Self::Pr(_) | Self::Branch(_))
    }
}

fn key_of(view: &PrKeyView) -> PrKey {
    PrKey::new(view.host.clone(), view.owner_repo.clone(), view.number)
}

/// A status line naming the shown pull request and, when the key is set, which
/// key steps to the next one.
fn stepped_message(
    index: usize,
    count: usize,
    agent: &str,
    key: &str,
) -> dux_core::status_text::StatusText {
    let tail = if key.is_empty() {
        String::new()
    } else {
        format!("; {key} steps to the next one")
    };
    dux_core::status_text![
        format!("Showing pull request {} of {count} on ", index + 1),
        q(agent),
        format!("{tail}.")
    ]
}

impl App {
    /// The selected agent's pull requests in its order, and the hidden ones.
    pub(crate) fn ordered_prs(&self, session_id: &str) -> OrderedPrs<'_> {
        let rows = self
            .engine
            .agent_prs
            .get(session_id)
            .map_or(&[][..], Vec::as_slice);
        dux_core::pr_list::order(
            rows,
            self.engine.pr_sort_mode(session_id),
            self.engine.finished_prs(),
        )
    }

    /// The pull request the band shows for `session_id`: the one the user
    /// stepped to while it is still listed, otherwise the first.
    pub(crate) fn band_pr(&self, session_id: &str) -> Option<BandPr<'_>> {
        let visible = self.ordered_prs(session_id).visible;
        let count = visible.len();
        let index = self
            .pr_cursors
            .get(session_id)
            .and_then(|key| visible.iter().position(|row| row.is(key)))
            .unwrap_or(0);
        visible.get(index).map(|pr| BandPr { pr, index, count })
    }

    /// The next-pull-request key: step the band to the agent's next pull
    /// request, wrapping after the last, and say which one it shows.
    pub(crate) fn step_pull_request(&mut self) {
        let Some(session) = self.selected_session() else {
            return;
        };
        let session_id = session.id.clone();
        let agent = session.display_label();
        let (count, from) = self
            .band_pr(&session_id)
            .map_or((0, 0), |band| (band.count, band.index));
        match count {
            0 => self.set_info(dux_core::status_text![q(&agent), " has no pull requests."]),
            1 => self.set_info(dux_core::status_text![
                q(&agent),
                " has only one pull request, so there is nothing to step to."
            ]),
            _ => {
                let to = dux_core::pr_list::step(count, from, Step::Next);
                if let Some(key) = self
                    .ordered_prs(&session_id)
                    .visible
                    .get(to)
                    .map(|row| row.key())
                {
                    self.pr_cursors.insert(session_id, key);
                }
                let label = self.bindings.label_for(Action::NextPullRequest);
                self.set_info(stepped_message(to, count, &agent, &label));
            }
        }
    }

    /// `refresh-pull-requests`: ask GitHub about the selected agent's pull
    /// requests now.
    pub(crate) fn refresh_selected_pull_requests(&mut self) {
        let Some(session) = self.selected_session() else {
            self.set_error("No agent selected. Select an agent to refresh its pull requests.");
            return;
        };
        let session_id = session.id.clone();
        match self.engine.refresh_pull_requests(&session_id) {
            Ok(status) => self.apply_reaction(dux_core::engine::EventReaction::Status(status)),
            Err(err) => self.set_engine_error(&err),
        }
    }

    /// `pull-requests`: open the modal for the selected agent.
    pub(crate) fn open_pull_requests_modal(&mut self) {
        let Some(session) = self.selected_session() else {
            self.set_error("No agent selected. Select an agent to see its pull requests.");
            return;
        };
        let session_id = session.id.clone();
        self.input_target = super::InputTarget::None;
        self.fullscreen_overlay = super::FullscreenOverlay::None;
        self.prompt = PromptState::PullRequests(PullRequestsPrompt {
            session_id: session_id.clone(),
            view: PullRequestsView::PullRequests,
            cursor: 0,
            show_hidden: false,
        });
        self.set_pull_requests_hint(&session_id, PullRequestsView::PullRequests);
    }

    /// Put the instruction for the view the Pull requests modal shows on the
    /// status line.
    fn set_pull_requests_hint(&mut self, session_id: &str, view: PullRequestsView) {
        let hint = match view {
            PullRequestsView::PullRequests => dux_core::status_text![
                "Choose a pull request to open in your browser. A hidden one stays off the \
                 band and the row until you show it again."
            ],
            PullRequestsView::Branches => dux_core::status_text![
                "Every branch ",
                q(self.pull_requests_agent_name(session_id)),
                " has had checked out, with the pull requests dux found for each."
            ],
        };
        self.set_prompt_hint(hint);
    }

    /// Whether `session_id` has a branch history (false for standalone agents).
    fn pull_requests_has_branches(&self, session_id: &str) -> bool {
        self.engine
            .session_by_id(session_id)
            .is_some_and(crate::model::AgentSession::supports_branch_git)
    }

    /// Whether an agent names its own repository, so the attach prompt takes a
    /// bare PR number; true for an agent the engine no longer has.
    pub(crate) fn attach_pull_request_has_own_repo(&self, session_id: &str) -> bool {
        self.engine
            .session_by_id(session_id)
            .is_none_or(crate::model::AgentSession::supports_branch_git)
    }

    /// The branch list the Branches view reads, or nothing for an agent the
    /// engine refuses (gone, or standalone).
    fn pull_request_branches(&self, session_id: &str) -> Option<PrBranchesView> {
        #[cfg(test)]
        crate::app::PULL_REQUEST_BRANCH_BUILDS
            .set(crate::app::PULL_REQUEST_BRANCH_BUILDS.get() + 1);
        self.engine.pull_request_branches(session_id).ok()
    }

    /// The modal's rows for `prompt`, over the branch list the caller has
    /// already built: a frame hands its own in, so the Branches view is built
    /// once a frame rather than once per branch row.
    pub(crate) fn pull_request_modal_rows(
        &self,
        prompt: &PullRequestsPrompt,
        branches: Option<&PrBranchesView>,
    ) -> Vec<ModalRow> {
        let mut rows = Vec::new();
        match prompt.view {
            PullRequestsView::PullRequests => {
                let ordered = self.ordered_prs(&prompt.session_id);
                match self.engine.pr_sort_mode(&prompt.session_id) {
                    PrSortMode::Automatic => {
                        let (open, done): (Vec<&AgentPr>, Vec<&AgentPr>) = ordered
                            .visible
                            .iter()
                            .partition(|row| matches!(row.state, PrState::Open | PrState::Draft));
                        for (heading, group) in
                            [("Open, newest first", open), ("Merged and closed", done)]
                        {
                            if !group.is_empty() {
                                rows.push(ModalRow::Heading(heading));
                                rows.extend(group.iter().map(|row| ModalRow::Pr(row.key())));
                            }
                        }
                    }
                    PrSortMode::Manual => {
                        if !ordered.visible.is_empty() {
                            rows.push(ModalRow::Heading("Your order"));
                            rows.extend(ordered.visible.iter().map(|row| ModalRow::Pr(row.key())));
                        }
                    }
                }
                if !ordered.hidden.is_empty() {
                    if !rows.is_empty() {
                        rows.push(ModalRow::Blank);
                    }
                    if prompt.show_hidden {
                        rows.push(ModalRow::Heading("Hidden"));
                        rows.extend(ordered.hidden.iter().map(|row| ModalRow::Pr(row.key())));
                    } else {
                        rows.push(ModalRow::HiddenSummary(ordered.hidden.len()));
                    }
                }
            }
            PullRequestsView::Branches => {
                let built = branches
                    .is_none()
                    .then(|| self.pull_request_branches(&prompt.session_id))
                    .flatten();
                let Some(branches) = branches.or(built.as_ref()) else {
                    return rows;
                };
                rows.push(ModalRow::Heading(
                    "Branches this worktree has been on, current first",
                ));
                rows.extend((0..branches.branches.len()).map(ModalRow::Branch));
                if !branches.on_no_listed_branch.is_empty() {
                    rows.push(ModalRow::Blank);
                    rows.push(ModalRow::Heading("On no branch listed here"));
                    rows.extend(
                        branches
                            .on_no_listed_branch
                            .iter()
                            .map(|key| ModalRow::Pr(key_of(key))),
                    );
                }
            }
        }
        rows
    }

    /// The selectable row the cursor is on, clamped to the rows there are.
    fn pull_request_modal_selected(
        &self,
        prompt: &PullRequestsPrompt,
        branches: Option<&PrBranchesView>,
    ) -> Option<(usize, ModalRow)> {
        let rows = self.pull_request_modal_rows(prompt, branches);
        let selectable: Vec<usize> = (0..rows.len()).filter(|&i| rows[i].selectable()).collect();
        let at = *selectable.get(prompt.cursor.min(selectable.len().checked_sub(1)?))?;
        Some((at, rows[at].clone()))
    }

    fn agent_pr(&self, session_id: &str, key: &PrKey) -> Option<&AgentPr> {
        self.engine
            .agent_prs
            .get(session_id)?
            .iter()
            .find(|row| row.is(key))
    }

    /// The modal's keys: its own scope first, then the shared picker vocabulary, so
    /// a rebind cannot leave the hints and the modal naming different keys.
    pub(crate) fn handle_pull_requests_prompt_key(
        &mut self,
        key: crossterm::event::KeyEvent,
    ) -> Option<bool> {
        let PromptState::PullRequests(prompt) = &self.prompt else {
            return None;
        };
        let prompt = prompt.clone();
        let action = self
            .bindings
            .lookup(&key, BindingScope::PullRequestList)
            .or_else(|| self.bindings.lookup(&key, BindingScope::Palette));
        let selectable = self
            .pull_request_modal_rows(&prompt, None)
            .iter()
            .filter(|row| row.selectable())
            .count();
        match action {
            Some(Action::CloseOverlay) => {
                self.prompt = PromptState::None;
                self.clear_prompt_hint();
            }
            Some(Action::MoveDown) => {
                self.set_pull_requests_cursor(
                    (prompt.cursor + 1).min(selectable.saturating_sub(1)),
                );
            }
            Some(Action::MoveUp) => self.set_pull_requests_cursor(prompt.cursor.saturating_sub(1)),
            Some(Action::Confirm) => self.open_selected_pull_request(),
            Some(Action::PullRequestsAttach) => self.open_attach_pull_request_prompt(prompt),
            Some(Action::PullRequestsToggleView) => {
                if !self.pull_requests_has_branches(&prompt.session_id) {
                    return Some(false);
                }
                let view = match prompt.view {
                    PullRequestsView::PullRequests => PullRequestsView::Branches,
                    PullRequestsView::Branches => PullRequestsView::PullRequests,
                };
                self.set_pull_requests_hint(&prompt.session_id, view);
                self.prompt = PromptState::PullRequests(PullRequestsPrompt {
                    view,
                    cursor: 0,
                    ..prompt
                });
            }
            _ if prompt.view == PullRequestsView::Branches => {}
            Some(Action::PullRequestsToggleHidden) => {
                self.prompt = PromptState::PullRequests(PullRequestsPrompt {
                    show_hidden: !prompt.show_hidden,
                    ..prompt
                });
            }
            Some(Action::PullRequestsToggleSort) => {
                let mode = match self.engine.pr_sort_mode(&prompt.session_id) {
                    PrSortMode::Automatic => PrSortMode::Manual,
                    PrSortMode::Manual => PrSortMode::Automatic,
                };
                let outcome = self.engine.set_pull_request_sort(&prompt.session_id, mode);
                self.report_pull_request_change(outcome);
            }
            Some(Action::PullRequestHideOrDetach) => self.hide_or_detach_selected_pull_request(),
            Some(Action::PullRequestMoveUp) => self.move_selected_pull_request(MoveTo::Up),
            Some(Action::PullRequestMoveDown) => self.move_selected_pull_request(MoveTo::Down),
            Some(Action::PullRequestMoveTop) => self.move_selected_pull_request(MoveTo::Top),
            _ => {}
        }
        Some(false)
    }

    fn pull_requests_agent_name(&self, session_id: &str) -> String {
        self.engine
            .sessions
            .iter()
            .find(|s| s.id == session_id)
            .map_or_default(crate::model::AgentSession::display_label)
    }

    pub(crate) fn set_pull_requests_cursor(&mut self, cursor: usize) {
        if let PromptState::PullRequests(prompt) = &mut self.prompt {
            prompt.cursor = cursor;
        }
    }

    fn follow_pull_request(&mut self, key: &PrKey) {
        let PromptState::PullRequests(prompt) = &self.prompt else {
            return;
        };
        let at = self
            .pull_request_modal_rows(prompt, None)
            .iter()
            .filter(|row| row.selectable())
            .position(|row| *row == ModalRow::Pr(key.clone()));
        if let Some(at) = at {
            self.set_pull_requests_cursor(at);
        }
    }

    fn report_pull_request_change(
        &mut self,
        outcome: anyhow::Result<dux_core::engine::StatusUpdate>,
    ) {
        // The modal stays open, so its instruction would otherwise hold the
        // line and queue the outcome of the change behind it.
        self.clear_prompt_hint();
        match outcome {
            Ok(update) => self.apply_reaction(EventReaction::Status(update)),
            Err(err) => self.set_error(dux_core::status_text::StatusText::from_error_chain(&err)),
        }
    }

    /// The confirm key: open the selected pull request, or the selected
    /// branch's first one.
    pub(crate) fn open_selected_pull_request(&mut self) {
        let PromptState::PullRequests(prompt) = &self.prompt else {
            return;
        };
        let prompt = prompt.clone();
        let key = match self.pull_request_modal_selected(&prompt, None) {
            Some((_, ModalRow::Pr(key))) => key,
            Some((_, ModalRow::Branch(index))) => {
                let branch = self
                    .pull_request_branches(&prompt.session_id)
                    .and_then(|view| view.branches.into_iter().nth(index));
                let Some(branch) = branch else {
                    return;
                };
                let Some(first) = branch.prs.first() else {
                    self.set_info(dux_core::status_text![
                        "Branch ",
                        q(&branch.name),
                        " has no pull request dux knows of."
                    ]);
                    return;
                };
                key_of(first)
            }
            _ => return,
        };
        if let Some(pr) = self.agent_pr(&prompt.session_id, &key).cloned() {
            self.open_pr_in_browser(&pr);
        }
    }

    /// The hide key, which the row decides: a hidden one is shown again, an
    /// attached one detached, and one dux found hidden.
    fn hide_or_detach_selected_pull_request(&mut self) {
        let PromptState::PullRequests(prompt) = &self.prompt else {
            return;
        };
        let prompt = prompt.clone();
        let Some((_, ModalRow::Pr(key))) = self.pull_request_modal_selected(&prompt, None) else {
            return;
        };
        let Some(row) = self.agent_pr(&prompt.session_id, &key) else {
            return;
        };
        let outcome = if row.hidden || self.ordered_prs(&prompt.session_id).hidden_as_finished(row)
        {
            self.engine.show_pull_request(&prompt.session_id, &key)
        } else if row.attached {
            self.engine.detach_pull_request(&prompt.session_id, &key)
        } else {
            self.engine.hide_pull_request(&prompt.session_id, &key)
        };
        self.report_pull_request_change(outcome);
        // A row that left its section keeps the cursor on it where it landed;
        // one that left the list leaves the cursor where it was, clamped.
        self.follow_pull_request(&key);
    }

    fn move_selected_pull_request(&mut self, to: MoveTo) {
        let PromptState::PullRequests(prompt) = &self.prompt else {
            return;
        };
        let prompt = prompt.clone();
        let Some((_, ModalRow::Pr(key))) = self.pull_request_modal_selected(&prompt, None) else {
            return;
        };
        let outcome = self.engine.move_pull_request(&prompt.session_id, &key, to);
        self.report_pull_request_change(outcome);
        self.follow_pull_request(&key);
    }

    /// The attach field; closing it returns to this modal as it was.
    fn open_attach_pull_request_prompt(&mut self, back: PullRequestsPrompt) {
        if !self.github_pr_agent_command_available() {
            self.set_error(
                "Attaching a pull request requires GitHub integration and an authenticated gh CLI.",
            );
            return;
        }
        let instruction = self.attach_pull_request_instruction(&back.session_id);
        self.prompt = PromptState::AttachPullRequestInput {
            session_id: back.session_id.clone(),
            back,
            input: super::text_input::TextInput::new(),
        };
        self.set_prompt_hint(instruction);
    }

    /// Close the attach field, putting the Pull requests modal and its
    /// instruction back.
    pub(crate) fn close_attach_pull_request_prompt(&mut self) {
        let PromptState::AttachPullRequestInput { back, .. } = &self.prompt else {
            return;
        };
        let back = back.clone();
        self.prompt = PromptState::PullRequests(back.clone());
        self.set_pull_requests_hint(&back.session_id, back.view);
    }

    /// The instruction the attach field shows, as its own label and on the
    /// status line.
    pub(crate) fn attach_pull_request_instruction(&self, session_id: &str) -> &'static str {
        if self.attach_pull_request_has_own_repo(session_id) {
            "Enter a PR URL, owner/repo#123, #123, or 123:"
        } else {
            "Enter a PR URL or owner/repo#123:"
        }
    }

    /// The sentence over the attach field: what the new pull request joins.
    pub(crate) fn attach_pull_request_lead(&self, session_id: &str) -> (String, String) {
        let count = self.ordered_prs(session_id).visible.len();
        let lead = match count {
            0 => "Becomes the first pull request on ".to_string(),
            n => format!(
                "Joins the {} on ",
                dux_core::text::count_of(n, "pull request")
            ),
        };
        (lead, self.pull_requests_agent_name(session_id))
    }

    /// The state word's color, GitHub's own palette for each state.
    pub(crate) fn pr_state_label_color(&self, state: &PrState) -> Color {
        match state {
            PrState::Open => self.theme.pr_open_label,
            PrState::Draft => self.theme.pr_draft_label,
            PrState::Merged => self.theme.pr_merged_label,
            PrState::Closed => self.theme.pr_closed_label,
        }
    }

    pub(crate) fn pr_state_band_color(&self, state: &PrState) -> Color {
        match state {
            PrState::Open => self.theme.pr_open_bg,
            PrState::Draft => self.theme.pr_draft_bg,
            PrState::Merged => self.theme.pr_merged_bg,
            PrState::Closed => self.theme.pr_closed_bg,
        }
    }

    pub(crate) fn render_pull_requests_prompt(&mut self, frame: &mut Frame<'_>) {
        let PromptState::PullRequests(prompt) = &self.prompt else {
            return;
        };
        let prompt = prompt.clone();
        // The agent went away under the modal: so does the modal.
        if !self
            .engine
            .sessions
            .iter()
            .any(|s| s.id == prompt.session_id)
        {
            self.prompt = PromptState::None;
            self.clear_prompt_hint();
            return;
        }
        self.render_dim_overlay(frame);
        let area = self.centered_modal(84, 70, frame.area());
        self.clear_overlay_area(frame, area);

        let branches = self.pull_request_branches(&prompt.session_id);
        let rows = self.pull_request_modal_rows(&prompt, branches.as_ref());
        let selected = self.pull_request_modal_selected(&prompt, branches.as_ref());
        let [header_area, list_area] = Layout::default()
            .direction(Direction::Vertical)
            .constraints([Constraint::Length(4), Constraint::Min(3)])
            .areas(area);

        let header = self.pull_requests_header(
            &prompt,
            selected.as_ref().map(|(_, row)| row),
            header_area.width.saturating_sub(2),
            branches.as_ref(),
        );
        frame.render_widget(header, header_area);

        let width = usize::from(list_area.width.saturating_sub(2));
        let items: Vec<ListItem<'static>> = rows
            .iter()
            .map(|row| {
                ListItem::new(Line::from(self.pull_request_modal_line(
                    &prompt,
                    row,
                    width,
                    branches.as_ref(),
                )))
            })
            .collect();
        let attach = self.bindings.label_for(Action::PullRequestsAttach);
        let empty = match prompt.view {
            PullRequestsView::PullRequests if attach.is_empty() => {
                "No pull requests yet.".to_string()
            }
            PullRequestsView::PullRequests => {
                format!("No pull requests yet. Press {attach} to attach one.")
            }
            PullRequestsView::Branches => "No branches recorded yet.".to_string(),
        };
        let list_block = Block::default()
            .borders(Borders::LEFT | Borders::RIGHT | Borders::BOTTOM)
            .border_style(Style::default().fg(self.theme.overlay_border))
            .style(Style::default().bg(self.theme.overlay_bg));
        let list = PickerList::new(items, selected.as_ref().map(|(at, _)| *at), empty)
            .block(list_block)
            .render(frame, list_area, &self.theme);
        self.overlay_layout.active = OverlayMouseLayout::PullRequests {
            list: list.list,
            items: list.items,
            offset: list.offset,
        };
    }

    /// The selectable index of the row a click landed on, if it is one.
    pub(crate) fn pull_request_modal_selectable_at(&self, item: usize) -> Option<usize> {
        let PromptState::PullRequests(prompt) = &self.prompt else {
            return None;
        };
        let rows = self.pull_request_modal_rows(prompt, None);
        rows.get(item)
            .filter(|row| row.selectable())
            .map(|_| rows[..item].iter().filter(|row| row.selectable()).count())
    }

    fn pull_requests_header(
        &self,
        prompt: &PullRequestsPrompt,
        selected: Option<&ModalRow>,
        hint_width: u16,
        branches: Option<&PrBranchesView>,
    ) -> Paragraph<'static> {
        let label = Style::default().fg(self.theme.hint_desc_fg);
        let on = Style::default()
            .fg(self.theme.title_focused)
            .add_modifier(Modifier::BOLD);
        let ordered = self.ordered_prs(&prompt.session_id);
        let has_branches = self.pull_requests_has_branches(&prompt.session_id);
        let branch_count = if has_branches {
            branches.map_or(0, |view| view.branches.len())
        } else {
            0
        };
        let (prs_style, branches_style) = match prompt.view {
            PullRequestsView::PullRequests => (on, label),
            PullRequestsView::Branches => (label, on),
        };
        let order = match self.engine.pr_sort_mode(&prompt.session_id) {
            PrSortMode::Automatic => "automatic",
            PrSortMode::Manual => "your own",
        };
        let agent = self.pull_requests_agent_name(&prompt.session_id);
        let mut view_spans = vec![
            Span::styled(" View:   ", label),
            Span::styled(
                format!("Pull requests ({})", ordered.visible.len()),
                prs_style,
            ),
        ];
        if has_branches {
            view_spans.push(Span::styled("   ", label));
            view_spans.push(Span::styled(
                format!("Branches ({branch_count})"),
                branches_style,
            ));
        }
        view_spans.push(Span::styled(format!("   Order: {order}"), label));
        let lines = vec![
            labelled_name(" Agent:  ", &agent, label, &self.theme),
            Line::from(view_spans),
        ];
        let hints = self.pull_requests_hints(prompt, selected);
        Paragraph::new(lines).block(
            Block::default()
                .borders(Borders::ALL)
                .border_style(Style::default().fg(self.theme.overlay_border))
                .style(Style::default().bg(self.theme.overlay_bg))
                .title(" Pull Requests ")
                .title_style(
                    Style::default()
                        .fg(self.theme.title_focused)
                        .add_modifier(Modifier::BOLD),
                )
                .title_bottom(modal_hint_line(&self.theme, &hints, hint_width)),
        )
    }

    fn pull_requests_hints(
        &self,
        prompt: &PullRequestsPrompt,
        selected: Option<&ModalRow>,
    ) -> Vec<Hint> {
        let key = |action| self.bindings.label_for(action);
        let close = Hint::key(key(Action::CloseOverlay), "close").pinned();
        match prompt.view {
            PullRequestsView::Branches => vec![
                Hint::key(key(Action::MoveDown), "down"),
                Hint::key(key(Action::MoveUp), "up"),
                Hint::key(key(Action::Confirm), "open its pull request"),
                Hint::key(key(Action::PullRequestsToggleView), "pull requests"),
                close,
            ],
            PullRequestsView::PullRequests => {
                let row = match selected {
                    Some(ModalRow::Pr(pr)) => self.agent_pr(&prompt.session_id, pr),
                    _ => None,
                };
                let ordered = self.ordered_prs(&prompt.session_id);
                let as_finished = row.is_some_and(|row| ordered.hidden_as_finished(row));
                let hide_word = match row {
                    Some(row) if row.hidden => "show again",
                    Some(row) if row.attached => "detach",
                    _ => "hide",
                };
                let hidden_word = if prompt.show_hidden {
                    "hide hidden"
                } else {
                    "show hidden"
                };
                let mut hints = vec![
                    Hint::key(key(Action::MoveDown), "down"),
                    Hint::key(key(Action::MoveUp), "up"),
                    Hint::key(key(Action::Confirm), "open"),
                    Hint::key(key(Action::PullRequestsAttach), "attach"),
                ];
                if row.is_some() && !as_finished {
                    hints.push(Hint::key(key(Action::PullRequestHideOrDetach), hide_word));
                }
                if !ordered.hidden.is_empty() {
                    hints.push(Hint::key(
                        key(Action::PullRequestsToggleHidden),
                        hidden_word,
                    ));
                }
                if self.pull_requests_has_branches(&prompt.session_id) {
                    hints.push(Hint::key(key(Action::PullRequestsToggleView), "branches"));
                }
                hints.push(Hint::key(key(Action::PullRequestsToggleSort), "order"));
                if row.is_some_and(|row| !row.hidden) && !as_finished {
                    hints.push(Hint::keys(
                        [
                            key(Action::PullRequestMoveDown),
                            key(Action::PullRequestMoveUp),
                        ],
                        "move",
                    ));
                    hints.push(Hint::key(key(Action::PullRequestMoveTop), "to top"));
                }
                hints.push(close);
                hints
            }
        }
    }

    /// One row of the modal, laid out in columns: glyph and number, state,
    /// branch, title, and on the right what sets the row apart.
    fn pull_request_modal_line(
        &self,
        prompt: &PullRequestsPrompt,
        row: &ModalRow,
        width: usize,
        branches: Option<&PrBranchesView>,
    ) -> Vec<Span<'static>> {
        let heading = Style::default()
            .fg(self.theme.help_section_header_fg)
            .add_modifier(Modifier::BOLD);
        let muted = Style::default().fg(self.theme.hint_desc_fg);
        match row {
            ModalRow::Blank => vec![Span::raw("")],
            ModalRow::Heading(text) => {
                let text = if *text == "Hidden" {
                    format!(
                        " Hidden ({})",
                        self.ordered_prs(&prompt.session_id).hidden.len()
                    )
                } else {
                    format!(" {text}")
                };
                vec![Span::styled(text, heading)]
            }
            ModalRow::HiddenSummary(count) => {
                let mut spans = vec![Span::styled(format!(" Hidden ({count})"), heading)];
                let key = self.bindings.label_for(Action::PullRequestsToggleHidden);
                if !key.is_empty() {
                    spans.push(Span::styled(format!("   {key} shows them"), muted));
                }
                spans
            }
            ModalRow::Pr(key) => {
                let Some(pr) = self.agent_pr(&prompt.session_id, key) else {
                    return vec![Span::raw("")];
                };
                let tag = self.pr_row_tag(&prompt.session_id, pr);
                let where_from = match &pr.head_branch {
                    Some(branch) if pr.found => branch.clone(),
                    _ if pr.attached => "attached by you".to_string(),
                    _ => String::new(),
                };
                self.pr_columns(prompt, pr, &where_from, tag, width)
            }
            ModalRow::Branch(index) => {
                let Some(branch) = branches.and_then(|view| view.branches.get(*index)) else {
                    return vec![Span::raw("")];
                };
                let text = Style::default().fg(self.theme.text_fg);
                let mut left = vec![
                    Span::styled(format!("  {}", pad_to_width(&branch.name, 22)), text),
                    Span::styled(
                        pad_to_width(if branch.current { "current" } else { "" }, 9),
                        text,
                    ),
                    Span::styled(
                        pad_to_width(&first_seen_words(branch.first_seen_at.as_deref()), 24),
                        muted,
                    ),
                ];
                match branch
                    .prs
                    .first()
                    .and_then(|key| self.agent_pr(&prompt.session_id, &key_of(key)))
                {
                    Some(pr) => {
                        let color = self.pr_state_label_color(&pr.state);
                        left.push(Span::styled(
                            format!(
                                "{} {}  ",
                                self.glyphs().pull_request,
                                self.engine.pull_request_label(&prompt.session_id, pr)
                            ),
                            Style::default().fg(color).add_modifier(Modifier::BOLD),
                        ));
                        left.push(Span::styled(
                            pad_to_width(pr.state.word(), 8),
                            Style::default().fg(color),
                        ));
                        if pr.hidden {
                            left.push(Span::styled("hidden", muted));
                        } else if self.ordered_prs(&prompt.session_id).hidden_as_finished(pr) {
                            left.push(Span::styled("hidden because it is finished", muted));
                        }
                        if branch.prs.len() > 1 {
                            left.push(Span::styled(
                                format!("  +{} more", branch.prs.len() - 1),
                                muted,
                            ));
                        }
                    }
                    None => left.push(Span::styled("no pull request", muted)),
                }
                ellipsize_spans(left, u16::try_from(width).unwrap_or(u16::MAX))
            }
        }
    }

    /// What sets a row apart, on its right.
    fn pr_row_tag(&self, session_id: &str, pr: &AgentPr) -> &'static str {
        if pr.hidden {
            "hidden"
        } else if self.ordered_prs(session_id).hidden_as_finished(pr) {
            "hidden because it is finished"
        } else if self
            .band_pr(session_id)
            .is_some_and(|band| band.pr.is(&pr.key()))
        {
            "in the band"
        } else {
            ""
        }
    }

    fn pr_columns(
        &self,
        prompt: &PullRequestsPrompt,
        pr: &AgentPr,
        where_from: &str,
        tag: &str,
        width: usize,
    ) -> Vec<Span<'static>> {
        let color = self.pr_state_label_color(&pr.state);
        let label = self.engine.pull_request_label(&prompt.session_id, pr);
        let left = vec![
            Span::styled(
                format!(" {} ", self.glyphs().pull_request),
                Style::default().fg(color),
            ),
            Span::styled(
                pad_to_width(&label, 16),
                Style::default().fg(color).add_modifier(Modifier::BOLD),
            ),
            Span::styled(pad_to_width(pr.state.word(), 8), Style::default().fg(color)),
            Span::styled(
                format!("{} ", fit_to_width(where_from, 19)),
                Style::default().fg(self.theme.hint_desc_fg),
            ),
            Span::styled(
                pr.title.trim().to_string(),
                Style::default().fg(self.theme.text_fg),
            ),
        ];
        let right = if tag.is_empty() {
            Vec::new()
        } else {
            vec![Span::styled(
                format!("{tag} "),
                Style::default().fg(self.theme.hint_desc_fg),
            )]
        };
        super::render::right_align_line(left, right, u16::try_from(width).unwrap_or(u16::MAX), 2)
    }
    pub(super) fn handle_pull_request_input_prompt_key(
        &mut self,
        key: KeyEvent,
    ) -> std::option::Option<bool> {
        let PromptState::PullRequestInput { focus, .. } = &self.prompt else {
            return None;
        };
        let field_focused = *focus == PullRequestInputFocus::Input;
        let action = if binding_lookup_is_suppressed(
            key,
            if field_focused {
                crate::app::modal::TextFieldFocus::Field
            } else {
                crate::app::modal::TextFieldFocus::Elsewhere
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
            if field_focused {
                crate::app::modal::TextFieldFocus::Field
            } else {
                crate::app::modal::TextFieldFocus::Elsewhere
            },
        ) {
            ModalKeyStep::Close => {
                self.prompt = PromptState::None;
                self.pending_pr_reference = None;
                self.invalidate_pull_request_resolution();
            }
            ModalKeyStep::Confirm if field_focused => self.confirm_pull_request_input(),
            ModalKeyStep::Confirm => {
                self.open_pull_request_project_picker();
            }
            ModalKeyStep::ActivateFocus if !field_focused => {
                self.open_pull_request_project_picker();
            }
            ModalKeyStep::ActivateFocus => {}
            ModalKeyStep::MoveFocus(direction) => self.focus_next_pull_request_control(direction),
            ModalKeyStep::FallThroughToField => {
                if field_focused
                    && let PromptState::PullRequestInput { input, .. } = &mut self.prompt
                {
                    input.handle_key(key);
                }
            }
        }
        Some(false)
    }

    pub(super) fn handle_attach_pull_request_input_prompt_key(
        &mut self,
        key: KeyEvent,
    ) -> std::option::Option<bool> {
        if !matches!(self.prompt, PromptState::AttachPullRequestInput { .. }) {
            return None;
        }
        let action = if binding_lookup_is_suppressed(
            key,
            crate::app::modal::TextFieldFocus::Field,
            self.extended_keys,
        ) {
            None
        } else {
            self.bindings.lookup(&key, BindingScope::Dialog)
        };
        match modal_key_step(action, key, crate::app::modal::TextFieldFocus::Field) {
            // Back to the Pull requests modal it was opened from, as it was.
            ModalKeyStep::Close => self.close_attach_pull_request_prompt(),
            ModalKeyStep::Confirm => self.confirm_attach_pull_request_input(),
            ModalKeyStep::MoveFocus(_) | ModalKeyStep::ActivateFocus => {}
            ModalKeyStep::FallThroughToField => {
                if let PromptState::AttachPullRequestInput { input, .. } = &mut self.prompt {
                    input.handle_key(key);
                }
            }
        }
        Some(false)
    }

    pub(super) fn set_pull_request_cursor_from_mouse(&mut self, column: u16) {
        let OverlayMouseLayout::PullRequestInput {
            input: input_area, ..
        } = self.overlay_layout.active
        else {
            return;
        };
        if let PromptState::PullRequestInput { input, focus, .. } = &mut self.prompt {
            // The single-line renderer pads by one leading space.
            input.cursor =
                cursor_from_single_line_click(&input.text, input.cursor, input_area, 1, column);
            // Focus follows the click, or the caret the click just placed would
            // sit in a field that takes no keystrokes.
            *focus = PullRequestInputFocus::Input;
        }
    }

    pub(super) fn set_attach_pull_request_cursor_from_mouse(&mut self, column: u16) {
        let OverlayMouseLayout::AttachPullRequestInput { input: input_area } =
            self.overlay_layout.active
        else {
            return;
        };
        if let PromptState::AttachPullRequestInput { input, .. } = &mut self.prompt {
            // The single-line renderer pads by one leading space. No focus to
            // move: the field is the modal's only control and always has it.
            input.cursor =
                cursor_from_single_line_click(&input.text, input.cursor, input_area, 1, column);
        }
    }

    /// Confirm on the reference field: with a project chosen this is the
    /// project-first lookup, otherwise dux resolves the project from the reference.
    pub(crate) fn confirm_pull_request_input(&mut self) {
        let (project, raw_input) = match &self.prompt {
            PromptState::PullRequestInput { project, input, .. } => {
                (project.clone(), input.text.trim().to_string())
            }
            _ => return,
        };
        match project {
            Some(project) => {
                self.dispatch_pull_request_lookup(project, raw_input);
            }
            None => {
                self.dispatch_pull_request_reference(raw_input);
            }
        }
    }

    /// Confirm on the attach modal's reference field: an empty one is refused in
    /// place; otherwise the engine's resolve→attach op reports through `drain_events`.
    pub(crate) fn confirm_attach_pull_request_input(&mut self) {
        let (session_id, raw_input) = match &self.prompt {
            PromptState::AttachPullRequestInput {
                session_id, input, ..
            } => (session_id.clone(), input.text.trim().to_string()),
            _ => return,
        };
        if raw_input.is_empty() {
            let has_own_repo = self.attach_pull_request_has_own_repo(&session_id);
            let msg = if has_own_repo {
                "Enter a GitHub PR URL, owner/repo#123, or a PR number."
            } else {
                "Enter a GitHub PR URL or owner/repo#123."
            };
            self.set_error(msg);
            return;
        }
        self.prompt = PromptState::None;
        match self
            .engine
            .dispatch_attach_pull_request(&session_id, &raw_input)
        {
            Ok((_op_id, pending)) => {
                self.apply_reaction(dux_core::engine::EventReaction::Status(pending));
            }
            Err(err) => self.set_engine_error(&err),
        }
    }

    /// The modal's secondary action: hand over to the project selector and come
    /// back in project-first mode, keeping whatever has been typed.
    pub(crate) fn open_pull_request_project_picker(&mut self) {
        let typed = match &self.prompt {
            PromptState::PullRequestInput { input, .. } => input.text.trim().to_string(),
            _ => String::new(),
        };
        self.pending_pr_reference = if typed.is_empty() { None } else { Some(typed) };
        // Stepping out to the picker supersedes any resolution still out.
        self.invalidate_pull_request_resolution();
        {
            self.open_project_chooser(ProjectChooserIntent::FromPr);
        }
    }

    /// Focus order for the Create-Agent-From-PR modal; the project action is a
    /// conditional stop, so with a project chosen focus stays in the field.
    fn focus_next_pull_request_control(&mut self, direction: FocusStep) {
        let has_project = matches!(
            self.prompt,
            PromptState::PullRequestInput {
                project: Some(_),
                ..
            }
        );
        if let PromptState::PullRequestInput { focus, .. } = &mut self.prompt {
            *focus = next_focus(
                &[
                    (PullRequestInputFocus::Input, true),
                    (PullRequestInputFocus::ChooseProject, !has_project),
                ],
                *focus,
                direction,
            );
        }
    }

    /// A click selects a pull request (or branch) row; a second click on the
    /// same row opens it, as the confirm key does. Headings take no click.
    pub(super) fn click_pull_request_item(&mut self, index: usize) {
        let Some(selectable) = self.pull_request_modal_selectable_at(index) else {
            return;
        };
        let double_click = self.register_mouse_click(MouseClickTarget::CommandPalette, Some(index));
        self.set_pull_requests_cursor(selectable);
        if double_click {
            self.open_selected_pull_request();
        }
    }

    /// Answer one mouse event against a pending press on the pull-request banner,
    /// opening on release inside the same band, as the web banner's anchor does.
    pub(super) fn handle_pending_pr_banner_mouse(&mut self, mouse: MouseEvent) -> bool {
        let Some(pressed) = self.pending_pr_banner_press else {
            return false;
        };
        match mouse.kind {
            MouseEventKind::Up(MouseButton::Left) => {
                self.pending_pr_banner_press = None;
                if self.mouse_layout.pr_banner == Some(pressed)
                    && contains_point(pressed, mouse.column, mouse.row)
                {
                    self.open_current_pr_in_browser();
                }
                true
            }
            // The drag belongs to the gesture: it is how a user slides off the
            // band to cancel, and it must not start anything else on the way.
            MouseEventKind::Drag(MouseButton::Left) => true,
            // A new press, or the wrong button coming up, means the release
            // this record waited for is never arriving.
            MouseEventKind::Down(_) | MouseEventKind::Up(_) => {
                self.pending_pr_banner_press = None;
                false
            }
            _ => false,
        }
    }

    /// A left press on the band, whatever modifiers are held, arms the open for
    /// its release, and nothing of it is forwarded to the child.
    pub(super) fn handle_pr_banner_press(&mut self, mouse: MouseEvent, layout: PaneLayout) -> bool {
        if layout == PaneLayout::Windowed
            && let Some(band) = self.mouse_layout.pr_banner
            && contains_point(band, mouse.column, mouse.row)
        {
            self.last_mouse_click = None;
            self.pending_pr_banner_press = Some(band);
            return true;
        }
        false
    }
}

/// "first seen Nov 3, 14:02" in local time, from the RFC 3339 the branch list
/// carries.
fn first_seen_words(at: Option<&str>) -> String {
    at.and_then(|at| chrono::DateTime::parse_from_rfc3339(at).ok())
        .map_or_else(
            || "not recorded yet".to_string(),
            |at| {
                format!(
                    "first seen {}",
                    at.with_timezone(&chrono::Local).format("%b %-d, %H:%M")
                )
            },
        )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::FocusPane;
    use crate::app::TextInput;
    use crate::app::test_support::{
        attach_in_memory, click_band, default_bindings, forwarded_echo, found_pr,
        install_mouse_forward_child, install_mouse_layout, install_pr_banner, key, mouse,
        nothing_opened, opened_url, pinned_stored_pr, recording_opener, reference_first_modal,
        register_pr_lookup_op, resolved, resolved_pull_request, screen, status_chip_names,
        test_app, wait_for_status,
    };
    use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
    use dux_core::worker::WorkerEvent;
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;
    use ratatui::buffer::Buffer;
    use std::sync::Arc;

    /// Three pull requests on the fixture agent in a known automatic order:
    /// #418 open and newest, acme/infra#77 open and attached, #415 merged.
    fn three_prs(app: &mut App) {
        let at = |day: u32| {
            chrono::NaiveDate::from_ymd_opt(2026, 11, day)
                .and_then(|d| d.and_hms_opt(12, 0, 0))
                .map(|t| t.and_utc())
        };
        let mut newest = found_pr(
            "o/r",
            418,
            PrState::Open,
            "Store every tab as a row with a stable id",
        );
        newest.gh_created_at = at(3);
        let mut attached = found_pr("acme/infra", 77, PrState::Open, "Allow the preview host");
        attached.found = false;
        attached.attached = true;
        attached.gh_created_at = at(2);
        let mut merged = found_pr("o/r", 415, PrState::Merged, "Promote the next tab");
        merged.gh_created_at = at(1);
        app.engine
            .agent_prs
            .insert("session-1".to_string(), vec![merged, attached, newest]);
    }

    fn press(app: &mut App, code: KeyCode, modifiers: KeyModifiers) {
        app.handle_key(KeyEvent::new(code, modifiers)).expect("key");
    }

    fn draw(app: &mut App, width: u16, height: u16) -> Buffer {
        let mut terminal = Terminal::new(TestBackend::new(width, height)).expect("terminal");
        terminal.draw(|frame| app.render(frame)).expect("draw");
        terminal.backend().buffer().clone()
    }

    fn band_number(app: &App) -> Option<u64> {
        app.current_pr_info().map(|pr| pr.number)
    }

    #[test]
    fn the_step_key_walks_the_band_through_the_order_and_wraps() {
        let mut app = test_app(default_bindings());
        three_prs(&mut app);
        app.focus = FocusPane::Center;
        assert_eq!(band_number(&app), Some(418));

        press(&mut app, KeyCode::Char('n'), KeyModifiers::CONTROL);
        assert_eq!(band_number(&app), Some(77));
        let agent = app.engine.sessions[0].display_label();
        assert_eq!(
            app.status.message(),
            format!("Showing pull request 2 of 3 on \"{agent}\"; Ctrl-n steps to the next one.")
        );
        assert_eq!(
            status_chip_names(&app, "stepped"),
            std::slice::from_ref(&agent)
        );
        press(&mut app, KeyCode::Char('n'), KeyModifiers::CONTROL);
        assert_eq!(band_number(&app), Some(415));
        press(&mut app, KeyCode::Char('n'), KeyModifiers::CONTROL);
        assert_eq!(
            band_number(&app),
            Some(418),
            "after the last comes the first"
        );

        // Stepping is display-only: the badge and every other reader keep the
        // first in the order.
        press(&mut app, KeyCode::Char('n'), KeyModifiers::CONTROL);
        assert_eq!(
            app.engine.shown_pr("session-1").map(|pr| pr.number),
            Some(418)
        );
    }

    #[test]
    fn the_step_key_says_why_it_cannot_step() {
        let mut app = test_app(default_bindings());
        app.focus = FocusPane::Center;
        let agent = app.engine.sessions[0].display_label();
        press(&mut app, KeyCode::Char('n'), KeyModifiers::CONTROL);
        assert_eq!(
            app.status.message(),
            format!("\"{agent}\" has no pull requests.")
        );
        assert_eq!(
            status_chip_names(&app, "no pull requests"),
            std::slice::from_ref(&agent)
        );

        let mut app = test_app(default_bindings());
        app.focus = FocusPane::Center;
        app.engine.agent_prs.insert(
            "session-1".to_string(),
            vec![found_pr("o/r", 418, PrState::Open, "Only")],
        );
        press(&mut app, KeyCode::Char('n'), KeyModifiers::CONTROL);
        assert_eq!(
            app.status.message(),
            format!("\"{agent}\" has only one pull request, so there is nothing to step to.")
        );
        assert_eq!(status_chip_names(&app, "one pull request"), [agent]);
    }

    #[test]
    fn a_stepped_band_falls_back_to_the_first_when_its_pull_request_leaves() {
        let mut app = test_app(default_bindings());
        three_prs(&mut app);
        app.focus = FocusPane::Center;
        press(&mut app, KeyCode::Char('n'), KeyModifiers::CONTROL);
        assert_eq!(band_number(&app), Some(77));
        app.engine
            .agent_prs
            .get_mut("session-1")
            .expect("rows")
            .retain(|row| row.number != 77);
        assert_eq!(band_number(&app), Some(418));
    }

    #[test]
    fn the_open_key_opens_the_pull_request_the_band_stepped_to() {
        let mut app = test_app(default_bindings());
        three_prs(&mut app);
        app.focus = FocusPane::Center;
        let (tx, rx) = std::sync::mpsc::channel();
        let tx = std::sync::Mutex::new(tx);
        app.url_opener = std::sync::Arc::new(move |url: &str| {
            let _ = tx.lock().expect("channel").send(url.to_string());
            Ok(())
        });
        press(&mut app, KeyCode::Char('n'), KeyModifiers::CONTROL);
        press(&mut app, KeyCode::Char('p'), KeyModifiers::NONE);
        assert_eq!(
            rx.recv_timeout(std::time::Duration::from_secs(10)).ok(),
            Some("https://github.com/acme/infra/pull/77".to_string())
        );
    }

    /// The band's right end gives way in a fixed order as it narrows: the key
    /// hint first, then the counter, and only then the title past its floor.
    #[test]
    fn a_narrowing_band_drops_the_hint_then_the_counter_then_cuts_the_title() {
        let title = "Store every tab as a row with a stable id";
        let pr = found_pr("o/r", 418, PrState::Open, title);
        let band = |width: u16| {
            let mut app = test_app(default_bindings());
            let mut terminal = Terminal::new(TestBackend::new(width, 1)).expect("terminal");
            terminal
                .draw(|frame| {
                    app.render_pr_banner(
                        frame,
                        ratatui::layout::Rect::new(0, 0, width, 1),
                        &pr,
                        super::super::render::BandPlace { index: 0, count: 3 },
                    );
                })
                .expect("draw");
            screen(terminal.backend().buffer())
        };
        let wide = band(80);
        assert!(
            wide.contains(title) && wide.contains("1/3") && wide.contains("Ctrl-n next"),
            "{wide}"
        );
        let medium = band(45);
        assert!(
            medium.contains("1/3") && !medium.contains("Ctrl-n"),
            "{medium}"
        );
        assert!(!medium.contains(title), "the title is cut at 45: {medium}");
        let narrow = band(30);
        assert!(
            !narrow.contains("1/3") && narrow.contains("o/r#418"),
            "{narrow}"
        );
    }

    #[test]
    fn the_row_badge_shows_the_number_for_one_and_the_count_for_several() {
        let mut app = test_app(default_bindings());
        app.engine.agent_prs.insert(
            "session-1".to_string(),
            vec![found_pr("o/r", 418, PrState::Open, "Only")],
        );
        let glyph = app.glyphs().pull_request;
        let one = screen(&draw(&mut app, 120, 30));
        assert!(one.contains(&format!("{glyph}#418")), "{one}");
        three_prs(&mut app);
        let several = screen(&draw(&mut app, 120, 30));
        assert!(several.contains(&format!("{glyph}3")), "{several}");
        assert!(!several.contains(&format!("{glyph}#418")), "{several}");
    }

    #[test]
    fn a_draft_wears_githubs_draft_gray_on_the_band() {
        let mut app = test_app(default_bindings());
        app.theme.pr_draft_bg = Color::Rgb(1, 2, 3);
        app.engine.agent_prs.insert(
            "session-1".to_string(),
            vec![found_pr("o/r", 9, PrState::Draft, "Draft work")],
        );
        draw(&mut app, 120, 30);
        let band = app.mouse_layout.pr_banner.expect("the band is painted");
        let buf = draw(&mut app, 120, 30);
        assert_eq!(buf[(band.x + 2, band.y)].bg, Color::Rgb(1, 2, 3));
    }

    fn open_modal(app: &mut App) {
        app.engine.github_integration_enabled = true;
        app.execute_command("pull-requests").expect("open");
        assert!(
            matches!(app.prompt, PromptState::PullRequests(_)),
            "{:?}",
            app.prompt
        );
    }

    #[test]
    fn the_prompt_hint_follows_the_pull_requests_view_and_the_attach_field() {
        use dux_core::prose::ProseSegment;

        let list_hint = "Choose a pull request to open in your browser. A hidden one stays off \
                         the band and the row until you show it again.";
        let hint = |app: &App| {
            app.status
                .most_recent_tui_status()
                .expect("a hint on the line")
                .2
        };

        let mut app = test_app(default_bindings());
        three_prs(&mut app);
        app.engine.gh_status = crate::model::GhStatus::Available;
        open_modal(&mut app);
        assert_eq!(hint(&app).message(), list_hint);

        // The branches view names the agent it describes as a chip.
        press(&mut app, KeyCode::Char('b'), KeyModifiers::NONE);
        let agent = app.pull_requests_agent_name("session-1");
        let branches = hint(&app);
        assert_eq!(
            branches.message(),
            format!(
                "Every branch \"{agent}\" has had checked out, with the pull requests dux found \
                 for each."
            )
        );
        assert!(
            branches
                .segments()
                .is_some_and(|segments| segments.contains(&ProseSegment::Name {
                    name: agent.clone(),
                    quoted: true,
                })),
            "the agent must be a chip: {:?}",
            branches.segments()
        );

        // Back to the list: its own instruction again.
        press(&mut app, KeyCode::Char('b'), KeyModifiers::NONE);
        assert_eq!(hint(&app).message(), list_hint);

        // The attach field's own instruction, then the list's again when it closes.
        press(&mut app, KeyCode::Char('a'), KeyModifiers::NONE);
        assert!(matches!(
            app.prompt,
            PromptState::AttachPullRequestInput { .. }
        ));
        assert_eq!(
            hint(&app).message(),
            "Enter a PR URL, owner/repo#123, #123, or 123:"
        );
        press(&mut app, KeyCode::Esc, KeyModifiers::NONE);
        assert_eq!(hint(&app).message(), list_hint);
    }

    /// The attach field's status-line instruction names the repository form a
    /// standalone agent needs, and the field opened from the Branches view
    /// cancels back to the branches instruction.
    #[test]
    fn the_attach_field_hint_covers_a_standalone_agent_and_the_branches_view() {
        let hint = |app: &App| {
            app.status
                .most_recent_tui_status()
                .expect("a hint on the line")
                .2
                .message()
                .to_string()
        };
        let list_hint = "Choose a pull request to open in your browser. A hidden one stays off \
                         the band and the row until you show it again.";

        // 1. A standalone agent has no repository of its own, so the field asks
        // for a repository-qualified pull request.
        let mut app = test_app(default_bindings());
        app.engine.sessions[0].workspace = dux_core::model::AgentWorkspace::Folder(
            dux_core::model::FolderWorkspace::chosen("/tmp/notes".to_string()),
        );
        app.engine.gh_status = crate::model::GhStatus::Available;
        open_modal(&mut app);
        press(&mut app, KeyCode::Char('a'), KeyModifiers::NONE);
        assert!(matches!(
            app.prompt,
            PromptState::AttachPullRequestInput { .. }
        ));
        assert_eq!(hint(&app), "Enter a PR URL or owner/repo#123:");
        press(&mut app, KeyCode::Esc, KeyModifiers::NONE);
        assert_eq!(hint(&app), list_hint);

        // 2. Opened from the Branches view, the field returns to that view's
        // instruction rather than the list's.
        let mut app = test_app(default_bindings());
        three_prs(&mut app);
        app.engine.gh_status = crate::model::GhStatus::Available;
        open_modal(&mut app);
        press(&mut app, KeyCode::Char('b'), KeyModifiers::NONE);
        let branches_hint = format!(
            "Every branch \"{}\" has had checked out, with the pull requests dux found for each.",
            app.pull_requests_agent_name("session-1")
        );
        assert_eq!(hint(&app), branches_hint);
        press(&mut app, KeyCode::Char('a'), KeyModifiers::NONE);
        assert!(matches!(
            app.prompt,
            PromptState::AttachPullRequestInput { .. }
        ));
        assert_eq!(hint(&app), "Enter a PR URL, owner/repo#123, #123, or 123:");
        press(&mut app, KeyCode::Esc, KeyModifiers::NONE);
        assert_eq!(hint(&app), branches_hint);
    }

    #[test]
    fn the_modal_lists_open_ones_then_merged_ones_and_marks_the_band() {
        let mut app = test_app(default_bindings());
        three_prs(&mut app);
        open_modal(&mut app);
        let shown = screen(&draw(&mut app, 140, 40));
        let open = shown.find("Open, newest first").expect(&shown);
        let first = shown.find(" #418 ").expect(&shown);
        let attached = shown.find("acme/infra#77").expect(&shown);
        let done = shown.find("Merged and closed").expect(&shown);
        let merged = shown.find(" #415 ").expect(&shown);
        assert!(
            open < first && first < attached && attached < done && done < merged,
            "{shown}"
        );
        assert!(
            shown.contains("attached by you") && shown.contains("in the band"),
            "{shown}"
        );
    }

    #[test]
    fn a_long_branch_name_is_cut_and_never_runs_into_the_title() {
        let mut app = test_app(default_bindings());
        three_prs(&mut app);
        app.engine
            .agent_prs
            .get_mut("session-1")
            .expect("rows")
            .iter_mut()
            .find(|row| row.number == 418)
            .expect("row")
            .head_branch = Some("login-session-cookie-handling".to_string());
        open_modal(&mut app);
        let shown = screen(&draw(&mut app, 140, 40));
        let row = shown
            .lines()
            .find(|line| line.contains(" #418 "))
            .expect(&shown);
        assert!(
            row.contains("login-session-cook\u{2026} Store every tab"),
            "{row}"
        );
    }

    #[test]
    fn the_hide_key_hides_a_found_one_and_shows_it_again() {
        let mut app = test_app(default_bindings());
        three_prs(&mut app);
        open_modal(&mut app);
        press(&mut app, KeyCode::Char('h'), KeyModifiers::NONE);
        let row = |app: &App| {
            app.engine.agent_prs["session-1"]
                .iter()
                .find(|row| row.number == 418)
                .cloned()
                .expect("row")
        };
        assert!(row(&app).hidden);
        assert!(
            app.status.message().starts_with("Hid #418"),
            "{}",
            app.status.message()
        );

        // Listed again under Hidden, after the two still shown.
        press(&mut app, KeyCode::Char('s'), KeyModifiers::NONE);
        press(&mut app, KeyCode::Down, KeyModifiers::NONE);
        press(&mut app, KeyCode::Down, KeyModifiers::NONE);
        press(&mut app, KeyCode::Char('h'), KeyModifiers::NONE);
        assert!(!row(&app).hidden, "{}", app.status.message());
    }

    #[test]
    fn the_palette_toggle_hides_a_finished_one_from_the_band_and_marks_it_under_hidden() {
        let mut app = test_app(default_bindings());
        three_prs(&mut app);
        app.execute_command("toggle-hide-finished-prs")
            .expect("toggle");
        assert!(app.engine.config.ui.hide_finished_pull_requests);
        assert!(
            app.status
                .message()
                .starts_with("Merged and closed pull requests are now hidden"),
            "{}",
            app.status.message()
        );
        assert_eq!(
            app.band_pr("session-1").map(|band| band.count),
            Some(2),
            "the merged #415 left the band"
        );
        app.status.set_clear_after(std::time::Duration::ZERO);

        open_modal(&mut app);
        press(&mut app, KeyCode::Char('s'), KeyModifiers::NONE);
        let shown = screen(&draw(&mut app, 160, 40));
        let row = shown
            .lines()
            .find(|line| line.contains(" #415 "))
            .expect(&shown);
        assert!(row.contains("hidden because it is finished"), "{row}");

        press(&mut app, KeyCode::Down, KeyModifiers::NONE);
        press(&mut app, KeyCode::Down, KeyModifiers::NONE);
        press(&mut app, KeyCode::Char('h'), KeyModifiers::NONE);
        assert!(
            app.status.message().contains("because it is finished"),
            "{}",
            app.status.message()
        );
        assert!(
            app.engine.agent_prs["session-1"]
                .iter()
                .all(|row| !row.hidden),
            "the hide key writes no flag on a row the setting hides"
        );
    }

    #[test]
    fn the_hide_key_detaches_an_attached_one() {
        let mut app = test_app(default_bindings());
        three_prs(&mut app);
        open_modal(&mut app);
        press(&mut app, KeyCode::Down, KeyModifiers::NONE);
        press(&mut app, KeyCode::Char('h'), KeyModifiers::NONE);
        assert!(
            app.engine.agent_prs["session-1"]
                .iter()
                .all(|row| row.number != 77),
            "{}",
            app.status.message()
        );
    }

    #[test]
    fn a_move_from_automatic_order_switches_to_the_users_own() {
        let mut app = test_app(default_bindings());
        three_prs(&mut app);
        open_modal(&mut app);
        press(&mut app, KeyCode::Down, KeyModifiers::NONE);
        press(&mut app, KeyCode::Char('K'), KeyModifiers::SHIFT);
        assert_eq!(app.engine.pr_sort_mode("session-1"), PrSortMode::Manual);
        let order: Vec<u64> = app
            .ordered_prs("session-1")
            .visible
            .iter()
            .map(|row| row.number)
            .collect();
        assert_eq!(order, vec![77, 418, 415]);
        let PromptState::PullRequests(prompt) = &app.prompt else {
            panic!("the modal stays open");
        };
        assert_eq!(prompt.cursor, 0, "the cursor followed the moved row");

        press(&mut app, KeyCode::Char('o'), KeyModifiers::NONE);
        assert_eq!(app.engine.pr_sort_mode("session-1"), PrSortMode::Automatic);
    }

    #[test]
    fn closing_attach_returns_to_the_modal_as_it_was() {
        let mut app = test_app(default_bindings());
        three_prs(&mut app);
        app.engine.gh_status = dux_core::model::GhStatus::Available;
        open_modal(&mut app);
        press(&mut app, KeyCode::Down, KeyModifiers::NONE);
        let before = app.prompt.clone();
        press(&mut app, KeyCode::Char('a'), KeyModifiers::NONE);
        let shown = screen(&draw(&mut app, 120, 30));
        assert!(shown.contains("Joins the 3 pull requests on"), "{shown}");
        press(&mut app, KeyCode::Esc, KeyModifiers::NONE);
        assert_eq!(format!("{:?}", app.prompt), format!("{before:?}"));
    }

    #[test]
    fn the_modal_is_registered_as_a_picker() {
        let prompt =
            PromptState::PullRequests(crate::app::test_support::pull_requests_prompt("session-1"));
        assert_eq!(
            crate::app::modal::modal_spec(&prompt).map(|spec| spec.family),
            Some(crate::app::modal::ModalFamily::Picker)
        );
    }

    /// The branches view says why the setting hides a pull request, as the
    /// list does.
    #[test]
    fn the_branches_view_says_a_finished_one_is_hidden_because_it_is_finished() {
        let mut app = test_app(default_bindings());
        three_prs(&mut app);
        let branch = app
            .engine
            .sessions
            .iter()
            .find(|session| session.id == "session-1")
            .and_then(|session| session.workspace.as_managed())
            .map(|managed| managed.branch_name.clone())
            .expect("a managed agent");
        app.engine
            .agent_prs
            .get_mut("session-1")
            .expect("rows")
            .iter_mut()
            .find(|row| row.number == 415)
            .expect("row")
            .head_branch = Some(branch);
        app.execute_command("toggle-hide-finished-prs")
            .expect("toggle");
        open_modal(&mut app);
        press(&mut app, KeyCode::Char('b'), KeyModifiers::NONE);

        let shown = screen(&draw(&mut app, 160, 40));
        let row = shown
            .lines()
            .find(|line| line.contains(" #415 "))
            .expect(&shown);
        assert!(row.contains("hidden because it is finished"), "{row}");
    }

    /// The Branches view builds the agent's branch list once for the frame it
    /// draws, however many branch rows there are, and the frame is the same.
    #[test]
    fn the_branches_view_builds_the_branch_list_once_per_drawn_frame() {
        let mut app = test_app(default_bindings());
        three_prs(&mut app);
        let seen = chrono::DateTime::from_timestamp(1_760_000_000, 0).expect("a moment");
        app.engine.branch_histories.insert(
            "session-1".to_string(),
            (0..5)
                .map(|n| dux_core::branch_history::BranchHistoryEntry {
                    name: format!("branch-{n}"),
                    born_here: false,
                    identity: None,
                    tip: None,
                    first_seen_at: Some(seen - chrono::Duration::seconds(i64::from(n))),
                    former_names: Vec::new(),
                })
                .collect(),
        );
        open_modal(&mut app);
        press(&mut app, KeyCode::Char('b'), KeyModifiers::NONE);

        crate::app::PULL_REQUEST_BRANCH_BUILDS.set(0);
        let shown = screen(&draw(&mut app, 160, 40));

        assert_eq!(
            crate::app::PULL_REQUEST_BRANCH_BUILDS.get(),
            1,
            "one drawn frame of the Branches view builds the branch list once",
        );
        // The same frame draws every branch row, the current branch counted last.
        assert!(shown.contains("Branches (6)"), "{shown}");
        for n in 0..5 {
            assert!(shown.contains(&format!("branch-{n}")), "{n}: {shown}");
        }
    }

    #[test]
    fn a_branch_with_no_pull_request_is_named_as_a_chip() {
        let mut app = test_app(default_bindings());
        open_modal(&mut app);
        press(&mut app, KeyCode::Char('b'), KeyModifiers::NONE);
        press(&mut app, KeyCode::Enter, KeyModifiers::NONE);
        // The modal's own hint is ahead of it in the queue until the modal closes.
        app.clear_prompt_hint();
        assert_eq!(
            app.status.message(),
            "Branch \"agent-branch\" has no pull request dux knows of."
        );
        assert_eq!(status_chip_names(&app, "branch"), ["agent-branch"]);
    }

    #[test]
    fn rebinding_a_modal_key_changes_its_hint() {
        let mut keys = crate::config::KeysConfig::default();
        keys.bindings.insert(
            "pull_requests_toggle_view".to_string(),
            vec!["v".to_string()],
        );
        let mut app = test_app(crate::keybindings::RuntimeBindings::from_keys_config(&keys));
        three_prs(&mut app);
        open_modal(&mut app);
        let shown = screen(&draw(&mut app, 160, 40));
        assert!(shown.contains("v> branches"), "{shown}");
        assert!(!shown.contains("b> branches"), "{shown}");
        press(&mut app, KeyCode::Char('v'), KeyModifiers::NONE);
        let PromptState::PullRequests(prompt) = &app.prompt else {
            panic!("open");
        };
        assert_eq!(prompt.view, PullRequestsView::Branches);
        // None of the three names a head branch yet, so every one of them,
        // found or attached, is listed apart rather than left out.
        let shown = screen(&draw(&mut app, 160, 40));
        let apart = shown.find("On no branch listed here").expect(&shown);
        for pr in [" #418 ", "acme/infra#77", " #415 "] {
            assert!(shown.find(pr).is_some_and(|at| at > apart), "{pr}: {shown}");
        }
    }

    #[test]
    fn standalone_agent_opens_pull_requests_without_branches_refuses_bare_number_and_steps_band() {
        let mut app = test_app(default_bindings());
        app.engine.sessions[0].title = Some("notes".to_string());
        app.engine.sessions[0].workspace = dux_core::model::AgentWorkspace::Folder(
            dux_core::model::FolderWorkspace::chosen("/tmp/notes".to_string()),
        );
        app.engine.github_integration_enabled = true;
        app.engine.gh_status = crate::model::GhStatus::Available;
        let mut first = found_pr("acme/infra", 77, PrState::Open, "First");
        first.found = false;
        first.attached = true;
        let mut second = found_pr("acme/api", 88, PrState::Draft, "Second");
        second.found = false;
        second.attached = true;
        app.engine
            .agent_prs
            .insert("session-1".to_string(), vec![first, second]);

        // Palette offers pull-requests and open-current-pr for the standalone agent.
        let actions: Vec<Action> = app
            .filtered_palette_commands("")
            .into_iter()
            .map(|b| b.action)
            .collect();
        assert!(
            actions.contains(&Action::PullRequests),
            "standalone agent must offer pull-requests in palette"
        );
        assert!(
            actions.contains(&Action::OpenCurrentPullRequest),
            "standalone agent with attached PR must offer open-current-pr"
        );

        // Stepping the band steps between attached PRs.
        assert_eq!(app.band_pr("session-1").map(|b| b.pr.number), Some(77));
        app.step_pull_request();
        assert_eq!(app.band_pr("session-1").map(|b| b.pr.number), Some(88));

        // Modal opens, shows attached PRs, and omits the Branches view and hint.
        open_modal(&mut app);
        let shown = screen(&draw(&mut app, 140, 40));
        assert!(shown.contains("acme/infra#77"), "{shown}");
        assert!(shown.contains("acme/api#88"), "{shown}");
        assert!(
            !shown.contains("Branches"),
            "no Branches tab for standalone: {shown}"
        );
        assert!(
            !shown.contains("branches"),
            "no branches hint for standalone: {shown}"
        );

        // Pressing the view-toggle key keeps the modal on PullRequests.
        press(&mut app, KeyCode::Char('b'), KeyModifiers::NONE);
        let PromptState::PullRequests(prompt) = &app.prompt else {
            panic!("modal stays open");
        };
        assert_eq!(prompt.view, PullRequestsView::PullRequests);

        // Attach prompt omits bare numbers from its label and refuses `123` with chips.
        press(&mut app, KeyCode::Char('a'), KeyModifiers::NONE);
        let attach_screen = screen(&draw(&mut app, 140, 40));
        assert!(
            attach_screen.contains("PR URL or owner/repo#123")
                && !attach_screen.contains("#123, or 123"),
            "{attach_screen}"
        );
        if let PromptState::AttachPullRequestInput { input, .. } = &mut app.prompt {
            input.text = "123".to_string();
        }
        app.confirm_attach_pull_request_input();
        assert!(
            app.status.message().contains("standalone agent")
                && app.status.message().contains("no repository of its own")
                && app.status.message().contains("owner/repo#123"),
            "got {:?}",
            app.status.message()
        );
        assert!(
            app.status.snapshot().iter().any(|entry| {
                entry.segments.as_deref().is_some_and(|parts| {
                    parts.contains(&dux_core::prose::ProseSegment::Name {
                        name: "notes".to_string(),
                        quoted: true,
                    }) && parts.contains(&dux_core::prose::ProseSegment::Name {
                        name: "owner/repo#123".to_string(),
                        quoted: false,
                    })
                })
            }),
            "TUI status line must carry prose segments for chips: {:?}",
            app.status.snapshot()
        );
    }
    /// A left click anywhere on the coloured band opens the pull request, the
    /// way the web banner is one link across the whole strip. The gesture is
    /// dux's own chrome: no focus moves, and a mouse-tracking child sees
    /// nothing of it.
    #[test]
    fn a_left_click_on_the_pr_banner_opens_the_pull_request() {
        let mut app = test_app(default_bindings());
        install_mouse_forward_child(&mut app, "\\033[?1000h");
        let rx = recording_opener(&mut app);
        let url = install_pr_banner(&mut app);
        app.focus = FocusPane::Left;

        app.handle_mouse(mouse(MouseEventKind::Down(MouseButton::Left), 30, 19));
        nothing_opened(&rx);
        assert!(
            app.pending_pr_banner_press.is_some(),
            "the press arms the gesture; the release is what opens"
        );
        app.handle_mouse(mouse(MouseEventKind::Up(MouseButton::Left), 30, 19));

        assert_eq!(opened_url(&rx), url);
        assert_eq!(app.focus, FocusPane::Left, "the press moves no focus");
        assert_eq!(
            app.center_mouse_forward, None,
            "the band is not the child's grid"
        );
        std::thread::sleep(std::time::Duration::from_millis(300));
        let rendered = forwarded_echo(&app);
        assert!(
            !rendered.contains("[<"),
            "nothing about the banner reaches the child; got {rendered:?}"
        );
        let message = wait_for_status(&mut app, "Opened PR");
        assert!(
            message.contains("owner/repo#42"),
            "the outcome names the pull request; got {message:?}"
        );
    }

    /// A launcher that cannot start is reported on the same keyed status the
    /// palette command uses, naming the address so it can be copied by hand.
    #[test]
    fn a_banner_press_reports_a_launcher_that_will_not_start() {
        let mut app = test_app(default_bindings());
        install_mouse_layout(&mut app);
        let url = install_pr_banner(&mut app);
        app.url_opener = Arc::new(|_url: &str| Err(anyhow::anyhow!("no such file or directory")));

        click_band(&mut app, 30, 19);

        let message = wait_for_status(&mut app, "Could not open");
        assert!(
            message.contains(&url) && message.contains("no such file or directory"),
            "the failure names the address and the error; got {message:?}"
        );
    }

    /// A press that slides off the band before the button comes up opens
    /// nothing, the way letting go beside a link in a browser does.
    #[test]
    fn a_press_that_slides_off_the_band_opens_nothing() {
        let mut app = test_app(default_bindings());
        install_mouse_layout(&mut app);
        let rx = recording_opener(&mut app);
        install_pr_banner(&mut app);

        app.handle_mouse(mouse(MouseEventKind::Down(MouseButton::Left), 30, 19));
        app.handle_mouse(mouse(MouseEventKind::Drag(MouseButton::Left), 30, 12));
        app.handle_mouse(mouse(MouseEventKind::Up(MouseButton::Left), 30, 12));

        nothing_opened(&rx);
        assert!(app.pending_pr_banner_press.is_none(), "the record is spent");
    }

    /// A lookup that answers after the user started another one by pasting a
    /// link opens nothing: they stopped waiting for the first when they pasted.
    #[test]
    fn a_lookup_that_answers_after_a_link_lookup_started_opens_nothing() {
        let mut app = test_app(default_bindings());
        app.engine.github_integration_enabled = true;
        app.engine.gh_status = dux_core::model::GhStatus::Available;
        let project = app.engine.projects[0].clone();
        let op_id = register_pr_lookup_op(&mut app, &project.name);

        // The user pastes a link while that lookup is still out, which starts a
        // lookup of its own.
        app.open_new_agent_from_pr_prompt();
        reference_first_modal(&mut app, "acme/widget#1");
        app.confirm_pull_request_input();
        assert!(
            app.pending_pr_reference_op.is_some(),
            "test premise: the paste started a lookup"
        );
        assert!(
            matches!(app.prompt, PromptState::None),
            "the paste closed the modal"
        );

        // The older lookup's answer lands, carrying its own key.
        app.apply_reaction(dux_core::engine::EventReaction::OpenNewAgentPromptForPr {
            pr: Box::new(resolved_pull_request(&project, 42, "feature/second")),
            status_op_id: Some(op_id),
        });

        assert!(
            matches!(app.prompt, PromptState::None),
            "the lookup the user walked away from must not open its prompt, got {:?}",
            app.prompt
        );
    }

    /// A lookup by link that ends without starting a project lookup leaves
    /// nothing behind: a later answer to a lookup this screen did not start
    /// still opens its prompt.
    #[test]
    fn a_link_lookup_that_ends_leaves_a_later_foreign_answer_free_to_open() {
        type EndLinkLookup = fn(&mut App);
        let endings: [(&str, EndLinkLookup); 2] = [
            ("was invalidated", |app| {
                app.invalidate_pull_request_resolution();
            }),
            ("failed", |app| {
                // Restamped so the real resolution worker's own reply is stale
                // and cannot race this one.
                app.pending_pr_reference_op = Some("generation-1".to_string());
                app.engine
                    .worker_tx
                    .send(WorkerEvent::PullRequestReferenceResolved {
                        raw_input: "acme/widget#1".to_string(),
                        repository: "acme/widget".to_string(),
                        result: Err("gh api failed".to_string()),
                        offer: None,
                        clone_unavailable: None,
                        status_op_id: Some("generation-1".to_string()),
                    })
                    .expect("queue the failure");
                app.drain_events();
            }),
        ];
        let answers: [(&str, Option<&str>); 2] = [
            ("an answer with no id", None),
            ("an answer from the browser", Some("op-from-the-browser")),
        ];
        for (ending, end) in endings {
            for (answer, status_op_id) in answers {
                let mut app = test_app(default_bindings());
                app.engine.github_integration_enabled = true;
                app.engine.gh_status = dux_core::model::GhStatus::Available;
                let project = app.engine.projects[0].clone();
                app.open_new_agent_from_pr_prompt();
                reference_first_modal(&mut app, "acme/widget#1");
                app.confirm_pull_request_input();
                assert!(
                    app.pending_pr_reference_op.is_some(),
                    "test premise: the paste started a lookup"
                );
                end(&mut app);
                assert!(
                    app.pending_pr_reference_op.is_none(),
                    "test premise: the link lookup {ending}"
                );
                assert!(
                    matches!(app.prompt, PromptState::None),
                    "test premise: nothing is open once the link lookup {ending}, got {:?}",
                    app.prompt
                );

                app.engine
                    .worker_tx
                    .send(WorkerEvent::PullRequestResolved {
                        result: Ok(resolved_pull_request(&project, 42, "feature/later")),
                        status_op_id: status_op_id.map(str::to_string),
                    })
                    .expect("send the later answer");
                app.drain_events();

                assert!(
                    matches!(app.prompt, PromptState::NameNewAgent { .. }),
                    "{answer} must open its prompt after a link lookup {ending}, got {:?}",
                    app.prompt
                );
            }
        }
    }

    #[test]
    fn a_bare_number_with_no_project_is_refused_inline_and_the_modal_stays_open() {
        let mut app = test_app(default_bindings());
        reference_first_modal(&mut app, "123");
        app.confirm_pull_request_input();

        let status = app.status.text();
        assert!(
            status.contains("does not say which repository"),
            "a bare number names nothing, and the message must say so: {status}"
        );
        assert!(
            status.contains("choose an existing project"),
            "and it must point at the way out: {status}"
        );
    }

    #[test]
    fn unreadable_text_is_refused_inline_before_any_worker_runs() {
        let mut app = test_app(default_bindings());
        reference_first_modal(&mut app, "not a reference");
        app.confirm_pull_request_input();
        assert!(
            app.status.text().contains("Enter a pull request URL"),
            "{}",
            app.status.text()
        );
    }

    #[test]
    fn the_secondary_action_reaches_the_project_picker_and_keeps_what_was_typed() {
        let mut app = test_app(default_bindings());
        reference_first_modal(&mut app, "acme/widget#7");
        app.open_pull_request_project_picker();

        assert!(
            matches!(
                app.prompt,
                PromptState::PickProject {
                    intent: ProjectChooserIntent::FromPr,
                    ..
                }
            ),
            "the secondary action opens the existing project selector, got {:?}",
            app.prompt
        );
        assert_eq!(app.pending_pr_reference.as_deref(), Some("acme/widget#7"));

        // Picking a project comes back in project-first mode with the reference
        // still in the field.
        app.confirm_project_chooser_selection().expect("pick");
        match &app.prompt {
            PromptState::PullRequestInput { project, input, .. } => {
                assert!(
                    project.is_some(),
                    "picking a project makes it project-first"
                );
                assert_eq!(input.text, "acme/widget#7");
            }
            other => panic!("expected the PR modal, got {other:?}"),
        }
        assert_eq!(app.pending_pr_reference, None);
    }

    #[test]
    fn focus_moves_between_the_field_and_the_secondary_action_only_when_it_is_offered() {
        let mut app = test_app(default_bindings());
        reference_first_modal(&mut app, "");
        app.handle_key(key(KeyCode::Tab)).expect("move focus");
        assert!(matches!(
            app.prompt,
            PromptState::PullRequestInput {
                focus: crate::app::PullRequestInputFocus::ChooseProject,
                ..
            }
        ));
        app.handle_key(key(KeyCode::Tab)).expect("move focus back");
        assert!(matches!(
            app.prompt,
            PromptState::PullRequestInput {
                focus: crate::app::PullRequestInputFocus::Input,
                ..
            }
        ));

        // Project-first: the secondary action is not offered, so focus cannot
        // leave the field.
        let project = app.engine.projects[0].clone();
        app.prompt = PromptState::PullRequestInput {
            project: Some(project),
            input: TextInput::new(),
            focus: crate::app::PullRequestInputFocus::Input,
        };
        app.handle_key(key(KeyCode::Tab)).expect("move focus");
        assert!(matches!(
            app.prompt,
            PromptState::PullRequestInput {
                focus: crate::app::PullRequestInputFocus::Input,
                ..
            }
        ));
    }

    #[test]
    fn a_typed_host_the_policy_does_not_allow_is_refused_before_any_project_is_asked() {
        let mut app = test_app(default_bindings());
        app.engine.github_integration_enabled = true;
        app.engine.gh_status = dux_core::model::GhStatus::Available;
        app.engine
            .set_github_host_policy(dux_core::gh::GithubHostPolicy::Hosts(
                ["github.com".to_string()].into_iter().collect(),
            ));
        reference_first_modal(&mut app, "https://gitlab.com/acme/widget/pull/1");
        app.confirm_pull_request_input();

        let status = app.status.text();
        assert!(
            status.contains("gitlab.com"),
            "the real problem is the host, and the first message must say so: {status}"
        );
        assert!(
            status.contains("gh auth login"),
            "and point at the fix: {status}"
        );
        assert!(
            !status.contains("No project"),
            "sending the user to the project picker first buries the real error: {status}"
        );
        assert!(
            matches!(app.prompt, PromptState::PullRequestInput { .. }),
            "the modal stays open so the reference can be corrected in place, got {:?}",
            app.prompt
        );
        assert!(
            app.pending_pr_reference_op.is_none(),
            "no worker was started"
        );
    }

    #[test]
    fn a_resolution_the_user_walked_away_from_lands_on_nothing() {
        // Submit a reference, cancel while it is still out, open a new modal
        // for a different one, and only then let the first answer arrive.
        // Nothing can recall a reply already in flight, so the only defence is
        // that it no longer matches the generation this screen is waiting for.
        let mut app = test_app(default_bindings());
        app.engine.github_integration_enabled = true;
        app.engine.gh_status = dux_core::model::GhStatus::Available;
        let project = app.engine.projects[0].clone();

        reference_first_modal(&mut app, "acme/widget#1");
        app.confirm_pull_request_input();
        let stale_op = app
            .pending_pr_reference_op
            .clone()
            .expect("the first submit stamps a generation");

        // Cancel, then open a new dialog for a different reference.
        app.handle_key(key(KeyCode::Esc)).expect("cancel");
        assert!(matches!(app.prompt, PromptState::None));
        app.open_new_agent_from_pr_prompt();
        reference_first_modal(&mut app, "acme/gadget#2");

        // Now the first resolution finally answers, with a project it matched.
        // Queued on the real worker channel and drained by the real loop, so
        // the guard is exercised where it actually sits.
        app.engine
            .worker_tx
            .send(WorkerEvent::PullRequestReferenceResolved {
                raw_input: "acme/widget#1".to_string(),
                repository: "acme/widget".to_string(),
                result: Ok(resolved(vec![project])),
                offer: None,
                clone_unavailable: None,
                status_op_id: Some(stale_op),
            })
            .expect("queue the late reply");
        app.drain_events();

        assert!(
            app.dispatched_pr_lookups.is_empty(),
            "a superseded answer must not create anything: {:?}",
            app.dispatched_pr_lookups
        );
        assert!(
            matches!(app.prompt, PromptState::PullRequestInput { .. }),
            "and it must not close the dialog the user is now looking at, got {:?}",
            app.prompt
        );
        match &app.prompt {
            PromptState::PullRequestInput { input, .. } => {
                assert_eq!(input.text, "acme/gadget#2", "nor replace what they typed");
            }
            other => panic!("expected the PR modal, got {other:?}"),
        }
    }

    #[test]
    fn the_project_first_path_still_dispatches_the_lookup_unchanged() {
        let mut app = test_app(default_bindings());
        let project = app.engine.projects[0].clone();
        app.begin_pr_agent_for_project(project);
        match &app.prompt {
            PromptState::PullRequestInput { project, .. } => {
                assert!(
                    project.is_some(),
                    "the project menu path stays project-first"
                );
            }
            other => panic!("expected the PR modal, got {other:?}"),
        }
        if let PromptState::PullRequestInput { input, .. } = &mut app.prompt {
            input.set_text("123".to_string());
        }
        app.confirm_pull_request_input();
        assert!(
            matches!(app.prompt, PromptState::None),
            "a bare number with a project chosen goes to the lookup exactly as before"
        );
    }

    #[test]
    fn mouse_click_pull_request_input_moves_caret_to_the_clicked_column() {
        use ratatui::Terminal;
        use ratatui::backend::TestBackend;

        let mut app = test_app(default_bindings());
        let project = app.engine.projects[0].clone();
        app.prompt = PromptState::PullRequestInput {
            focus: crate::app::PullRequestInputFocus::Input,
            project: Some(project),
            input: TextInput::with_text("https://x/pull/12".to_string()),
        };

        // The rect only exists once the modal has rendered, and the click
        // coordinate is derived FROM that rect, never from a string index,
        // which would read the wrong cell once box drawing is in play.
        let backend = TestBackend::new(120, 40);
        let mut terminal = Terminal::new(backend).expect("terminal");
        terminal
            .draw(|frame| app.render(frame))
            .expect("render frame");

        let OverlayMouseLayout::PullRequestInput { input, .. } = app.overlay_layout.active else {
            panic!(
                "the PR modal must publish its input rect, got {:?}",
                app.overlay_layout.active
            );
        };

        // The field renders one leading space, so text character N sits at
        // inner.x + 1 + N.
        app.handle_mouse(mouse(
            MouseEventKind::Down(MouseButton::Left),
            input.x + 1 + 4,
            input.y,
        ));

        match &app.prompt {
            PromptState::PullRequestInput { input, .. } => assert_eq!(input.cursor, 4),
            other => panic!("expected pull-request prompt, got {other:?}"),
        }
    }

    #[test]
    fn confirm_attach_pull_request_shows_engine_refusal_through_set_engine_error() {
        use crate::statusline::StatusTone;
        use dux_core::prose::ProseSegment;

        let mut app = test_app(default_bindings());
        let mut standalone = app.selected_session().expect("selected session").clone();
        standalone.id = "s-solo".to_string();
        standalone.slot_tab_id = "s-solo-slot".to_string();
        standalone.title = Some("solo".to_string());
        standalone.workspace =
            dux_core::model::AgentWorkspace::Folder(dux_core::model::FolderWorkspace {
                folder_path: "/tmp/solo".to_string(),
                origin: dux_core::model::FolderOrigin::Chosen,
            });
        app.engine.sessions.push(standalone);
        app.engine.github_integration_enabled = true;
        app.engine.gh_status = dux_core::model::GhStatus::Available;

        let back = || crate::app::PullRequestsPrompt {
            session_id: "s-solo".to_string(),
            view: crate::app::PullRequestsView::PullRequests,
            cursor: 0,
            show_hidden: false,
        };
        let mut input = TextInput::default();
        input.set_text("#42".to_string());
        app.prompt = PromptState::AttachPullRequestInput {
            session_id: "s-solo".to_string(),
            input,
            back: back(),
        };
        let calls_before = crate::app::ENGINE_REFUSAL_STATUS_CALLS.get();
        app.confirm_attach_pull_request_input();
        assert_eq!(
            crate::app::ENGINE_REFUSAL_STATUS_CALLS.get(),
            calls_before + 1,
            "confirming a refused PR attach must show the refusal through the shared helper"
        );
        assert_eq!(app.status.tone(), StatusTone::Error);
        let (_, _, status_text) = app
            .status
            .most_recent_tui_status()
            .expect("attach PR refusal status");
        let segments = status_text
            .segments()
            .expect("attach PR refusal must carry prose segments");
        assert!(
            segments.contains(&ProseSegment::Name {
                name: "solo".to_string(),
                quoted: true,
            }),
            "agent name must be a chip segment: {segments:?}"
        );

        // Plain error (gh disabled) falls through to plain status text.
        app.engine.github_integration_enabled = false;
        let mut input = TextInput::default();
        input.set_text("#42".to_string());
        app.prompt = PromptState::AttachPullRequestInput {
            session_id: "s-solo".to_string(),
            input,
            back: back(),
        };
        let calls_before = crate::app::ENGINE_REFUSAL_STATUS_CALLS.get();
        app.confirm_attach_pull_request_input();
        assert_eq!(
            crate::app::ENGINE_REFUSAL_STATUS_CALLS.get(),
            calls_before + 1,
            "confirming a failed PR attach must route plain errors through the shared helper"
        );
        assert_eq!(app.status.tone(), StatusTone::Error);
        assert!(
            app.status.text().contains("GitHub integration"),
            "{}",
            app.status.text()
        );
    }
    // -- The PR banner is a click target --

    /// With no banner drawn there is no rect, and the row belongs to the pane
    /// exactly as it did before any of this.
    #[test]
    fn without_a_banner_the_row_still_belongs_to_the_center_pane() {
        let mut app = test_app(default_bindings());
        install_mouse_layout(&mut app);
        let rx = recording_opener(&mut app);
        app.focus = FocusPane::Left;

        click_band(&mut app, 30, 19);

        assert_eq!(app.focus, FocusPane::Center, "the pane took the press");
        nothing_opened(&rx);
    }

    #[test]
    fn attach_pull_request_confirm_closes_the_modal_and_mints_the_keyed_busy() {
        let mut app = test_app(default_bindings());
        app.engine.github_integration_enabled = true;
        app.engine.gh_status = dux_core::model::GhStatus::Available;

        app.execute_command("pull-requests")
            .expect("open the pull requests modal");
        app.handle_key(KeyEvent::new(KeyCode::Char('a'), KeyModifiers::NONE))
            .unwrap();
        assert!(
            matches!(app.prompt, PromptState::AttachPullRequestInput { .. }),
            "got {:?}",
            app.prompt
        );

        // An empty confirm is refused in place: error status, modal stays open.
        app.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE))
            .unwrap();
        assert_eq!(app.status.tone(), crate::statusline::StatusTone::Error);
        assert!(
            matches!(app.prompt, PromptState::AttachPullRequestInput { .. }),
            "an empty confirm must keep the modal open"
        );

        // Type a reference and confirm. The dispatch spawns a lookup worker
        // against the fixture repo (no remote, so it fails locally without gh);
        // its event stays in the channel, and every assertion here is on the
        // deterministic pre-drain state.
        for ch in ['#', '1', '2'] {
            app.handle_key(KeyEvent::new(KeyCode::Char(ch), KeyModifiers::NONE))
                .unwrap();
        }
        app.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE))
            .unwrap();

        assert!(
            matches!(app.prompt, PromptState::None),
            "a non-empty confirm closes the modal"
        );
        assert_eq!(app.status.tone(), crate::statusline::StatusTone::Busy);
        assert_eq!(app.engine.pending_pr_attach_ops.len(), 1);
        let op_id = app
            .engine
            .pending_pr_attach_ops
            .keys()
            .next()
            .cloned()
            .expect("one pending op");
        let visible = app.status.most_recent().expect("a visible status");
        assert_eq!(
            visible.key.as_deref(),
            Some(op_id.as_str()),
            "the busy must be keyed by the op so the final can replace it"
        );
    }

    #[test]
    fn detach_pull_request_drops_the_attached_pull_request_and_its_badge() {
        let mut app = test_app(default_bindings());
        // Pull requests are held in memory only while the integration is on.
        app.engine.github_integration_enabled = true;
        // The override row has a foreign key on the session row, so the
        // fixture session must be persisted before the pin can be.
        let session = app.engine.sessions[0].clone();
        app.engine
            .session_store
            .upsert_session(&session)
            .expect("persist session");
        let stored = pinned_stored_pr("session-1");
        app.engine
            .session_store
            .seed_pr_for_tests(&stored, dux_core::storage::SeededPr::Attached);
        attach_in_memory(&mut app, &stored);

        app.execute_command("pull-requests").expect("open");
        app.handle_key(KeyEvent::new(KeyCode::Char('h'), KeyModifiers::NONE))
            .expect("detach the selected one");
        assert!(
            app.engine
                .agent_prs
                .values()
                .flatten()
                .all(|row| !row.attached),
            "the pin must be gone"
        );
        assert!(
            app.engine.session_store.attached_prs_for_tests().is_empty(),
            "the stored pin row must be gone too"
        );
        assert_eq!(app.status.tone(), crate::statusline::StatusTone::Info);
        assert!(
            app.status.message().contains("Detached"),
            "got {:?}",
            app.status.message()
        );

        assert!(app.engine.shown_pr("session-1").is_none(), "the badge goes");
    }

    #[test]
    fn a_horizontal_arrow_moves_the_caret_rather_than_the_focus() {
        // The selection-toggle action's default keys include the horizontal
        // arrows, and this modal has a focus concept for them to move. The
        // field must still win while it has focus, or typing a reference would
        // silently jump focus onto a button.
        let mut app = test_app(default_bindings());
        reference_first_modal(&mut app, "abc");
        app.handle_key(key(KeyCode::Left)).expect("left");
        match &app.prompt {
            PromptState::PullRequestInput { input, focus, .. } => {
                assert_eq!(input.cursor, 2, "the caret moved");
                assert_eq!(*focus, crate::app::PullRequestInputFocus::Input);
            }
            other => panic!("expected the PR modal, got {other:?}"),
        }
    }
}
