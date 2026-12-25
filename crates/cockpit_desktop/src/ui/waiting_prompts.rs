//! The prompts the agent has not read yet, pinned above the composer so they stay in view.

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

use cockpit_app::state::sending::{self, SendingPrompt};
use cockpit_app::state::waiting_messages::{self, HeldBy, QueuedFor, WaitingWords};
use cockpit_app::state::{
    MessageHold, RevealPlace, actions, chat_images, model_servers, send_later,
};
use cockpit_app::{format, render};
use cockpit_protocol::{AgentId, Image, PromptId, ScheduledPrompt, WaitingPrompt, WaitingState};
use dioxus::prelude::*;

use crate::connection::{Clock, Cockpit};
use crate::ui::agent_schedules::scheduled_row_id;
use crate::ui::find_folds::FoldKey;
use crate::ui::icons::{Icon, IconKind};
use crate::ui::kept_folds::KeptFolds;
use crate::ui::transcript;

/// `sending` are the messages on their way that the daemon will most likely add here, and
/// `scheduled` those the daemon sends later.
/// `hold` is what a message the agent has waits for. `images` are the images of the waiting
/// messages this window sent.
#[component]
pub fn WaitingPrompts(
    agent: AgentId,
    prompts: Vec<WaitingPrompt>,
    sending: Vec<SendingPrompt>,
    scheduled: Vec<ScheduledPrompt>,
    hold: Option<MessageHold>,
    images: BTreeMap<PromptId, Vec<Arc<Image>>>,
) -> Element {
    let cockpit: Cockpit = use_context();
    if prompts.is_empty() && sending.is_empty() && scheduled.is_empty() {
        return rsx! {};
    }
    rsx! {
        div { class: "waiting-prompts", role: "list", aria_label: waiting_messages::list_name(cockpit.product(agent)),
            for prompt in prompts {
                WaitingRow { key: "{prompt.id.get()}", agent, images: images.get(&prompt.id).cloned(), prompt, hold: hold.clone() }
            }
            for prompt in sending {
                SendingRow { key: "sending-{prompt.id.get()}", agent, prompt }
            }
            for prompt in scheduled {
                ScheduledRow { key: "scheduled-{prompt.id.get()}", agent, prompt }
            }
        }
    }
}

/// A message on its way, until the daemon's echo replaces it.
#[component]
fn SendingRow(agent: AgentId, prompt: SendingPrompt) -> Element {
    let cockpit: Cockpit = use_context();
    let clock: Clock = use_context();
    let images: Vec<Arc<Image>> = prompt.images.iter().cloned().map(Arc::new).collect();
    // The countdown follows the clock's tick, once a second.
    let left = prompt.held_until().map(|until| {
        let _ = (clock.0)();
        let millis = until.saturating_duration_since(Instant::now()).as_millis();
        millis.div_ceil(1000).max(1)
    });
    let id = prompt.id;
    rsx! {
        div { class: if left.is_some() { "waiting-row sending held" } else { "waiting-row sending" }, role: "listitem",
            if let Some(left) = left {
                span { class: "waiting-state", title: "Leaves in a moment: Cancel can still stop it", "Sending in {left} s" }
            } else {
                span { class: "waiting-state", title: "On its way to the agent", "{waiting_messages::SENDING}" }
            }
            span { class: "waiting-text", title: "{prompt.text}", "{prompt.text}" }
            if !images.is_empty() {
                Thumbnails { agent, images }
            }
            if left.is_some() {
                button {
                    class: "icon-button tiny",
                    aria_label: waiting_messages::SEND_NOW,
                    title: waiting_messages::SEND_NOW,
                    onclick: move |_| cockpit.change(|state| sending::send_now(state, agent, id)),
                    Icon { kind: IconKind::Send, size: 13 }
                }
                button {
                    class: "icon-button tiny",
                    aria_label: waiting_messages::CANCEL,
                    title: "Cancel: the text goes back to the composer",
                    onclick: move |_| cockpit.update_with_drafts(|state, drafts| sending::cancel(state, drafts, agent, id)),
                    Icon { kind: IconKind::Close, size: 13 }
                }
            }
        }
    }
}

#[component]
fn WaitingRow(
    agent: AgentId,
    prompt: WaitingPrompt,
    hold: Option<MessageHold>,
    /// The message's images, when this window sent it. Else the row shows their count.
    images: Option<Vec<Arc<Image>>>,
) -> Element {
    let cockpit: Cockpit = use_context();
    let kept: KeptFolds = use_context();
    let Clock(now) = use_context::<Clock>();
    let id = prompt.id;
    let busy = send_later::is_pending(
        &cockpit.state.read(),
        send_later::Pending::Queued { agent, prompt: id },
    );
    let program = cockpit.product(agent);
    let queued_for = {
        let state = cockpit.state.read();
        let entry = state.agents.get(&agent);
        entry.map_or(QueuedFor::TurnEnd, |entry| {
            model_servers::queued_for(&state, entry)
        })
    };
    let WaitingWords { label, title } =
        WaitingWords::of(program, prompt.state, hold.as_ref(), queued_for);
    let held_by = HeldBy::of(prompt.state, hold.as_ref());
    let class = match (prompt.state, &held_by) {
        (WaitingState::Sent, Some(_)) => "waiting-row sent blocked",
        (WaitingState::Sent, None) => "waiting-row sent",
        (WaitingState::Queued, _) => "waiting-row queued",
    };
    // What the label's link shows in the chat, its name, and the call's time.
    let held_by = held_by.map(|held| {
        let elapsed = held.since.map(|since| {
            // The time follows the clock's tick, once a second.
            let _ = now();
            format::duration(Duration::from_secs(since.elapsed().as_secs()))
        });
        (held.item, held.name, elapsed)
    });
    let count = waiting_messages::images_count(prompt.image_count);
    rsx! {
        div { class, role: "listitem",
            span { class: "waiting-state", title,
                "{label}"
                if let Some((item, name, elapsed)) = held_by {
                    button {
                        class: "waiting-call",
                        title: "Show it in the chat",
                        onclick: move |_| cockpit.update(|state| {
                            let place = transcript::chat_place(state, agent, item);
                            if let Some(run) = place.run {
                                kept.open(agent, FoldKey::Run(run));
                            }
                            state.ui.reveal_in_chat(agent, place.entry, RevealPlace::Middle);
                        }),
                        "{name} ↑"
                    }
                    if let Some(elapsed) = elapsed {
                        " · {elapsed}"
                    }
                }
            }
            span { class: "waiting-text", title: "{prompt.text}", "{prompt.text}" }
            match (images, count) {
                (Some(images), _) if !images.is_empty() => rsx! {
                    Thumbnails { agent, images }
                },
                (_, Some(count)) => rsx! {
                    span { class: "waiting-images", title: "This window does not have the images: the daemon sends only their count", "{count}" }
                },
                _ => rsx! {},
            }
            if waiting_messages::can_send_now(program.harness(), &prompt, queued_for) {
                button {
                    class: "icon-button tiny",
                    aria_label: waiting_messages::SEND_NOW,
                    title: waiting_messages::send_now_title(program),
                    aria_busy: busy,
                    aria_disabled: busy,
                    onclick: move |_| cockpit.change(|state| actions::send_queued(state, agent, id)),
                    Icon { kind: IconKind::Send, size: 13 }
                }
            }
            if prompt.state == WaitingState::Queued {
                button {
                    class: "icon-button tiny",
                    aria_label: waiting_messages::CANCEL,
                    title: waiting_messages::CANCEL,
                    aria_busy: busy,
                    aria_disabled: busy,
                    onclick: move |_| cockpit.change(|state| actions::cancel_queued(state, agent, id)),
                    Icon { kind: IconKind::Close, size: 13 }
                }
            }
        }
    }
}

/// The most images a row shows. The others show as their count.
const SHOWN_THUMBNAILS: usize = 3;

/// A message's images as small buttons, each showing its image over the whole window.
#[component]
fn Thumbnails(agent: AgentId, images: Vec<Arc<Image>>) -> Element {
    let cockpit: Cockpit = use_context();
    let more = images.len().saturating_sub(SHOWN_THUMBNAILS);
    rsx! {
        span { class: "waiting-thumbs",
            for (index, image) in images.into_iter().enumerate().take(SHOWN_THUMBNAILS) {
                button {
                    key: "{index}",
                    class: "waiting-thumb",
                    title: "Show the image",
                    aria_label: "Show image {index + 1}",
                    onclick: {
                        let image = Arc::clone(&image);
                        move |_| {
                            let image = Arc::clone(&image);
                            cockpit.update(|state| chat_images::open_attached_image(state, agent, image));
                        }
                    },
                    img { src: render::image_url(&image), alt: "" }
                }
            }
            if more > 0 {
                span { class: "waiting-images", "+{more}" }
            }
        }
    }
}

/// A message the daemon sends at its time, even with the app closed. The edit cancels it and puts
/// it back in the composer, after any text there. One that could not go shows why, with Retry.
#[component]
fn ScheduledRow(agent: AgentId, prompt: ScheduledPrompt) -> Element {
    let cockpit: Cockpit = use_context();
    let Clock(now) = use_context::<Clock>();
    let now = now();
    let label = send_later::row_label(&prompt, now);
    let until = format::time_until(prompt.at, now);
    let id = prompt.id;
    let busy = send_later::is_pending(
        &cockpit.state.read(),
        send_later::Pending::Scheduled { agent, prompt: id },
    );
    let failed = prompt.failed.is_some();
    let count = waiting_messages::images_count(prompt.image_count);
    let state_title = if failed {
        label.clone()
    } else {
        format!("The server sends it {until}, even with this app closed")
    };
    rsx! {
        div {
            id: scheduled_row_id(agent, id),
            class: if failed { "waiting-row scheduled failed" } else { "waiting-row scheduled" },
            role: "listitem",
            span { class: "waiting-state", title: "{state_title}",
                Icon { kind: if failed { IconKind::Warning } else { IconKind::Clock }, size: 11 }
                span { class: "waiting-state-text", "{label}" }
            }
            span { class: "waiting-text", title: "{prompt.text}", "{prompt.text}" }
            if let Some(count) = count {
                span { class: "waiting-images", title: "The server keeps the images with the message", "{count}" }
            }
            button {
                class: "icon-button tiny",
                aria_label: if failed { waiting_messages::RETRY } else { waiting_messages::SEND_NOW },
                title: if failed { "Retry: send it now" } else { waiting_messages::SEND_NOW },
                aria_busy: busy,
                aria_disabled: busy,
                onclick: move |_| cockpit.change(|state| send_later::send_now(state, agent, id)),
                Icon { kind: if failed { IconKind::Reconnect } else { IconKind::Send }, size: 13 }
            }
            button {
                class: "icon-button tiny",
                aria_label: waiting_messages::EDIT,
                title: "Edit: the message comes back to the composer, after any text there",
                aria_busy: busy,
                aria_disabled: busy,
                onclick: move |_| cockpit.change(|state| send_later::edit(state, agent, id)),
                Icon { kind: IconKind::Pencil, size: 13 }
            }
            button {
                class: "icon-button tiny",
                aria_label: waiting_messages::CANCEL,
                title: waiting_messages::CANCEL,
                aria_busy: busy,
                aria_disabled: busy,
                onclick: move |_| cockpit.change(|state| send_later::cancel(state, agent, id)),
                Icon { kind: IconKind::Close, size: 13 }
            }
        }
    }
}
