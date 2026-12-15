//! The new agent page's "Resume a session" tab: the search field, the sessions whose title or
//! folder holds the query, the ones found inside the conversations, the session a pasted id
//! names, and the foot that brings older sessions.

use cockpit_app::format;
use cockpit_app::machine::MachineId;
use cockpit_app::state::actions::{self, Direction};
use cockpit_app::state::past_sessions::{
    self, Foot, FoundSection, IdSection, OlderSessions, ResumeView, SearchStatus,
};
use cockpit_app::state::{Loadable, accounts};
use cockpit_protocol::{MatchedLine, PastSession, SessionMatch};
use dioxus::prelude::*;

use crate::bridge::{self, HIGHLIGHTED_CLASS, HighlightedList};
use crate::connection::{Clock, Cockpit};
use crate::local;
use crate::ui::dialogs::{PointerMoves, use_pointer_moves};
use crate::ui::icons::{Icon, IconKind};
use crate::ui::new_agent_page::{FolderPath, PLACEHOLDER_WIDTHS};
use crate::ui::presence::{LEAVING, Presence, use_presence, use_rows_presence};

/// The tab's search field.
const SESSION_SEARCH_ID: &str = "new-agent-session-search";

/// The placeholders of the search field, against a daemon that searches the conversations and
/// one that does not.
const SEARCH_PLACEHOLDER: &str =
    "Find a session by its title, folder or what was said, or paste its ID";
const FILTER_PLACEHOLDER: &str = "Find a session by its title or folder";

#[component]
pub fn ResumeTab(starting: bool) -> Element {
    let cockpit: Cockpit = use_context();
    let query = cockpit.drafts.read().new_agent.session_query.clone();
    // Follows the keyboard alone, as the other fields.
    let query_seed = use_hook(|| query.clone());
    let (loaded, machine, of_one_account, searches) = {
        let state = cockpit.state.read();
        let form_machine = match state.ui.pages.new_agent() {
            Some(form) => form.machine,
            None => MachineId::THIS,
        };
        let known = state
            .machines
            .get(form_machine)
            .unwrap_or(local::this(&state));
        let loaded = match &known.sessions {
            Loadable::Loaded(_) => Loadable::Loaded(()),
            Loadable::NotRequested => Loadable::NotRequested,
            Loadable::Loading => Loadable::Loading,
            Loadable::Failed(error) => Loadable::Failed(error.clone()),
        };
        let of_one_account = accounts::resume_account(&state).is_some();
        let searches = past_sessions::supports(known) == Some(true);
        (
            loaded,
            known.daemon.machine.clone(),
            of_one_account,
            searches,
        )
    };
    let placeholder = if searches {
        SEARCH_PLACEHOLDER
    } else {
        FILTER_PLACEHOLDER
    };
    rsx! {
        div { class: "page-body",
            div { class: "resume-tools",
                div { class: "folder-field session-search",
                    Icon { kind: IconKind::Search, size: 16 }
                    input {
                        id: SESSION_SEARCH_ID,
                        class: "folder-input",
                        r#type: "text",
                        spellcheck: false,
                        aria_label: "Find a session",
                        placeholder,
                        initial_value: "{query_seed}",
                        onmounted: move |_| bridge::focus_field_at_end(SESSION_SEARCH_ID),
                        oninput: move |event: FormEvent| cockpit.type_session_query(event.value()),
                        onkeydown: move |event: KeyboardEvent| match event.key() {
                            Key::ArrowDown => {
                                cockpit.with_drafts(|state, drafts| actions::session_move(state, drafts, Direction::Down));
                                bridge::scroll_to_highlighted(HighlightedList::DialogOrPage);
                            }
                            Key::ArrowUp => {
                                cockpit.with_drafts(|state, drafts| actions::session_move(state, drafts, Direction::Up));
                                bridge::scroll_to_highlighted(HighlightedList::DialogOrPage);
                            }
                            Key::Enter => cockpit.change_with_drafts(|state, drafts| actions::session_pick(state, drafts, None)),
                            _ => {}
                        },
                    }
                    span { class: "key-hint", "Enter" }
                }
            }
            if of_one_account {
                span { class: "page-note", "This account's Claude sessions on {machine} that no agent runs now, newest first." }
            } else {
                span { class: "page-note", "Claude sessions on {machine} that no agent runs now, newest first." }
            }
            match loaded {
                Loadable::NotRequested | Loadable::Loading => rsx! {
                    div { class: "session-list", role: "status", aria_label: "Loading the sessions",
                        for (index, width) in PLACEHOLDER_WIDTHS.iter().enumerate() {
                            div { key: "{index}", class: "session-row placeholder", aria_hidden: true,
                                span { class: "session-text",
                                    span { class: "skeleton skeleton-line", style: "width: 38%" }
                                    span { class: "skeleton skeleton-line", style: "width: {width}" }
                                }
                                span { class: "skeleton skeleton-line", style: "width: 64px" }
                            }
                        }
                    }
                },
                Loadable::Failed(error) => rsx! {
                    span { class: "page-note", "The sessions did not load: {error}" }
                },
                Loadable::Loaded(()) => rsx! {
                    ResumeBody { starting, of_one_account }
                },
            }
        }
    }
}

/// What the tab lists once the sessions loaded.
#[component]
fn ResumeBody(starting: bool, of_one_account: bool) -> Element {
    let cockpit: Cockpit = use_context();
    let (view, foot, highlighted, searching) = {
        let drafts = cockpit.drafts.read();
        let state = cockpit.state.read();
        let view = past_sessions::view(&state, &drafts);
        let foot = past_sessions::foot(&state, &view);
        let searching = !drafts.new_agent.session_query.trim().is_empty();
        (view, foot, drafts.new_agent.session_highlighted, searching)
    };
    let (titled, found, id) = match view {
        ResumeView::Plain(titled) => (titled, None, None),
        ResumeView::Sections { titled, found } => (titled, Some(found), None),
        ResumeView::Id(section) => (Vec::new(), None, Some(section)),
    };
    let headed = found.is_some() && !titled.is_empty();
    let first_found = titled.len();
    let found = use_presence(found);
    let foot = use_presence(foot);
    let empty_note = if searching {
        "No session matches."
    } else if of_one_account {
        "No past session of this account."
    } else {
        "No past session."
    };
    let empty =
        use_presence((titled.is_empty() && found.is_none() && id.is_none()).then_some(empty_note));
    let pointer = use_pointer_moves();
    rsx! {
        if let Some(shown) = empty {
            div {
                class: if shown.leaving { format!("resume-fold resume-empty {LEAVING}") } else { "resume-fold resume-empty".to_owned() },
                inert: shown.leaving.then_some(true),
                div { class: "resume-fold-clip",
                    span { class: "page-note", "{shown.value}" }
                }
            }
        }
        div { class: "session-list resume-list", role: "listbox", aria_label: "Sessions",
            Presence { open: headed,
                SectionFold {
                    h3 { class: "resume-section-title", "Title or folder" }
                }
            }
            // Keyed by position: the daemon's list does not promise one entry per session.
            for (index, session) in titled.into_iter().enumerate() {
                SessionRow {
                    key: "{index}",
                    index: Some(index),
                    pointer,
                    chosen: index == highlighted,
                    starting,
                    line: past_sessions::prompt_line(&session).map(|prompt| RowLine::Prompt(prompt.to_owned())),
                    session,
                    arrived: false,
                }
            }
            if let Some(shown) = found {
                div {
                    key: "found-{shown.opening}",
                    class: if shown.leaving { format!("resume-fold {LEAVING}") } else { "resume-fold".to_owned() },
                    inert: shown.leaving.then_some(true),
                    div { class: "resume-fold-clip",
                        FoundRows { section: shown.value, first: first_found, highlighted, starting, pointer }
                    }
                }
            }
            if let Some(section) = id {
                IdRows { section, chosen: highlighted == 0, starting, pointer }
            }
        }
        if let Some(shown) = foot {
            div {
                class: if shown.leaving { format!("resume-fold resume-foot-fold {LEAVING}") } else { "resume-fold resume-foot-fold".to_owned() },
                inert: shown.leaving.then_some(true),
                div { class: "resume-fold-clip",
                    FootLine { foot: shown.value }
                }
            }
        }
    }
}

/// A heading that folds open and shut with its section.
#[component]
fn SectionFold(children: Element) -> Element {
    rsx! {
        div { class: "resume-fold",
            div { class: "resume-fold-clip",
                div { class: "resume-section-head", {children} }
            }
        }
    }
}

/// "Found inside conversations": its head and its rows, which come in as the search finds them.
#[component]
fn FoundRows(
    section: FoundSection,
    first: usize,
    highlighted: usize,
    starting: bool,
    pointer: PointerMoves,
) -> Element {
    let cockpit: Cockpit = use_context();
    let include_answers = {
        let state = cockpit.state.read();
        state
            .ui
            .pages
            .new_agent()
            .is_some_and(|form| form.resume.include_answers)
    };
    let (running, status) = match section.status {
        SearchStatus::Running(text) => (true, Some(text)),
        SearchStatus::Ended(text) => (false, Some(text)),
        SearchStatus::Quiet => (false, None),
    };
    let keyed: Vec<(String, SessionMatch)> = section
        .rows
        .into_iter()
        .map(|row| {
            (
                format!("{}-{}", row.session.account.get(), row.session.id.as_str()),
                row,
            )
        })
        .collect();
    let rows = use_rows_presence(keyed);
    let mut index = first;
    rsx! {
        div { class: "resume-section-head",
            div { class: "resume-section-text",
                h3 { class: "resume-section-title", "Found inside conversations" }
                span { class: "resume-status", role: "status",
                    Presence { open: running,
                        span { class: "spinner resume-spinner", aria_hidden: true }
                    }
                    if let Some(status) = status {
                        span { class: "resume-status-text", "{status}" }
                    }
                }
            }
            label { class: "resume-answers",
                input {
                    r#type: "checkbox",
                    checked: include_answers,
                    onchange: move |_| cockpit.update_with_drafts(|state, drafts| past_sessions::toggle_answers(state, drafts)),
                }
                span { "Include Claude's answers" }
            }
        }
        for row in rows {
            {
                let this = (!row.leaving).then_some(index);
                if !row.leaving {
                    index += 1;
                }
                rsx! {
                    SessionRow {
                        key: "{row.key}",
                        index: this,
                        pointer,
                        chosen: this == Some(highlighted),
                        starting,
                        line: Some(RowLine::Matched(row.value.line)),
                        session: row.value.session,
                        arrived: row.arrived,
                    }
                }
            }
        }
    }
}

/// "Session with this ID": the session alone, or why there is none.
#[component]
fn IdRows(section: IdSection, chosen: bool, starting: bool, pointer: PointerMoves) -> Element {
    let note = match &section {
        IdSection::Loading => Some("Looking for this session…".to_owned()),
        IdSection::Found(_) => None,
        IdSection::Running => Some("An agent runs this session now.".to_owned()),
        IdSection::Missing(text) => Some(text.clone()),
        IdSection::Failed(message) => {
            Some(format!("The session could not be looked up: {message}"))
        }
    };
    rsx! {
        div { class: "resume-section-head",
            h3 { class: "resume-section-title", "Session with this ID" }
        }
        if let IdSection::Found(session) = section {
            SessionRow {
                index: Some(0),
                pointer,
                chosen,
                starting,
                line: past_sessions::prompt_line(&session).map(|prompt| RowLine::Prompt(prompt.to_owned())),
                session,
                arrived: true,
            }
        }
        if let Some(note) = note {
            span { class: "page-note resume-id-note", "{note}" }
        }
    }
}

/// The line under a row's title.
#[derive(Debug, Clone, PartialEq)]
enum RowLine {
    Prompt(String),
    Matched(MatchedLine),
}

/// A row whose `index` is `None` is leaving: it plays its exit animation and takes no input.
#[component]
fn SessionRow(
    index: Option<usize>,
    pointer: PointerMoves,
    chosen: bool,
    starting: bool,
    session: PastSession,
    line: Option<RowLine>,
    arrived: bool,
) -> Element {
    let cockpit: Cockpit = use_context();
    let leaving = index.is_none();
    let Clock(now) = use_context::<Clock>();
    let turns = format::count(
        usize::try_from(session.turns).unwrap_or(usize::MAX),
        "turn",
        "turns",
    );
    let mut class = "session-row".to_owned();
    if chosen {
        class.push(' ');
        class.push_str(HIGHLIGHTED_CLASS);
    }
    if arrived {
        class.push_str(" arrived");
    }
    if leaving {
        class.push(' ');
        class.push_str(LEAVING);
    }
    rsx! {
        button {
            class,
            role: "option",
            aria_selected: chosen,
            disabled: starting,
            inert: leaving.then_some(true),
            onmousemove: move |event: MouseEvent| {
                // Writing the drafts renders their readers: only a new row does.
                if let Some(index) = index
                    && pointer.moved(&event)
                    && !starting
                    && cockpit.drafts.peek().new_agent.session_highlighted != index
                {
                    cockpit.with_drafts(|state, drafts| actions::session_point(state, drafts, index));
                }
            },
            onclick: move |_| {
                if let Some(index) = index {
                    cockpit.change_with_drafts(|state, drafts| actions::session_pick(state, drafts, Some(index)));
                }
            },
            span { class: "session-text",
                span { class: "session-title-line",
                    span { class: "session-title", title: "{session.title}", "{session.title}" }
                }
                match line {
                    Some(RowLine::Prompt(prompt)) => rsx! {
                        span { class: "session-line", title: "{prompt}", "{prompt}" }
                    },
                    Some(RowLine::Matched(matched)) => rsx! {
                        span { class: "session-line", title: "{past_sessions::matched_text(&matched)}",
                            span { class: "session-speaker", "{past_sessions::speaker_label(&matched)}: " }
                            "{matched.before}"
                            mark { class: "session-hit", "{matched.matched}" }
                            "{matched.after}"
                        }
                    },
                    None => rsx! {},
                }
                FolderPath { folder: session.folder.clone() }
            }
            span { class: "session-meta",
                span { "{format::ago(session.last_activity, now())}" }
                span { "{turns}" }
            }
            span { class: "session-resume", "Resume" }
        }
    }
}

/// "The 100 newest of 540 sessions." and the button that brings the next ones.
#[component]
fn FootLine(foot: Foot) -> Element {
    let cockpit: Cockpit = use_context();
    let loading = foot.older == OlderSessions::Loading;
    rsx! {
        div { class: "resume-foot",
            span { class: "resume-foot-text", "{foot.text}" }
            if let OlderSessions::Failed(message) = &foot.older {
                span { class: "resume-foot-error", title: "{message}", "They did not load: {message}" }
            }
            button {
                class: "button small resume-older",
                disabled: loading,
                aria_busy: loading,
                onclick: move |_| cockpit.change(past_sessions::show_older),
                span { class: if loading { "resume-older-text hidden" } else { "resume-older-text" }, "Show older sessions" }
                if loading {
                    span { class: "spinner resume-older-spinner", role: "status", aria_label: "Loading older sessions" }
                }
            }
        }
    }
}
