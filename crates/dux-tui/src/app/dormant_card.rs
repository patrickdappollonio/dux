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

impl DormantCardAct {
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
    /// The card's buttons, `acts` in order with `labels`: the focused one shows
    /// focus while the agent pane has it, and a pressed one shows its press.
    pub(super) fn dormant_card_buttons(
        &self,
        acts: &[DormantCardAct],
        labels: &[&str],
    ) -> Vec<CardButton> {
        let focused = self.dormant_card_focus.min(acts.len().saturating_sub(1));
        acts.iter()
            .zip(labels)
            .enumerate()
            .map(|(index, (act, label))| CardButton {
                label: (*label).to_string(),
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
        if self.dormant_card_focus >= self.mouse_layout.dormant_card_acts.len() {
            self.dormant_card_focus = 0;
        }
    }

    /// A key on the stopped tab's card while it shows more than one act: the
    /// focus keys move between its buttons and the start key or Space presses
    /// the one with focus. Answers whether the key was the card's.
    pub(super) fn handle_dormant_card_key(&mut self, key: KeyEvent) -> bool {
        let acts = self.mouse_layout.dormant_card_acts.len();
        if acts < 2
            || self.focus != FocusPane::Center
            || self.resize_mode
            || !matches!(self.center_mode, CenterMode::Agent)
            || self.center_typeable()
        {
            return false;
        }
        // Tab keeps moving between panes; the other focus keys move between buttons.
        let moves = !matches!(key.code, KeyCode::Tab | KeyCode::BackTab)
            && self.bindings.lookup(&key, BindingScope::Dialog) == Some(Action::ToggleSelection);
        if moves {
            self.dormant_card_focus = match super::modal::focus_move_step(key) {
                components::FocusStep::Forward => (self.dormant_card_focus + 1) % acts,
                components::FocusStep::Backward => (self.dormant_card_focus + acts - 1) % acts,
            };
            self.mark_frame_dirty();
            return true;
        }
        let presses = self.bindings.lookup(&key, BindingScope::Center) == Some(Action::FocusAgent)
            || (key.code == KeyCode::Char(' ') && key.modifiers.is_empty());
        if !presses {
            return false;
        }
        let act = self.mouse_layout.dormant_card_acts[self.dormant_card_focus.min(acts - 1)]
            .1
            .clone();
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
                self.dormant_card_focus = index;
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
        self.dormant_card_focus = 0;
        self.focus = FocusPane::Center;
        self.mark_frame_dirty();
    }
}
