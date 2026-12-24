//! The messages the agent has not read yet, pinned above the composer, and the messages on their
//! way at the end of the chat.

use cockpit_app::state::sending::SendingId;
use cockpit_app::state::{actions, send_later, waiting_messages};
use cockpit_protocol::AgentId;
use dioxus::prelude::*;

use super::icons::{Icon, IconKind};
use super::images::Thumbnails;
use super::markdown::Markdown;
use super::parts;
use super::presence::use_presence;
use crate::message_images;
use crate::phone::{Clock, Phone};
use crate::waiting_view::{self, Slot, Tone, WaitingKey, WaitingRow};

#[component]
pub fn WaitingMessages(agent: AgentId) -> Element {
    let phone: Phone = use_context();
    let Clock(now) = use_context();
    let rows = use_memo(move || waiting_view::rows(&phone.state.read(), agent, now()));
    let mut drawn = use_hook(|| CopyValue::new(None::<Vec<Slot>>));
    // The rows the page opens with show at once. Those that come later unfold.
    let instant = drawn.peek().is_none();
    let slots = waiting_view::slots(drawn.peek().as_deref().unwrap_or_default(), rows());
    drawn.set(Some(slots.clone()));
    rsx! {
        div { class: "waiting-rows", role: "list", aria_label: waiting_messages::list_name(phone.product(agent)),
            for slot in slots {
                WaitingSlot { key: "{slot.key:?}", agent, row: slot.row, instant: instant || slot.instant }
            }
        }
    }
}

/// A message's row, which folds away once the message leaves the list.
#[component]
fn WaitingSlot(agent: AgentId, row: Option<WaitingRow>, instant: bool) -> Element {
    let phone: Phone = use_context();
    let instant = use_hook(|| instant);
    let Some(shown) = use_presence(row) else {
        return rsx! {};
    };
    let class = parts::fold_class(&shown, instant);
    let WaitingRow {
        key,
        tone,
        label,
        text,
        images,
        send_now,
        edits,
        cancels,
        busy,
    } = shown.value;
    let state_class = match tone {
        Tone::Soon => "waiting-state",
        Tone::Later => "waiting-state later",
        Tone::Failed => "waiting-state failed",
    };
    let send = move |_| {
        phone.change(|state, _| match key {
            WaitingKey::Waiting(id) => actions::send_queued(state, agent, id),
            WaitingKey::Scheduled(id) => send_later::send_now(state, agent, id),
            WaitingKey::Sending(_) => Vec::new(),
        });
    };
    let edit = move |_| {
        if let WaitingKey::Scheduled(id) = key {
            phone.change(|state, _| send_later::edit(state, agent, id));
        }
    };
    let cancel = move |_| {
        phone.change(|state, _| match key {
            WaitingKey::Waiting(id) => actions::cancel_queued(state, agent, id),
            WaitingKey::Scheduled(id) => send_later::cancel(state, agent, id),
            WaitingKey::Sending(_) => Vec::new(),
        });
    };
    rsx! {
        div { class, inert: shown.leaving.then_some(true), role: "listitem",
            div { class: "fold-clip",
                div {
                    class: if tone == Tone::Failed { "waiting-row failed" } else { "waiting-row" },
                    aria_busy: busy,
                    span { class: state_class, title: "{label}", "{label}" }
                    span { class: "waiting-text", title: "{text}", "{text}" }
                    if let Some(images) = images {
                        span { class: "waiting-images", "{images}" }
                    }
                    if let Some(name) = send_now {
                        button {
                            class: "tap",
                            r#type: "button",
                            aria_label: name,
                            disabled: busy,
                            onclick: send,
                            Icon { kind: IconKind::ArrowUp, size: 18 }
                        }
                    }
                    if edits {
                        button {
                            class: "tap",
                            r#type: "button",
                            aria_label: waiting_messages::EDIT,
                            disabled: busy,
                            onclick: edit,
                            Icon { kind: IconKind::Pencil, size: 17 }
                        }
                    }
                    if cancels {
                        button {
                            class: "tap",
                            r#type: "button",
                            aria_label: waiting_messages::CANCEL,
                            disabled: busy,
                            onclick: cancel,
                            Icon { kind: IconKind::Close, size: 18 }
                        }
                    }
                }
            }
        }
    }
}

/// The images of a message on its way, taken from the state once, as those of a sent one.
#[component]
fn ImagesOnTheirWay(agent: AgentId, id: SendingId) -> Element {
    let phone: Phone = use_context();
    let images = use_hook(|| message_images::on_its_way(&phone.state.peek(), agent, id));
    rsx! {
        Thumbnails { images }
    }
}

/// The messages that start a turn, until their echo takes their place in the chat.
#[component]
pub fn MessagesOnTheirWay(agent: AgentId) -> Element {
    let phone: Phone = use_context();
    let messages = use_memo(move || waiting_view::on_their_way(&phone.state.read(), agent));
    rsx! {
        for message in messages() {
            div { key: "{message.id.get()}", class: "user-message on-its-way appear",
                if message.has_images {
                    ImagesOnTheirWay { agent, id: message.id }
                }
                if !message.text.is_empty() {
                    div { class: "user-bubble",
                        Markdown { agent, markdown: message.text, folder: message.folder }
                    }
                }
                span { class: "message-time", "{waiting_messages::SENDING}" }
            }
        }
    }
}
