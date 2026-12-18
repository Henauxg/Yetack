//! Ctrl+F: the chat's find, a bar under the header that pushes the chat down, and the file view's,
//! a box over the top right of the file. A page script searches what the page shows, highlights
//! the matches near the view with the CSS Custom Highlight API, scrolls to the current one, and
//! tells the app how many it found. In the chat, a fold that is closed counts the matches it hides
//! on a chip (`find_folds`), and the script opens the fold when the find reaches it.

use cockpit_app::state::docks::{Dock, PopoutId};
use cockpit_app::state::find::{self, FindDraft, FindPane, FindReport};
use cockpit_app::state::{AppState, Drafts, HistoryState, actions};
use cockpit_protocol::AgentId;
use dioxus::document::Eval;
use dioxus::prelude::*;
use serde::Serialize;

use crate::bridge::{self, COMPOSER_ID};
use crate::connection::Cockpit;
use crate::ui::chat_scroll::{CHAT_SCROLL_ID, ENTRY_CLASS, FOLD_BUTTON_CLASS};
use crate::ui::dialogs::OVERLAY_CLASS;
use crate::ui::file_view::{FILE_BODY_CLASS, FILE_LOADING_CLASS};
use crate::ui::find_folds::CHIP_CLASS;
use crate::ui::icons::{Icon, IconKind};
use crate::ui::presence::use_agent_presence;
use crate::ui::splitter::{ACTIVE_ATTRIBUTE, FILE_VIEW_ATTRIBUTE};
use crate::ui::transcript::{IO_CLIP_CLASS, MESSAGE_CLIP_CLASS, UndrawnRows};

/// The chat find's field.
const CHAT_FIELD_ID: &str = "chat-find-field";

/// The file view find's field.
const FILE_FIELD_ID: &str = "file-find-field";

/// The finds' fields, where Esc closes the find.
pub const FIND_FIELD_IDS: [&str; 2] = [CHAT_FIELD_ID, FILE_FIELD_ID];

/// The file view's find box: the file's text under it does not count as in view.
const FILE_BOX_ID: &str = "file-find-box";

/// The event the script sends the chat's scroll script to bring a match into view.
pub(super) const REVEAL_EVENT: &str = "yetack-find-reveal";

/// Marks what the find leaves out, such as a time that changes every second: it does not search
/// it, nor search again when it changes.
pub(super) const SKIP_CLASS: &str = "find-skip";

/// Past this many matches, the find stops counting, and the bar shows "10000+".
const MAX_MATCHES: u32 = 10_000;

/// At most this many matches are highlighted, those near the view: with WebKitGTK's compositing
/// off, the paint after a highlight with thousands of ranges near the view takes seconds.
const MAX_HIGHLIGHTED: u32 = 300;

/// How far past the view's top and bottom a match is near the view, in the view's heights.
const HIGHLIGHT_MARGIN_VIEWS: f64 = 1.0;

/// How long the script waits after a change of the page before it searches again, in
/// milliseconds: a working agent changes the chat many times a second.
const RERUN_MS: u32 = 250;

/// A match outside this margin of its pane's edges, in pixels, is out of view.
const VIEW_MARGIN_PX: u16 = 24;

/// Where the find puts a match it scrolls to, as a share of the pane's height from its top.
const REVEAL_AT: f64 = 0.35;

/// How long the script waits for a fold it clicked to open, in milliseconds, before the find
/// steps on without it.
const OPEN_WAIT_MS: u32 = 1_500;

/// Waits for its settings, then follows the finds the app sends. Field names are serde's names
/// for `Settings`, `FindCommand` and `FindReport`. Its logic that needs no page comes first, in a
/// file of its own that `deno test` can load.
const SCRIPT: &str = concat!(include_str!("find_stops.js"), include_str!("find.js"));

#[derive(Debug, Serialize)]
struct Settings {
    chat_scroll_id: &'static str,
    entry_class: &'static str,
    file_view_attribute: &'static str,
    /// On the file view whose text the find searches.
    active_attribute: &'static str,
    file_body_class: &'static str,
    /// The placeholder lines of a file that loads, which holds no text yet.
    file_loading_class: &'static str,
    file_box_id: &'static str,
    chat_field_id: &'static str,
    file_field_id: &'static str,
    /// What the find leaves out: what changes every second, its own chips, hidden text and the
    /// fold buttons.
    skip_selector: String,
    skip_class: &'static str,
    /// The elements whose text a match never runs across.
    block_selector: &'static str,
    /// A closed fold's chip, whose text is its count.
    chip_class: &'static str,
    /// An open dialog, behind which F3 moves no find.
    dialog_selector: String,
    /// An element whose keys go to it alone, as a terminal.
    records_keys_selector: String,
    /// The part of a row that its fold cuts.
    clip_selector: String,
    fold_button_class: &'static str,
    /// Marks the chip of the current match while its fold has not opened.
    current_attribute: &'static str,
    reveal_event: &'static str,
    max_matches: u32,
    max_highlighted: u32,
    highlight_margin_views: f64,
    rerun_ms: u32,
    view_margin_px: u16,
    reveal_at: f64,
    open_wait_ms: u32,
}

impl Settings {
    fn new() -> Self {
        Self {
            chat_scroll_id: CHAT_SCROLL_ID,
            entry_class: ENTRY_CLASS,
            file_view_attribute: FILE_VIEW_ATTRIBUTE,
            active_attribute: ACTIVE_ATTRIBUTE,
            file_body_class: FILE_BODY_CLASS,
            file_loading_class: FILE_LOADING_CLASS,
            file_box_id: FILE_BOX_ID,
            chat_field_id: CHAT_FIELD_ID,
            file_field_id: FILE_FIELD_ID,
            skip_selector: format!(
                ".{SKIP_CLASS}, .{CHIP_CLASS}, [aria-hidden=\"true\"], .{FOLD_BUTTON_CLASS}"
            ),
            skip_class: SKIP_CLASS,
            block_selector: "p, li, pre, td, th, h1, h2, h3, h4, h5, h6, blockquote, div, button",
            chip_class: CHIP_CLASS,
            dialog_selector: format!(".{OVERLAY_CLASS}"),
            records_keys_selector: format!("[{}]", bridge::RECORDS_KEYS_ATTRIBUTE),
            clip_selector: format!(".{IO_CLIP_CLASS}, .{MESSAGE_CLIP_CLASS}"),
            fold_button_class: FOLD_BUTTON_CLASS,
            current_attribute: "data-find-current",
            reveal_event: REVEAL_EVENT,
            max_matches: MAX_MATCHES,
            max_highlighted: MAX_HIGHLIGHTED,
            highlight_margin_views: HIGHLIGHT_MARGIN_VIEWS,
            rerun_ms: RERUN_MS,
            view_margin_px: VIEW_MARGIN_PX,
            reveal_at: REVEAL_AT,
            open_wait_ms: OPEN_WAIT_MS,
        }
    }
}

/// What the app tells the script.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum FindCommand {
    /// What a find looks for, and where.
    Find {
        pane: FindPane,
        open: bool,
        agent: Option<AgentId>,
        query: String,
        match_case: bool,
        /// The file the file view shows: another one starts from its view.
        target: String,
    },
    Step {
        pane: FindPane,
        forward: bool,
    },
}

impl FindCommand {
    fn of(state: &AppState, drafts: &Drafts, pane: FindPane, place: FindPlace) -> Self {
        let agent = match place {
            FindPlace::Main => state.ui.selected,
            FindPlace::Window { id } => state.ui.popouts.get(&id).and_then(|popout| popout.shown),
        };
        let open = agent.is_some_and(|agent| {
            find::is_open(state, pane, agent) && place.finds_in(state, pane, agent)
        });
        let draft = agent
            .filter(|_| open)
            .and_then(|agent| drafts.finds.get(pane, agent));
        let target = match pane {
            FindPane::Chat => String::new(),
            FindPane::File => agent
                .and_then(|agent| state.ui.file_view(agent))
                .map(|view| view.path.display().to_string())
                .unwrap_or_default(),
        };
        Self::Find {
            pane,
            open,
            agent,
            query: draft.map(|draft| draft.query.clone()).unwrap_or_default(),
            match_case: draft.is_some_and(|draft| draft.match_case),
            target,
        }
    }
}

/// The window a find's script runs in. The file's find follows the dock the file actions act on,
/// and only that dock's window finds in it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum FindPlace {
    Main,
    /// A pop-out window, which finds in the tab it shows and has no chat.
    Window {
        id: PopoutId,
    },
}

impl FindPlace {
    /// Whether this window's script finds in `agent`'s `pane`.
    fn finds_in(self, state: &AppState, pane: FindPane, agent: AgentId) -> bool {
        let dock = state.ui.active_files_dock(agent);
        match (self, pane) {
            (Self::Main, FindPane::Chat) => true,
            (Self::Main, FindPane::File) => !matches!(dock, Dock::Window(_)),
            (Self::Window { .. }, FindPane::Chat) => false,
            (Self::Window { id }, FindPane::File) => dock == Dock::Window(id),
        }
    }
}

/// In a pop-out window, the find's field takes Esc itself. In the main window, the page script
/// takes it. The find's own script takes Enter in every window.
#[derive(Clone, Copy)]
struct OwnFieldKeys;

/// The running script, for the bars' buttons, and the last request for the focus a field took.
#[derive(Clone, Copy)]
struct FindScript {
    script: Eval,
    focus_taken: CopyValue<u64>,
}

impl FindScript {
    fn step(self, pane: FindPane, forward: bool) {
        if let Err(error) = self.script.send(FindCommand::Step { pane, forward }) {
            tracing::warn!("cannot step the find: {error}");
        }
    }
}

/// Runs the find's script for the window's life, and keeps it in step with the finds.
pub(super) fn use_find(cockpit: Cockpit, place: FindPlace) {
    let script = use_hook(|| {
        let mut script = document::eval(SCRIPT);
        if let Err(error) = script.send(Settings::new()) {
            tracing::warn!("cannot start the find's script: {error}");
        }
        spawn(async move {
            loop {
                match script.recv::<FindReport>().await {
                    Ok(report) => cockpit.with_drafts(|_, drafts| drafts.finds.report(&report)),
                    Err(error) => {
                        tracing::warn!("the find's script stopped: {error}");
                        return;
                    }
                }
            }
        });
        script
    });
    let focus_taken = use_hook(|| CopyValue::new(0_u64));
    use_context_provider(|| FindScript {
        script,
        focus_taken,
    });
    for pane in [FindPane::Chat, FindPane::File] {
        let command = use_memo(move || {
            FindCommand::of(&cockpit.state.read(), &cockpit.drafts.read(), pane, place)
        });
        use_effect(move || {
            if let Err(error) = script.send(command()) {
                tracing::warn!("cannot update the find: {error}");
            }
        });
    }
}

/// The chat's find, under the header. Each agent keeps its own: a switch shows the other agent's
/// at once, and only the agent that closes its find sees it leave.
#[component]
pub(super) fn ChatFindBar() -> Element {
    let cockpit: Cockpit = use_context();
    // Before the early return below: hooks run in the same order at every render.
    let UndrawnRows {
        count,
        mut draw_all,
    } = use_context();
    let state = cockpit.state.read();
    let selected = state.ui.selected;
    let open = selected.filter(|agent| state.ui.chat_finds.contains(agent));
    let history = open
        .and_then(|agent| state.agents.get(&agent))
        .map(|entry| entry.transcript.history().clone());
    drop(state);
    let Some(shown) = use_agent_presence(selected, open) else {
        return rsx! {};
    };
    let agent = shown.agent;
    let found = cockpit
        .drafts
        .read()
        .finds
        .get(FindPane::Chat, agent)
        .and_then(|draft| draft.found);
    let folded = found.map_or(0, |found| found.folded);
    let undrawn = count()
        .filter(|count| count.agent == agent)
        .map_or(0, |count| count.rows);
    rsx! {
        div {
            key: "{shown.opening}",
            class: shown.class("find-strip"),
            inert: shown.leaving.then_some(true),
            role: "search",
            aria_label: "Find in the chat",
            FindControls { pane: FindPane::Chat, agent }
            div { class: "find-notes",
                if folded > 0 {
                    span { class: "find-note", title: "Their calls open as the find reaches them",
                        span { class: "find-note-count", "{folded}" }
                        " of them in folded calls"
                    }
                }
                if undrawn > 0 {
                    span { class: "find-note",
                        span { class: "find-note-count", "{undrawn}" }
                        if undrawn == 1 { " older row is not searched." } else { " older rows are not searched." }
                    }
                    button {
                        class: "link-button find-load",
                        onclick: move |_| draw_all.set(Some(agent)),
                        "Search them"
                    }
                }
                match history {
                    Some(history) if history.can_load_older() => rsx! {
                        span { class: "find-note", "Older messages are not loaded." }
                        button {
                            class: "link-button find-load",
                            onclick: move |_| cockpit.change(|state| actions::load_older(state, agent)),
                            "Load them"
                        }
                    },
                    Some(HistoryState::LoadingOlder) => rsx! {
                        span { class: "find-note", role: "status",
                            span { class: "spinner", aria_hidden: true }
                            "Loading older messages"
                        }
                    },
                    _ => rsx! {},
                }
            }
            CloseButton { pane: FindPane::Chat, agent }
        }
    }
}

/// The find of a pop-out window's file: its script, and the keys of its field.
pub(super) fn use_window_find(cockpit: Cockpit, id: PopoutId) {
    use_find(cockpit, FindPlace::Window { id });
    use_context_provider(|| OwnFieldKeys);
}

/// The file view's find, over the top right of the file. As the chat's, a switch shows the other
/// agent's at once, and only the agent that closes its find sees it leave.
#[component]
pub(super) fn FileFindBox(agent: AgentId, open: bool) -> Element {
    let Some(shown) = use_agent_presence(Some(agent), open.then_some(agent)) else {
        return rsx! {};
    };
    let agent = shown.agent;
    rsx! {
        div {
            key: "{shown.opening}",
            id: (!shown.leaving).then_some(FILE_BOX_ID),
            class: shown.class("find-box"),
            inert: shown.leaving.then_some(true),
            role: "search",
            aria_label: "Find in the file",
            FindControls { pane: FindPane::File, agent }
            CloseButton { pane: FindPane::File, agent }
        }
    }
}

/// The field, the count, the case toggle and the arrows.
#[component]
fn FindControls(pane: FindPane, agent: AgentId) -> Element {
    let cockpit: Cockpit = use_context();
    let finder: FindScript = use_context();
    let own_keys = try_use_context::<OwnFieldKeys>().is_some();
    let field_id = field_id(pane);
    let drafts = cockpit.drafts.read();
    let draft = drafts.finds.get(pane, agent).cloned().unwrap_or_default();
    drop(drafts);
    // Each request for the focus goes to one field, once: a field drawn again later, as after a
    // switch to another agent, leaves the focus where it is.
    use_effect(move || {
        let request = cockpit.state.read().ui.find_focus;
        let mut taken = finder.focus_taken;
        if request.pane == pane && request.serial != *taken.peek() {
            taken.set(request.serial);
            bridge::select_field(field_id);
        }
    });
    // The field takes its text when it mounts, so a render that lags behind the typing never
    // writes an older query back over the keys typed since. A find opened on a selection, or
    // another agent's find, mounts it again with its query.
    let serial = use_memo(move || cockpit.state.read().ui.find_focus.serial);
    let field_key = format!("{}-{}", agent.get(), serial());
    let count = count_text(&draft);
    let none = draft.found.is_some_and(|found| found.total == 0) && !draft.query.is_empty();
    let match_case = draft.match_case;
    let placeholder = match pane {
        FindPane::Chat => "Find in the chat",
        FindPane::File => "Find in the file",
    };
    rsx! {
        label { class: if none { "find-field none" } else { "find-field" },
            Icon { kind: IconKind::Search, size: 13 }
            for key in [field_key] {
                input {
                    key: "{key}",
                    id: field_id,
                    r#type: "text",
                    placeholder,
                    aria_label: placeholder,
                    spellcheck: false,
                    autocomplete: "off",
                    initial_value: "{draft.query}",
                    oninput: move |event| {
                        let query = event.value();
                        cockpit.with_drafts(|_, drafts| drafts.finds.get_mut(pane, agent).query = query);
                    },
                    onkeydown: move |event: KeyboardEvent| {
                        if own_keys && event.key() == Key::Escape {
                            event.prevent_default();
                            event.stop_propagation();
                            close(cockpit, pane, agent);
                        }
                    },
                }
            }
        }
        span { class: if none { "find-count none" } else { "find-count" }, aria_live: "polite", "{count}" }
        button {
            class: "find-button find-case",
            aria_pressed: match_case,
            aria_label: "Match case",
            title: "Match case",
            onclick: move |_| {
                cockpit.with_drafts(|_, drafts| {
                    let draft = drafts.finds.get_mut(pane, agent);
                    draft.match_case = !draft.match_case;
                });
            },
            "Aa"
        }
        span { class: "find-separator", aria_hidden: true }
        button {
            class: "find-button",
            aria_label: "Previous match",
            title: "Previous match (Shift+Enter)",
            onclick: move |_| finder.step(pane, false),
            Icon { kind: IconKind::ChevronUp, size: 14 }
        }
        button {
            class: "find-button",
            aria_label: "Next match",
            title: "Next match (Enter)",
            onclick: move |_| finder.step(pane, true),
            Icon { kind: IconKind::ChevronDown, size: 14 }
        }
    }
}

#[component]
fn CloseButton(pane: FindPane, agent: AgentId) -> Element {
    let cockpit: Cockpit = use_context();
    rsx! {
        button {
            class: "find-button find-close",
            aria_label: "Close the find",
            title: "Close (Esc)",
            onclick: move |_| close(cockpit, pane, agent),
            Icon { kind: IconKind::Close, size: 14 }
        }
    }
}

/// Closes the find, and gives the focus back to where the pane takes keys.
fn close(cockpit: Cockpit, pane: FindPane, agent: AgentId) {
    cockpit.update(|state| {
        find::close(state, pane, agent);
    });
    focus_after_find(pane);
}

/// Gives the focus to where `pane` takes keys, once its find closed from its field or its button.
pub fn focus_after_find(pane: FindPane) {
    match pane {
        FindPane::Chat => bridge::focus_field(COMPOSER_ID),
        FindPane::File => {
            bridge::focus_selector(format!("[{FILE_VIEW_ATTRIBUTE}][{ACTIVE_ATTRIBUTE}]"));
        }
    }
}

fn field_id(pane: FindPane) -> &'static str {
    match pane {
        FindPane::Chat => CHAT_FIELD_ID,
        FindPane::File => FILE_FIELD_ID,
    }
}

/// "3 of 28", "10000+" past the limit, or "No results". Nothing before the text or the page's
/// first count.
fn count_text(draft: &FindDraft) -> String {
    let Some(found) = draft.found.filter(|_| !draft.query.is_empty()) else {
        return String::new();
    };
    let more = if found.capped { "+" } else { "" };
    match found.current {
        _ if found.total == 0 => "No results".to_owned(),
        Some(current) => format!("{current} of {}{more}", found.total),
        None => format!("{}{more}", found.total),
    }
}

#[cfg(test)]
mod tests {
    use cockpit_app::state::find::Found;
    use serde_json::json;

    use super::*;

    #[test]
    fn the_count_says_where_the_find_is() {
        let draft = |query: &str, found: Option<Found>| FindDraft {
            query: query.to_owned(),
            match_case: false,
            found,
        };
        let found = Found {
            current: Some(3),
            total: 28,
            folded: 0,
            capped: false,
        };

        assert_eq!(count_text(&draft("column", Some(found))), "3 of 28");
        assert_eq!(
            count_text(&draft(
                "e",
                Some(Found {
                    capped: true,
                    total: 1_000,
                    ..found
                })
            )),
            "3 of 1000+"
        );
        assert_eq!(
            count_text(&draft(
                "columnz",
                Some(Found {
                    current: None,
                    total: 0,
                    ..found
                })
            )),
            "No results"
        );
        assert_eq!(count_text(&draft("", Some(found))), "");
        assert_eq!(count_text(&draft("column", None)), "");
    }

    /// The script reads these fields by name: a rename in Rust would make it read `undefined`.
    #[test]
    fn the_settings_the_script_reads_are_pinned() {
        let expected = json!({
            "chat_scroll_id": "chat-scroll",
            "entry_class": "transcript-entry",
            "file_view_attribute": "data-file-view",
            "active_attribute": "data-active",
            "file_body_class": "file-body",
            "file_loading_class": "file-loading",
            "file_box_id": "file-find-box",
            "chat_field_id": "chat-find-field",
            "file_field_id": "file-find-field",
            "skip_selector": ".find-skip, .find-chip, [aria-hidden=\"true\"], .fold-lines",
            "skip_class": "find-skip",
            "block_selector": "p, li, pre, td, th, h1, h2, h3, h4, h5, h6, blockquote, div, button",
            "chip_class": "find-chip",
            "dialog_selector": ".overlay",
            "records_keys_selector": "[data-records-keys]",
            "clip_selector": ".io-clip, .message-clip",
            "fold_button_class": "fold-lines",
            "current_attribute": "data-find-current",
            "reveal_event": "yetack-find-reveal",
            "max_matches": 10_000,
            "max_highlighted": 300,
            "highlight_margin_views": 1.0,
            "rerun_ms": 250,
            "view_margin_px": 24,
            "reveal_at": 0.35,
            "open_wait_ms": 1_500,
        });

        let settings = serde_json::to_value(Settings::new()).unwrap();

        assert_eq!(settings, expected);
    }

    /// The script reads these fields by name: a rename in Rust would make it read `undefined`.
    #[test]
    fn the_fields_the_script_reads_are_pinned() {
        let command = FindCommand::Find {
            pane: FindPane::File,
            open: true,
            agent: Some(AgentId::new(3)),
            query: "column".to_owned(),
            match_case: true,
            target: "src/lexer.rs".to_owned(),
        };
        let step = FindCommand::Step {
            pane: FindPane::Chat,
            forward: false,
        };
        let report = r#"{"pane":"chat","agent":3,"query":"col","match_case":false,"current":2,"total":9,"folded":4,"capped":false}"#;

        assert_eq!(
            serde_json::to_value(command).unwrap(),
            json!({
                "type": "find",
                "pane": "file",
                "open": true,
                "agent": 3,
                "query": "column",
                "match_case": true,
                "target": "src/lexer.rs",
            })
        );
        assert_eq!(
            serde_json::to_value(step).unwrap(),
            json!({ "type": "step", "pane": "chat", "forward": false })
        );
        let report: FindReport = serde_json::from_str(report).unwrap();
        assert_eq!(report.found.current, Some(2));
        assert_eq!(report.found.folded, 4);
    }
}
