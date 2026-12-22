//! What the file view shows for a name it found no file for, and for several files git ignores
//! that end with it. The card lists where the lookup looked, and offers the next step: the search
//! of all the ignored files, Stop while it runs, or a question to the agent.

use std::path::{Path, PathBuf};

use cockpit_app::path_style::PathStyle;
use cockpit_app::state::file_lookup::{
    self, CUT_SHORT_NOTE, Card, Mark, Next, ShownPath, choices_lead,
};
use cockpit_app::state::{NotFound, actions};
use cockpit_protocol::{AgentId, FoundFile, IgnoredSearch};
use dioxus::prelude::*;

use crate::bridge::{self, COMPOSER_ID};
use crate::connection::{Clock, Cockpit};
use crate::ui::icons::{Icon, IconKind};
use crate::ui::stop_button::{STOP_WITH_LABEL_CLASS, StopMark};

fn next_class(next: Next) -> &'static str {
    match next {
        Next::SearchAll | Next::SearchLonger => "button primary small",
        Next::Stop => STOP_WITH_LABEL_CLASS,
        Next::Ask => "button small",
    }
}

/// `path`, a name the view found no file for, with where the lookup looked and what to do next.
#[component]
pub fn NotFoundCard(
    agent: AgentId,
    folder: PathBuf,
    path: PathBuf,
    not_found: NotFound,
) -> Element {
    let cockpit: Cockpit = use_context();
    let Clock(now) = use_context();
    let card = Card::of(&not_found, now());
    let name = PathStyle::of(&folder)
        .shown(&path.to_string_lossy())
        .into_owned();
    let next = card.next;
    let act = {
        let path = path.clone();
        move |_| match next {
            Next::SearchAll => search(cockpit, agent, &path, IgnoredSearch::All),
            Next::SearchLonger => search(cockpit, agent, &path, IgnoredSearch::Longer),
            Next::Stop => cockpit.update(|state| actions::stop_search(state, agent, &path)),
            Next::Ask => ask_where(cockpit, agent, &path),
        }
    };
    rsx! {
        div { class: "file-lookup",
            div { class: "pdf-tile", aria_hidden: true,
                Icon { kind: if card.nowhere { IconKind::File } else { IconKind::Search }, size: 26 }
            }
            span { class: "lookup-name", title: "{name}", "{name}" }
            span { class: "lookup-lead", role: "status", "{card.lead}" }
            ul { class: "lookup-checks", aria_label: "Where the file view looked",
                for (index, check) in card.checks.into_iter().enumerate() {
                    li { key: "{index}",
                        CheckMark { mark: check.mark }
                        span { "{check.text}" }
                    }
                }
            }
            div { class: "lookup-actions",
                // One element whatever the step, so that the focus stays on it when Search
                // turns into Stop.
                button {
                    class: next_class(next),
                    title: next.title(),
                    onclick: act,
                    if next == Next::Stop {
                        StopMark {}
                    }
                    "{next.label()}"
                }
                if next == Next::SearchLonger {
                    button {
                        class: "button small",
                        title: Next::Ask.title(),
                        onclick: move |_| ask_where(cockpit, agent, &path),
                        "Ask the agent"
                    }
                }
            }
        }
    }
}

fn search(cockpit: Cockpit, agent: AgentId, path: &Path, level: IgnoredSearch) {
    cockpit.change(|state| actions::search_ignored(state, agent, path, level));
}

#[component]
fn CheckMark(mark: Mark) -> Element {
    match mark {
        Mark::Done => rsx! {
            span { class: "lookup-mark done", aria_label: "Done", Icon { kind: IconKind::Check, size: 13 } }
        },
        Mark::NotYet => rsx! {
            span { class: "lookup-mark", aria_label: "Not yet", Icon { kind: IconKind::Circle, size: 13 } }
        },
        Mark::Running => rsx! {
            span { class: "lookup-mark", aria_label: "Running", span { class: "spinner" } }
        },
        Mark::Partly => rsx! {
            span { class: "lookup-mark partly", aria_label: "Not all", Icon { kind: IconKind::Warning, size: 13 } }
        },
    }
}

/// Puts the question in the agent's message, and the focus in the composer.
fn ask_where(cockpit: Cockpit, agent: AgentId, path: &Path) {
    cockpit.update_with_drafts(|state, drafts| {
        actions::ask_where_file_is(state, drafts, agent, path);
    });
    bridge::focus_field_at_end(COMPOSER_ID);
}

/// The files git ignores that end with `name`, for the user to pick one by when it changed and
/// its size. `cut_short`: the search stopped before its end, and other files may have the name.
#[component]
pub fn IgnoredChoices(
    agent: AgentId,
    folder: PathBuf,
    name: PathBuf,
    matches: Vec<FoundFile>,
    cut_short: bool,
    line: Option<u32>,
) -> Element {
    let cockpit: Cockpit = use_context();
    let Clock(now) = use_context();
    let now = now();
    let style = PathStyle::of(&folder);
    let lead = choices_lead(matches.len());
    rsx! {
        div { class: "file-lookup top",
            span { class: "lookup-lead", "{lead}" }
            if cut_short {
                span { class: "lookup-note", "{CUT_SHORT_NOTE}" }
            }
            div { class: "lookup-found",
                for found in matches {
                    {
                        let full = style.shown(&found.path.to_string_lossy()).into_owned();
                        let shown = ShownPath::of(&folder, &found.path);
                        let details = file_lookup::details(&found, now);
                        let name = name.clone();
                        let choice = found.path;
                        rsx! {
                            button {
                                key: "{full}",
                                class: "lookup-choice",
                                title: "{full}",
                                onclick: move |_| {
                                    let choice = choice.clone();
                                    cockpit.update(|state| {
                                        actions::pick_ignored_file(state, agent, &name, choice, line);
                                    });
                                },
                                span { class: "lookup-choice-name", "{shown.name}" }
                                span { class: "lookup-choice-place", "{shown.place}" }
                                span { class: "lookup-choice-details", "{details}" }
                            }
                        }
                    }
                }
            }
        }
    }
}
