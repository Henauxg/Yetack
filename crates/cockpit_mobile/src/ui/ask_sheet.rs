//! The questions before an agent's session stops, and before the agent closes, and the sheet a
//! question shows on.

use std::time::Instant;

use cockpit_app::state::actions;
use cockpit_app::state::stop_session::{self, STOP};
use cockpit_protocol::AgentId;
use dioxus::prelude::*;

use super::parts::{Button, ButtonKind, READING_TIME};
use super::presence::use_last;
use crate::phone::Phone;

pub const CLOSE_TITLE: &str = "Close the agent";

#[component]
pub fn AskStop(agent: AgentId) -> Element {
    let phone: Phone = use_context();
    let question = use_memo(move || {
        let question = stop_session::question(&phone.state.read(), agent)?;
        Some(format!("{question} Resume brings it back."))
    });
    rsx! {
        Ask {
            title: STOP,
            question: question(),
            does: STOP,
            onconfirm: move |()| phone.change(|state, own| own.stop_session(state, agent)),
        }
    }
}

#[component]
pub fn AskClose(agent: AgentId) -> Element {
    let phone: Phone = use_context();
    let question =
        use_memo(move || actions::close_question(&phone.state.read(), agent, &phone.drafts.read()));
    rsx! {
        Ask {
            title: CLOSE_TITLE,
            question: question(),
            does: "Close agent",
            onconfirm: move |()| {
                let mut drafts = phone.drafts;
                phone.change(|state, own| own.close_agent(state, &mut drafts.write(), agent));
            },
        }
    }
}

/// A question with the button that does it. It opens under the finger that asked for it, so an early
/// tap does nothing.
#[component]
pub(super) fn Ask(
    title: String,
    question: Option<String>,
    does: &'static str,
    #[props(default = ButtonKind::Danger)] kind: ButtonKind,
    #[props(default = "Cancel")] cancel: &'static str,
    onconfirm: EventHandler<()>,
) -> Element {
    let phone: Phone = use_context();
    let opened = use_hook(Instant::now);
    // The question leaves with its agent, still readable.
    let question = use_last(question).unwrap_or_default();
    rsx! {
        h2 { class: "sheet-title", "{title}" }
        p { class: "sheet-ask", "{question}" }
        div { class: "form-buttons sheet-buttons",
            Button { kind: ButtonKind::Plain, grow: true, onclick: move |()| phone.back(), "{cancel}" }
            Button {
                kind,
                grow: true,
                onclick: move |()| {
                    if opened.elapsed() >= READING_TIME {
                        onconfirm.call(());
                    }
                },
                "{does}"
            }
        }
    }
}
