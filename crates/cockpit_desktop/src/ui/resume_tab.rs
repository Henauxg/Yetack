//! The new agent page's "Resume a session" tab: the search field, the sessions whose title or
//! folder holds the query, the ones found inside the conversations, the session a pasted id
//! names, and the foot that brings older sessions.

use cockpit_app::format;
use cockpit_app::state::past_sessions::{
    self, Foot, FoundSection, IdSection, OlderSessions, ResumeView, SearchStatus,
};
use cockpit_app::state::product::Product;
use cockpit_app::state::{Loadable, actions, profiles};
use cockpit_protocol::{HarnessKind, MatchedLine, PastSession, SessionMatch};
use dioxus::prelude::*;

use crate::bridge::HIGHLIGHTED_CLASS;
use crate::connection::{Clock, Cockpit};
use crate::local;
use crate::ui::dialogs::{PointerMoves, use_pointer_moves};
use crate::ui::new_agent_page::{FolderPath, PLACEHOLDER_WIDTHS};
use crate::ui::presence::{LEAVING, Presence, use_presence, use_rows_presence};
use crate::ui::search_field::SearchField;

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
    let query_seed = use_hook(|| cockpit.drafts.peek().new_agent.sessions.query.clone());
    let (listing, machine, of_one_profile, searches) = {
        let state = cockpit.state.read();
        let form_machine = match state.ui.pages.new_agent() {
            Some(form) => form.machine,
            None => local::THIS,
        };
        let known = state
            .machines
            .get(form_machine)
            .unwrap_or(local::this(&state));
        (
            past_sessions::listing(&state),
            known.daemon.machine.clone(),
            profiles::resume_profile(&state).is_some(),
            past_sessions::searches(&state),
        )
    };
    let unavailable = past_sessions::unavailable(&cockpit.state.read());
    let starting_program = {
        let state = cockpit.state.read();
        let form = state.ui.pages.new_agent();
        let asked = form.map(|form| (form.machine, profiles::new_agent_profile(&state, form)));
        asked.zip(past_sessions::starting_program(&state))
    };
    if let Some(note) = unavailable {
        return rsx! {
            div { class: "page-body",
                span { class: "page-note", "{note}" }
            }
        };
    }
    let placeholder = if searches {
        SEARCH_PLACEHOLDER
    } else {
        FILTER_PLACEHOLDER
    };
    rsx! {
        div { class: "page-body",
            div { class: "resume-tools",
                SearchField {
                    id: SESSION_SEARCH_ID,
                    class: "folder-field session-search",
                    field_class: "folder-input",
                    aria_label: "Find a session",
                    placeholder,
                    seed: query_seed,
                    hint: "Enter",
                    on_input: move |query| cockpit.type_session_query(query),
                    on_step: move |direction| cockpit.with_drafts(|state, drafts| actions::session_move(state, drafts, direction)),
                    on_enter: move |()| cockpit.change_with_drafts(|state, drafts| actions::session_pick(state, drafts, None)),
                }
            }
            if of_one_profile {
                span { class: "page-note", "This profile's sessions on {machine} that no agent runs now, newest first." }
            } else {
                span { class: "page-note", "Sessions on {machine} that no agent runs now, newest first." }
            }
            match listing {
                Loadable::NotRequested | Loadable::Loading => rsx! {
                    div { class: "session-list", role: "status", aria_label: "Loading the sessions",
                        // Keyed by who is asked: another profile's program starts the line's wait
                        // again.
                        for (asked, line) in starting_program {
                            div { key: "{asked:?}", class: "resume-fold resume-starting",
                                div { class: "resume-fold-clip",
                                    span { class: "page-note", "{line}" }
                                }
                            }
                        }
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
                    div { class: "resume-foot",
                        span { class: "page-note", "The sessions did not load: {error}" }
                        button {
                            class: "button small",
                            onclick: move |_| cockpit.update(past_sessions::list_again),
                            "Try again"
                        }
                    }
                },
                Loadable::Loaded(()) => rsx! {
                    ResumeBody { starting, of_one_profile }
                },
            }
        }
    }
}

/// What the tab lists once the sessions loaded.
#[component]
fn ResumeBody(starting: bool, of_one_profile: bool) -> Element {
    let cockpit: Cockpit = use_context();
    let (view, foot, highlighted, searching) = {
        let drafts = cockpit.drafts.read();
        let state = cockpit.state.read();
        let view = past_sessions::view(&state, &drafts);
        let foot = past_sessions::foot(&state, &view);
        let searching = drafts.new_agent.sessions.is_searching();
        (view, foot, drafts.new_agent.sessions.highlighted, searching)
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
    } else if of_one_profile {
        "No past session of this profile."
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
    let (include_answers, harness) = {
        let state = cockpit.state.read();
        let include_answers = state
            .ui
            .pages
            .new_agent()
            .is_some_and(|form| form.resume.include_answers);
        (include_answers, past_sessions::harness(&state))
    };
    let speaker = Product::from(harness).named();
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
                format!("{}-{}", row.session.profile.get(), row.session.id.as_str()),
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
                span { "Include {speaker}'s answers" }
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
                        line: Some(RowLine::Matched(harness, row.value.line)),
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
    /// Of a session of this program, which names who said it.
    Matched(HarnessKind, MatchedLine),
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
    let last_used = past_sessions::last_used(&session);
    let turns = past_sessions::turns_text(&session);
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
                    && cockpit.drafts.peek().new_agent.sessions.highlighted != index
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
                    Some(RowLine::Matched(harness, matched)) => rsx! {
                        span { class: "session-line", title: "{past_sessions::matched_text(harness, &matched)}",
                            span { class: "session-speaker", "{past_sessions::speaker_label(harness, &matched)}: " }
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
                if let Some(at) = last_used {
                    span { "{format::ago(at, now())}" }
                }
                if let Some(turns) = turns {
                    span { "{turns}" }
                }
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

#[cfg(test)]
mod tests {
    use std::cell::Cell;
    use std::collections::BTreeMap;

    use cockpit_app::state::fixtures::acp_state;
    use cockpit_app::state::pages::Page;
    use cockpit_app::state::past_sessions::SessionCounts;
    use cockpit_app::state::{AppState, NewAgentForm, NewAgentTab};
    use cockpit_protocol::{Profile, ProfileId};
    use dioxus::dioxus_core::Mutation;

    use super::*;
    use crate::connection;

    thread_local! {
        static COCKPIT: Cell<Option<Cockpit>> = const { Cell::new(None) };
    }

    /// The profile of the second program.
    fn goose() -> ProfileId {
        ProfileId::new(2)
    }

    /// The tab on the first of two programs, which both list their sessions.
    fn two_programs() -> AppState {
        let mut state = acp_state("opencode acp", Vec::new());
        let second = acp_state("goose acp", Vec::new());
        let program = second
            .machines
            .get(local::THIS)
            .and_then(|known| known.profiles.first().cloned())
            .expect("the program has a profile");
        let known = state
            .machines
            .get_mut(local::THIS)
            .expect("this computer is known");
        known.profiles.push(Profile {
            id: goose(),
            ..program
        });
        known.sessions = Loadable::Loaded(Vec::new());
        known.session_counts = Some(SessionCounts::new());
        known.older_sessions = BTreeMap::from(
            [ProfileId::DEFAULT, goose()].map(|profile| (profile, OlderSessions::Loading)),
        );
        state.ui.pages.open(Page::NewAgent(NewAgentForm {
            tab: NewAgentTab::Resume,
            profile: Some(ProfileId::DEFAULT),
            ..NewAgentForm::default()
        }));
        state
    }

    #[component]
    fn Tab() -> Element {
        let cockpit = connection::use_test_cockpit(two_programs);
        COCKPIT.with(|slot| slot.set(Some(cockpit)));
        rsx! {
            ResumeTab { starting: false }
        }
    }

    /// The line waits a second before it shows, from the moment its element is made.
    #[test]
    fn another_program_starts_the_wait_of_its_line_again() {
        let line = "Starting goose to list its sessions…";
        let mut dom = VirtualDom::new(Tab);
        dom.rebuild_in_place();
        let mut cockpit = COCKPIT.with(Cell::get).expect("the tab gives its signals");

        dom.in_runtime(|| {
            if let Some(form) = cockpit.state.write().ui.pages.new_agent_mut() {
                form.profile = Some(goose());
            }
        });
        let edits = dom.render_immediate_to_vec().edits;

        let made = edits
            .iter()
            .any(|edit| matches!(edit, Mutation::CreateTextNode { value, .. } if value == line));
        assert!(made, "{edits:?}");
    }
}
