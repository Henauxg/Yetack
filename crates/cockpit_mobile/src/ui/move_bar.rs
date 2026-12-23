//! The bar above the composer while the agent's fork or move goes on with its page hidden: how far
//! it is, and Give up while it can be. A tap on its text shows the page again. A failure stays until
//! dismissed.

use cockpit_app::state::move_page::GIVE_UP;
use cockpit_app::state::move_progress;
use cockpit_protocol::AgentId;
use dioxus::prelude::*;

use super::parts::{Button, ButtonKind, fold_class};
use super::presence::use_presence;
use crate::phone::Phone;

#[derive(Debug, Clone, PartialEq)]
struct BarView {
    text: String,
    failed: Option<&'static str>,
    can_give_up: bool,
}

#[component]
pub fn MoveBar(agent: AgentId) -> Element {
    let phone: Phone = use_context();
    let bar = use_memo(move || {
        let state = phone.state.read();
        let run = move_progress::out_of_sight(&state, agent)?;
        Some(BarView {
            text: run.bar_text(&state),
            failed: run.failed_words(),
            can_give_up: run.can_give_up(),
        })
    });
    // A bar the page opens with shows at once. One that comes later unfolds.
    let drawn_open = use_hook(|| bar.peek().is_some());
    let Some(shown) = use_presence(bar()) else {
        return rsx! {};
    };
    let class = fold_class(&shown, drawn_open);
    let BarView {
        text,
        failed,
        can_give_up,
    } = shown.value;
    rsx! {
        div { class, inert: shown.leaving.then_some(true),
            div { class: "fold-clip",
                div { class: if failed.is_some() { "move-line failed" } else { "move-line" }, role: "status",
                    button {
                        class: "move-line-open",
                        r#type: "button",
                        onclick: move |_| phone.update_form(|own, state, drafts| {
                            own.reopen_relocate(state, drafts, agent);
                        }),
                        if let Some(failed) = failed {
                            span { class: "exited-state refused", "{failed}" }
                        } else {
                            span { class: "spinner", aria_hidden: true }
                        }
                        span { class: "move-line-text", "{text}" }
                    }
                    if failed.is_some() {
                        Button {
                            kind: ButtonKind::Plain,
                            onclick: move |()| phone.update(|state, _| move_progress::dismiss(state, agent)),
                            "Close"
                        }
                    } else if can_give_up {
                        Button {
                            kind: ButtonKind::Plain,
                            onclick: move |()| phone.change(|state, _| move_progress::give_up(state, agent)),
                            "{GIVE_UP}"
                        }
                    }
                }
            }
        }
    }
}
