//! The acts on a stopped tab's card: start it, start a new conversation in it,
//! or go to the tab that has its conversation, reached by focus and by click.

use crossterm::event::{KeyCode, KeyEvent, MouseButton, MouseEvent, MouseEventKind};
use ratatui::layout::Rect;

use super::components::{self, ButtonPressedTarget, ButtonState, CardButton};
use super::{App, CenterMode, FocusPane, LeftItem};
use crate::keybindings::{Action, BindingScope};

/// What a button on the stopped tab's card does.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum DormantCardAct {
    /// Start the tab, or try its conversation again.
    Start,
    /// Start a new conversation in place of the tab's own.
    NewConversation,
    /// Go to the tab that has the conversation.
    GoToTab {
        /// The agent the tab belongs to.
        session_id: String,
        /// The tab.
        tab_id: String,
    },
}

/// Which button has focus on which stopped tab's card. Focus moved on one
/// card is not carried to another: every other card starts on its first button.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct DormantCardFocus {
    /// The tab whose card the focus was moved on.
    tab_id: Option<String>,
    /// The focused button's place on that card.
    index: usize,
}

impl DormantCardFocus {
    /// The focused button's place on `tab_id`'s card of `count` buttons.
    pub(crate) fn on(&self, tab_id: Option<&str>, count: usize) -> usize {
        if self.tab_id.as_deref() == tab_id && self.index < count {
            self.index
        } else {
            0
        }
    }

    /// Put the focus on button `index` of `tab_id`'s card.
    pub(crate) fn set(&mut self, tab_id: Option<&str>, index: usize) {
        self.tab_id = tab_id.map(str::to_string);
        self.index = index;
    }
}

impl DormantCardAct {
    /// The words on its button on a card of `card`'s acts; `Start` reads "Try
    /// again" on a card that also offers a new conversation.
    pub(crate) fn label(&self, card: &[Self]) -> &'static str {
        match self {
            Self::Start if card.contains(&Self::NewConversation) => "Try again",
            Self::Start => "Start session",
            Self::NewConversation => "Start a new conversation",
            Self::GoToTab { .. } => "Go to that tab",
        }
    }

    /// The press target its button rides.
    fn target(&self) -> ButtonPressedTarget {
        match self {
            Self::Start => ButtonPressedTarget::DormantTabCard,
            Self::NewConversation => ButtonPressedTarget::DormantCardNewConversation,
            Self::GoToTab { .. } => ButtonPressedTarget::DormantCardGoToTab,
        }
    }
}

impl App {
    /// What the buttons on `tab_id`'s card do, in order, from its last run's
    /// verdict as it stands now.
    pub(super) fn dormant_card_acts(&self, tab_id: Option<&str>) -> Vec<DormantCardAct> {
        let mut acts = vec![DormantCardAct::Start];
        let Some(verdict) = tab_id.and_then(|id| self.engine.tab_run_verdict(id)) else {
            return acts;
        };
        if verdict.ending.offers_new_conversation() {
            acts.push(DormantCardAct::NewConversation);
        }
        if let dux_core::tab_verdict::TabRunEnding::ConversationBlocked { blocked } =
            &verdict.ending
        {
            acts.push(DormantCardAct::GoToTab {
                session_id: blocked.session_id.clone(),
                tab_id: blocked.tab_id.clone(),
            });
        }
        acts
    }

    /// The buttons of `tab_id`'s card for `acts`: the focused one shows focus
    /// while the agent pane has it, and a pressed one shows its press.
    pub(super) fn dormant_card_buttons(
        &self,
        tab_id: Option<&str>,
        acts: &[DormantCardAct],
    ) -> Vec<CardButton> {
        let focused = self.dormant_card_focus.on(tab_id, acts.len());
        acts.iter()
            .enumerate()
            .map(|(index, act)| CardButton {
                label: act.label(acts).to_string(),
                state: components::button::button_state_for(
                    act.target(),
                    self.dormant_tab_press,
                    if index == focused && self.focus == FocusPane::Center {
                        ButtonState::Focused
                    } else {
                        ButtonState::Normal
                    },
                ),
            })
            .collect()
    }

    /// Publish where the card's buttons landed, for the mouse and the keys.
    pub(super) fn publish_dormant_card_acts(
        &mut self,
        rects: Vec<Rect>,
        acts: Vec<DormantCardAct>,
    ) {
        self.mouse_layout.dormant_tab_button = rects.first().copied();
        self.mouse_layout.dormant_card_acts = rects.into_iter().zip(acts).collect();
    }

    /// The stopped tab whose card the agent pane shows now: the selected
    /// agent's focused tab while it is not running.
    fn selected_dormant_card_tab(&self) -> Option<String> {
        let session_id = self.selected_session()?.id.clone();
        let tab_id = self.focused_tab_id(&session_id);
        (!self
            .engine
            .providers
            .contains_key(dux_core::ids::TabIdRef::new(&tab_id)))
        .then_some(tab_id)
    }

    /// A key on the stopped tab's card while it shows more than one act: the
    /// focus keys move between its buttons and the start key or Space presses
    /// the one with focus. The card is the one selected now, not the one the
    /// last frame drew. Answers whether the key was the card's.
    pub(super) fn handle_dormant_card_key(&mut self, key: KeyEvent) -> bool {
        if self.focus != FocusPane::Center
            || self.resize_mode
            || !matches!(self.center_mode, CenterMode::Agent)
            || self.center_typeable()
        {
            return false;
        }
        let Some(tab_id) = self.selected_dormant_card_tab() else {
            return false;
        };
        let card_acts = self.dormant_card_acts(Some(&tab_id));
        let acts = card_acts.len();
        if acts < 2 {
            return false;
        }
        let focused = self.dormant_card_focus.on(Some(&tab_id), acts);
        // Tab keeps moving between panes; the other focus keys move between buttons.
        let moves = !matches!(key.code, KeyCode::Tab | KeyCode::BackTab)
            && self.bindings.lookup(&key, BindingScope::Dialog) == Some(Action::ToggleSelection);
        if moves {
            let index = match super::modal::focus_move_step(key) {
                components::FocusStep::Forward => (focused + 1) % acts,
                components::FocusStep::Backward => (focused + acts - 1) % acts,
            };
            self.dormant_card_focus.set(Some(&tab_id), index);
            self.mark_frame_dirty();
            return true;
        }
        let presses = self.bindings.lookup(&key, BindingScope::Center) == Some(Action::FocusAgent)
            || (key.code == KeyCode::Char(' ') && key.modifiers.is_empty());
        if !presses {
            return false;
        }
        let act = card_acts[focused].clone();
        self.act_on_dormant_card(act);
        true
    }

    /// A mouse gesture on one of the card's buttons; only a button's own gesture
    /// is consumed. Answers whether it was the card's.
    pub(super) fn handle_dormant_card_buttons_mouse(&mut self, mouse: MouseEvent) -> bool {
        let hit = |app: &Self, mouse: &MouseEvent| {
            let targets: Vec<(Rect, usize)> = app
                .mouse_layout
                .dormant_card_acts
                .iter()
                .enumerate()
                .map(|(index, (rect, _))| (*rect, index))
                .collect();
            crate::app::modal::click_target(&targets, mouse.column, mouse.row)
        };
        match mouse.kind {
            MouseEventKind::Down(MouseButton::Left) => {
                let Some(index) = hit(self, &mouse) else {
                    return false;
                };
                self.focus = FocusPane::Center;
                let tab_id = self.selected_dormant_card_tab();
                self.dormant_card_focus.set(tab_id.as_deref(), index);
                self.dormant_tab_press = Some(components::PressedButton {
                    target: self.mouse_layout.dormant_card_acts[index].1.target(),
                    inside: true,
                });
                true
            }
            MouseEventKind::Drag(_) if self.dormant_tab_press.is_some() => {
                let pressed = self.dormant_tab_press.map(|press| press.target);
                let over = hit(self, &mouse)
                    .map(|index| self.mouse_layout.dormant_card_acts[index].1.target());
                if let Some(press) = self.dormant_tab_press.as_mut() {
                    press.inside = over.is_some() && over == pressed;
                }
                true
            }
            MouseEventKind::Up(_) if self.dormant_tab_press.is_some() => {
                let press = self.dormant_tab_press.take();
                let released_on = hit(self, &mouse)
                    .map(|index| self.mouse_layout.dormant_card_acts[index].1.clone());
                if let (Some(press), Some(act)) = (press, released_on)
                    && press.inside
                    && press.target == act.target()
                {
                    self.act_on_dormant_card(act);
                }
                true
            }
            _ => false,
        }
    }

    /// Do what one of the card's buttons says.
    fn act_on_dormant_card(&mut self, act: DormantCardAct) {
        match act {
            DormantCardAct::Start => self.start_focused_dormant_tab(),
            DormantCardAct::NewConversation => {
                if !self.refuse_row_change() {
                    self.start_new_conversation_in_focused_tab();
                }
            }
            DormantCardAct::GoToTab { session_id, tab_id } => {
                self.go_to_agent_tab(&session_id, &tab_id);
            }
        }
    }

    /// Select agent `session_id` in the agents list and show its tab `tab_id`.
    pub(crate) fn go_to_agent_tab(&mut self, session_id: &str, tab_id: &str) {
        let index = self.left_items().iter().position(|item| {
            matches!(item, LeftItem::Session(i)
                if self.engine.sessions.get(*i).is_some_and(|s| s.id == session_id))
        });
        let Some(index) = index else {
            let label = self.engine.session_by_id(session_id).map_or_else(
                || session_id.to_string(),
                dux_core::model::AgentSession::display_label,
            );
            self.set_warning(dux_core::status_text![
                "Agent ",
                n(label),
                " is not in the agents list right now, so dux could not show its tab. Clear the \
                 agents filter or open its project, then try again."
            ]);
            return;
        };
        self.select_left_agent_item(index);
        self.set_focused_tab(session_id, tab_id);
        self.focus = FocusPane::Center;
        self.mark_frame_dirty();
    }
}
