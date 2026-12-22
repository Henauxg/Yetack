//! The commands and skills that match a "/" word typed in the message, over the composer.

use std::cell::Cell;
use std::rc::Rc;

use cockpit_app::state::actions::{self, PaletteChange};
use cockpit_app::state::{self, Utf16Offset};
use cockpit_protocol::AgentId;
use dioxus::prelude::*;
use serde::Deserialize;

use super::composer;
use super::pickers::CommandMenuRow;
use super::presence::use_presence;
use crate::composer_view;
use crate::phone::Phone;

/// Says where the caret of the field it names is, while it is in a "/" word. Another message ends
/// it.
const TYPED_SCRIPT: &str = include_str!("composer_typed.js");

#[derive(Debug, Deserialize)]
struct Typed {
    text: String,
    /// `None` once the caret is in no "/" word, or the field has not the focus.
    caret: Option<Utf16Offset>,
}

/// Opens and filters the list as the caret of `agent`'s message moves.
fn use_typed_words(phone: Phone, agent: AgentId) {
    let script = use_hook(|| Rc::new(Cell::new(None::<document::Eval>)));
    let closing = Rc::clone(&script);
    use_drop(move || {
        // A script that waits for a message keeps its page's elements until the app ends.
        if let Some(eval) = closing.take()
            && let Err(error) = eval.send(())
        {
            tracing::warn!("cannot end the script of the message field: {error}");
        }
    });
    use_effect(move || {
        let mut eval = document::eval(TYPED_SCRIPT);
        if let Err(error) = eval.send(composer::field_id(agent)) {
            tracing::warn!("cannot follow the message field: {error}");
        }
        script.set(Some(eval));
        spawn(async move {
            while let Ok(typed) = eval.recv::<Typed>().await {
                follow(phone, agent, typed);
            }
        });
    });
}

fn follow(phone: Phone, agent: AgentId, typed: Typed) {
    let change = match typed.caret {
        Some(caret) => {
            let mut drafts = phone.drafts;
            // The field's own event writes the draft first: a message with another text is late.
            let is_late = drafts
                .peek()
                .draft(agent)
                .is_none_or(|draft| draft.text != typed.text);
            if is_late {
                return;
            }
            let state = phone.state.peek();
            actions::composer_input(&state, &mut drafts.write(), agent, typed.text, caret)
        }
        None => Some(PaletteChange::Close),
    };
    if let Some(change) = change {
        phone.change(|state, _| actions::change_palette(state, agent, change));
    }
}

#[component]
pub fn SlashList(agent: AgentId) -> Element {
    let phone: Phone = use_context();
    use_typed_words(phone, agent);
    let rows = use_memo(move || {
        composer_view::typed_commands(&phone.state.read(), &phone.drafts.read(), agent)
    });
    let Some(shown) = use_presence(rows()) else {
        return rsx! {};
    };
    rsx! {
        div {
            class: if shown.leaving { "slash-list leaving" } else { "slash-list" },
            inert: shown.leaving.then_some(true),
            role: "group",
            aria_label: "Commands and skills",
            // The message keeps the focus, and the keyboard stays up.
            onmousedown: composer::keep_focus,
            // What the phone's back presses.
            button {
                class: "back-target",
                r#type: "button",
                "data-back": true,
                onclick: move |_| {
                    phone.change_with_drafts(|state, drafts| {
                        state::dismiss_typed_palette(state, drafts);
                        Vec::new()
                    });
                },
            }
            // Keyed by position: Claude Code may list two commands under one name.
            for (at, row) in shown.value.into_iter().enumerate() {
                CommandMenuRow { key: "{at}", agent, row, typed: true }
            }
        }
    }
}
