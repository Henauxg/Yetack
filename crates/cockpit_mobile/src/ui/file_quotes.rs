//! Quoting a file on its screen: the menu over selected words, the foot of the picked lines, the
//! numbers beside the quoted ones, and what waits in the message.
//!
//! The page's script tells which line a finger is on, and what Android's selection holds.

use std::cell::Cell;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;

use cockpit_app::state::Utf16Offset;
use cockpit_app::state::file_quotes::{self, FileLine, FileMark, LinePick, SELECTED_WORDS_SCRIPT};
use cockpit_protocol::AgentId;
use dioxus::prelude::*;
use serde::{Deserialize, Serialize};

use super::icons::{Icon, IconKind};
use super::parts::{Button, ButtonKind, TapButton, use_copy};
use super::quotes::SETTLE_MS;
use crate::file_pick::FilePick;
use crate::phone::Phone;
use crate::platform::Platform;
use crate::quotes_view;

/// Waits for its settings, then for the page's state, at each change. `false` ends it. It uses
/// `SELECTED_WORDS_SCRIPT`, which goes in front.
const SCRIPT: &str = concat!(
    include_str!("selection_menu.js"),
    include_str!("file_quotes.js")
);

#[derive(Serialize)]
struct Settings {
    /// The element that scrolls the file.
    page: String,
    menu: String,
    settle: u16,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum Command {
    Show {
        words: bool,
        picking: bool,
        /// The last line of the passage whose comment is being written.
        commented: Option<u32>,
    },
    /// Selects the text of these lines.
    Select { first: u32, last: u32 },
}

/// What the user does on the file, as the script tells it.
#[derive(Debug, PartialEq, Eq, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum Press {
    /// A long press on a line.
    Pick {
        line: u32,
    },
    Tap {
        line: u32,
    },
    Copy {
        text: String,
    },
    Reply {
        first: u32,
        last: u32,
        start: Utf16Offset,
        end: Utf16Offset,
        text: String,
    },
    /// The lines that hold the selected words, in place of the words.
    Lines {
        first: u32,
        last: u32,
    },
}

/// The menu over selected words, over the file that the element `page` scrolls.
#[component]
pub fn FileQuoteLayer(
    agent: AgentId,
    path: PathBuf,
    page: String,
    pick: Signal<FilePick>,
    commented: Option<u32>,
) -> Element {
    let phone: Phone = use_context();
    let platform: Platform = use_context();
    let menu = format!("{page}-selection");
    let script = use_hook(|| Rc::new(Cell::new(None::<document::Eval>)));
    let closing = Rc::clone(&script);
    use_drop(move || {
        // A script that waits for a message keeps its page's elements until the app ends.
        if let Some(eval) = closing.take()
            && let Err(error) = eval.send(false)
        {
            tracing::warn!("cannot end the file's script: {error}");
        }
    });
    let settings = Rc::new(Settings {
        page,
        menu: menu.clone(),
        settle: SETTLE_MS,
    });
    let started = Rc::clone(&script);
    use_effect(move || {
        let mut eval = document::eval(&format!("{SELECTED_WORDS_SCRIPT}{SCRIPT}"));
        if let Err(error) = eval.send(&*settings) {
            tracing::warn!("cannot start the file's script: {error}");
        }
        started.set(Some(eval));
        let platform = platform.clone();
        let path = path.clone();
        let mut pick = pick;
        spawn(async move {
            loop {
                match eval.recv::<Press>().await {
                    Ok(Press::Pick { line }) => pick.write().pick(LinePick::one(line)),
                    Ok(Press::Tap { line }) => pick.write().tap(line),
                    Ok(Press::Copy { text }) => {
                        platform.copy(text);
                    }
                    Ok(Press::Reply {
                        first,
                        last,
                        start,
                        end,
                        text,
                    }) => {
                        let lines = LinePick::between(first, last);
                        let passage = file_quotes::words_passage(&path, lines, (start, end), text);
                        let mut drafts = phone.drafts;
                        quotes_view::reply(&mut drafts.write(), agent, passage);
                    }
                    Ok(Press::Lines { first, last }) => {
                        pick.write().pick(LinePick::between(first, last));
                    }
                    Err(document::EvalError::Serialization(error)) => {
                        tracing::warn!("cannot read a message of the file's script: {error}");
                    }
                    Err(_) => return,
                }
            }
        });
    });
    let tell = move |command: Command| {
        if let Some(eval) = script.get()
            && let Err(error) = eval.send(command)
        {
            tracing::warn!("cannot tell the file's script: {error}");
        }
    };
    let told = tell.clone();
    use_effect(use_reactive!(|commented| {
        let pick = pick();
        told(Command::Show {
            words: pick.by_words(),
            picking: pick.lines().is_some(),
            commented,
        });
    }));
    let selects = use_memo(move || pick().selects());
    use_effect(move || {
        if let Some(lines) = selects() {
            tell(Command::Select {
                first: lines.first(),
                last: lines.last(),
            });
        }
    });
    rsx! {
        div { class: "file-quote-layer",
            div { id: "{menu}", class: "selection-menu", role: "toolbar", aria_label: "Selected text",
                button { r#type: "button", value: "copy", "Copy" }
                button { class: "reply", r#type: "button", value: "reply",
                    Icon { kind: IconKind::Reply, size: 16 }
                    "Reply"
                }
                button { r#type: "button", value: "lines", "Lines" }
            }
        }
    }
}

/// The numbers of the quotes that end on a line, at its right.
#[component]
pub fn LinePins(agent: AgentId, marks: Vec<FileMark>) -> Element {
    let phone: Phone = use_context();
    rsx! {
        span { class: "file-pins",
            for mark in marks {
                button {
                    key: "{mark.number}",
                    class: if mark.editing { "quote-number file-pin editing" } else { "quote-number file-pin" },
                    r#type: "button",
                    aria_label: "Edit the comment on quote {mark.number}",
                    onclick: move |_| {
                        if let Some(id) = mark.quote {
                            let mut drafts = phone.drafts;
                            quotes_view::edit(&mut drafts.write(), agent, id);
                        }
                    },
                    "{mark.number}"
                }
            }
        }
    }
}

/// The foot while lines are picked: what to do with them.
#[component]
pub fn PickFoot(
    agent: AgentId,
    path: PathBuf,
    lines: Arc<Vec<FileLine>>,
    picked: LinePick,
    pick: Signal<FilePick>,
) -> Element {
    let phone: Phone = use_context();
    let mut pick = pick;
    let copied = Arc::clone(&lines);
    let (just_copied, copy) = use_copy(move || {
        let picked = pick.peek().lines()?;
        let texts: Vec<&str> = copied
            .iter()
            .filter(|line| picked.contains(line.number))
            .map(|line| line.text.as_str())
            .collect();
        Some(texts.join("\n"))
    });
    rsx! {
        footer { class: "page-foot file-foot pick-foot",
            // What the phone's back presses.
            button {
                class: "back-target",
                r#type: "button",
                "data-back": true,
                onclick: move |_| pick.write().clear(),
            }
            TapButton {
                icon: IconKind::Close,
                label: "Pick no line",
                onclick: move |()| pick.write().clear(),
            }
            span { class: "foot-words", aria_live: "polite", {picked.words()} }
            TapButton {
                icon: if just_copied { IconKind::Check } else { IconKind::Copy },
                label: if just_copied { "Copied" } else { "Copy the lines" },
                onclick: move |()| copy.call(()),
            }
            Button {
                kind: ButtonKind::Quiet,
                onclick: move |()| pick.write().select_text(),
                "Select text"
            }
            Button {
                kind: ButtonKind::Primary,
                onclick: move |()| {
                    if let Some(passage) = file_quotes::lines_passage(&path, &lines, picked) {
                        let mut drafts = phone.drafts;
                        quotes_view::reply(&mut drafts.write(), agent, passage);
                    }
                    pick.write().clear();
                },
                Icon { kind: IconKind::Reply, size: 16 }
                "Reply"
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn the_scripts_messages_read_as_what_the_user_did() {
        let pick: Press = serde_json::from_value(json!({ "type": "pick", "line": 41 })).unwrap();
        let reply: Press = serde_json::from_value(json!({
            "type": "reply", "first": 13, "last": 14, "start": 4, "end": 8, "text": "tide",
        }))
        .unwrap();

        assert_eq!(pick, Press::Pick { line: 41 });
        assert_eq!(
            reply,
            Press::Reply {
                first: 13,
                last: 14,
                start: Utf16Offset::new(4),
                end: Utf16Offset::new(8),
                text: "tide".to_owned(),
            }
        );
    }

    #[test]
    fn the_script_reads_the_fields_the_page_sends() {
        let show = serde_json::to_value(Command::Show {
            words: false,
            picking: true,
            commented: None,
        });

        assert_eq!(
            show.unwrap(),
            json!({ "type": "show", "words": false, "picking": true, "commented": null })
        );
    }
}
