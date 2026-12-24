//! The chat's scroll, and the button that goes to the latest messages.

use std::cell::Cell;
use std::rc::Rc;

use cockpit_app::state::actions;
use cockpit_protocol::{AgentId, ItemId};
use dioxus::prelude::*;
use serde::Serialize;

use super::icons::{Icon, IconKind};
use crate::phone::Phone;

/// Keeps the chat it names at its end, says when the reader leaves the end or comes back there,
/// and moves the chat at each `Move` it receives. `null` ends it.
const SCROLL_SCRIPT: &str = include_str!("chat_scroll.js");

/// How close to its end, in pixels, the chat still shows the latest messages.
const NEAR_END_PX: u16 = 40;

/// The highest count the button shows.
const MOST_COUNTED: usize = 99;

#[derive(Serialize)]
struct Settings {
    id: String,
    near: u16,
}

/// Where the page's script takes the chat. Field names are serde's names for the script.
#[derive(Serialize)]
struct Move {
    /// The id of the entry it goes to. `None` for the chat's end.
    entry: Option<String>,
}

/// The id of the element of a sent message or of a call, which the chat can go to.
pub fn entry_id(agent: AgentId, item: ItemId) -> String {
    format!("message-{}-{}", agent.get(), item.get())
}

/// The id of the element that scrolls `agent`'s chat.
pub fn scroll_id(agent: AgentId) -> String {
    format!("chat-{}", agent.get())
}

/// The chat's messages. `new`: how many came below while the chat is scrolled up, `None` at its
/// end.
#[component]
pub fn ChatScroll(agent: AgentId, new: Option<usize>, children: Element) -> Element {
    let phone: Phone = use_context();
    let id = scroll_id(agent);
    let script = use_hook(|| Rc::new(Cell::new(None::<document::Eval>)));
    // An agent left scrolled up is still marked so until the script says where the page opened.
    let mut placed = use_signal(|| false);
    let closing = Rc::clone(&script);
    use_drop(move || {
        // A script that waits for a message keeps its page's elements until the app ends.
        if let Some(eval) = closing.take()
            && let Err(error) = eval.send(None::<Move>)
        {
            tracing::warn!("cannot end the script of the chat's scroll: {error}");
        }
    });
    let script_id = id.clone();
    let started = Rc::clone(&script);
    use_effect(move || {
        let mut eval = document::eval(SCROLL_SCRIPT);
        let settings = Settings {
            id: script_id.clone(),
            near: NEAR_END_PX,
        };
        if let Err(error) = eval.send(settings) {
            tracing::warn!("cannot follow the chat's scroll: {error}");
        }
        started.set(Some(eval));
        spawn(async move {
            while let Ok(at_end) = eval.recv::<bool>().await {
                phone.update(|state, _| actions::chat_at_bottom(state, agent, at_end));
                placed.set(true);
            }
        });
    });
    let go = use_callback(move |entry: Option<String>| {
        if let Some(eval) = script.get()
            && let Err(error) = eval.send(Some(Move { entry }))
        {
            tracing::warn!("cannot scroll the chat: {error}");
        }
    });
    // The app asks for the end itself, as after a send.
    let jumps = use_memo(move || phone.state.read().ui.chat_jumps);
    let mut last_jump = use_hook(|| CopyValue::new(*jumps.peek()));
    use_effect(move || {
        let asked = jumps();
        if *last_jump.peek() != asked {
            last_jump.set(asked);
            go.call(None);
        }
    });
    // A message tapped among the blocks, or a subagent's call.
    let reveals = use_memo(move || {
        let reveal = phone.state.read().ui.chat_reveal;
        reveal.filter(|reveal| reveal.agent == agent)
    });
    let mut last_reveal = use_hook(|| CopyValue::new(*reveals.peek()));
    use_effect(move || {
        let asked = reveals();
        if *last_reveal.peek() != asked {
            last_reveal.set(asked);
            if let Some(reveal) = asked {
                go.call(Some(entry_id(agent, reveal.item)));
            }
        }
    });
    let new = new.filter(|_| placed());
    let count = new.unwrap_or_default();
    // The badge keeps its number while it leaves.
    let mut badge = use_hook(|| CopyValue::new(String::new()));
    if count > MOST_COUNTED {
        badge.set(format!("{MOST_COUNTED}+"));
    } else if count > 0 {
        badge.set(count.to_string());
    }
    let label = if count == 0 {
        "Go to the latest messages".to_owned()
    } else {
        format!("Go to the latest messages, {count} new")
    };
    rsx! {
        div { class: "chat-frame",
            // The scroll runs in reverse: the chat opens at its end, and stays there as steps come.
            main { id: "{id}", class: "chat-scroll", {children} }
            button {
                class: if new.is_some() { "jump shown" } else { "jump" },
                r#type: "button",
                aria_label: "{label}",
                inert: new.is_none().then_some(true),
                onclick: move |_| go.call(None),
                Icon { kind: IconKind::ArrowDown, size: 18 }
                span { class: if count > 0 { "jump-badge shown" } else { "jump-badge" }, aria_hidden: true,
                    "{badge}"
                }
            }
        }
    }
}
