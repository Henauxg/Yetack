//! The page's script. A key's default action (typing a letter, a new line on Enter) can be
//! prevented only in the page, so the script decides which key presses to take, from the mode
//! Rust sends it, and passes them on with the window's focus and pasted images.

use cockpit_app::keymap::{Command, Reach};
use cockpit_app::render;
use cockpit_app::state::field_palette::Field as PaletteField;
use cockpit_app::state::folder_field::FieldOwner;
use cockpit_app::state::pages::{KEY_SEPARATOR, MAP_PAGE_PREFIX, PageKey};
use cockpit_app::state::prompt_box::PromptField;
use cockpit_app::state::sidebar_keys::{self, SidebarItem};
use cockpit_app::state::{
    ANSWER_KEYS, AppState, KeyPress, PAGE_RELOAD_KEY, PaletteOrigin, Popover, Travel, Utf16Offset,
    WaitingKind, actions, agent_map, answer_letters, escape_under_cover, find, handle_key,
    profiles,
};
use cockpit_protocol::{AgentId, Base64, Image, ItemBody};
use dioxus::dioxus_core::{queue_effect, spawn_forever};
use dioxus::prelude::*;
use serde::{Deserialize, Serialize};

use crate::connection::Cockpit;
use crate::desktop_state::DesktopState;
use crate::ui::{
    COMMENT_FIELD_ID, FILE_VIEW_ATTRIBUTE, FILES_PANE_ID, FIND_FIELD_IDS, PromptTarget,
    add_prompt_image, dictating_prompt_shown, focus_after_find, pasted_into, sidebar_item_id,
};
use crate::voice_desk::{VoiceCommand, VoiceDesk};
use crate::voice_state::{Destination, Field, VoicePhase, VoiceState, dictation_target};

/// The composer's text area, whose keys the script treats apart.
pub const COMPOSER_ID: &str = "composer";

/// The new agent page's folder field.
pub const FOLDER_FIELD_ID: &str = "new-agent-folder";

/// A task page's folder field, before its page's key ([`page_element_id`]).
pub const TASK_FOLDER_ID: &str = "task-folder";

/// The folder field of the page that moves or forks a conversation.
pub const MOVE_FOLDER_ID: &str = "move-folder";

/// The terminal folder dialog's field.
pub const TERMINAL_FOLDER_ID: &str = "terminal-folder";

/// The id of the folder field of `owner`'s form.
pub fn folder_field_id(owner: FieldOwner) -> String {
    match owner {
        FieldOwner::NewAgent => FOLDER_FIELD_ID.to_owned(),
        FieldOwner::Task(tab) => page_element_id(TASK_FOLDER_ID, PageKey::Task(tab)),
        FieldOwner::Relocate(_) => MOVE_FOLDER_ID.to_owned(),
        FieldOwner::TerminalFolder => TERMINAL_FOLDER_ID.to_owned(),
    }
}

/// The id of the element `base` of `page`, for a page that can show twice at once: two task pages
/// or two images, one in each dock.
pub fn page_element_id(base: &str, page: PageKey) -> String {
    let word = page.to_page().replace(KEY_SEPARATOR, "-");
    format!("{base}-{word}")
}

/// On a field where Backspace at the end of the text goes up a folder.
pub const PATH_FIELD_ATTRIBUTE: &str = "data-path-field";

/// On a page of a dock, its key (`PageKey::to_page`): a key or a paste there goes to the page.
pub const PAGE_ATTRIBUTE: &str = "data-page";

/// The "Open file" dialog's path field.
pub const OPEN_FILE_FIELD_ID: &str = "open-file-path";

/// Marks the element that records a new shortcut: the script leaves its keys to it.
pub const RECORDS_KEYS_ATTRIBUTE: &str = "data-records-keys";

/// Marks a menu that takes its own keys: a pop-out window's page script leaves them to it, but Esc.
pub const OWN_KEYS_ATTRIBUTE: &str = "data-own-keys";

/// Marks an element that Esc closes by itself, such as an opened quote note: while one is on the
/// page, the script leaves Esc to it, so that Esc closes nothing else and never stops an agent.
pub const TAKES_ESCAPE_ATTRIBUTE: &str = "data-takes-escape";

/// On a page's prompt with a "/" palette: the script sends its text with the caret, and its page.
pub const PROMPT_ATTRIBUTE: &str = "data-prompt";

/// On a page's prompt that takes dictation: the talk key dictates there.
pub const DICTATES_ATTRIBUTE: &str = "data-dictates";

/// The hidden file input the composer's attach button opens.
pub const ATTACH_INPUT_ID: &str = "attach-input";

/// The filter field of the palette the slash button opens.
pub const PALETTE_FILTER_ID: &str = "palette-filter";

/// The palette's highlighted entry, kept in view as the keys move it.
pub const HIGHLIGHTED_ENTRY_ID: &str = "palette-highlighted";

/// The class of the row the keys move to in a list.
pub const HIGHLIGHTED_CLASS: &str = "highlighted";

/// The field that replaces the agent's title in the header while it is renamed.
pub const HEADER_TITLE_FIELD_ID: &str = "agent-title-field";

/// The field that replaces an agent's title in its sidebar row while it is renamed.
pub const ROW_TITLE_FIELD_ID: &str = "row-title-field";

/// A pause in typing this long ends an undo step, as in common text editors.
const UNDO_PAUSE_MS: u32 = 500;

/// The undo steps a text field keeps, and as many redo steps.
const UNDO_STEPS: u16 = 200;

/// Ctrl+F looks for a selection of at most a line: a longer one need not cross to the app whole.
const MAX_SELECTION: usize = 1_000;

/// What a note calls an image pasted into the window.
pub const PASTED_IMAGE: &str = "The pasted image";

/// Waits for its settings, then passes on events. Message and field names are serde's names for
/// `BridgeMessage`, `KeyPress`, `KeyTarget` and `KeyMode`.
const SCRIPT: &str = include_str!("bridge.js");

/// Copies the text it receives, with the older API as a fallback where the clipboard API is
/// refused.
const COPY_SCRIPT: &str = include_str!("bridge_copy.js");

/// Puts the text it receives in a text field, caret at the end. The field may not be on the page
/// yet, as the composer when the agent was just selected: it then waits a few frames for it.
const FIELD_TEXT_SCRIPT: &str = include_str!("bridge_field_text.js");

/// Gives the focus to the field whose id it receives.
const FOCUS_SCRIPT: &str = r#"
const field_id = await dioxus.recv();
document.getElementById(field_id)?.focus();
"#;

/// Scrolls the element whose id it receives into view, and plays the chat's reveal on it again.
const REVEAL_ELEMENT_SCRIPT: &str = include_str!("bridge_reveal_element.js");

const FOCUS_SELECTOR_SCRIPT: &str = r#"
const selector = await dioxus.recv();
document.querySelector(selector)?.focus();
"#;

/// Gives the focus back to the element whose id it receives when it lost it, at each of the next 10
/// frames, about 160 ms.
const KEEP_FOCUS_SCRIPT: &str = include_str!("bridge_keep_focus.js");

/// Gives the focus to the element whose id it receives when the focus is in an inert part of it,
/// once the page shows the render.
const FOCUS_OUT_OF_INERT_SCRIPT: &str = include_str!("bridge_focus_out_of_inert.js");

/// Gives the focus to a field when the focus is in what a selector finds, or on nothing.
const FOCUS_FROM_SCRIPT: &str = include_str!("bridge_focus_from.js");

/// Gives the focus to the field whose id it receives, the caret at the end of its text.
const FOCUS_AT_END_SCRIPT: &str = include_str!("bridge_focus_at_end.js");

/// Gives the focus to the field whose id it receives, the caret at the end of its text. A field
/// that has the focus keeps its caret.
const FOCUS_KEEPING_CARET_SCRIPT: &str = include_str!("bridge_focus_keeping_caret.js");

/// Focuses the field whose id it receives, and types the text it receives next at its end, as a
/// key press would: its `input` event reaches the app as typing does, so keys typed after it come
/// after it.
const TYPE_AT_END_SCRIPT: &str = include_str!("bridge_type_at_end.js");

/// Types the text it receives at the caret of the field whose id it receives, as one step of its
/// undo history, with a space on each side where a word touches it. It gives the field the focus
/// when told to.
#[cfg(feature = "voice")]
const INSERT_AT_CARET_SCRIPT: &str = include_str!("bridge_insert_at_caret.js");

/// Gives the focus to the field whose id it receives, its text selected.
const SELECT_SCRIPT: &str = r#"
const field_id = await dioxus.recv();
const field = document.getElementById(field_id);
field?.focus();
field?.select();
"#;

/// Clicks the element whose id it receives.
const CLICK_SCRIPT: &str = r#"
const element_id = await dioxus.recv();
document.getElementById(element_id)?.click();
"#;

/// Scrolls the element whose id it receives into view, as little as needed.
const REVEAL_SCRIPT: &str = r#"
const element_id = await dioxus.recv();
document.getElementById(element_id)?.scrollIntoView({ block: "nearest" });
"#;

/// The same, in a smooth motion.
const REVEAL_SMOOTHLY_SCRIPT: &str = r#"
const element_id = await dioxus.recv();
document.getElementById(element_id)?.scrollIntoView({ block: "nearest", behavior: "smooth" });
"#;

/// Brings a tab into view along the row that scrolls it, and moves nothing else: a dock that
/// opens with the tab can hold it below the window for a frame, where `scrollIntoView` would scroll
/// the whole window.
const REVEAL_TAB_SCRIPT: &str = include_str!("bridge_reveal_tab.js");

/// Keeps a menu opened at the pointer and its submenus inside the window, in the window it runs in.
const MENU_FIT_SCRIPT: &str = include_str!("bridge_menu_fit.js");

/// Answers whether the window has the focus. It runs after the blur that asks, so it sees the
/// window's own loss of focus when that caused the blur.
const WINDOW_FOCUSED_SCRIPT: &str = "return document.hasFocus();";

/// Brings into view the row the selector it receives finds, in the page of the docks that has the
/// focus first: each dock may show a page with a list. Only the list that scrolls the row moves:
/// `scrollIntoView` would also scroll the whole window sideways when the row is wider than its dock.
const SCROLL_TO_HIGHLIGHTED_SCRIPT: &str = include_str!("bridge_scroll_to_highlighted.js");

/// Gives the focus to the element whose id it receives, or with no id, to the element the last
/// menu took it from. An element gone or inert keeps nothing.
const FOCUS_BACK_SCRIPT: &str = r#"
const { menu_focus_key, element_id } = await dioxus.recv();
const element = element_id === null ? window[menu_focus_key] : document.getElementById(element_id);
if (element instanceof HTMLElement && element.isConnected && element.closest("[inert]") === null) {
  element.focus({ preventScroll: true });
}
"#;

/// The page's global that keeps the element a menu took the focus from.
const MENU_FOCUS_KEY: &str = "cockpitFocusBeforeMenu";

#[derive(Debug, Serialize)]
struct FocusBack {
    menu_focus_key: &'static str,
    element_id: Option<&'static str>,
}

/// A list whose highlighted row the keys keep in view.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HighlightedList {
    /// A list in a modal dialog or in a page of a dock.
    DialogOrPage,
    FilesPane,
}

impl HighlightedList {
    /// Finds the list's highlighted row on the page.
    fn selector(self) -> String {
        match self {
            Self::DialogOrPage => {
                format!(".dialog .{HIGHLIGHTED_CLASS}, .page-form .{HIGHLIGHTED_CLASS}")
            }
            Self::FilesPane => format!("#{FILES_PANE_ID} .{HIGHLIGHTED_CLASS}"),
        }
    }
}

#[derive(Debug, Serialize)]
struct FieldText<'id> {
    field_id: &'id str,
    text: String,
    /// `None` puts the caret at the end.
    caret: Option<Utf16Offset>,
}

#[derive(Debug, Serialize)]
struct Settings {
    composer_id: &'static str,
    /// A quote's comment field, where the talk key dictates too.
    comment_field_id: &'static str,
    /// On a page's prompt whose text goes to the app with the caret, as the composer's does, for
    /// its "/" palette.
    prompt_attribute: &'static str,
    /// On a page's prompt where the talk key dictates.
    dictates_attribute: &'static str,
    /// On the fields where Backspace at the end of the text goes up a folder.
    path_field_attribute: &'static str,
    /// On a page of a dock, its key.
    page_attribute: &'static str,
    /// How the agent map's page key starts.
    map_page_prefix: &'static str,
    /// The fields where F2 moves the title edit to the other place.
    title_field_ids: [&'static str; 2],
    /// A pause in typing this long, in milliseconds, ends an undo step.
    undo_pause_ms: u32,
    /// The undo steps a field keeps.
    undo_steps: u16,
    /// The keys the agent map takes.
    map_keys: [&'static str; 5],
    /// The keys a sidebar row or machine header takes.
    sidebar_keys: [&'static str; 4],
    /// The letters that answer an approval or a plan.
    answer_keys: [&'static str; 2],
    /// The key that would reload the page.
    page_reload_key: &'static str,
    records_keys_attribute: &'static str,
    takes_escape_attribute: &'static str,
    /// The page's global that keeps the element a menu took the focus from.
    menu_focus_key: &'static str,
    /// Keys pressed in a file view open and close its find.
    file_view_attribute: &'static str,
    /// Over it and over the file view, the mouse's back and forward buttons move through the
    /// file view's history.
    files_pane_id: &'static str,
    /// The most UTF-16 units of the selection a shortcut takes with it.
    max_selection: usize,
    /// The finds' fields, where Esc closes the find.
    find_field_ids: [&'static str; 2],
}

/// A command's shortcut, and where the script takes it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
struct Binding {
    ctrl: bool,
    alt: bool,
    shift: bool,
    key: String,
    reach: Reach,
}

/// Which keys the script takes, beyond Esc and the composer's Enter: the commands' shortcuts, and
/// the plain keys of the open card, palette or map.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
struct KeyMode {
    /// Of Y and N, those the approval or the plan that waits last takes. The composer types the
    /// others.
    answer_letters: Vec<&'static str>,
    /// 1 to 9 answer a question: one of a card that has options.
    answer_numbers: bool,
    /// Enter answers a question.
    answer_enter: bool,
    /// Left and Right show another question of a card with several.
    question_tabs: bool,
    /// Up, Down, Enter and Tab move in the command palette opened by typing `/`. The one the
    /// slash button opens takes them in its own filter field.
    palette: bool,
    dialog: bool,
    /// The maps' pages, by `data-page`, where Y and N answer the selected subagent's approval or
    /// plan rather than the agent's card.
    map_answers: Vec<String>,
    /// Enter, outside text fields, presses the sign-in card's "Send the message again".
    send_again: bool,
    bindings: Vec<Binding>,
    /// The talk key, while it can start a dictation or stop the one that runs. The script sends
    /// its press and its release itself.
    talk: Option<Binding>,
    /// A dictation runs: Esc stops it first.
    dictating: bool,
    /// The field on screen a dictation runs into, where Enter stops it rather than send the
    /// message or add the quote.
    enter_stops: Option<Field>,
}

/// The agent maps whose selected subagent waits for an approval or a plan. Each map has its own
/// selection: a map in a pop-out window may be another agent's.
fn map_answers(state: &AppState) -> Vec<String> {
    state
        .ui
        .pages
        .iter()
        .filter(|open| {
            let PageKey::AgentMap(agent) = open.key else {
                return false;
            };
            matches!(
                agent_map::waiting_in(state, agent).map(|waiting| waiting.kind),
                Some(WaitingKind::Approval | WaitingKind::Plan)
            )
        })
        .map(|open| open.key.to_page())
        .collect()
}

impl KeyMode {
    fn new(state: &AppState, desktop: &DesktopState, voice: &VoiceState) -> Self {
        let map_answers = map_answers(state);
        let waiting = state
            .selected()
            .and_then(|entry| entry.transcript.waiting());
        let asked = waiting
            .as_ref()
            .and_then(|waiting| state.selected()?.transcript.get(waiting.item))
            .and_then(|item| match &item.body {
                ItemBody::Question(question) => Some(question.questions.as_slice()),
                _ => None,
            })
            .unwrap_or_default();
        let question_tabs = asked.len() > 1;
        let answer_numbers = asked.iter().any(|asked| !asked.options.is_empty());
        let answer_letters = waiting.as_ref().map(answer_letters).unwrap_or_default();
        let waiting = waiting.map(|waiting| waiting.kind);
        let writing = voice.writing().is_some();
        // The last words of a dictation a dialog stopped land whatever Esc does: Esc goes to the
        // dialog.
        let dictating =
            writing && !matches!(voice.phase, VoicePhase::Finishing { covered: true, .. });
        let talks = voice.available()
            && desktop.prefs.voice.enabled
            && (writing || dictation_target(state).is_some() || dictating_prompt_shown(state));
        Self {
            answer_letters,
            map_answers,
            answer_numbers,
            answer_enter: waiting == Some(WaitingKind::Question),
            question_tabs,
            palette: state.ui.popover == Some(Popover::Palette(PaletteOrigin::Typed)),
            dialog: state.ui.dialog.is_some() || desktop.dialog.is_some(),
            send_again: state
                .ui
                .selected
                .is_some_and(|agent| profiles::sends_again(state, agent)),
            bindings: bindings(state),
            talk: talks.then(|| binding(state, Command::Talk)),
            dictating,
            enter_stops: voice
                .writing()
                .filter(|to| {
                    to.agent()
                        .is_none_or(|agent| state.ui.selected == Some(agent))
                })
                .map(Destination::field),
        }
    }
}

fn bindings(state: &AppState) -> Vec<Binding> {
    use strum::VariantArray;

    let mut bindings = Vec::new();
    for &command in Command::VARIANTS {
        // The talk key has its own field, for its release.
        if command != Command::Talk {
            bindings.push(binding(state, command));
        }
    }
    bindings
}

fn binding(state: &AppState, command: Command) -> Binding {
    let chord = state.prefs.keys.chord(command);
    Binding {
        ctrl: chord.ctrl,
        alt: chord.alt,
        shift: chord.shift,
        key: chord.key,
        reach: command.reach(),
    }
}

#[derive(Debug, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum BridgeMessage {
    Key(KeyPress),
    /// An arrow key on the sidebar element that has the focus.
    SidebarKey {
        key: String,
        focused: SidebarItem,
    },
    /// The composer's text, with the caret.
    ComposerInput {
        agent: AgentId,
        text: String,
        caret: Utf16Offset,
    },
    /// A page's prompt, with the caret.
    PromptInput {
        page: PromptField,
        text: String,
        caret: Utf16Offset,
    },
    /// A quote's comment, with the caret.
    CommentInput {
        text: String,
        caret: Utf16Offset,
    },
    Focus {
        focused: bool,
    },
    /// The mouse's back or forward button, over the file view or the files pane.
    FileHistory {
        travel: Travel,
    },
    Image {
        media_type: String,
        data: String,
        /// The page the paste happened in, as its tab names it.
        #[serde(default)]
        page: Option<String>,
    },
    Talk {
        action: TalkAction,
        /// Where a press happened. The other actions name no field.
        #[serde(default)]
        field: Field,
    },
    /// A press of the pointer, in the page of a dock named, or outside every page.
    Press {
        #[serde(default)]
        page: Option<String>,
    },
}

/// What the talk key did.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
enum TalkAction {
    Press,
    Release,
    /// The window lost the focus while the key was down.
    Blur,
    /// Esc, while a dictation runs.
    Cancel,
    /// Enter, in the field on screen a dictation runs into.
    Stop,
}

/// Runs the script for the window's life, and keeps its key mode in step with the state.
pub fn use_bridge(cockpit: Cockpit, voice: VoiceDesk) {
    use_menu_fit();
    let script = use_hook(|| {
        let mut script = document::eval(SCRIPT);
        if let Err(error) = script.send(Settings {
            composer_id: COMPOSER_ID,
            comment_field_id: COMMENT_FIELD_ID,
            prompt_attribute: PROMPT_ATTRIBUTE,
            dictates_attribute: DICTATES_ATTRIBUTE,
            path_field_attribute: PATH_FIELD_ATTRIBUTE,
            page_attribute: PAGE_ATTRIBUTE,
            map_page_prefix: MAP_PAGE_PREFIX,
            title_field_ids: [HEADER_TITLE_FIELD_ID, ROW_TITLE_FIELD_ID],
            undo_pause_ms: UNDO_PAUSE_MS,
            undo_steps: UNDO_STEPS,
            map_keys: agent_map::MAP_KEYS,
            sidebar_keys: sidebar_keys::SIDEBAR_KEYS,
            answer_keys: ANSWER_KEYS,
            page_reload_key: PAGE_RELOAD_KEY,
            records_keys_attribute: RECORDS_KEYS_ATTRIBUTE,
            takes_escape_attribute: TAKES_ESCAPE_ATTRIBUTE,
            menu_focus_key: MENU_FOCUS_KEY,
            file_view_attribute: FILE_VIEW_ATTRIBUTE,
            files_pane_id: FILES_PANE_ID,
            max_selection: MAX_SELECTION,
            find_field_ids: FIND_FIELD_IDS,
        }) {
            tracing::warn!("cannot start the page's script: {error}");
        }
        spawn(async move {
            loop {
                match script.recv::<BridgeMessage>().await {
                    Ok(message) => receive(cockpit, voice, message),
                    Err(error) => {
                        tracing::warn!("the page's script stopped: {error}");
                        return;
                    }
                }
            }
        });
        script
    });
    let mode = use_memo(move || {
        KeyMode::new(
            &cockpit.state.read(),
            &cockpit.desktop.read(),
            &voice.state.read(),
        )
    });
    use_effect(move || {
        if let Err(error) = script.send(mode()) {
            tracing::warn!("cannot update the page's script: {error}");
        }
    });
}

fn receive(cockpit: Cockpit, voice: VoiceDesk, message: BridgeMessage) {
    match message {
        BridgeMessage::Talk { action, field } => voice.send(match action {
            TalkAction::Press => VoiceCommand::Press(field),
            TalkAction::Release => VoiceCommand::Release,
            TalkAction::Blur => VoiceCommand::Blur,
            TalkAction::Cancel => VoiceCommand::Cancel,
            TalkAction::Stop => VoiceCommand::Stop,
        }),
        BridgeMessage::Key(mut press) => {
            // The desktop's own dialog gates the keys as a shared one does.
            press.covered = cockpit.desktop.peek().dialog.is_some();
            let mut find_closed = false;
            let mut uncovered = false;
            cockpit.change_with_drafts(|state, drafts| {
                let open = |state: &AppState| {
                    state
                        .ui
                        .selected
                        .is_some_and(|agent| find::is_open(state, press.pane, agent))
                };
                let was_open = open(state);
                let requests = if press.covered && press.is_escape() {
                    uncovered = escape_under_cover(state, drafts);
                    Vec::new()
                } else {
                    handle_key(state, drafts, &press)
                };
                find_closed = press.in_find && was_open && !open(state);
                requests
            });
            if uncovered {
                cockpit.change_desktop(|desktop| desktop.dialog = None);
            }
            // The field leaves with its find: the focus goes back to the pane.
            if find_closed {
                focus_after_find(press.pane);
            }
        }
        BridgeMessage::SidebarKey { key, focused } => {
            let mut next = None;
            cockpit.update(|state| next = sidebar_keys::press(state, &focused, &key));
            if let Some(item) = next {
                focus_element(sidebar_item_id(item));
            }
        }
        BridgeMessage::ComposerInput { agent, text, caret } => {
            cockpit.type_in_composer(agent, text, caret);
        }
        BridgeMessage::PromptInput { page, text, caret } => {
            cockpit.type_in_field(PaletteField::Prompt(page), &text, caret);
        }
        BridgeMessage::CommentInput { text, caret } => {
            cockpit.type_in_field(PaletteField::Comment, &text, caret);
        }
        BridgeMessage::Focus { focused } => {
            cockpit.set_window_focused(focused);
        }
        BridgeMessage::Press { page } => {
            let inside = page.as_deref().and_then(PageKey::from_page);
            if cockpit.state.peek().ui.pages.menus_open(inside) {
                cockpit.update(|state| state.ui.pages.close_menus(inside));
            }
        }
        BridgeMessage::FileHistory { travel } => {
            cockpit.update(|state| actions::travel_selected(state, travel));
        }
        BridgeMessage::Image {
            media_type,
            data,
            page,
        } => {
            let Some(media_type) = render::image_media_type(&media_type) else {
                tracing::warn!("cannot attach an image of type {media_type}");
                return;
            };
            let image = Image {
                media_type,
                data: Base64::new(data),
            };
            // A paste in a page goes to its prompt, when it takes images.
            let target = match page.as_deref() {
                Some(page) => pasted_into(page),
                None => cockpit.state.peek().ui.selected.map(PromptTarget::Composer),
            };
            let added = target.map(|target| add_prompt_image(cockpit, target, image));
            if let Some(Err(too_large)) = added {
                cockpit.update(|state| state.ui.report(too_large.note(PASTED_IMAGE)));
            }
        }
    }
}

pub fn copy_to_clipboard(text: String) {
    let script = document::eval(COPY_SCRIPT);
    if let Err(error) = script.send(text) {
        tracing::warn!("cannot copy: {error}");
    }
}

/// For a field that follows the keyboard alone: a text the app chose reaches it only this way.
pub fn set_field_text(field_id: &str, text: String) {
    set_field_text_at(field_id, text, None);
}

/// As `set_field_text`, with the caret at `caret`, or at the end with `None`.
pub fn set_field_text_at(field_id: &str, text: String, caret: Option<Utf16Offset>) {
    let script = document::eval(FIELD_TEXT_SCRIPT);
    let message = FieldText {
        field_id,
        text,
        caret,
    };
    if let Err(error) = script.send(message) {
        tracing::warn!("cannot fill the field {field_id}: {error}");
    }
}

pub fn focus_field(field_id: &str) {
    let script = document::eval(FOCUS_SCRIPT);
    if let Err(error) = script.send(field_id) {
        tracing::warn!("cannot focus the field {field_id}: {error}");
    }
}

/// Scrolls the element `id` into view and highlights it for a moment, as the chat does an entry it
/// scrolls to.
pub fn reveal_element(id: &str) {
    let script = document::eval(REVEAL_ELEMENT_SCRIPT);
    if let Err(error) = script.send((id, crate::ui::REVEALED_CLASS)) {
        tracing::warn!("cannot show the element {id}: {error}");
    }
}

/// Gives the focus to the first element `selector` finds.
pub fn focus_selector(selector: String) {
    let script = document::eval(FOCUS_SELECTOR_SCRIPT);
    if let Err(error) = script.send(&selector) {
        tracing::warn!("cannot focus {selector}: {error}");
    }
}

pub fn focus_element(element_id: String) {
    let script = document::eval(FOCUS_SCRIPT);
    if let Err(error) = script.send(&element_id) {
        tracing::warn!("cannot focus {element_id}: {error}");
    }
}

/// Keeps the focus on the element whose id it gets for the next frames: an element a render moves
/// loses the focus, and the render reaches the page at a time no script knows.
pub fn keep_focus(element_id: String) {
    let script = document::eval(KEEP_FOCUS_SCRIPT);
    if let Err(error) = script.send(&element_id) {
        tracing::warn!("cannot keep the focus on {element_id}: {error}");
    }
}

/// Gives the focus to the element `element_id` when a render made the focused element inside it
/// inert.
pub fn focus_out_of_inert(element_id: String) {
    let script = document::eval(FOCUS_OUT_OF_INERT_SCRIPT);
    if let Err(error) = script.send(&element_id) {
        tracing::warn!("cannot give the focus to {element_id}: {error}");
    }
}

/// Starts the page's fit of the menus opened at the pointer, for the window's life. A popout window
/// runs it too.
pub fn use_menu_fit() {
    use_hook(|| {
        // Its observers stay with the page once the script returns.
        let script = document::eval(MENU_FIT_SCRIPT);
        spawn(async move {
            if let Err(error) = script.await {
                tracing::warn!("cannot keep the menus inside the window: {error}");
            }
        });
    });
}

/// Gives the focus back to the field `field_id` from a menu, found by `selector`, that closed with
/// the focus in it. A focus the user moved elsewhere stays.
pub fn focus_field_from(field_id: &'static str, selector: &'static str) {
    let script = document::eval(FOCUS_FROM_SCRIPT);
    if let Err(error) = script.send((selector, field_id)) {
        tracing::warn!("cannot give the focus to {field_id}: {error}");
    }
}

pub fn focus_field_at_end(field_id: &str) {
    let script = document::eval(FOCUS_AT_END_SCRIPT);
    if let Err(error) = script.send(field_id) {
        tracing::warn!("cannot focus the field {field_id}: {error}");
    }
}

/// Gives the focus to a field with the caret at its end, unless it has the focus already: then
/// its caret stays.
pub fn focus_keeping_caret(field_id: &str) {
    let script = document::eval(FOCUS_KEEPING_CARET_SCRIPT);
    if let Err(error) = script.send(field_id) {
        tracing::warn!("cannot focus the field {field_id}: {error}");
    }
}

/// Focuses a field and types `text` at its end, as the user would.
pub fn type_at_end(field_id: &'static str, text: String) {
    let script = document::eval(TYPE_AT_END_SCRIPT);
    if let Err(error) = script.send(field_id).and_then(|()| script.send(text)) {
        tracing::warn!("cannot type into the field {field_id}: {error}");
    }
}

/// Whether typing into a field gives it the focus.
#[cfg(feature = "voice")]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Focus {
    Take,
    /// A dialog has the focus: the field behind it takes the text, and the dialog keeps the keys.
    Leave,
}

/// Types `text` at the caret of a field, as dictation does.
#[cfg(feature = "voice")]
pub fn insert_at_caret(field_id: &str, text: &str, focus: Focus) {
    let script = document::eval(INSERT_AT_CARET_SCRIPT);
    let sent = script
        .send(field_id)
        .and_then(|()| script.send(text))
        .and_then(|()| script.send(focus == Focus::Take));
    if let Err(error) = sent {
        tracing::warn!("cannot type into the field {field_id}: {error}");
    }
}

/// Focuses a title field as its edit asks: its text selected, or the caret at the end.
pub fn focus_title_field(field_id: &'static str, select_all: bool) {
    if select_all {
        select_field(field_id);
    } else {
        focus_field_at_end(field_id);
    }
}

pub fn select_field(field_id: &'static str) {
    let script = document::eval(SELECT_SCRIPT);
    if let Err(error) = script.send(field_id) {
        tracing::warn!("cannot select the field {field_id}: {error}");
    }
}

/// For a file input, the click opens the file chooser.
pub fn click(element_id: &'static str) {
    let script = document::eval(CLICK_SCRIPT);
    if let Err(error) = script.send(element_id) {
        tracing::warn!("cannot click {element_id}: {error}");
    }
}

pub fn reveal(element_id: &'static str) {
    reveal_by(REVEAL_SCRIPT, element_id);
}

pub fn reveal_smoothly(element_id: &'static str) {
    reveal_by(REVEAL_SMOOTHLY_SCRIPT, element_id);
}

fn reveal_by(script: &str, element_id: &'static str) {
    let script = document::eval(script);
    if let Err(error) = script.send(element_id) {
        tracing::warn!("cannot scroll {element_id} into view: {error}");
    }
}

/// Scrolls the row of tabs that holds `element_id` so that the tab shows.
pub fn reveal_tab(element_id: &'static str) {
    let script = document::eval(REVEAL_TAB_SCRIPT);
    if let Err(error) = script.send(element_id) {
        tracing::warn!("cannot scroll {element_id} into view: {error}");
    }
}

/// For a field whose edit a blur saves, such as a title being renamed: runs `save` when the focus
/// went elsewhere in the window, and `keep` when the window itself lost it (Alt+Tab), so the field
/// stays open with its text. Every such field uses this rule.
pub fn save_on_blur(save: impl FnOnce() + 'static, keep: impl FnOnce() + 'static) {
    // Not tied to the field's component, which the save may remove.
    spawn_forever(async move {
        match document::eval(WINDOW_FOCUSED_SCRIPT).join::<bool>().await {
            Ok(true) => save(),
            Ok(false) => keep(),
            Err(error) => {
                tracing::warn!("cannot tell whether the window has the focus, saving: {error}");
                save();
            }
        }
    });
}

/// For a list moved by the keyboard: its highlighted row may sit below the scrolled view. Call it
/// from the event handler that moved the highlight.
pub fn scroll_to_highlighted(list: HighlightedList) {
    // The render's changes reach the page through a websocket, often after a script sent now,
    // which would scroll to the row highlighted before. Dioxus runs effects once the page has
    // applied them. An effect runs outside any component, so the document is looked up here.
    let page = document::document();
    queue_effect(move || send_scroll(page.as_ref(), list));
}

/// As `scroll_to_highlighted`, from an effect, which runs once the page holds the row.
pub fn scroll_to_highlighted_now(list: HighlightedList) {
    send_scroll(document::document().as_ref(), list);
}

fn send_scroll(page: &dyn document::Document, list: HighlightedList) {
    let script = page.eval(SCROLL_TO_HIGHLIGHTED_SCRIPT.to_owned());
    if let Err(error) = script.send((list.selector(), PAGE_ATTRIBUTE)) {
        tracing::warn!("cannot scroll the highlighted row into view: {error}");
    }
}

/// Gives the focus to the element `element_id`, or with `None`, to the element the last menu took
/// it from.
pub fn give_focus_back(element_id: Option<&'static str>) {
    let script = document::eval(FOCUS_BACK_SCRIPT);
    let message = FocusBack {
        menu_focus_key: MENU_FOCUS_KEY,
        element_id,
    };
    if let Err(error) = script.send(message) {
        tracing::warn!("cannot give the focus back: {error}");
    }
}

#[cfg(test)]
mod tests {
    use std::time::Instant;

    use cockpit_app::machine::MachineId;
    use cockpit_app::state::agent_map::{MapRow, MapView};
    use cockpit_app::state::find::FindPane;
    use cockpit_app::state::pages::{self, Page, TaskTab};
    use cockpit_app::state::projects::ProjectKey;
    use cockpit_app::state::quotes::Opening;
    use cockpit_app::state::{NewAgentForm, state_with, summary};
    use cockpit_protocol::{
        AgentStatus, AllowOnce, AnswerState, Approval, AskedQuestion, Decline, FreeText, ItemId,
        PendingId, Question, QuestionOption, Requirement, Selection, TranscriptItem,
    };
    use strum::VariantArray;

    use super::*;
    use crate::local;
    use crate::voice_state::{self, VoicePhase};

    #[test]
    fn the_files_pane_scrolls_its_own_highlighted_row() {
        assert_eq!(
            HighlightedList::FilesPane.selector(),
            "#files-pane .highlighted"
        );
        assert_eq!(
            HighlightedList::DialogOrPage.selector(),
            ".dialog .highlighted, .page-form .highlighted"
        );
    }

    /// A task page in each dock: a folder picked in one page fills that page's field.
    #[test]
    fn two_task_pages_have_folder_fields_of_their_own() {
        use cockpit_app::state::tasks::{TaskKey, TaskTab};
        use cockpit_protocol::TaskId;

        let saved = |task: u32| {
            FieldOwner::Task(TaskTab::Saved(TaskKey {
                machine: local::THIS,
                task: TaskId::new(task),
            }))
        };
        let ids = [
            folder_field_id(FieldOwner::Task(TaskTab::New)),
            folder_field_id(saved(7)),
            folder_field_id(saved(8)),
            folder_field_id(FieldOwner::NewAgent),
        ];

        assert_eq!(folder_field_id(saved(7)), "task-folder-page-task-0-7");
        for (at, id) in ids.iter().enumerate() {
            assert!(
                !ids.iter().skip(at + 1).any(|other| other == id),
                "{id} is taken twice"
            );
        }
    }

    #[test]
    fn the_digits_answer_only_a_question_with_options() {
        let waiting_on = |options: &[&str]| {
            let mut state = state_with(vec![summary(1, AgentStatus::NeedsYou)]);
            state.ui.selected = Some(AgentId::new(1));
            let option = |label: &&str| QuestionOption {
                label: (*label).to_owned(),
                description: String::new(),
            };
            if let Some(entry) = state.agents.get_mut(&AgentId::new(1)) {
                entry.transcript.append(TranscriptItem {
                    id: ItemId::new(3),
                    parent: None,
                    body: ItemBody::Question(Question {
                        pending: PendingId::new("request-3".to_owned()),
                        questions: vec![AskedQuestion {
                            header: "Hours".to_owned(),
                            text: "How many hours?".to_owned(),
                            options: options.iter().map(option).collect(),
                            selection: Selection::Single,
                            requirement: Requirement::Required,
                            free_text: FreeText::Accepted,
                            default_answer: None,
                        }],
                        answer: AnswerState::Waiting,
                        decline: Decline::Unavailable,
                    }),
                });
            }
            KeyMode::new(&state, &DesktopState::default(), &VoiceState::default())
        };

        let choice = waiting_on(&["One", "Two"]);
        let typed = waiting_on(&[]);

        assert!(choice.answer_numbers && choice.answer_enter);
        assert!(!typed.answer_numbers, "a digit goes into the message");
        assert!(typed.answer_enter);
    }

    #[test]
    fn the_arrows_switch_questions_only_on_a_card_with_several() {
        let with_questions = |count: usize| {
            let mut state = state_with(vec![summary(1, AgentStatus::NeedsYou)]);
            state.ui.selected = Some(AgentId::new(1));
            let asked = AskedQuestion {
                header: "Scope".to_owned(),
                text: "Which tests?".to_owned(),
                options: Vec::new(),
                selection: Selection::Single,
                requirement: Requirement::Required,
                free_text: FreeText::Accepted,
                default_answer: None,
            };
            if let Some(entry) = state.agents.get_mut(&AgentId::new(1)) {
                entry.transcript.append(TranscriptItem {
                    id: ItemId::new(3),
                    parent: None,
                    body: ItemBody::Question(Question {
                        pending: PendingId::new("request-3".to_owned()),
                        questions: vec![asked; count],
                        answer: AnswerState::Waiting,
                        decline: Decline::Unavailable,
                    }),
                });
            }
            state
        };
        let mut mapped = with_questions(2);
        agent_map::toggle(&mut mapped);

        let voice = VoiceState::default();
        assert!(KeyMode::new(&with_questions(2), &DesktopState::default(), &voice).question_tabs);
        assert!(!KeyMode::new(&with_questions(1), &DesktopState::default(), &voice).question_tabs);
        // The map's page takes its own keys: the chat keeps the arrows outside it.
        assert!(KeyMode::new(&mapped, &DesktopState::default(), &voice).question_tabs);
    }

    #[test]
    fn the_script_takes_the_talk_key_only_while_dictation_can_run() {
        let mut state = state_with(vec![
            summary(1, AgentStatus::Idle),
            summary(2, AgentStatus::Exited),
        ]);
        state.ui.selected = Some(AgentId::new(1));
        let ready = VoiceState {
            dictation: voice_state::Dictation::Available,
            ..VoiceState::default()
        };
        let recording = VoiceState {
            phase: VoicePhase::Recording {
                to: Destination::Message {
                    agent: AgentId::new(1),
                },
                since: Instant::now(),
                latched: true,
            },
            ..ready.clone()
        };

        let on = KeyMode::new(&state, &DesktopState::default(), &ready);
        let unavailable = KeyMode::new(&state, &DesktopState::default(), &VoiceState::default());
        state.ui.selected = Some(AgentId::new(2));
        let exited = KeyMode::new(&state, &DesktopState::default(), &ready);
        // A recording that runs still stops from an exited agent.
        let exited_recording = KeyMode::new(&state, &DesktopState::default(), &recording);
        // The new agent page's first message takes dictation with no agent to write for.
        state.ui.selected = None;
        state.ui.pages.open(Page::NewAgent(NewAgentForm::default()));
        let new_agent = KeyMode::new(&state, &DesktopState::default(), &ready);
        let mut voice_off = DesktopState::default();
        voice_off.prefs.voice.enabled = false;
        let off = KeyMode::new(&state, &voice_off, &recording);

        assert_eq!(
            on.talk.map(|talk| (talk.ctrl, talk.key)),
            Some((true, " ".to_owned()))
        );
        assert_eq!(on.bindings.len() + 1, Command::VARIANTS.len());
        assert_eq!(unavailable.talk, None);
        assert_eq!(exited.talk, None);
        assert!(exited_recording.talk.is_some());
        assert!(new_agent.talk.is_some());
        assert_eq!(off.talk, None);
        assert!(!on.dictating);
        assert!(exited_recording.dictating);
    }

    #[test]
    fn enter_stops_a_dictation_in_the_field_it_writes_into_on_screen() {
        let mut state = state_with(vec![
            summary(1, AgentStatus::Idle),
            summary(2, AgentStatus::Idle),
        ]);
        state.ui.selected = Some(AgentId::new(1));
        let ready = VoiceState {
            dictation: voice_state::Dictation::Available,
            ..VoiceState::default()
        };
        let recording = |to| VoiceState {
            phase: VoicePhase::Recording {
                to,
                since: Instant::now(),
                latched: true,
            },
            ..ready.clone()
        };
        let finishing = |to| VoiceState {
            phase: VoicePhase::Finishing { to, covered: false },
            ..ready.clone()
        };
        let agent = AgentId::new(1);
        let message = Destination::Message { agent };
        let comment = Destination::Comment {
            agent,
            opening: Opening::default(),
        };
        let item = ItemId::new(9);
        let answer = Destination::Answer {
            agent,
            item,
            asked: 1,
        };
        let enter_stops = |state: &AppState, voice: &VoiceState| {
            KeyMode::new(state, &DesktopState::default(), voice).enter_stops
        };

        assert_eq!(enter_stops(&state, &ready), None);
        assert_eq!(
            enter_stops(&state, &recording(message)),
            Some(Field::Message)
        );
        assert_eq!(
            enter_stops(&state, &recording(comment)),
            Some(Field::Comment)
        );
        assert_eq!(
            enter_stops(&state, &recording(answer)),
            Some(Field::Answer { item, asked: 1 })
        );
        // The last words are not in yet: Enter sends nothing, and adds no quote.
        assert_eq!(
            enter_stops(&state, &finishing(message)),
            Some(Field::Message)
        );
        assert_eq!(
            enter_stops(&state, &finishing(comment)),
            Some(Field::Comment)
        );
        state.ui.selected = Some(AgentId::new(2));
        assert_eq!(enter_stops(&state, &recording(comment)), None);
        assert_eq!(enter_stops(&state, &recording(answer)), None);
        assert_eq!(
            enter_stops(
                &state,
                &recording(Destination::Prompt(PromptField::NewAgent))
            ),
            Some(Field::Prompt(PromptField::NewAgent))
        );
        // Esc cancels a dictation for no agent too, rather than close the page.
        assert!(
            KeyMode::new(
                &state,
                &DesktopState::default(),
                &recording(Destination::Prompt(PromptField::NewAgent))
            )
            .dictating
        );
        // The last words of a dictation a dialog stopped land anyway: Esc goes to the dialog.
        let covered = VoiceState {
            phase: VoicePhase::Finishing {
                to: message,
                covered: true,
            },
            ..ready.clone()
        };
        assert!(!KeyMode::new(&state, &DesktopState::default(), &covered).dictating);
        assert!(KeyMode::new(&state, &DesktopState::default(), &finishing(message)).dictating);
    }

    #[test]
    fn key_presses_parse_from_the_script() {
        let line = r#"{"type":"key","key":"y","ctrl":false,"shift":false,"alt":false,"meta":false,"target":"page","composer_text":""}"#;
        let find = r#"{"type":"key","key":"f","ctrl":true,"shift":false,"alt":false,"meta":false,"target":"page","composer_text":"","pane":"file","selection":"lexer"}"#;

        let message: BridgeMessage = serde_json::from_str(line).unwrap();
        let find: BridgeMessage = serde_json::from_str(find).unwrap();

        assert!(
            matches!(message, BridgeMessage::Key(press) if press.key == "y" && press.pane == FindPane::Chat)
        );
        assert!(matches!(
            find,
            BridgeMessage::Key(press) if press.pane == FindPane::File && press.selection == "lexer"
        ));
    }

    #[test]
    fn sidebar_keys_parse_from_the_script() {
        let row = r#"{"type":"sidebar_key","key":"ArrowDown","focused":{"kind":"agent","id":3}}"#;
        let head =
            r#"{"type":"sidebar_key","key":"ArrowLeft","focused":{"kind":"machine","id":1}}"#;
        let project =
            r#"{"type":"sidebar_key","key":"ArrowLeft","focused":{"kind":"project","id":"none"}}"#;

        let row: BridgeMessage = serde_json::from_str(row).unwrap();
        let head: BridgeMessage = serde_json::from_str(head).unwrap();
        let project: BridgeMessage = serde_json::from_str(project).unwrap();

        assert!(matches!(
            row,
            BridgeMessage::SidebarKey { focused: SidebarItem::Agent(agent), .. }
                if agent == AgentId::new(3)
        ));
        assert!(matches!(
            head,
            BridgeMessage::SidebarKey { focused: SidebarItem::Machine(machine), .. }
                if machine == MachineId::new(1)
        ));
        assert!(matches!(
            project,
            BridgeMessage::SidebarKey {
                focused: SidebarItem::Project(ProjectKey::None),
                ..
            }
        ));
    }

    #[test]
    fn a_mouse_side_button_message_parses_from_the_script() {
        let back = r#"{"type":"file_history","travel":"back"}"#;
        let forward = r#"{"type":"file_history","travel":"forward"}"#;

        let back: BridgeMessage = serde_json::from_str(back).unwrap();
        let forward: BridgeMessage = serde_json::from_str(forward).unwrap();

        assert!(matches!(
            back,
            BridgeMessage::FileHistory {
                travel: Travel::Back
            }
        ));
        assert!(matches!(
            forward,
            BridgeMessage::FileHistory {
                travel: Travel::Forward
            }
        ));
    }

    #[test]
    fn focus_and_image_messages_parse_from_the_script() {
        let focus = r#"{"type":"focus","focused":false}"#;
        let image = r#"{"type":"image","media_type":"image/png","data":"iVBORw0KGgo="}"#;
        let press = r#"{"type":"press","page":"page:settings"}"#;
        let press_outside = r#"{"type":"press","page":null}"#;

        let focus: BridgeMessage = serde_json::from_str(focus).unwrap();
        let image: BridgeMessage = serde_json::from_str(image).unwrap();
        let press: BridgeMessage = serde_json::from_str(press).unwrap();
        let press_outside: BridgeMessage = serde_json::from_str(press_outside).unwrap();

        assert!(
            matches!(press, BridgeMessage::Press { page: Some(page) } if page == "page:settings")
        );
        assert!(matches!(press_outside, BridgeMessage::Press { page: None }));
        assert!(matches!(focus, BridgeMessage::Focus { focused: false }));
        assert!(matches!(
            image,
            BridgeMessage::Image { media_type, data, page: None } if media_type == "image/png" && data == "iVBORw0KGgo="
        ));
    }

    /// The scripts read these fields by name: a rename in Rust would make them read `undefined`,
    /// with no error.
    #[test]
    fn the_fields_the_scripts_read_are_pinned() {
        use serde_json::json;

        let settings = Settings {
            composer_id: COMPOSER_ID,
            comment_field_id: COMMENT_FIELD_ID,
            prompt_attribute: PROMPT_ATTRIBUTE,
            dictates_attribute: DICTATES_ATTRIBUTE,
            path_field_attribute: PATH_FIELD_ATTRIBUTE,
            page_attribute: PAGE_ATTRIBUTE,
            map_page_prefix: MAP_PAGE_PREFIX,
            title_field_ids: [HEADER_TITLE_FIELD_ID, ROW_TITLE_FIELD_ID],
            undo_pause_ms: 500,
            undo_steps: 200,
            map_keys: agent_map::MAP_KEYS,
            sidebar_keys: sidebar_keys::SIDEBAR_KEYS,
            answer_keys: ANSWER_KEYS,
            page_reload_key: PAGE_RELOAD_KEY,
            records_keys_attribute: RECORDS_KEYS_ATTRIBUTE,
            takes_escape_attribute: TAKES_ESCAPE_ATTRIBUTE,
            menu_focus_key: MENU_FOCUS_KEY,
            file_view_attribute: FILE_VIEW_ATTRIBUTE,
            files_pane_id: FILES_PANE_ID,
            max_selection: 1_000,
            find_field_ids: FIND_FIELD_IDS,
        };
        let mode = KeyMode {
            answer_letters: vec!["y", "n"],
            answer_numbers: false,
            answer_enter: false,
            question_tabs: false,
            palette: true,
            dialog: false,
            map_answers: Vec::new(),
            send_again: true,
            bindings: vec![Binding {
                ctrl: false,
                alt: true,
                shift: false,
                key: "ArrowUp".to_owned(),
                reach: Reach::OutsideFields,
            }],
            talk: Some(Binding {
                ctrl: true,
                alt: false,
                shift: false,
                key: " ".to_owned(),
                reach: Reach::OutsideFields,
            }),
            dictating: true,
            enter_stops: Some(Field::Comment),
        };
        let field_text = FieldText {
            field_id: COMPOSER_ID,
            text: "Run the tests".to_owned(),
            caret: Some(Utf16Offset::new(4)),
        };
        let input = r#"{"type":"composer_input","agent":3,"text":"please run /rev","caret":15}"#;
        let prompt_input =
            r#"{"type":"prompt_input","page":"page:task-new","text":"/re","caret":3}"#;

        assert_eq!(
            serde_json::to_value(settings).unwrap(),
            json!({
                "composer_id": "composer",
                "comment_field_id": "quote-comment",
                "prompt_attribute": "data-prompt",
                "dictates_attribute": "data-dictates",
                "path_field_attribute": "data-path-field",
                "page_attribute": "data-page",
                "map_page_prefix": "page:map:",
                "title_field_ids": ["agent-title-field", "row-title-field"],
                "undo_pause_ms": 500,
                "undo_steps": 200,
                "map_keys": ["ArrowUp", "ArrowDown", "ArrowLeft", "ArrowRight", "Enter"],
                "sidebar_keys": ["ArrowUp", "ArrowDown", "ArrowLeft", "ArrowRight"],
                "answer_keys": ["y", "n"],
                "page_reload_key": "F5",
                "records_keys_attribute": "data-records-keys",
                "takes_escape_attribute": "data-takes-escape",
                "menu_focus_key": "cockpitFocusBeforeMenu",
                "file_view_attribute": "data-file-view",
                "files_pane_id": "files-pane",
                "max_selection": 1000,
                "find_field_ids": ["chat-find-field", "file-find-field"],
            })
        );
        assert_eq!(
            serde_json::to_value(mode).unwrap(),
            json!({
                "answer_letters": ["y", "n"],
                "answer_numbers": false,
                "answer_enter": false,
                "question_tabs": false,
                "palette": true,
                "dialog": false,
                "map_answers": [],
                "send_again": true,
                "bindings": [{
                    "ctrl": false,
                    "alt": true,
                    "shift": false,
                    "key": "ArrowUp",
                    "reach": "outside_fields",
                }],
                "talk": {
                    "ctrl": true,
                    "alt": false,
                    "shift": false,
                    "key": " ",
                    "reach": "outside_fields",
                },
                "dictating": true,
                "enter_stops": "comment",
            })
        );
        for (action, expected) in [
            ("press", TalkAction::Press),
            ("release", TalkAction::Release),
            ("blur", TalkAction::Blur),
            ("cancel", TalkAction::Cancel),
            ("stop", TalkAction::Stop),
        ] {
            let message = format!(r#"{{"type":"talk","action":"{action}"}}"#);
            assert!(matches!(
                serde_json::from_str(&message).unwrap(),
                BridgeMessage::Talk { action, field: Field::Message } if action == expected
            ));
        }
        for (field, expected) in [
            (r#""message""#, Field::Message),
            (r#""comment""#, Field::Comment),
            (
                r#"{"prompt":"page:new-agent"}"#,
                Field::Prompt(PromptField::NewAgent),
            ),
            (
                r#"{"prompt":"page:task-new"}"#,
                Field::Prompt(PromptField::Task(TaskTab::New)),
            ),
            (
                r#"{"answer":{"item":9,"asked":1}}"#,
                Field::Answer {
                    item: ItemId::new(9),
                    asked: 1,
                },
            ),
        ] {
            let message = format!(r#"{{"type":"talk","action":"press","field":{field}}}"#);
            assert!(matches!(
                serde_json::from_str(&message).unwrap(),
                BridgeMessage::Talk { action: TalkAction::Press, field } if field == expected
            ));
            assert_eq!(
                serde_json::to_string(&expected).unwrap(),
                field,
                "the script reads the field Enter stops in as serde writes it"
            );
        }
        assert_eq!(
            serde_json::to_value(field_text).unwrap(),
            json!({ "field_id": "composer", "text": "Run the tests", "caret": 4 })
        );
        assert_eq!(
            serde_json::to_value(FocusBack {
                menu_focus_key: MENU_FOCUS_KEY,
                element_id: None,
            })
            .unwrap(),
            json!({ "menu_focus_key": "cockpitFocusBeforeMenu", "element_id": null })
        );
        assert!(matches!(
            serde_json::from_str::<BridgeMessage>(input).unwrap(),
            BridgeMessage::ComposerInput { agent, text, caret }
                if agent == AgentId::new(3)
                    && text == "please run /rev"
                    && caret == Utf16Offset::new(15)
        ));
        assert!(matches!(
            serde_json::from_str::<BridgeMessage>(prompt_input).unwrap(),
            BridgeMessage::PromptInput { page, text, caret }
                if page == PromptField::Task(TaskTab::New) && text == "/re" && caret == Utf16Offset::new(3)
        ));
    }

    /// Y and N answer in the map whose selected subagent waits, even while another agent's map,
    /// in a pop-out window, is the one the user pressed in last.
    #[test]
    fn y_and_n_answer_in_each_map_whose_selected_subagent_waits() {
        let mut state = state_with(vec![
            summary(1, AgentStatus::Working),
            summary(2, AgentStatus::Working),
        ]);
        state.ui.selected = Some(AgentId::new(1));
        let subagent = ItemId::new(10);
        if let Some(entry) = state.agents.get_mut(&AgentId::new(1)) {
            entry.transcript.append(TranscriptItem {
                id: ItemId::new(11),
                parent: Some(subagent),
                body: ItemBody::Approval(Approval {
                    pending: PendingId::new("request-1".to_owned()),
                    tool: "Bash".to_owned(),
                    summary: "cargo test".to_owned(),
                    input: serde_json::Value::Null,
                    edit: None,
                    reason: None,
                    answer: AnswerState::Waiting,
                    tool_call: None,
                    always: Vec::new(),
                    allow_once: AllowOnce::Offered,
                }),
            });
        }
        let waits = MapView {
            selected: MapRow::Subagent(subagent),
            ..MapView::new(AgentId::new(1))
        };
        state.ui.pages.open(Page::AgentMap(waits));
        let other = state
            .ui
            .pages
            .open(Page::AgentMap(MapView::new(AgentId::new(2))));
        pages::move_to_window(&mut state, other, None, None);
        state.ui.pages.focus(other);

        assert_eq!(
            map_answers(&state),
            [PageKey::AgentMap(AgentId::new(1)).to_page()]
        );
    }
}
