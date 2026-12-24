//! Quoting a file in its view: the lines picked by their numbers or the words selected, the Reply
//! button, the comment field beside them, and the numbers of the quotes.
//!
//! The components draw these elements, and the page's script (`SCRIPT`) picks, highlights and
//! places: a pointer dragged over thousands of lines draws none of them again.

use std::cell::Cell;
use std::path::{Path, PathBuf};
use std::rc::Rc;

use cockpit_app::state::docks::Dock;
use cockpit_app::state::file_quotes::{self, FileLine, LinePick, SELECTED_WORDS_SCRIPT};
use cockpit_app::state::quotes::{self, Passage, Quote, QuoteEditor};
use cockpit_app::state::{AppState, Drafts, Utf16Offset};
use cockpit_protocol::AgentId;
use dioxus::prelude::*;
use serde::{Deserialize, Serialize};

use crate::bridge::TAKES_ESCAPE_ATTRIBUTE;
use crate::connection::Cockpit;
use crate::ui::dialog_height;
use crate::ui::presence::{LEAVING, Shown, use_presence};
use crate::ui::quotes::{
    CommentField, FIELD_CLASS, FieldForm, NEW_FIELD, PIN_GROUP_CLASS, QuotePin, REPLY_KEY,
    REPLY_PLACE_CLASS, ReplyButton,
};

/// Waits for its settings, then for the quotes to mark, at each change. `false` ends it. It uses
/// `SELECTED_WORDS_SCRIPT`, which goes in front.
const SCRIPT: &str = include_str!("file_quotes.js");

/// How much of the text's width, in pixels, stays free beside the comment field. With less, the
/// field opens under the lines.
const TEXT_ROOM_PX: u16 = 260;

#[derive(Debug, Serialize)]
struct Settings {
    /// The element that scrolls the file.
    body_id: String,
    layer_id: String,
    text_room_px: u16,
    reply_key: &'static str,
    height_event: &'static str,
    takes_escape_attribute: &'static str,
    /// Selectors.
    reply_place: String,
    field: String,
    pin: String,
}

/// The lines of a quote, or of the passage being commented.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
struct PlacedMark {
    /// The `data-quote` of its number and of its field.
    id: String,
    first: u32,
    last: u32,
}

/// Reply on the file, or Ctrl+R.
#[derive(Debug, PartialEq, Eq, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum Reply {
    Lines {
        lines: Vec<FileLine>,
    },
    Words {
        first: u32,
        last: u32,
        start: Utf16Offset,
        end: Utf16Offset,
        text: String,
    },
}

impl Reply {
    fn passage(self, path: &Path) -> Option<Passage> {
        match self {
            Self::Lines { lines } => {
                let pick = LinePick::between(lines.first()?.number, lines.last()?.number);
                file_quotes::lines_passage(path, &lines, pick)
            }
            Self::Words {
                first,
                last,
                start,
                end,
                text,
            } => {
                let pick = LinePick::between(first, last);
                Some(file_quotes::words_passage(path, pick, (start, end), text))
            }
        }
    }
}

/// The comment field when it is on a passage of the file at `path` and `dock` is the one to show
/// it: a file can show in two docks at once, and the field in one.
fn field_in(
    state: &AppState,
    drafts: &Drafts,
    agent: AgentId,
    dock: Dock,
    path: &Path,
) -> Option<(QuoteEditor, Option<usize>)> {
    if file_quotes::field_dock(state, agent, path) != Some(dock) {
        return None;
    }
    let editing = quotes::numbered(drafts, agent)
        .into_iter()
        .find(|numbered| numbered.editing)?;
    if editing.passage.anchor.file()?.path != path {
        return None;
    }
    let number = editing.quote.map(|_| editing.number);
    Some((drafts.quote_editor.clone()?, number))
}

/// What quotes the file of `dock`, over the element `body` that scrolls it. `text` is the file's as
/// it is now.
#[component]
pub fn FileQuotes(
    agent: AgentId,
    dock: Dock,
    path: PathBuf,
    text: String,
    body: String,
) -> Element {
    let cockpit: Cockpit = use_context();
    let layer = format!("{body}-quotes");
    let lines = use_memo(use_reactive!(|text| file_quotes::text_lines(&text)));
    let shown = path.clone();
    let marks = file_quotes::marks(&cockpit.drafts.read(), agent, &shown, &lines.read());
    let placed: Vec<PlacedMark> = marks
        .iter()
        .map(|mark| PlacedMark {
            id: mark
                .quote
                .map_or_else(|| NEW_FIELD.to_owned(), |id| id.get().to_string()),
            first: mark.lines.first(),
            last: mark.lines.last(),
        })
        .collect();
    use_script(cockpit, agent, path, body, layer.clone(), placed);
    let field = field_in(
        &cockpit.state.read(),
        &cockpit.drafts.read(),
        agent,
        dock,
        &shown,
    );
    // A field that closes plays its exit, in its place.
    let field = use_presence(field);
    let drafts = cockpit.drafts.read();
    let quotes: Vec<(usize, Quote)> = drafts
        .draft(agent)
        .map(|draft| draft.quotes.as_slice())
        .unwrap_or_default()
        .iter()
        .enumerate()
        .filter(|(_, quote)| marks.iter().any(|mark| mark.quote == Some(quote.id)))
        .map(|(index, quote)| (quotes::number(index), quote.clone()))
        .collect();
    drop(drafts);
    rsx! {
        div { id: "{layer}", class: "quote-layer file-quote-layer",
            ReplyButton { id: None }
            for (number, quote) in quotes {
                QuotePin { key: "{quote.id.get()}", agent, number, quote, wide: false }
            }
            if let Some(Shown { value: (editor, number), leaving, .. }) = field {
                // Keyed by opening: a new opening mounts a new field, with the draft's text.
                CommentField { key: "{editor.opening}", editor, number, form: FieldForm::Card, leaving }
            }
        }
    }
}

/// Runs the script while the file shows, and keeps it told of the quotes to mark.
fn use_script(
    cockpit: Cockpit,
    agent: AgentId,
    path: PathBuf,
    body_id: String,
    layer_id: String,
    placed: Vec<PlacedMark>,
) {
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
    let settings = Settings {
        body_id,
        layer_id,
        text_room_px: TEXT_ROOM_PX,
        reply_key: REPLY_KEY,
        height_event: dialog_height::HEIGHT_EVENT,
        takes_escape_attribute: TAKES_ESCAPE_ATTRIBUTE,
        reply_place: format!(".{REPLY_PLACE_CLASS}"),
        field: format!(".{FIELD_CLASS}:not(.{LEAVING})"),
        pin: format!(".{PIN_GROUP_CLASS}"),
    };
    let started = Rc::clone(&script);
    use_effect(move || {
        let mut eval = document::eval(&format!("{SELECTED_WORDS_SCRIPT}{SCRIPT}"));
        if let Err(error) = eval.send(&settings) {
            tracing::warn!("cannot start the file's script: {error}");
        }
        started.set(Some(eval));
        let path = path.clone();
        spawn(async move {
            loop {
                match eval.recv::<Reply>().await {
                    Ok(reply) => {
                        if let Some(passage) = reply.passage(&path) {
                            cockpit.with_drafts(|_, drafts| quotes::start(drafts, agent, passage));
                        }
                    }
                    Err(document::EvalError::Serialization(error)) => {
                        tracing::warn!("cannot read a message of the file's script: {error}");
                    }
                    Err(_) => return,
                }
            }
        });
    });
    use_effect(use_reactive!(|placed| {
        if let Some(eval) = script.get()
            && let Err(error) = eval.send(placed)
        {
            tracing::warn!("cannot mark the file's quotes: {error}");
        }
    }));
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn a_reply_quotes_the_lines_or_the_words_the_script_sends() {
        let path = Path::new("src/tz.rs");
        let read = |value| serde_json::from_value::<Reply>(value).unwrap();
        let lines = read(json!({
            "type": "lines",
            "lines": [{ "number": 40, "text": "    let a = 1;" }, { "number": 41, "text": "    a" }],
        }));
        let words = read(json!({
            "type": "words", "first": 7, "last": 7, "start": 4, "end": 8, "text": "tide",
        }));

        let lines = lines.passage(path).unwrap();
        let words = words.passage(path).unwrap();

        assert_eq!(
            (&*lines.label(), &*lines.text),
            ("src/tz.rs:40-41", "let a = 1;\na")
        );
        assert_eq!((&*words.label(), &*words.text), ("src/tz.rs:7", "tide"));
        assert_eq!(
            read(json!({ "type": "lines", "lines": [] })).passage(path),
            None
        );
    }
}
