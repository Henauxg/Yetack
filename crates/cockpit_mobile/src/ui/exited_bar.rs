//! The bar above the composer of an agent that exited: when its process ended, and Resume. A
//! refused Resume shows the daemon's reason with "Try again", and "Move to another folder…" when the
//! agent's folder is gone.

use cockpit_app::state::move_page::MOVE_ELSEWHERE;
use cockpit_app::state::resume;
use cockpit_protocol::AgentId;
use dioxus::prelude::*;

use super::parts::{Button, ButtonKind};
use super::presence::use_presence;
use crate::composer_view::{self, ExitedBar};
use crate::phone::{Clock, Phone};

#[component]
pub fn ExitedBarView(agent: AgentId) -> Element {
    let phone: Phone = use_context();
    let Clock(now) = use_context();
    let bar = composer_view::exited_bar(&phone.state.read(), agent, now());
    // A bar the page opens with shows at once. One that comes later unfolds.
    let drawn_open = use_hook(|| bar.is_some());
    let Some(shown) = use_presence(bar) else {
        return rsx! {};
    };
    let class = if shown.leaving {
        "chat-fold exited-fold leaving"
    } else if drawn_open && shown.opening == 1 {
        "chat-fold exited-fold instant"
    } else {
        "chat-fold exited-fold"
    };
    // A bar that leaves belongs to an agent that runs again.
    let bar = match shown.value {
        ExitedBar::Ended { text, .. } if shown.leaving => ExitedBar::Ended {
            text,
            sending: true,
        },
        bar => bar,
    };
    // Two buttons take a line of their own.
    let folder_gone = matches!(
        bar,
        ExitedBar::Refused {
            folder_gone: true,
            ..
        }
    );
    let resume = move || phone.change(|state, _| resume::send(state, agent));
    rsx! {
        div { class, inert: shown.leaving.then_some(true),
            div { class: "fold-clip",
                div { class: "exited-bar", role: "status",
                    match bar {
                        ExitedBar::Ended { text, sending } => rsx! {
                            span { class: "exited-state", "{resume::EXITED}" }
                            span { class: "exited-text", "{text}" }
                            button {
                                class: "button primary",
                                r#type: "button",
                                disabled: sending,
                                onclick: move |_| resume(),
                                if sending {
                                    span { class: "spinner", aria_hidden: true }
                                    "{resume::RESUMING}"
                                } else {
                                    "{resume::RESUME}"
                                }
                            }
                        },
                        ExitedBar::Refused { reason, .. } => rsx! {
                            span { class: "exited-state refused", "{resume::CANNOT_START}" }
                            span { class: "exited-text", "{reason}" }
                            if !folder_gone {
                                button {
                                    class: "button primary",
                                    r#type: "button",
                                    onclick: move |_| resume(),
                                    "{resume::TRY_AGAIN}"
                                }
                            }
                        },
                    }
                }
                if folder_gone {
                    div { class: "exited-buttons",
                        Button { kind: ButtonKind::Plain, grow: true, onclick: move |()| resume(), "{resume::TRY_AGAIN}" }
                        Button {
                            kind: ButtonKind::Primary,
                            grow: true,
                            onclick: move |()| phone.update_form(|own, state, drafts| {
                                own.move_elsewhere(state, drafts, agent);
                            }),
                            "{MOVE_ELSEWHERE}"
                        }
                    }
                }
            }
        }
    }
}
