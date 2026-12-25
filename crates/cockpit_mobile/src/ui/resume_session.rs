//! The new agent form's "Resume a session" tab: the search field, the sessions whose title or
//! folder holds the query, those found inside the conversations, the session a pasted id names, and
//! the foot that brings older sessions.

use std::time::Instant;

use cockpit_app::format;
use cockpit_app::state::past_sessions::{
    self, Foot, FoundSection, IdSection, OlderSessions, ResumeView, SEARCH_PAUSE, SearchStatus,
    StartingProgram,
};
use cockpit_app::state::product::Product;
use cockpit_app::state::{Loadable, NewAgentForm, actions};
use cockpit_protocol::{HarnessKind, MatchedLine, PastSession, SessionId};
use dioxus::prelude::*;

use super::growing::use_growing;
use super::icons::{Icon, IconKind};
use super::new_agent::{FolderPath, FormTarget};
use super::parts::{Button, ButtonKind};
use crate::phone::{Clock, Phone};

/// The sessions drawn at once, and with each part after them.
const FIRST_ROWS: usize = 20;
const MORE_ROWS: usize = 40;

/// The widths of the titles that stand for sessions on their way.
const LOADING_ROWS: [&str; 5] = ["52%", "38%", "60%", "44%", "56%"];

#[component]
pub fn ResumeSession(form: NewAgentForm) -> Element {
    let phone: Phone = use_context();
    use_search_pause(phone);
    let query = use_hook(|| phone.drafts.peek().new_agent.sessions.query.clone());
    let (listing, starting_program, note, searches, unavailable) = {
        let state = phone.state.read();
        let known = state.machines.get(form.machine);
        let machine = known.map_or("", |known| known.daemon.machine.as_str());
        (
            past_sessions::listing(&state),
            past_sessions::starting_program(&state),
            past_sessions::listed_note(&state, machine),
            past_sessions::searches(&state),
            past_sessions::unavailable(&state),
        )
    };
    let starting = form.starting;
    let asked = (form.machine, form.profile);
    rsx! {
        main { class: "page-scroll",
            div {
                class: if starting { "form resting" } else { "form" },
                inert: starting.then_some(true),
                FormTarget { form }
                if let Some(unavailable) = &unavailable {
                    p { class: "form-hint", "{unavailable}" }
                } else {
                    label { class: "sheet-filter sessions-search",
                        Icon { kind: IconKind::Search, size: 18 }
                        input {
                            class: "sheet-filter-input",
                            r#type: "text",
                            enterkeyhint: "search",
                            autocapitalize: "off",
                            aria_label: "Find a session",
                            placeholder: past_sessions::search_placeholder(searches),
                            initial_value: "{query}",
                            oninput: move |event: FormEvent| type_query(phone, event.value()),
                        }
                    }
                    p { class: "form-hint", "{note}" }
                }
            }
            if unavailable.is_none() {
                match listing {
                    Loadable::NotRequested | Loadable::Loading => rsx! {
                        div { role: "status", aria_label: "Loading the sessions",
                            for width in LOADING_ROWS {
                                div { key: "{width}", class: "session-row", aria_hidden: true,
                                    span { class: "skeleton", style: "width: {width}" }
                                }
                            }
                            // Keyed by who is asked: another profile's program starts the line's
                            // wait again.
                            for program in starting_program {
                                p { key: "{asked:?}", class: "sheet-empty program-starting",
                                    span {
                                        "{program.words}"
                                        ProgramWait { program }
                                    }
                                }
                            }
                        }
                    },
                    Loadable::Failed(error) => rsx! {
                        div { class: "sessions-foot appear",
                            p { class: "form-error", role: "alert", "The sessions did not load: {error}" }
                            Button {
                                kind: ButtonKind::Plain,
                                onclick: move |()| phone.update(|state, _| past_sessions::list_again(state)),
                                "Try again"
                            }
                        }
                    },
                    Loadable::Loaded(()) => rsx! {
                        Sessions { starting }
                    },
                }
            }
        }
    }
}

/// ", 45 s", which the clock draws again each second. A screen reader hears the words alone, once.
#[component]
fn ProgramWait(program: StartingProgram) -> Element {
    let Clock(clock) = use_context::<Clock>();
    clock.read();
    let waited = program.waited(Instant::now());
    rsx! {
        span { aria_hidden: true, ", {waited}" }
    }
}

/// Keeps the query typed.
fn type_query(phone: Phone, text: String) {
    let mut drafts = phone.drafts;
    actions::session_query(&mut drafts.write(), text, now());
    let changes = past_sessions::typed_needs_state(&phone.state.peek(), &drafts.peek());
    if changes {
        phone.update_form(|_, state, drafts| past_sessions::typed(state, drafts));
    }
}

/// Searches the conversations once the field stays still, also for a query typed before the tab
/// closed.
fn use_search_pause(phone: Phone) {
    let typed_at = use_memo(move || phone.drafts.read().new_agent.session_typed_at);
    use_effect(move || {
        if typed_at().is_none() {
            return;
        }
        spawn(async move {
            tokio::time::sleep(SEARCH_PAUSE).await;
            let now = now();
            let ended = past_sessions::pause_ended(&phone.state.peek(), &phone.drafts.peek(), now);
            if ended {
                phone.update_form(|_, state, drafts| past_sessions::settle(state, drafts, now));
            }
        });
    });
}

/// The clock of the pause's timer, which a test may hold.
fn now() -> Instant {
    tokio::time::Instant::now().into_std()
}

/// What the tab lists once the sessions loaded.
#[component]
fn Sessions(starting: bool) -> Element {
    let phone: Phone = use_context();
    // The session whose Resume was pressed: its button spins until its agent starts.
    let pressed = use_signal(|| None::<SessionId>);
    let (view, foot, nothing) = {
        let (state, drafts) = (phone.state.read(), phone.drafts.read());
        let view = past_sessions::view(&state, &drafts);
        let foot = past_sessions::foot(&state, &view);
        (view, foot, past_sessions::nothing_listed(&state, &drafts))
    };
    let (titled, found, id) = match view {
        ResumeView::Plain(titled) => (titled, None, None),
        ResumeView::Sections { titled, found } => (titled, Some(found), None),
        ResumeView::Id(section) => (Vec::new(), None, Some(section)),
    };
    let headed = found.is_some() && !titled.is_empty();
    let empty = titled.is_empty() && found.is_none() && id.is_none();
    let drawn = use_growing(titled.len(), FIRST_ROWS, MORE_ROWS);
    rsx! {
        if empty {
            p { class: "sheet-empty appear", "{nothing}" }
        }
        if headed {
            h2 { class: "sheet-title appear", "{past_sessions::TITLED_HEADING}" }
        }
        // Keyed by position: the daemon's list does not promise one entry per session.
        for (index , session) in titled.into_iter().take(drawn).enumerate() {
            SessionRow { key: "{index}", session, starting, pressed }
        }
        if let Some(section) = found {
            Found { section, starting, pressed }
        }
        if let Some(section) = id {
            WithId { section, starting, pressed }
        }
        if let Some(foot) = foot {
            FootLine { foot }
        }
    }
}

/// The sessions whose conversation holds the query, which come in as the search finds them.
#[component]
fn Found(section: FoundSection, starting: bool, pressed: Signal<Option<SessionId>>) -> Element {
    let phone: Phone = use_context();
    let (answers, harness) = {
        let state = phone.state.read();
        let form = state.ui.pages.new_agent();
        (
            form.is_some_and(|form| form.resume.include_answers),
            past_sessions::harness(&state),
        )
    };
    let speaker = Product::from(harness).named();
    let (running, status) = match section.status {
        SearchStatus::Running(text) => (true, Some(text)),
        SearchStatus::Ended(text) => (false, Some(text)),
        SearchStatus::Quiet => (false, None),
    };
    rsx! {
        h2 { class: "sheet-title appear", "{past_sessions::FOUND_HEADING}" }
        label { class: "check-row appear",
            input {
                r#type: "checkbox",
                checked: answers,
                onchange: move |_| phone.update_form(|_, state, drafts| {
                    past_sessions::toggle_answers(state, drafts);
                }),
            }
            "Include {speaker}'s answers"
        }
        if let Some(status) = status {
            p { class: "sheet-empty", role: "status",
                if running {
                    span { class: "spinner", aria_hidden: true }
                }
                "{status}"
            }
        }
        for row in section.rows {
            SessionRow {
                key: "{row.session.profile.get()}-{row.session.id.as_str()}",
                session: row.session,
                matched: SpokenLine { harness, line: row.line },
                starting,
                pressed,
            }
        }
    }
}

/// The session the query names, or why there is none.
#[component]
fn WithId(section: IdSection, starting: bool, pressed: Signal<Option<SessionId>>) -> Element {
    let note = section.note();
    rsx! {
        h2 { class: "sheet-title appear", "{past_sessions::ID_HEADING}" }
        if let IdSection::Found(session) = section {
            SessionRow { session, starting, pressed }
        }
        if let Some(note) = note {
            p { class: "sheet-empty", role: "status", "{note}" }
        }
    }
}

/// The line of a conversation that holds the query, of a session of this program, which names who
/// said it.
#[derive(Debug, Clone, PartialEq)]
struct SpokenLine {
    harness: HarnessKind,
    line: MatchedLine,
}

#[component]
fn SessionRow(
    session: PastSession,
    matched: Option<SpokenLine>,
    starting: bool,
    pressed: Signal<Option<SessionId>>,
) -> Element {
    let phone: Phone = use_context();
    let Clock(now) = use_context();
    let last_used = past_sessions::last_used(&session);
    let turns = past_sessions::turns_text(&session);
    let busy = starting && pressed.read().as_ref() == Some(&session.id);
    let (id, profile) = (session.id.clone(), session.profile);
    let resume = move |_| {
        let id = id.clone();
        pressed.set(Some(id.clone()));
        phone.change(|state, _| actions::resume_session(state, id, profile));
    };
    rsx! {
        div { class: "session-row appear",
            div { class: "session-text",
                span { class: "session-title", title: "{session.title}", "{session.title}" }
                if let Some(SpokenLine { harness , line }) = matched {
                    span { class: "session-line",
                        "{past_sessions::speaker_label(harness, &line)}: {line.before}"
                        mark { class: "session-hit", "{line.matched}" }
                        "{line.after}"
                    }
                }
                FolderPath { folder: session.folder }
            }
            div { class: "session-meta",
                if let Some(at) = last_used {
                    span { {format::ago(at, now())} }
                }
                if let Some(turns) = turns {
                    span { "{turns}" }
                }
            }
            button {
                class: "button quiet",
                r#type: "button",
                aria_label: "Resume {session.title}",
                aria_busy: busy,
                disabled: starting,
                onclick: resume,
                if busy {
                    span { class: "spinner", aria_hidden: true }
                } else {
                    "Resume"
                }
            }
        }
    }
}

/// "The 100 newest of 540 sessions." and the button that brings the next ones.
#[component]
fn FootLine(foot: Foot) -> Element {
    let phone: Phone = use_context();
    rsx! {
        div { class: "sessions-foot appear",
            p { "{foot.text}" }
            if let OlderSessions::Failed(message) = &foot.older {
                p { class: "form-error", role: "alert", "They did not load: {message}" }
            }
            Button {
                kind: ButtonKind::Plain,
                busy: foot.older.is_loading(),
                onclick: move |()| phone.change(|state, _| past_sessions::show_older(state)),
                "{past_sessions::SHOW_OLDER}"
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use cockpit_app::state::NewAgentTab;

    use super::*;
    use crate::demo;
    use crate::phone::testing;

    #[expect(non_snake_case, reason = "a component")]
    fn ResumeTab() -> Element {
        let phone: Phone = use_context();
        let form = phone.state.read().ui.pages.new_agent().cloned();
        rsx! {
            if let Some(form) = form.filter(|form| form.tab == NewAgentTab::Resume) {
                ResumeSession { form }
            }
        }
    }

    /// The tab closes before the typing pauses, and shows again.
    #[tokio::test(start_paused = true)]
    async fn a_query_typed_before_the_tab_closed_is_searched_when_it_shows_again() {
        let (state, own) = demo::scene(demo::Scene::ResumeSession);
        let mut dom = testing::dom(state, own, ResumeTab);
        dom.rebuild_in_place();
        let phone = testing::phone(&dom);
        let show = |dom: &VirtualDom, tab| {
            dom.in_scope(ScopeId::APP, || {
                phone.update(|state, _| {
                    actions::with_new_agent_form(state, |form| form.tab = tab);
                });
            });
        };
        let settled = || {
            let state = phone.state.peek();
            let form = state.ui.pages.new_agent();
            form.and_then(|form| form.resume.settled.clone())
        };

        dom.in_scope(ScopeId::APP, || type_query(phone, "report".to_owned()));
        show(&dom, NewAgentTab::Start);
        testing::run_for(&mut dom, SEARCH_PAUSE + SEARCH_PAUSE / 5).await;
        let while_closed = settled();
        show(&dom, NewAgentTab::Resume);
        testing::run_until(&mut dom, || settled().is_some()).await;

        assert_eq!(while_closed, None);
        assert_eq!(settled().as_deref(), Some("report"));
    }
}
