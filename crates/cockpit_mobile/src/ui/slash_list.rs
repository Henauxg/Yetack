//! The commands and skills that match a "/" word typed in the message, over the composer.

use std::cell::Cell;
use std::rc::Rc;

use cockpit_app::state::actions::{self, PaletteChange};
use cockpit_app::state::field_palette::{self, Written};
use cockpit_app::state::{self, Utf16Offset};
use cockpit_protocol::AgentId;
use dioxus::prelude::*;
use serde::Deserialize;

use super::composer;
use super::icons::{Icon, IconKind};
use super::pickers::{self, CommandMenuRow};
use super::presence::use_presence;
use crate::composer_view;
use crate::dictation::Field as DictatedField;
use crate::first_message::{self, FIRST_MESSAGE, FormCommands};
use crate::phone::Phone;

/// Says where the caret of the field it names is, while it is in a "/" word. Another message ends
/// it.
const TYPED_SCRIPT: &str = include_str!("composer_typed.js");

/// Brings the list of the first message into view.
const REVEAL_SCRIPT: &str =
    r#"document.querySelector(".slash-list.first")?.scrollIntoView({ block: "nearest" });"#;

const COMMANDS_LABEL: &str = "Commands and skills";

#[derive(Debug, Deserialize)]
struct Typed {
    text: String,
    /// `None` once the caret is in no "/" word, or the field has not the focus.
    caret: Option<Utf16Offset>,
}

/// Calls `follow` as the caret of the field `id` names moves in a "/" word, and once as it leaves
/// one.
fn use_typed_words(id: String, follow: impl Fn(Typed) + Copy + 'static) {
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
        if let Err(error) = eval.send(id.clone()) {
            tracing::warn!("cannot follow the message field: {error}");
        }
        script.set(Some(eval));
        spawn(async move {
            while let Ok(typed) = eval.recv::<Typed>().await {
                follow(typed);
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

/// The commands that match a "/" word typed in `agent`'s message.
#[component]
pub fn SlashList(agent: AgentId) -> Element {
    let phone: Phone = use_context();
    use_typed_words(composer::field_id(agent), move |typed| {
        follow(phone, agent, typed);
    });
    let rows = use_memo(move || {
        composer_view::typed_commands(&phone.state.read(), &phone.drafts.read(), agent)
    });
    let Some(shown) = use_presence(rows()) else {
        return rsx! {};
    };
    rsx! {
        ListFrame {
            class: "slash-list",
            leaving: shown.leaving,
            onback: move |()| phone.change_with_drafts(|state, drafts| {
                state::dismiss_typed_palette(state, drafts);
                Vec::new()
            }),
            // Keyed by position: Claude Code may list two commands under one name.
            for (at , row) in shown.value.into_iter().enumerate() {
                CommandMenuRow {
                    key: "{at}",
                    row,
                    onpick: move |entry| pickers::pick_entry(phone, agent, entry, true),
                }
            }
        }
    }
}

/// The list over a message, which keeps the focus, and the keyboard up. The phone's back closes it.
#[component]
fn ListFrame(
    class: &'static str,
    leaving: bool,
    onback: EventHandler<()>,
    #[props(default)] onmounted: EventHandler<MountedEvent>,
    children: Element,
) -> Element {
    rsx! {
        div {
            class: if leaving { "{class} leaving" } else { "{class}" },
            inert: leaving.then_some(true),
            role: "group",
            aria_label: COMMANDS_LABEL,
            onmousedown: composer::keep_focus,
            onmounted: move |event| onmounted.call(event),
            // What the phone's back presses.
            button {
                class: "back-target",
                r#type: "button",
                "data-back": true,
                onclick: move |_| onback.call(()),
            }
            {children}
        }
    }
}

/// Follows the "/" word of the new agent form's first message.
fn follow_first(phone: Phone, typed: &Typed) {
    let mut drafts = phone.drafts;
    let Some(caret) = typed.caret else {
        field_palette::close(&mut drafts.write(), FIRST_MESSAGE);
        return;
    };
    let source = {
        let state = phone.state.peek();
        let mut drafts = drafts.write();
        field_palette::typed(&state, &mut drafts, FIRST_MESSAGE, &typed.text, caret)
    };
    if let Some(agent) = source {
        phone.change(|state, _| field_palette::ask_commands(state, agent));
    }
}

/// The commands that match a "/" word typed in the new agent form's first message, over the fields
/// above it.
#[component]
pub fn FirstSlashList() -> Element {
    let phone: Phone = use_context();
    use_typed_words(DictatedField::FirstMessage.id(), move |typed| {
        follow_first(phone, &typed);
    });
    let listed =
        use_memo(move || first_message::typed_commands(&phone.state.read(), &phone.drafts.read()));
    let Some(shown) = use_presence(listed()) else {
        return rsx! {};
    };
    let FormCommands { rows, note } = shown.value;
    rsx! {
        ListFrame {
            key: "{shown.opening}",
            class: "slash-list first",
            leaving: shown.leaving,
            onback: move |()| {
                let mut drafts = phone.drafts;
                field_palette::dismiss(&mut drafts.write(), FIRST_MESSAGE);
            },
            // The form scrolls, and the fields under the list may be out of sight.
            onmounted: move |_| {
                document::eval(REVEAL_SCRIPT);
            },
            for (at , row) in rows.into_iter().enumerate() {
                CommandMenuRow { key: "{at}", row, onpick: move |_| pick_first(phone, at) }
            }
            if let Some(note) = note {
                p { class: "slash-note", "{note}" }
            }
        }
    }
}

/// Writes the command at `index` of the first message's list in place of the "/" word.
fn pick_first(phone: Phone, index: usize) {
    let mut drafts = phone.drafts;
    let written = {
        let state = phone.state.peek();
        field_palette::pick(&state, &mut drafts.write(), FIRST_MESSAGE, Some(index))
    };
    if let Some(Written { text, caret }) = written {
        composer::write_field(DictatedField::FirstMessage.id(), text, Some(caret));
    }
}

/// The "/" button of the first message: it starts a "/" word, which opens the list as typing one
/// does, or closes the list that is open.
#[component]
pub fn FirstSlashButton() -> Element {
    let phone: Phone = use_context();
    let lacks = use_memo(move || {
        field_palette::lacks_commands(&phone.state.read(), &phone.drafts.read(), FIRST_MESSAGE)
    });
    if lacks() {
        return rsx! {};
    }
    rsx! {
        button {
            class: "tap",
            r#type: "button",
            aria_label: COMMANDS_LABEL,
            onmousedown: composer::keep_focus,
            onclick: move |_| {
                let mut drafts = phone.drafts;
                let id = DictatedField::FirstMessage.id();
                if !field_palette::dismiss(&mut drafts.write(), FIRST_MESSAGE) {
                    let text = first_message::start_word(&mut drafts.write());
                    composer::write_field(id.clone(), text, None);
                }
                composer::focus_field(id);
            },
            Icon { kind: IconKind::Slash, size: 20 }
        }
    }
}
