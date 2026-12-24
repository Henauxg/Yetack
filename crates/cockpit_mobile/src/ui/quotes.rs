//! Quotes of the chat with your comments: the menu over a selection, the numbers beside the
//! quoted passages, the comment field in the composer's place, and the quotes' rows in the
//! composer.
//!
//! The components draw these elements and the page's script places them: only the page knows where
//! a passage is. The script draws the passages' highlights with the CSS Custom Highlight API,
//! which leaves the chat's elements as Dioxus rendered them.

use std::cell::Cell;
use std::path::PathBuf;
use std::rc::Rc;

use cockpit_app::state::quotes::{self, Passage};
use cockpit_protocol::AgentId;
use dioxus::prelude::*;
use serde::{Deserialize, Serialize};

use super::dictation::{self, ListeningBar, MicButton, SpokenText};
use super::icons::{Icon, IconKind};
use super::presence::use_presence;
use super::{composer, parts};
use crate::dictation::Field;
use crate::left_keys::keep_left;
use crate::phone::Phone;
use crate::platform::Platform;
use crate::quotes_view::{self, CommentField, Mark, QuoteRow};

/// Waits for its settings, then for the marks to draw, at each change. `false` ends it. Its logic
/// that needs no page comes first, in a file of its own that `deno test` can load.
const SCRIPT: &str = concat!(
    include_str!("quote_text.js"),
    include_str!("selection_menu.js"),
    include_str!("quotes.js")
);

/// How long, in milliseconds, a selection rests before its menu shows.
pub const SETTLE_MS: u16 = 180;

#[derive(Serialize)]
struct Settings {
    /// The element that scrolls the chat.
    chat: String,
    layer: String,
    menu: String,
    settle: u16,
}

/// What the script asks for, from the selection's menu.
#[derive(Debug, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum MenuPress {
    Copy { text: String },
    Reply { passage: Passage },
}

/// The selection's menu and the quotes' numbers, over the messages of the chat `chat` names. The
/// script finds a text to quote by its `data-quote-item`, the transcript item it shows.
#[component]
pub fn QuoteLayer(agent: AgentId, chat: String) -> Element {
    let phone: Phone = use_context();
    let platform: Platform = use_context();
    let layer = format!("quotes-{}", agent.get());
    let menu = format!("selection-{}", agent.get());
    let marks = use_memo(move || quotes_view::marks(&phone.drafts.read(), agent));
    let script = use_hook(|| Rc::new(Cell::new(None::<document::Eval>)));
    let closing = Rc::clone(&script);
    use_drop(move || {
        // A script that waits for a message keeps its page's elements until the app ends.
        if let Some(eval) = closing.take()
            && let Err(error) = eval.send(false)
        {
            tracing::warn!("cannot end the quotes' script: {error}");
        }
    });
    let settings = Rc::new(Settings {
        chat,
        layer: layer.clone(),
        menu: menu.clone(),
        settle: SETTLE_MS,
    });
    let started = Rc::clone(&script);
    use_effect(move || {
        let mut eval = document::eval(SCRIPT);
        if let Err(error) = eval.send(&*settings) {
            tracing::warn!("cannot start the quotes' script: {error}");
        }
        started.set(Some(eval));
        let platform = platform.clone();
        spawn(async move {
            loop {
                match eval.recv::<MenuPress>().await {
                    Ok(MenuPress::Copy { text }) => {
                        platform.copy(text);
                    }
                    Ok(MenuPress::Reply { passage }) => {
                        phone.open_comment(|drafts| quotes_view::reply(drafts, agent, passage));
                    }
                    Err(document::EvalError::Serialization(error)) => {
                        tracing::warn!("cannot read a message of the quotes' script: {error}");
                    }
                    Err(_) => return,
                }
            }
        });
    });
    use_effect(move || {
        let marks = marks();
        if let Some(eval) = script.get()
            && let Err(error) = eval.send(marks)
        {
            tracing::warn!("cannot mark the quotes: {error}");
        }
    });
    let mut drawn = use_hook(|| CopyValue::new(Vec::new()));
    let marked = marks();
    let now: Vec<String> = marked.iter().map(|mark| mark.key.clone()).collect();
    let keys = keep_left(&drawn.peek(), &now);
    drawn.set(keys.clone());
    rsx! {
        div { id: "{layer}", class: "quote-layer",
            for key in keys {
                Pin {
                    key: "{key}",
                    agent,
                    mark: marked.iter().find(|mark| mark.key == key).cloned(),
                }
            }
            div { id: "{menu}", class: "selection-menu", role: "toolbar", aria_label: "Selected text",
                button { r#type: "button", value: "copy", "Copy" }
                button { class: "reply", r#type: "button", value: "reply",
                    Icon { kind: IconKind::Reply, size: 16 }
                    "Reply"
                }
                button { r#type: "button", value: "all", "Select all" }
            }
        }
    }
}

/// A quote's number beside its passage, which fades away once the quote leaves the message.
#[component]
fn Pin(agent: AgentId, mark: Option<Mark>) -> Element {
    let phone: Phone = use_context();
    let Some(shown) = use_presence(mark) else {
        return rsx! {};
    };
    let mark = shown.value;
    let class = match (shown.leaving, mark.editing) {
        (true, _) => "quote-number pin leaving",
        (false, true) => "quote-number pin editing",
        (false, false) => "quote-number pin",
    };
    rsx! {
        button {
            class,
            r#type: "button",
            "data-mark": "{mark.key}",
            inert: shown.leaving.then_some(true),
            aria_label: "Edit the comment on quote {mark.number}",
            onclick: move |_| {
                if let Some(id) = mark.quote {
                    phone.open_comment(|drafts| quotes_view::edit(drafts, agent, id));
                }
            },
            "{mark.number}"
        }
    }
}

/// The comment field, which takes the place of the composer, or of a file's foot, while it is open.
/// `file`: only on a passage of this file.
#[component]
pub fn QuoteField(agent: AgentId, file: Option<PathBuf>) -> Element {
    let phone: Phone = use_context();
    let field = use_memo(use_reactive!(|file| {
        let drafts = phone.drafts.read();
        if file.is_some() {
            quotes_view::field(&drafts, agent).filter(|field| field.file == file)
        } else {
            quotes_view::field_in_chat(&drafts, &phone.phone.read().screens, agent)
        }
    }));
    // A field left open shows at once with its page, and leaves the keyboard closed.
    let kept = use_hook(|| field.peek().as_ref().map(|field| field.opening));
    let Some(shown) = use_presence(field()) else {
        return rsx! {};
    };
    let class = parts::fold_class(&shown, kept.is_some());
    rsx! {
        div { class, inert: shown.leaving.then_some(true),
            div { class: "fold-clip",
                for field in [shown.value] {
                    CommentEditor {
                        key: "{field.opening}",
                        agent,
                        focus: kept != Some(field.opening),
                        field,
                    }
                }
            }
        }
    }
}

#[component]
fn CommentEditor(agent: AgentId, field: CommentField, focus: bool) -> Element {
    let phone: Phone = use_context();
    let spoken = Field::Comment(field.opening);
    let dictated = dictation::use_dictated(phone, &spoken);
    let id = spoken.id();
    let focused = id.clone();
    use_effect(move || {
        if focus {
            composer::focus_field(focused.clone());
        }
    });
    let mut drafts = phone.drafts;
    // Later changes of the text come from the field itself.
    let text = use_hook(|| field.text.clone());
    rsx! {
        div { class: "comment-wrap",
            div {
                class: "comment-card",
                class: if dictated.tools { "listening" },
                div { class: "comment-head",
                    span { class: "quote-number editing", "{field.number}" }
                    span { class: "quote-passage", title: "{field.passage}", "{field.passage}" }
                    // What the phone's back presses.
                    button {
                        class: "back-target",
                        r#type: "button",
                        "data-back": true,
                        onclick: move |_| quotes_view::leave(&mut drafts.write(), agent),
                    }
                    button {
                        class: "tap",
                        r#type: "button",
                        aria_label: "Cancel the comment",
                        onclick: move |_| {
                            quotes::cancel(&mut drafts.write(), Some(agent));
                        },
                        Icon { kind: IconKind::Close, size: 18 }
                    }
                }
                textarea {
                    id: "{id}",
                    class: "comment-input",
                    rows: "2",
                    aria_label: "Your comment on the quote",
                    placeholder: "Your comment",
                    initial_value: "{text}",
                    hidden: dictated.text,
                    oninput: move |event: FormEvent| {
                        quotes::type_comment(&mut drafts.write(), event.value());
                    },
                }
                SpokenText { field: spoken.clone(), class: "comment-input" }
                if dictated.tools {
                    ListeningBar { field: spoken.clone() }
                }
                div { class: "comment-tools", hidden: dictated.tools,
                    MicButton { field: spoken }
                    button {
                        class: "button primary",
                        r#type: "button",
                        onclick: move |_| quotes_view::save(&mut drafts.write()),
                        if field.edits { "Save the comment" } else { "Add the comment" }
                    }
                }
            }
        }
    }
}

/// The quotes the message will carry, above its text.
#[component]
pub fn QuoteRows(agent: AgentId) -> Element {
    let phone: Phone = use_context();
    let rows = use_memo(move || quotes_view::rows(&phone.drafts.read(), agent));
    let mut drawn = use_hook(|| CopyValue::new(None::<Vec<_>>));
    // The rows the page opens with show at once.
    let instant = drawn.peek().is_none();
    let rows = rows();
    let ids: Vec<_> = rows.iter().map(|row| row.id).collect();
    let keys = keep_left(drawn.peek().as_deref().unwrap_or_default(), &ids);
    drawn.set(Some(keys.clone()));
    rsx! {
        div { class: "quote-rows", role: "list", aria_label: "Quotes sent with the message",
            for id in keys {
                QuoteSlot {
                    key: "{id.get()}",
                    agent,
                    row: rows.iter().find(|row| row.id == id).cloned(),
                    instant,
                }
            }
        }
    }
}

/// A quote's row, which folds away once the quote leaves the message.
#[component]
fn QuoteSlot(agent: AgentId, row: Option<QuoteRow>, instant: bool) -> Element {
    let phone: Phone = use_context();
    let instant = use_hook(|| instant);
    let Some(shown) = use_presence(row) else {
        return rsx! {};
    };
    let class = parts::fold_class(&shown, instant);
    let QuoteRow {
        id,
        number,
        passage,
        comment,
    } = shown.value;
    let mut drafts = phone.drafts;
    rsx! {
        div { class, inert: shown.leaving.then_some(true), role: "listitem",
            div { class: "fold-clip",
                div { class: "quote-row",
                    button {
                        class: "quote-row-main",
                        r#type: "button",
                        onclick: move |_| phone.open_comment(|drafts| quotes_view::edit(drafts, agent, id)),
                        span { class: "quote-number", "{number}" }
                        span { class: "quote-row-words",
                            span { class: "quote-passage", title: "{passage}", "{passage}" }
                            if comment.is_empty() {
                                span { class: "quote-comment none", "No comment" }
                            } else {
                                span { class: "quote-comment", title: "{comment}", "{comment}" }
                            }
                        }
                    }
                    button {
                        class: "tap",
                        r#type: "button",
                        aria_label: "Remove quote {number}",
                        onclick: move |_| quotes::remove(&mut drafts.write(), agent, id),
                        Icon { kind: IconKind::Close, size: 18 }
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use cockpit_app::state::Utf16Offset;
    use cockpit_app::state::quotes::QuoteAnchor;
    use cockpit_protocol::ItemId;
    use serde_json::json;

    use super::*;

    /// The script reads and writes these names.
    #[test]
    fn the_names_the_script_shares_are_pinned() {
        let settings = Settings {
            chat: "chat-1".to_owned(),
            layer: "quotes-1".to_owned(),
            menu: "selection-1".to_owned(),
            settle: 180,
        };
        let mark = Mark {
            key: "7-0-4-1".to_owned(),
            quote: None,
            number: 1,
            item: ItemId::new(7),
            start: Utf16Offset::new(0),
            end: Utf16Offset::new(4),
            raw: "tide".to_owned(),
            editing: true,
        };

        assert_eq!(
            serde_json::to_value(settings).unwrap(),
            json!({ "chat": "chat-1", "layer": "quotes-1", "menu": "selection-1", "settle": 180 })
        );
        assert_eq!(
            serde_json::to_value(mark).unwrap(),
            json!({
                "key": "7-0-4-1", "quote": null, "number": 1, "item": 7, "start": 0, "end": 4,
                "raw": "tide", "editing": true,
            })
        );
        let copy = serde_json::from_value(json!({ "type": "copy", "text": "tide" }));
        assert!(matches!(copy.unwrap(), MenuPress::Copy { text } if text == "tide"));
        let reply = serde_json::from_value(json!({
            "type": "reply",
            "passage": {
                "anchor": { "item": 7, "start": 0, "end": 4 },
                "raw": "tide", "text": "tide", "code": false,
            },
        }));
        let anchor = QuoteAnchor {
            item: ItemId::new(7),
            start: Utf16Offset::new(0),
            end: Utf16Offset::new(4),
        };
        assert!(
            matches!(reply.unwrap(), MenuPress::Reply { passage } if passage.anchor.chat() == Some(anchor))
        );
    }
}
