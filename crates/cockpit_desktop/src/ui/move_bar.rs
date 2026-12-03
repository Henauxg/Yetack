//! The bar above the composer while the selected agent's fork or move goes on with its dialog
//! hidden: how far it is, and Give up while it can be. A click on its text shows the dialog again.
//! A failure stays in the bar until dismissed.

use cockpit_app::state::move_progress::{self, Phase, Run};
use cockpit_app::state::{AppState, RelocateAction};
use cockpit_protocol::AgentId;
use dioxus::prelude::*;

use crate::connection::Cockpit;
use crate::ui::presence::use_agent_presence;
use crate::ui::relocate_dialog::GiveUp;

/// What the bar says, kept while it leaves: the run is gone by then.
#[derive(Debug, Clone, PartialEq)]
struct BarView {
    agent: AgentId,
    text: String,
    failed: Option<&'static str>,
    can_give_up: bool,
}

impl BarView {
    fn of(state: &AppState, agent: AgentId, run: &Run) -> Self {
        let failed = match (&run.phase, run.to.action) {
            (Phase::Failed { unsure: false, .. }, RelocateAction::Fork) => Some("Not forked"),
            (Phase::Failed { unsure: false, .. }, RelocateAction::Move) => Some("Not moved"),
            (Phase::Failed { unsure: true, .. }, RelocateAction::Fork) => Some("May have forked"),
            (Phase::Failed { unsure: true, .. }, RelocateAction::Move) => Some("May have moved"),
            _ => None,
        };
        Self {
            agent,
            text: run.bar_text(state),
            failed,
            can_give_up: run.can_give_up(),
        }
    }
}

#[component]
pub(super) fn MoveBar() -> Element {
    let cockpit: Cockpit = use_context();
    let state = cockpit.state.read();
    let selected = state.ui.selected;
    let current = selected.and_then(|agent| {
        let run = move_progress::out_of_sight(&state, agent)?;
        Some(BarView::of(&state, agent, &run))
    });
    drop(state);
    let mut last = use_hook(|| CopyValue::new(None::<BarView>));
    if current.is_some() {
        last.set(current.clone());
    }
    let open = current.as_ref().map(|view| view.agent);
    let Some(shown) = use_agent_presence(selected, open) else {
        return rsx! {};
    };
    let Some(view) = current.or_else(|| last.peek().clone()) else {
        return rsx! {};
    };
    let class = if view.failed.is_some() {
        shown.class("move-bar failed")
    } else {
        shown.class("move-bar")
    };
    let agent = view.agent;
    rsx! {
        div {
            key: "{shown.opening}",
            class,
            inert: shown.leaving.then_some(true),
            role: "status",
            if let Some(failed) = view.failed {
                span { class: "exited-state refused", "{failed}" }
            } else {
                span { class: "spinner", aria_hidden: true }
            }
            button {
                class: "move-bar-open",
                title: open_title(&view.text),
                onclick: move |_| cockpit.update_with_drafts(|state, drafts| {
                    move_progress::reopen(state, drafts, agent);
                }),
                span { class: "move-bar-text", "{view.text}" }
            }
            if view.failed.is_some() {
                button {
                    class: "button small",
                    onclick: move |_| cockpit.update(|state| move_progress::dismiss(state, agent)),
                    "Close"
                }
            } else {
                GiveUp {
                    open: view.can_give_up,
                    small: true,
                    onclick: move |_| cockpit.change(|state| move_progress::give_up(state, agent)),
                }
            }
        }
    }
}

/// The bar's tooltip: its text, which the bar may cut, then what a click does.
fn open_title(text: &str) -> String {
    format!("{}. Show the steps", text.trim_end_matches('.'))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A failure's text is a sentence that ends with its own period.
    #[test]
    fn the_tooltip_ends_the_bars_text_with_one_period() {
        assert_eq!(
            open_title("The disk is full."),
            "The disk is full. Show the steps"
        );
        assert_eq!(
            open_title("Moving to devbox: copying the files"),
            "Moving to devbox: copying the files. Show the steps"
        );
    }
}
