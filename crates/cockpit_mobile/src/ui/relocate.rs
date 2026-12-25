//! The page that forks or moves a conversation: from where to where, what goes along, then its
//! steps while it goes.

use std::path::{Path, PathBuf};
use std::time::Instant;

use cockpit_app::machine::MachineId;
use cockpit_app::state::move_page::{self, COPY_MEMORY, FactTitles, GIVE_UP, Mode};
use cockpit_app::state::move_progress::{self, StepLine, StepState};
use cockpit_app::state::relocate::{self, Changed, Line, WhatHappens};
use cockpit_app::state::{AppState, RelocateAction, RelocateForm, RelocateMenu, profiles};
use cockpit_protocol::{AgentId, ProfileId};
use dioxus::prelude::*;

use super::icons::{Icon, IconKind};
use super::new_agent::FolderPath;
use super::parts::{AppBar, Button, ButtonKind, Lead};
use super::presence::use_last;
use crate::phone::{Clock, Phone};
use crate::phone_state::{Picker, Screen};
use crate::relocate::{Trip, goes_through};

/// What the page shows, read once per render.
#[derive(Debug, Clone, PartialEq)]
struct PageView {
    title: String,
    mode: Mode,
    rows: Rows,
    folder_hint: Option<String>,
    /// Whether the folder shows and cannot change.
    folder_stays: bool,
    what: WhatHappens,
    /// Why the page's button waits.
    waits: Option<&'static str>,
    /// Once it has a step.
    trip: Option<Trip>,
    steps: Vec<StepLine>,
}

/// The names of the card's rows, on both sides.
#[derive(Debug, Clone, PartialEq)]
struct Rows {
    /// `None` with a single machine.
    machine: Option<FromTo>,
    /// `None` while no profile's name shows.
    profile: Option<FromTo>,
    from_folder: String,
    changed: Changed,
}

#[derive(Debug, Clone, PartialEq)]
struct FromTo {
    from: String,
    to: String,
}

impl PageView {
    fn of(state: &AppState, form: &RelocateForm) -> Option<Self> {
        let summary = &state.agents.get(&form.agent)?.summary;
        let run = move_progress::of_form(state, form.id);
        Some(Self {
            title: summary.title.clone(),
            mode: Mode::of(form, run.as_ref()),
            rows: Rows::of(state, form, summary.profile, &summary.folder),
            folder_hint: relocate::folder_hint(state, form),
            folder_stays: relocate::stays_in_place(state, form.agent),
            what: relocate::what_happens(state, form, &form.folder),
            waits: relocate::submit_blocked(state, form, &form.folder),
            trip: run.as_ref().and_then(|run| Trip::of(state, run)),
            steps: run.map_or_else(Vec::new, |run| run.lines(state)),
        })
    }
}

impl Rows {
    fn of(
        state: &AppState,
        form: &RelocateForm,
        from_profile: ProfileId,
        from_folder: &Path,
    ) -> Self {
        let own = MachineId::of(form.agent);
        let machine = |machine| {
            let known = state.machines.get(machine);
            known.map_or_else(String::new, |known| known.daemon.machine.clone())
        };
        let profile = |machine, id| profiles::label_of(state, machine, id).map(|label| label.name);
        // A machine whose only profile is signed out has none to go to: its row says why the button
        // waits.
        let has_profiles = profiles::shows_labels(state, own)
            || profiles::shows_labels(state, form.machine)
            || form.profile.is_none();
        let to_profile = form.profile.and_then(|id| profile(form.machine, id));
        Self {
            machine: state.machines.several().then(|| FromTo {
                from: machine(own),
                to: machine(form.machine),
            }),
            profile: has_profiles.then(|| FromTo {
                from: profile(own, from_profile).unwrap_or_default(),
                to: to_profile.unwrap_or_else(|| "Pick one".to_owned()),
            }),
            from_folder: relocate::short_folder(from_folder),
            changed: relocate::changed(state, form, &form.folder),
        }
    }
}

#[component]
pub fn RelocatePage(agent: AgentId) -> Element {
    let phone: Phone = use_context();
    let shown = {
        let state = phone.state.read();
        let form = state.ui.pages.relocate(agent).cloned();
        form.and_then(|form| Some((PageView::of(&state, &form)?, form)))
    };
    // The page closes once the conversation is there, and the screen shows it as it leaves.
    let Some((view, form)) = use_last(shown) else {
        return rsx! {};
    };
    let through = goes_through(&form);
    let failed = matches!(view.mode, Mode::Failed { .. });
    let title = view.title.clone();
    rsx! {
        AppBar {
            title: view.mode.heading(form.action),
            lead: Lead::Close,
            sub: rsx! {
                span { class: "ellipsis", "{title}" }
            },
        }
        main { class: "page-scroll",
            if let Some(trip) = view.trip.clone() {
                div { class: "form appear",
                    TripLine { trip, across: through }
                    Steps { steps: view.steps.clone() }
                    if through && !failed {
                        ThroughNote {}
                    }
                }
            } else {
                Choices { view: view.clone(), form: form.clone(), through }
            }
        }
        if view.mode == Mode::Form && let Some(waits) = view.waits {
            p { class: "foot-hint", role: "status", "{waits}" }
        }
        Foot { agent, action: form.action, mode: view.mode, waits: view.waits.is_some() }
    }
}

/// The page's buttons.
#[component]
fn Foot(agent: AgentId, action: RelocateAction, mode: Mode, waits: bool) -> Element {
    let phone: Phone = use_context();
    let doing = move_progress::doing_word(action);
    rsx! {
        footer { class: "page-foot",
            match mode {
                Mode::Form => rsx! {
                    Button { kind: ButtonKind::Plain, onclick: move |()| phone.back(), "Cancel" }
                    Button {
                        kind: ButtonKind::Primary,
                        grow: true,
                        disabled: waits,
                        onclick: move |()| phone.change_with_drafts(|state, drafts| {
                            relocate::submit(state, drafts, agent)
                        }),
                        {move_page::confirm_word(action)}
                    }
                },
                Mode::Running { can_give_up, giving_up } => rsx! {
                    if can_give_up || giving_up {
                        Button {
                            kind: ButtonKind::Plain,
                            busy: giving_up,
                            onclick: move |()| phone.change(|state, _| relocate::cancel(state, agent)),
                            if giving_up { "Giving up" } else { "{GIVE_UP}" }
                        }
                    } else {
                        Button { kind: ButtonKind::Plain, busy: true, "{doing}" }
                    }
                    Button { kind: ButtonKind::Primary, grow: true, onclick: move |()| phone.back(), "Hide" }
                },
                Mode::Failed { .. } => rsx! {
                    Button { kind: ButtonKind::Primary, grow: true, onclick: move |()| phone.back(), "Close" }
                },
            }
        }
    }
}

/// The form: where the conversation goes, and what goes along.
#[component]
fn Choices(view: PageView, form: RelocateForm, through: bool) -> Element {
    let phone: Phone = use_context();
    let agent = form.agent;
    let open_menu = move |menu| {
        phone.change_phone(|own| own.picker = Some(Picker::Relocate(agent, menu)));
    };
    let PageView {
        rows,
        folder_hint,
        folder_stays,
        what,
        ..
    } = view;
    let titles = FactTitles::of(form.action);
    let changed = rows.changed;
    rsx! {
        div {
            class: if form.sending { "form resting" } else { "form" },
            // The request took what the form holds: a change would be lost.
            inert: form.sending.then_some(true),
            div { class: "trips",
                if let Some(FromTo { from, to }) = rows.machine {
                    TripRow {
                        label: "Machine",
                        from,
                        changed: changed.machine,
                        chevron: IconKind::ChevronDown,
                        onclick: move |()| open_menu(RelocateMenu::Machine),
                        span { class: "pick-text", "{to}" }
                    }
                }
                if let Some(FromTo { from, to }) = rows.profile {
                    TripRow {
                        label: "Profile",
                        from,
                        changed: changed.profile,
                        chevron: IconKind::ChevronDown,
                        onclick: move |()| open_menu(RelocateMenu::Profile),
                        span { class: "pick-text", "{to}" }
                    }
                }
                TripRow {
                    label: "Folder",
                    from: rows.from_folder.clone(),
                    changed: changed.folder,
                    chevron: IconKind::ChevronRight,
                    fixed: folder_stays,
                    onclick: move |()| phone.open(Screen::RelocateFolder(agent)),
                    if form.folder.trim().is_empty() {
                        span { class: "pick-text none", "Pick a folder" }
                    } else if changed.folder {
                        FolderPath { folder: PathBuf::from(form.folder.trim()) }
                    } else {
                        span { class: "pick-text", "{rows.from_folder}" }
                    }
                }
            }
            if let Some(hint) = folder_hint {
                p { class: "form-hint appear", "{hint}" }
            }
            if let Some(error) = &form.error {
                p { class: "form-error", role: "alert", "{error}" }
            }
            Facts { title: titles.goes, icon: IconKind::Check, class: "facts goes", lines: what.goes }
            Facts { title: titles.stays, icon: IconKind::Minus, class: "facts stays", lines: what.stays }
            if let Some(about) = what.memory {
                label { class: "check-row memory appear",
                    input {
                        r#type: "checkbox",
                        checked: form.memory,
                        onchange: move |_| phone.update(|state, _| relocate::toggle_memory(state, agent)),
                    }
                    span { class: "choice-text",
                        "{COPY_MEMORY}"
                        span { class: "choice-sub", "{about}" }
                    }
                }
            }
            if let Some(note) = what.note {
                p { class: "form-hint appear", "{note}" }
            }
            if through {
                ThroughNote {}
            }
        }
    }
}

/// A row of the card: where the conversation is, and where it goes, which a tap changes.
#[component]
fn TripRow(
    label: &'static str,
    from: String,
    changed: bool,
    /// Down for a menu, right for a screen.
    chevron: IconKind,
    /// It shows its place, which no tap changes.
    #[props(default)]
    fixed: bool,
    onclick: EventHandler<()>,
    children: Element,
) -> Element {
    rsx! {
        button {
            class: if changed { "trip changed" } else { "trip" },
            r#type: "button",
            disabled: fixed,
            aria_haspopup: "dialog",
            onclick: move |_| onclick.call(()),
            span { class: "l", "{label}" }
            span { class: "trip-from", "{from}" }
            span { class: "trip-to",
                Icon { kind: IconKind::ArrowRight, size: 14 }
                span { class: "visually-hidden", " to " }
                {children}
            }
            if !fixed {
                Icon { kind: chevron, size: 14 }
            }
        }
    }
}

#[component]
fn Facts(title: &'static str, icon: IconKind, class: &'static str, lines: Vec<Line>) -> Element {
    rsx! {
        section { class,
            h2 { "{title}" }
            ul {
                for line in lines {
                    li { key: "{line.text}",
                        Icon { kind: icon, size: 14 }
                        span {
                            "{line.text}"
                            if let Some(warning) = &line.warning {
                                " "
                                b { "{warning}" }
                            }
                        }
                    }
                }
            }
        }
    }
}

/// A conversation goes to another machine through the app, which Android may end behind others.
#[component]
fn ThroughNote() -> Element {
    rsx! {
        p { class: "through appear",
            Icon { kind: IconKind::Info, size: 16 }
            span {
                "The conversation goes through this phone. Keep Yetack open until it is there: if the connection is cut, the agent stays where it is."
            }
        }
    }
}

/// "kestrel → atlas, /srv/tide-charts".
#[component]
fn TripLine(trip: Trip, across: bool) -> Element {
    let Trip { from, to, folder } = trip;
    rsx! {
        div { class: "trip-line",
            Icon { kind: if across { IconKind::Server } else { IconKind::Folder }, size: 16 }
            span { class: "trip-place", "{from}" }
            Icon { kind: IconKind::ArrowRight, size: 14 }
            if let Some(to) = to {
                span { class: "trip-place", "{to}" }
            }
            FolderPath { folder }
        }
    }
}

#[component]
fn Steps(steps: Vec<StepLine>) -> Element {
    rsx! {
        ol { class: "move-steps",
            for (index , line) in steps.into_iter().enumerate() {
                StepRow { key: "{index}", line }
            }
        }
    }
}

/// How long a step has gone on, which the clock draws again each second.
#[component]
fn StepTime(line: StepLine) -> Element {
    let Clock(clock) = use_context::<Clock>();
    clock.read();
    rsx! {
        if let Some(waited) = line.waited(Instant::now()) {
            span { class: "appear", "{waited}" }
        }
    }
}

#[component]
fn StepRow(line: StepLine) -> Element {
    let (class, said) = match line.state {
        StepState::Done => ("leg done", "done"),
        StepState::Current => ("leg current", "under way"),
        StepState::Next => ("leg next", "next"),
        StepState::Failed => ("leg failed", "failed"),
    };
    rsx! {
        li { class,
            span { class: "leg-mark", aria_hidden: true,
                match line.state {
                    StepState::Done => rsx! { Icon { kind: IconKind::Check, size: 15 } },
                    StepState::Current => rsx! { span { class: "spinner" } },
                    StepState::Next => rsx! { span { class: "leg-dot" } },
                    StepState::Failed => rsx! { Icon { kind: IconKind::Close, size: 14 } },
                }
            }
            span {
                "{line.text}"
                span { class: "visually-hidden", ", {said}" }
            }
            span { class: "leg-amount mono",
                if let Some(amount) = &line.amount {
                    "{amount}"
                } else if line.since.is_some() {
                    StepTime { line: line.clone() }
                }
            }
            if let Some(percent) = line.percent {
                span {
                    class: "leg-bar",
                    role: "progressbar",
                    aria_label: "{line.text}",
                    aria_valuenow: i64::from(percent),
                    aria_valuemin: 0,
                    aria_valuemax: 100,
                    span { style: "width: {percent}%" }
                }
            }
            if let Some(error) = &line.error {
                p { class: "form-error", role: "alert", "{error}" }
            }
        }
    }
}
