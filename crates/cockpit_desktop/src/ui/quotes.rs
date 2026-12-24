//! Quotes of the chat with your comments: the Reply button over a selection, the comment field,
//! each quote's number beside its passage, the notes in the strip on the chat's right, and the
//! quotes listed in the composer. Once sent, a quoted passage keeps an underline that tells what
//! you replied.
//!
//! The components draw these elements and the page's script (`SCRIPT`) places them: it measures
//! the passages, which only the page knows, and draws their highlights with the CSS Custom
//! Highlight API, which leaves the chat's own elements as Dioxus rendered them.

use cockpit_app::prefs::CommentPlacement;
use cockpit_app::state::field_palette::{self, Field, PaletteKey};
use cockpit_app::state::quotes::{
    self, EditorTarget, FileLines, Passage, Quote, QuoteAnchor, QuoteEditor, QuoteId,
};
use cockpit_app::state::{AppState, Drafts, actions, blocks_view};
use cockpit_protocol::AgentId;
use dioxus::prelude::*;
use serde::{Deserialize, Serialize};
use strum::{IntoStaticStr, VariantArray};

use crate::bridge::{self, COMPOSER_ID};
use crate::connection::Cockpit;
use crate::ui::blocks::{BLOCK_CARD_CLASS, BLOCKS_CLASS};
use crate::ui::chat_scroll::{CHAT_SCROLL_ID, ENTRY_CLASS, REVEALED_CLASS};
use crate::ui::dialog_height;
use crate::ui::icons::{Icon, IconKind};
use crate::ui::markdown::MARKDOWN_CLASS;
use crate::ui::palette::{FieldPalette, open_on_typed_word, palette_key_of, press_in_palette};
use crate::ui::presence::{LEAVING, Shown, use_presence};
use crate::ui::transcript::USER_BUBBLE_CLASS;
use crate::ui::voice::{FieldMic, FieldWords};
use crate::voice_desk::VoiceDesk;
use crate::voice_state::Destination;

/// The field where a comment is written.
pub const COMMENT_FIELD_ID: &str = "quote-comment";
/// Covers the chat area. The script places its children.
const LAYER_ID: &str = "quote-layer";
const REPLY_BUTTON_ID: &str = "quote-reply";
/// How far, in pixels, a click may move and still clear the selection, as a click on a
/// trackpad drifts a little.
const CLICK_SLOP_PX: u8 = 4;
/// The lines from a passage to its note, which the script draws.
const LINKS_ID: &str = "quote-links";
/// Holds the "You replied" card, which the script makes.
const REPLIED_HOST_ID: &str = "quote-replied";
/// With Ctrl, opens the comment field on the chat's selection.
pub const REPLY_KEY: &str = "r";
/// The title of what scrolls to a quote's passage.
const SHOW_PASSAGE: &str = "Show the passage";
/// The title of what opens a file at the lines of a quote.
const SHOW_IN_FILE: &str = "Show the lines in the file";
/// The `data-quote` of the comment field on a passage just selected, in place of a quote's id.
pub const NEW_FIELD: &str = "new";
pub const PIN_GROUP_CLASS: &str = "quote-pin-group";
/// Holds the Reply button, which the script places.
pub const REPLY_PLACE_CLASS: &str = "quote-reply-place";
const NOTE_CLASS: &str = "quote-note";
/// The line under the notes that counts the ones with no room, with their numbers.
const MORE_ID: &str = "quote-more";
const MORE_ITEM_CLASS: &str = "quote-more-item";
const MORE_COUNT_CLASS: &str = "quote-more-count";
/// A note on one line that shows in full.
const OPEN_NOTE: &str = "[data-open], :focus-within";
pub const FIELD_CLASS: &str = "quote-editor";
/// A comment's text that opens the field on a click, with the caret where the click fell.
const COMMENT_TEXT_CLASS: &str = "quote-comment";
/// Marks the comment field while a dictation runs into it: Enter there stops the dictation (the
/// page's key script sends it) and adds no quote.
const DICTATING_ATTRIBUTE: &str = "data-dictating";
/// The comment field's last row, the key hints or a dictation's words, whose height follows them.
const FIELD_FOOT_ID: &str = "quote-field-foot";
/// The place of the comment's "/" palette, under the field.
const PALETTE_SLOT_ID: &str = "quote-palette-slot";

/// How the comment field shows: as a note in the strip, or as a card under its passage.
#[derive(Debug, Clone, Copy, PartialEq, Eq, IntoStaticStr, VariantArray)]
#[strum(serialize_all = "snake_case")]
pub enum FieldForm {
    Note,
    Card,
}

/// The comment field, with the number of the quote it edits.
#[derive(Debug, Clone, PartialEq)]
struct FieldView {
    editor: QuoteEditor,
    number: Option<usize>,
    form: FieldForm,
}

/// Waits for its settings, then places the quotes' elements and draws their highlights. Message
/// and field names are serde's names for `Settings`, `QuoteCommand` and `QuoteMessage`.
const SCRIPT: &str = include_str!("quotes.js");

#[derive(Debug, Serialize)]
struct Settings {
    chat_scroll_id: &'static str,
    entry_class: &'static str,
    layer_id: &'static str,
    reply_button_id: &'static str,
    /// How far, in pixels, the pointer may move between a press and its release for a click that
    /// clears the selection.
    click_slop_px: u8,
    links_id: &'static str,
    replied_host_id: &'static str,
    comment_field_id: &'static str,
    /// Marks the comment field while a dictation runs into it: Enter there adds no quote.
    dictating_attribute: &'static str,
    /// What a part of the comment field sends once its height changed or started to.
    height_event: &'static str,
    revealed_class: &'static str,
    reply_key: &'static str,
    /// Marks the element that records a shortcut, whose keys the script leaves alone.
    records_keys_attribute: &'static str,
    /// How long a passage the chat scrolled to stays lit.
    flash_ms: u32,
    /// How long "You replied" waits for the pointer to come back before it goes.
    hide_ms: u32,
    you_replied: &'static str,
    show_message: &'static str,
    show_passage: &'static str,
    new_field: &'static str,
    pin_group_class: &'static str,
    note_class: &'static str,
    more_id: &'static str,
    more_item_class: &'static str,
    more_count_class: &'static str,
    /// Matches a note on one line that shows in full: opened by a click, or holding the focus.
    open_note: &'static str,
    /// Holds the copies of the notes the script measures at full size.
    measure_class: &'static str,
    /// Marks an opened note, which Esc folds, for the page's key script.
    takes_escape_attribute: &'static str,
    field_class: &'static str,
    comment_text_class: &'static str,
    leaving_class: &'static str,
    blocks_class: &'static str,
    block_card_class: &'static str,
    user_bubble_class: &'static str,
    markdown_class: &'static str,
    /// The field's form that shows in the strip.
    note_form: &'static str,
    /// The placement of a note that shows.
    beside: &'static str,
}

impl Settings {
    fn new() -> Self {
        Self {
            chat_scroll_id: CHAT_SCROLL_ID,
            entry_class: ENTRY_CLASS,
            layer_id: LAYER_ID,
            reply_button_id: REPLY_BUTTON_ID,
            click_slop_px: CLICK_SLOP_PX,
            links_id: LINKS_ID,
            replied_host_id: REPLIED_HOST_ID,
            comment_field_id: COMMENT_FIELD_ID,
            dictating_attribute: DICTATING_ATTRIBUTE,
            height_event: dialog_height::HEIGHT_EVENT,
            revealed_class: REVEALED_CLASS,
            reply_key: REPLY_KEY,
            records_keys_attribute: bridge::RECORDS_KEYS_ATTRIBUTE,
            flash_ms: 1200,
            hide_ms: 250,
            you_replied: "You replied",
            show_message: "Show your message",
            show_passage: SHOW_PASSAGE,
            new_field: NEW_FIELD,
            pin_group_class: PIN_GROUP_CLASS,
            note_class: NOTE_CLASS,
            more_id: MORE_ID,
            more_item_class: MORE_ITEM_CLASS,
            more_count_class: MORE_COUNT_CLASS,
            open_note: OPEN_NOTE,
            measure_class: "quote-measure",
            takes_escape_attribute: bridge::TAKES_ESCAPE_ATTRIBUTE,
            field_class: FIELD_CLASS,
            comment_text_class: COMMENT_TEXT_CLASS,
            leaving_class: LEAVING,
            blocks_class: BLOCKS_CLASS,
            block_card_class: BLOCK_CARD_CLASS,
            user_bubble_class: USER_BUBBLE_CLASS,
            markdown_class: MARKDOWN_CLASS,
            note_form: FieldForm::Note.into(),
            beside: CommentPlacement::Beside.into(),
        }
    }
}

/// What the app tells the script.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum QuoteCommand {
    Layout(Layout),
    /// Scrolls the chat to a quote's passage and lights it for a moment.
    Reveal {
        id: QuoteId,
    },
}

/// The shown agent's quotes and the passage being commented, which the script highlights and
/// places the elements of.
#[derive(Debug, Clone, PartialEq, Default, Serialize)]
struct Layout {
    agent: Option<AgentId>,
    quotes: Vec<PassagePlace>,
    editor: Option<EditorPlace>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
struct PassagePlace {
    id: QuoteId,
    anchor: QuoteAnchor,
    raw: String,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
struct EditorPlace {
    /// The quote whose comment the field changes; `None` for a passage just selected.
    quote: Option<QuoteId>,
    anchor: QuoteAnchor,
    raw: String,
}

#[derive(Debug, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum QuoteMessage {
    /// Reply on a selection, or Ctrl+R.
    Reply { agent: AgentId, passage: Passage },
}

/// The script, for the components that ask it to scroll.
#[derive(Clone, Copy)]
struct QuoteScript(document::Eval);

impl QuoteScript {
    fn reveal(self, id: QuoteId) {
        if let Err(error) = self.0.send(QuoteCommand::Reveal { id }) {
            tracing::warn!("cannot scroll to the quote: {error}");
        }
    }
}

/// Runs the script for the window's life, and keeps it told of the shown agent's quotes.
pub fn use_quotes(cockpit: Cockpit) {
    let script = use_hook(|| {
        let mut script = document::eval(SCRIPT);
        if let Err(error) = script.send(Settings::new()) {
            tracing::warn!("cannot start the quotes' script: {error}");
        }
        spawn(async move {
            loop {
                match script.recv::<QuoteMessage>().await {
                    Ok(message) => receive(cockpit, message),
                    Err(document::EvalError::Serialization(error)) => {
                        tracing::warn!("cannot read a message of the quotes' script: {error}");
                    }
                    Err(error) => {
                        tracing::warn!("the quotes' script stopped: {error}");
                        return;
                    }
                }
            }
        });
        script
    });
    use_context_provider(|| QuoteScript(script));
    let layout = use_memo(move || layout(&cockpit.state.read(), &cockpit.drafts.read()));
    use_effect(move || {
        if let Err(error) = script.send(QuoteCommand::Layout(layout())) {
            tracing::warn!("cannot update the quotes' script: {error}");
        }
    });
}

fn receive(cockpit: Cockpit, message: QuoteMessage) {
    match message {
        QuoteMessage::Reply { agent, passage } => {
            cockpit.with_drafts(|state, drafts| {
                if state.ui.selected == Some(agent) {
                    quotes::start(drafts, agent, passage);
                }
            });
        }
    }
}

fn layout(state: &AppState, drafts: &Drafts) -> Layout {
    let Some(agent) = state.ui.selected else {
        return Layout::default();
    };
    let quotes = drafts
        .draft(agent)
        .map(|draft| {
            draft
                .quotes
                .iter()
                .filter_map(|quote| {
                    Some(PassagePlace {
                        id: quote.id,
                        anchor: quote.passage.anchor.chat()?,
                        raw: quote.passage.raw.clone(),
                    })
                })
                .collect()
        })
        .unwrap_or_default();
    let editor = shown_editor(drafts, agent).and_then(|editor| {
        let (quote, passage) = match &editor.target {
            EditorTarget::New(passage) => (None, passage),
            EditorTarget::Existing(id) => (Some(*id), &find(drafts, agent, *id)?.passage),
        };
        Some(EditorPlace {
            quote,
            anchor: passage.anchor.chat()?,
            raw: passage.raw.clone(),
        })
    });
    Layout {
        agent: Some(agent),
        quotes,
        editor,
    }
}

fn shown_editor(drafts: &Drafts, agent: AgentId) -> Option<&QuoteEditor> {
    drafts
        .quote_editor
        .as_ref()
        .filter(|editor| editor.agent == agent)
}

fn find(drafts: &Drafts, agent: AgentId, id: QuoteId) -> Option<&Quote> {
    drafts
        .draft(agent)?
        .quotes
        .iter()
        .find(|quote| quote.id == id)
}

/// The comment field of the chat. One on a passage of a file shows in the file's view.
fn field_view(state: &AppState, drafts: &Drafts, agent: AgentId) -> Option<FieldView> {
    let editing = quotes::numbered(drafts, agent)
        .into_iter()
        .find(|numbered| numbered.editing)?;
    editing.passage.anchor.chat()?;
    let editor = shown_editor(drafts, agent)?.clone();
    let wide = chat_is_wide(state, agent);
    let (number, beside) = match &editor.target {
        EditorTarget::New(_) => (None, state.prefs.chat.comments == CommentPlacement::Beside),
        EditorTarget::Existing(id) => {
            let quotes = drafts
                .draft(agent)
                .map_or(&[][..], |draft| draft.quotes.as_slice());
            let index = quotes.iter().position(|quote| quote.id == *id);
            let beside = index
                .and_then(|index| quotes.get(index))
                .is_some_and(|quote| quote.placement == CommentPlacement::Beside);
            (index.map(quotes::number), beside)
        }
    };
    let form = if wide && beside {
        FieldForm::Note
    } else {
        FieldForm::Card
    };
    Some(FieldView {
        editor,
        number,
        form,
    })
}

/// Whether the chat has the strip on its right, where notes show: the blocks folded into badges
/// leave it no room.
pub fn chat_is_wide(state: &AppState, agent: AgentId) -> bool {
    !blocks_view::shows_badges(state, agent)
}

/// The elements the script places over the chat area.
#[component]
pub fn QuoteLayer() -> Element {
    let cockpit: Cockpit = use_context();
    let state = cockpit.state.read();
    let drafts = cockpit.drafts.read();
    let selected = state.ui.selected;
    let field_view = selected.and_then(|agent| field_view(&state, &drafts, agent));
    // A field that closes plays its exit, in its place.
    let field = use_presence(field_view);
    let Some(agent) = selected else {
        return rsx! {};
    };
    let wide = chat_is_wide(&state, agent);
    // The files' quotes show in their views, and count in the numbers.
    let quotes: Vec<(usize, Quote)> = drafts
        .draft(agent)
        .map(|draft| draft.quotes.as_slice())
        .unwrap_or_default()
        .iter()
        .enumerate()
        .filter(|(_, quote)| quote.passage.anchor.chat().is_some())
        .map(|(index, quote)| (quotes::number(index), quote.clone()))
        .collect();
    let editing = shown_editor(&drafts, agent).and_then(|editor| match editor.target {
        EditorTarget::Existing(id) => Some(id),
        EditorTarget::New(_) => None,
    });
    // Every note of a wide chat is drawn: a hidden one fades out rather than going at once.
    let notes: Vec<(usize, Quote)> = quotes
        .iter()
        .filter(|(_, quote)| wide && editing != Some(quote.id))
        .cloned()
        .collect();
    rsx! {
        div { id: LAYER_ID, class: "quote-layer",
            svg { id: LINKS_ID, class: "quote-links", "aria-hidden": "true" }
            ReplyButton { id: Some(REPLY_BUTTON_ID) }
            for (number, quote) in quotes {
                QuotePin { key: "{quote.id.get()}", agent, number, quote, wide }
            }
            if !notes.is_empty() {
                div { id: MORE_ID, class: "quote-more",
                    span { class: MORE_COUNT_CLASS }
                    span { class: "spacer" }
                    for (number, id, quote) in notes.iter().map(|(number, quote)| (*number, quote.id, quote.clone())) {
                        div { key: "{id.get()}", class: MORE_ITEM_CLASS, "data-quote": "{id.get()}",
                            button { class: "quote-pin", aria_label: "Quote {number}", "{number}" }
                            div { class: "popover quote-pin-card",
                                QuoteCard { agent, number, quote, wide }
                            }
                        }
                    }
                }
            }
            for (number, quote) in notes {
                QuoteNote { key: "{quote.id.get()}", agent, number, quote }
            }
            // A switch draws the other agent at once: the field of the agent that left goes with it.
            if let Some(Shown { value: FieldView { editor, number, form }, leaving, .. }) = field
                && editor.agent == agent
            {
                // Keyed by opening: a new opening mounts a new field, with the draft's text.
                CommentField { key: "{editor.opening}", editor, number, form, leaving }
            }
            div { id: REPLIED_HOST_ID, class: "quote-replied-host" }
        }
    }
}

/// The button over a selection, which its layer's script places and handles.
#[component]
pub fn ReplyButton(id: Option<&'static str>) -> Element {
    rsx! {
        div { id, class: REPLY_PLACE_CLASS,
            button {
                class: "popover quote-reply",
                tabindex: "-1",
                title: "Reply to the selection (Ctrl+R)",
                Icon { kind: IconKind::Reply, size: 14 }
                span { "Reply" }
                span { class: "key-hint", "Ctrl+R" }
            }
        }
    }
}

/// A quote's number beside its passage. While its note does not show, hovering or focusing it
/// shows the passage and the comment.
#[component]
pub fn QuotePin(agent: AgentId, number: usize, quote: Quote, wide: bool) -> Element {
    let id = quote.id;
    let comment = quote.comment.clone();
    let label = if comment.is_empty() {
        format!("Quote {number}, no comment")
    } else {
        format!("Quote {number}: {comment}")
    };
    rsx! {
        div { class: PIN_GROUP_CLASS, "data-quote": "{id.get()}",
            button { class: "quote-pin", aria_label: "{label}", "{number}" }
            div { class: "popover quote-pin-card",
                QuoteCard { agent, number, quote, wide }
            }
        }
    }
}

/// The card of a quote whose note does not show: its number and its buttons, its passage and its
/// comment.
#[component]
fn QuoteCard(agent: AgentId, number: usize, quote: Quote, wide: bool) -> Element {
    let cockpit: Cockpit = use_context();
    let id = quote.id;
    rsx! {
        div { class: "quote-note-head",
            span { class: "quote-number", "{number}" }
            span { class: "quote-note-state", "Not sent yet" }
            span { class: "spacer" }
            // A comment set to show beside the text that has no room there shows here.
            if wide && quote.placement == CommentPlacement::Hidden {
                button {
                    class: "icon-button tiny",
                    title: "Show beside the text",
                    aria_label: "Show the comment beside the text",
                    onclick: move |_| cockpit.with_drafts(|_, drafts| quotes::set_placement(drafts, agent, id, CommentPlacement::Beside)),
                    Icon { kind: IconKind::Eye, size: 13 }
                }
            }
            EditButton { agent, id }
            RemoveButton { agent, id }
        }
        p { class: "quote-passage", {quote.passage.label()} }
        CommentText { agent, id, comment: quote.comment }
    }
}

/// A quote's comment in the strip beside its passage.
#[component]
fn QuoteNote(agent: AgentId, number: usize, quote: Quote) -> Element {
    let cockpit: Cockpit = use_context();
    let id = quote.id;
    let placement: &'static str = quote.placement.into();
    rsx! {
        div {
            class: NOTE_CLASS,
            "data-quote": "{id.get()}",
            "data-placement": placement,
            div { class: "quote-note-head",
                span { class: "quote-number", "{number}" }
                span { class: "quote-note-state", "Not sent yet" }
                span { class: "spacer" }
                EditButton { agent, id }
                button {
                    class: "icon-button tiny",
                    title: "Hide: keep the number only",
                    aria_label: "Hide the comment, keep the number only",
                    onclick: move |_| cockpit.with_drafts(|_, drafts| quotes::set_placement(drafts, agent, id, CommentPlacement::Hidden)),
                    Icon { kind: IconKind::EyeOff, size: 13 }
                }
                RemoveButton { agent, id }
            }
            p { class: "quote-passage", "{quote.passage.text}" }
            CommentText { agent, id, comment: quote.comment }
        }
    }
}

/// A quote's comment, which a click, Enter or Space opens in the comment field, in its place.
#[component]
fn CommentText(agent: AgentId, id: QuoteId, comment: String) -> Element {
    let cockpit: Cockpit = use_context();
    let edit = move || cockpit.with_drafts(|_, drafts| quotes::edit(drafts, agent, id));
    let empty = comment.is_empty();
    rsx! {
        p {
            class: "{COMMENT_TEXT_CLASS}",
            class: if empty { "dim" },
            role: "button",
            tabindex: "0",
            title: "Edit the comment",
            "data-quote": "{id.get()}",
            onclick: move |_| edit(),
            onkeydown: move |event: KeyboardEvent| {
                if event.key() == Key::Enter || event.key() == Key::Character(" ".to_owned()) {
                    event.prevent_default();
                    edit();
                }
            },
            if empty {
                "No comment"
            } else {
                "{comment}"
            }
        }
    }
}

/// Opens the file of a quote at its lines.
fn show_in_file(cockpit: Cockpit, agent: AgentId, lines: FileLines) {
    cockpit.update(|state| actions::open_file(state, agent, lines.path, Some(lines.first)));
}

/// `file`: the file to open first, for a quote whose file may not show.
#[component]
fn EditButton(agent: AgentId, id: QuoteId, file: Option<FileLines>) -> Element {
    let cockpit: Cockpit = use_context();
    rsx! {
        button {
            class: "icon-button tiny",
            title: "Edit the comment",
            aria_label: "Edit the comment",
            onclick: move |_| {
                if let Some(lines) = file.clone() {
                    show_in_file(cockpit, agent, lines);
                }
                cockpit.with_drafts(|_, drafts| quotes::edit(drafts, agent, id));
            },
            Icon { kind: IconKind::Pencil, size: 13 }
        }
    }
}

#[component]
fn RemoveButton(agent: AgentId, id: QuoteId) -> Element {
    let cockpit: Cockpit = use_context();
    rsx! {
        button {
            class: "icon-button tiny",
            title: "Remove the quote",
            aria_label: "Remove the quote",
            onclick: move |_| cockpit.with_drafts(|_, drafts| quotes::remove(drafts, agent, id)),
            Icon { kind: IconKind::Close, size: 13 }
        }
    }
}

/// The comment field's keys. While its "/" palette is open, the keys move in it, Enter and Tab
/// insert its command, and Esc closes it alone. Otherwise, or with no command to pick, Enter saves
/// the comment. During a dictation, the page's script takes Enter.
fn comment_key(cockpit: Cockpit, event: &KeyboardEvent) {
    let Some(key) = palette_key_of(event) else {
        return;
    };
    if event.is_composing() {
        return;
    }
    if key == PaletteKey::Enter {
        event.prevent_default();
        if event.is_auto_repeating() {
            return;
        }
        open_on_typed_word(cockpit, Field::Comment);
    }
    if field_palette::open(&cockpit.drafts.peek(), Field::Comment).is_none() {
        if key == PaletteKey::Enter {
            save_comment(cockpit);
        }
        return;
    }
    event.prevent_default();
    if press_in_palette(cockpit, Field::Comment, key, COMMENT_FIELD_ID) {
        save_comment(cockpit);
    }
}

/// Adds the quote, or saves the comment, and gives the focus back to the composer.
fn save_comment(cockpit: Cockpit) {
    cockpit.with_drafts(|state, drafts| quotes::commit(drafts, state.prefs.chat.comments));
    bridge::focus_field(COMPOSER_ID);
}

/// The comment field: a note in the strip, or a card under the passage. Enter adds the quote or
/// saves the comment, and Esc closes it. While a dictation runs into it, its words show under it
/// in the place of the key hints, and Enter and Esc stop and cancel the dictation first.
#[component]
pub fn CommentField(
    editor: QuoteEditor,
    number: Option<usize>,
    form: FieldForm,
    leaving: bool,
) -> Element {
    let cockpit: Cockpit = use_context();
    let voice: VoiceDesk = use_context();
    let agent = editor.agent;
    let opening = editor.opening;
    // A memo: the words change twice a second, and only the row under the field shows them.
    let dictating = use_memo(move || voice.state.read().writes_comment(opening))();
    let hints = use_presence((!dictating).then_some(()));
    let (quote, passage, hint) = match &editor.target {
        EditorTarget::New(passage) => (NEW_FIELD.to_owned(), Some(passage.label()), "adds it"),
        EditorTarget::Existing(id) => (id.get().to_string(), None, "saves it"),
    };
    let state = if number.is_some() {
        "Edit the comment"
    } else {
        "New"
    };
    let class = if leaving {
        format!("popover {FIELD_CLASS} {LEAVING}")
    } else {
        format!("popover {FIELD_CLASS}")
    };
    let form: &'static str = form.into();
    let palette_open = editor.palette.is_some();
    rsx! {
        div {
            class,
            inert: leaving.then_some(true),
            "data-quote": "{quote}",
            "data-form": form,
            div { class: "quote-note-head",
                if let Some(number) = number {
                    span { class: "quote-number", "{number}" }
                } else {
                    span { class: "quote-number new" }
                }
                span { class: "quote-note-state", "{state}" }
                span { class: "spacer" }
                FieldMic { to: Destination::Comment { agent, opening } }
                button {
                    class: "icon-button tiny",
                    title: "Cancel (Esc)",
                    aria_label: "Cancel the comment",
                    onclick: move |_| {
                        cockpit.with_drafts(|_, drafts| quotes::cancel(drafts, Some(agent)));
                    },
                    Icon { kind: IconKind::Close, size: 13 }
                }
            }
            if let Some(passage) = passage {
                p { class: "quote-passage", "{passage}" }
            }
            textarea {
                // The field that leaves gives its id to the next one.
                id: (!leaving).then_some(COMMENT_FIELD_ID),
                class: "quote-field",
                rows: "2",
                aria_label: "Your comment on the quote",
                placeholder: "Your comment",
                initial_value: "{editor.text}",
                "data-dictating": dictating.then_some(""),
                oninput: move |event: FormEvent| cockpit.with_drafts(|_, drafts| quotes::type_comment(drafts, event.value())),
                onkeydown: move |event: KeyboardEvent| comment_key(cockpit, &event),
                onblur: move |_| cockpit.with_drafts(|_, drafts| field_palette::close(drafts, Field::Comment)),
            }
            // Always there, so that the card's height follows the palette as it opens and closes.
            div {
                id: (!leaving).then_some(PALETTE_SLOT_ID),
                class: "quote-palette-slot",
                onmounted: move |_| dialog_height::follow_content(PALETTE_SLOT_ID),
                if palette_open && !leaving {
                    FieldPalette { field: Field::Comment }
                }
            }
            div {
                id: (!leaving).then_some(FIELD_FOOT_ID),
                class: "quote-field-foot",
                onmounted: move |_| dialog_height::follow_content(FIELD_FOOT_ID),
                // The hints and the words share one place while they swap.
                div { class: "quote-field-foot-body",
                    if let Some(hints) = hints {
                        span {
                            // The hints of a field just opened take no entrance of their own.
                            class: match (hints.leaving, hints.opening > 1) {
                                (true, _) => "quote-hint leaving",
                                (false, true) => "quote-hint returning",
                                (false, false) => "quote-hint",
                            },
                            kbd { "Enter" }
                            " {hint} · "
                            kbd { "Esc" }
                            " cancels"
                        }
                    }
                    FieldWords { to: Destination::Comment { agent, opening } }
                }
            }
        }
    }
}

/// The quotes the message will carry, one line each, above the composer's text.
#[component]
pub fn QuoteRows(agent: AgentId, quotes: Vec<Quote>, wide: bool) -> Element {
    let cockpit: Cockpit = use_context();
    let script: QuoteScript = use_context();
    rsx! {
        div { class: "quote-rows", role: "list", aria_label: "Quotes sent with the message",
            for (index, quote) in quotes.into_iter().enumerate() {
                {
                    let id = quote.id;
                    let shown = quote.placement == CommentPlacement::Beside;
                    let other = if shown { CommentPlacement::Hidden } else { CommentPlacement::Beside };
                    let number = quotes::number(index);
                    let file = quote.passage.anchor.file().cloned();
                    let in_file = file.is_some();
                    let opened = file.clone();
                    let title = if in_file { SHOW_IN_FILE } else { SHOW_PASSAGE };
                    rsx! {
                        div { key: "{id.get()}", class: "quote-row", role: "listitem",
                            button {
                                class: "quote-row-main",
                                title,
                                onclick: move |_| match opened.clone() {
                                    Some(lines) => show_in_file(cockpit, agent, lines),
                                    None => script.reveal(id),
                                },
                                span { class: "quote-number", "{number}" }
                                span { class: "quote-row-passage", "{quote.passage.label()}" }
                                span { class: "quote-row-comment", "{quote.comment}" }
                            }
                            if wide && !in_file {
                                button {
                                    class: if shown { "icon-button tiny" } else { "icon-button tiny off" },
                                    title: if shown { "Hide the note: keep the number only" } else { "Show the note beside the text" },
                                    aria_label: if shown { "Hide the note" } else { "Show the note beside the text" },
                                    aria_pressed: shown,
                                    onclick: move |_| cockpit.with_drafts(|_, drafts| quotes::set_placement(drafts, agent, id, other)),
                                    Icon { kind: if shown { IconKind::Eye } else { IconKind::EyeOff }, size: 13 }
                                }
                            }
                            // The field of a file's quote opens in the file.
                            EditButton { agent, id, file }
                            RemoveButton { agent, id }
                        }
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use cockpit_app::state::quotes::{QuoteAnchor, QuotePlace};
    use cockpit_app::state::{Utf16Offset, state_with, summary};
    use cockpit_protocol::{AgentStatus, ItemId};

    use super::*;

    fn passage(item: u32, text: &str) -> Passage {
        Passage {
            anchor: QuotePlace::Chat(QuoteAnchor {
                item: ItemId::new(item),
                start: Utf16Offset::new(4),
                end: Utf16Offset::new(4 + text.len()),
            }),
            raw: text.to_owned(),
            text: text.to_owned(),
            code: false,
        }
    }

    /// The script reads these words from the field's `data-form`.
    #[test]
    fn the_field_forms_are_pinned() {
        let words: Vec<&str> = FieldForm::VARIANTS
            .iter()
            .map(|&form| form.into())
            .collect();

        assert_eq!(words, ["note", "card"]);
    }

    /// The script reads each setting by its serde name, and a name it reads that the app does not
    /// send is `undefined` there, with no error.
    #[test]
    fn the_script_reads_the_settings_the_app_sends() {
        let sent: BTreeSet<String> = serde_json::to_value(Settings::new())
            .unwrap()
            .as_object()
            .unwrap()
            .keys()
            .cloned()
            .collect();
        let read: BTreeSet<String> = SCRIPT
            .split("settings.")
            .skip(1)
            .map(|rest| {
                rest.chars()
                    .take_while(|character| character.is_ascii_alphanumeric() || *character == '_')
                    .collect()
            })
            .collect();

        assert_eq!(read, sent);
    }

    #[test]
    fn the_script_sees_the_shown_agents_quotes_and_its_field_alone() {
        let shown = AgentId::new(1);
        let other = AgentId::new(2);
        let mut state = state_with(vec![
            summary(1, AgentStatus::Idle),
            summary(2, AgentStatus::Idle),
        ]);
        state.ui.selected = Some(shown);
        let mut drafts = Drafts::default();
        quotes::start(&mut drafts, shown, passage(3, "kept"));
        quotes::commit(&mut drafts, CommentPlacement::Beside);
        let id = drafts.draft(shown).map(|draft| draft.quotes[0].id);
        quotes::start(&mut drafts, other, passage(9, "elsewhere"));

        let other_field = layout(&state, &drafts);
        if let Some(id) = id {
            quotes::edit(&mut drafts, shown, id);
        }
        let editing = layout(&state, &drafts);

        assert_eq!(other_field.agent, Some(shown));
        assert_eq!(other_field.quotes.len(), 1);
        assert_eq!(other_field.quotes[0].raw, "kept");
        assert_eq!(other_field.editor, None);
        assert_eq!(
            editing.editor,
            Some(EditorPlace {
                quote: id,
                anchor: passage(3, "kept").anchor.chat().unwrap(),
                raw: "kept".to_owned(),
            })
        );
    }
}
