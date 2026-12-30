//! The agents list, the app's home.

use cockpit_app::state::AppState;
use cockpit_app::state::agent_badge::AgentBadge;
use cockpit_app::state::grouping::{self, GroupKey};
use cockpit_protocol::AgentId;
use dioxus::prelude::*;

use super::icons::{HarnessLogo, Icon, IconKind};
use super::parts::{Button, ButtonKind, Callout, CalloutTone, Empty, TapButton};
use super::presence::use_presence;
use crate::agents_view::{
    self, AgentRow, AgentsView, ContextShare, FilterChip, FilterChoice, FilterPill, Group,
    GroupHead, GroupIcon, GroupItem, RowTime,
};
use crate::machines_view;
use crate::phone::{Clock, Phone};
use crate::phone_state::{Grouping, PhoneState, Picker, Screen};

#[component]
pub fn Agents() -> Element {
    let phone: Phone = use_context();
    let (state, own) = (phone.state.read(), phone.phone.read());
    let view = agents_view::view(&state, &own);
    let marked = machines_view::needs_a_look(&state, &own);
    let filter = FilterChoice::of(&state.prefs.sidebar);
    rsx! {
        header { class: "appbar flat home",
            div { class: "appbar-title", h1 { class: "t", "Agents" } }
            if !state.machines.is_empty() {
                TapButton {
                    icon: IconKind::Plus,
                    label: "New agent",
                    onclick: move |()| open_new_agent(phone),
                }
            }
            TapButton {
                icon: IconKind::Server,
                label: if marked { "Machines, one needs a look" } else { "Machines" },
                marked,
                onclick: move |()| phone.open(Screen::Machines),
            }
            TapButton {
                icon: IconKind::Gear,
                label: "Settings",
                onclick: move |()| phone.open(Screen::Settings),
            }
        }
        if let Some(problem) = &own.problem {
            div { class: "problem",
                Callout { icon: IconKind::Warning, tone: CalloutTone::Red, "{problem}" }
            }
        }
        if state.agents.is_empty() {
            div { class: "page-scroll", NoAgents {} }
        } else {
            Filters { view: view.clone() }
            main { class: "page-scroll",
                div { class: "agent-list",
                    if view.groups.is_empty() {
                        div { class: "list-empty",
                            p { {agents_view::nothing_text(filter)} }
                            Button {
                                kind: ButtonKind::Quiet,
                                onclick: move |()| phone.update(|state, own| own.show_all(state)),
                                "Show all"
                            }
                        }
                    }
                    for group in view.groups {
                        GroupView { key: "{group.key}", group }
                    }
                }
            }
        }
    }
}

fn open_new_agent(phone: Phone) {
    phone.update_form(PhoneState::open_new_agent);
}

/// Why the list is empty, and what to do about it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum NoAgentsReason {
    NoServer,
    /// The app reaches no server yet.
    Connecting,
    /// No server answers.
    NotConnected,
    /// A server stopped until the user acts, and none is connected.
    WaitsForUser,
    /// The user disconnected every server.
    Disconnected,
    /// The servers that answer run none.
    NoneRuns,
}

impl NoAgentsReason {
    fn of(state: &AppState, phone: &PhoneState) -> Self {
        if state.machines.is_empty() {
            return Self::NoServer;
        }
        let mut machines = state.machines.all();
        if machines.any(|(_, known)| known.is_connected()) {
            Self::NoneRuns
        } else if !phone.stops.is_empty() {
            Self::WaitsForUser
        } else if machines_view::needs_a_look(state, phone) {
            Self::NotConnected
        } else if state.machines.all().all(|(_, known)| known.is_off()) {
            Self::Disconnected
        } else {
            Self::Connecting
        }
    }
}

#[component]
fn NoAgents() -> Element {
    let phone: Phone = use_context();
    let reason = NoAgentsReason::of(&phone.state.read(), &phone.phone.read());
    let machines = rsx! {
        Button {
            kind: ButtonKind::Plain,
            onclick: move |()| phone.open(Screen::Machines),
            "See the machines"
        }
    };
    match reason {
        NoAgentsReason::NoServer => rsx! {
            Empty {
                icon: IconKind::Server,
                title: "No server yet",
                text: "Yetack shows the agents that run on your servers, which it reaches over SSH.",
                Button {
                    kind: ButtonKind::Primary,
                    onclick: move |()| phone.change_phone(PhoneState::open_add_server),
                    "Add a server"
                }
            }
        },
        NoAgentsReason::Connecting => rsx! {
            Empty {
                icon: IconKind::Server,
                title: "Connecting",
                text: "The agents show once a server answers.",
                {machines}
            }
        },
        NoAgentsReason::NotConnected => rsx! {
            Empty {
                icon: IconKind::Warning,
                title: "Not connected",
                text: "No server answers. Machines says why.",
                {machines}
            }
        },
        NoAgentsReason::WaitsForUser => rsx! {
            Empty {
                icon: IconKind::Warning,
                title: "Not connected",
                text: "A server waits for you before it connects. Machines says why.",
                {machines}
            }
        },
        NoAgentsReason::Disconnected => rsx! {
            Empty {
                icon: IconKind::Server,
                title: "Disconnected",
                text: "The agents show once you connect a server again.",
                {machines}
            }
        },
        NoAgentsReason::NoneRuns => rsx! {
            Empty {
                icon: IconKind::Server,
                title: "No agent",
                text: "No agent runs on your servers.",
                Button {
                    kind: ButtonKind::Primary,
                    onclick: move |()| open_new_agent(phone),
                    "New agent"
                }
                {machines}
            }
        },
    }
}

/// The status chips, then what the list keeps to and how it groups.
#[component]
fn Filters(view: AgentsView) -> Element {
    let phone: Phone = use_context();
    let pick = move |picker| phone.change_phone(|own| own.picker = Some(picker));
    rsx! {
        div { class: "filters",
            if !view.chips.is_empty() {
                div { class: "chips", role: "group", aria_label: "Show agents by status",
                    for chip in view.chips {
                        ChipView { key: "{chip.label()}", chip }
                    }
                }
            }
            div { class: "filter-row",
                if let Some(pill) = view.project {
                    PillView { label: "Project", pill, onclick: move |()| pick(Picker::Project) }
                }
                if let Some(pill) = view.machine {
                    PillView { label: "Machine", pill, onclick: move |()| pick(Picker::Machine) }
                }
                if let Some(grouping) = view.grouping {
                    button { class: "pill", onclick: move |_| pick(Picker::Grouping),
                        if grouping == Grouping::OneList { "Not grouped" } else { "Grouped" }
                        Icon { kind: IconKind::ChevronDown, size: 13 }
                    }
                }
            }
        }
    }
}

#[component]
fn ChipView(chip: FilterChip) -> Element {
    let phone: Phone = use_context();
    rsx! {
        button {
            class: format!(
                "filter-chip {} {}",
                if chip.chosen { "chosen" } else { "" },
                chip.class(),
            ),
            aria_pressed: chip.chosen,
            aria_label: "{chip.label()}: {chip.count}",
            onclick: move |_| phone.update(|state, _| chip.choice.choose(state)),
            match chip.choice {
                FilterChoice::All => rsx! { span { "All" } },
                FilterChoice::ToHandle => rsx! {
                    span { class: "flag", Icon { kind: IconKind::Flag, size: 13 } }
                },
                FilterChoice::Status(_) => rsx! { span { class: "status-dot", aria_hidden: true } },
            }
            span { "{chip.count}" }
        }
    }
}

#[component]
fn PillView(label: String, pill: FilterPill, onclick: EventHandler<()>) -> Element {
    let chosen = pill.chosen.is_some();
    let value = pill.chosen.unwrap_or_else(|| "All".to_owned());
    rsx! {
        button {
            class: if chosen { "pill on" } else { "pill" },
            onclick: move |_| onclick.call(()),
            span { class: "pill-label", "{label}" }
            span { class: "pill-value", "{value}" }
            Icon { kind: IconKind::ChevronDown, size: 13 }
        }
    }
}

#[component]
fn GroupView(group: Group) -> Element {
    let folded = group.head.as_ref().is_some_and(|head| head.folded);
    let style = match group.head.as_ref().map(|head| head.icon) {
        Some(GroupIcon::Project(Some(color))) => format!("--project: {}", color.css()),
        Some(GroupIcon::Project(None) | GroupIcon::Machine) | None => String::new(),
    };
    rsx! {
        section { class: if folded { "group folded" } else { "group" }, style,
            if let Some(head) = group.head {
                GroupHeadView { head }
            }
            // The rows stay, so that they fold and unfold.
            div { class: "fold", inert: folded.then_some(true),
                div { class: "fold-clip",
                    for item in group.items {
                        match item {
                            GroupItem::Machine { machine, name, count } => rsx! {
                                div { key: "machine-{machine.get()}", class: "machine-line",
                                    Icon { kind: IconKind::Server, size: 13 }
                                    span { "{name}" }
                                    span { class: "count", "{count}" }
                                }
                            },
                            GroupItem::Row(row) => rsx! {
                                AgentRowView { key: "{row.id.get()}", row: *row }
                            },
                        }
                    }
                }
            }
        }
    }
}

#[component]
fn GroupHeadView(head: GroupHead) -> Element {
    let phone: Phone = use_context();
    let group: GroupKey = head.group.clone();
    let held = group.clone();
    rsx! {
        button {
            class: "project-head",
            aria_expanded: !head.folded,
            onclick: move |_| phone.update(|state, _| grouping::toggle_folded(state, &group)),
            // A long press, or a mouse's right button.
            oncontextmenu: move |event| {
                event.prevent_default();
                if let GroupKey::Project(project) = held.clone() {
                    phone.change_phone(|own| own.open_project(project));
                }
            },
            span { class: "chev", Icon { kind: IconKind::ChevronDown, size: 16 } }
            match head.icon {
                GroupIcon::Machine => rsx! {
                    span { class: "head-icon", Icon { kind: IconKind::Server, size: 14 } }
                },
                GroupIcon::Project(Some(_)) => rsx! {
                    span { class: "swatch", aria_hidden: true }
                },
                GroupIcon::Project(None) => rsx! {
                    span { class: "swatch none", aria_hidden: true }
                },
            }
            span { class: "head-name", "{head.name}" }
            if let Some(machine) = head.machine {
                span { class: "head-machine",
                    Icon { kind: IconKind::Server, size: 11 }
                    span { class: "ellipsis", "{machine}" }
                }
            }
            if head.folded && head.needs_you > 0 {
                span { class: "pending-badge", aria_label: "{head.needs_you} wait for you", "{head.needs_you}" }
            }
            span { class: "count", "{head.count}" }
        }
    }
}

#[component]
fn AgentRowView(row: AgentRow) -> Element {
    let phone: Phone = use_context();
    let agent: AgentId = row.id;
    let mut class = format!("agent-row {}", row.status_class);
    for (on, name) in [
        (row.opened, " selected"),
        (row.unread, " unread"),
        (row.exited, " exited"),
        (row.away, " away"),
    ] {
        if on {
            class.push_str(name);
        }
    }
    rsx! {
        button {
            class,
            onclick: move |_| phone.update(|state, own| own.open_agent(state, agent)),
            // A long press, or a mouse's right button.
            oncontextmenu: move |event| {
                event.prevent_default();
                phone.change_phone(|own| own.picker = Some(Picker::AgentRow(agent)));
            },
            span { class: "status-dot", aria_hidden: true }
            span { class: "row-main",
                span { class: "row-line",
                    span { class: "row-title", "{row.title}" }
                    if let Some(time) = row.time {
                        RowTimeView { time }
                    }
                    if row.to_handle {
                        span { class: "flag", role: "img", aria_label: "To handle",
                            Icon { kind: IconKind::Flag, size: 13 }
                        }
                    }
                    if row.pending > 0 {
                        span { class: "pending-badge", "{row.pending}" }
                    }
                    if row.unread {
                        span { class: "unread-dot", role: "img", aria_label: "Unread" }
                    }
                }
                span { class: "row-line",
                    if let Some(badge) = row.badge.clone() {
                        AgentBadgeView { badge }
                    }
                    if let Some(machine) = &row.machine {
                        span { class: "head-machine",
                            Icon { kind: IconKind::Server, size: 11 }
                            span { class: "ellipsis", "{machine}" }
                        }
                    }
                    RowActivity { activity: row.activity, warns: row.warns, moving: row.moving }
                    if row.tasks.is_some() || row.context.is_some() {
                        span { class: "row-meter",
                            if let Some(tasks) = &row.tasks {
                                span { class: "row-tasks", "{tasks}" }
                            }
                            if let Some(context) = row.context {
                                ContextRing { context }
                            }
                        }
                    }
                }
            }
        }
    }
}

/// What the agent does, or how far its fork or move is.
#[component]
fn RowActivity(activity: String, warns: bool, moving: Option<String>) -> Element {
    // The rows draw with the list: only a move that ended since fades its row's words back in.
    let mut moved = use_hook(|| CopyValue::new(false));
    let Some(shown) = use_presence(moving) else {
        let back = if *moved.peek() { " back" } else { "" };
        let warning = if warns { " warning" } else { "" };
        return rsx! {
            span { class: "row-activity{warning}{back}", "{activity}" }
        };
    };
    moved.set(true);
    rsx! {
        span {
            class: if shown.leaving { "row-activity row-moving leaving" } else { "row-activity row-moving" },
            span { class: "spinner", aria_hidden: true }
            span { class: "ellipsis", "{shown.value}" }
        }
    }
}

/// The agent's program and profile, where their names have no room.
#[component]
pub fn AgentBadgeView(badge: AgentBadge, #[props(default)] big: bool) -> Element {
    let class = badge.class();
    rsx! {
        span {
            class: if big { "{class} big" } else { "{class}" },
            style: badge.color.map(|color| format!("--acct: {}", color.css())),
            role: "img",
            aria_label: "{badge.title}",
            if let Some(program) = badge.logo {
                HarnessLogo { program }
            }
            if let Some(letters) = &badge.letters {
                "{letters}"
            }
        }
    }
}

/// The only part of a row that reads the clock, so its tick renders this text alone.
#[component]
fn RowTimeView(time: RowTime) -> Element {
    let Clock(now) = use_context();
    let text = time.text(now());
    rsx! {
        span { class: "row-time", "{text}" }
    }
}

/// The ring's radius in its 14 by 14 box, and its length.
const RING_RADIUS: f64 = 5.5;
const RING_LENGTH: f64 = 2.0 * std::f64::consts::PI * RING_RADIUS;

#[component]
fn ContextRing(context: ContextShare) -> Element {
    let drawn = RING_LENGTH * f64::from(context.percent) / 100.0;
    rsx! {
        svg {
            class: if context.full { "mini-ring full" } else { "mini-ring" },
            view_box: "0 0 14 14",
            "aria-hidden": "true",
            circle { class: "ring-track", cx: "7", cy: "7", r: "{RING_RADIUS}" }
            circle {
                class: "ring-value",
                cx: "7",
                cy: "7",
                r: "{RING_RADIUS}",
                stroke_dasharray: "{drawn} {RING_LENGTH}",
                transform: "rotate(-90 7 7)",
            }
        }
        span { aria_label: "{context.percent}% of the context used", "{context.percent}%" }
    }
}

#[cfg(test)]
mod tests {
    use std::time::Instant;

    use cockpit_app::machine::MachineId;
    use cockpit_app::state::ConnectionState;

    use super::*;
    use crate::demo;
    use crate::needs_user::NeedsUser;

    /// The demo's servers, with no agent and none connected.
    fn none_connected() -> (AppState, PhoneState) {
        let (mut state, phone) = demo::agents();
        state.agents.clear();
        for (_, known) in state.machines.all_mut() {
            known.connection = ConnectionState::Disconnected {
                error: "connection timed out".to_owned(),
                retry_at: Some(Instant::now()),
            };
            known.version_gap = None;
        }
        (state, phone)
    }

    #[test]
    fn servers_that_do_not_answer_say_so() {
        let (state, phone) = none_connected();

        assert_eq!(
            NoAgentsReason::of(&state, &phone),
            NoAgentsReason::NotConnected
        );
    }

    #[test]
    fn a_phone_disconnected_from_every_server_says_so() {
        let (mut state, phone) = none_connected();
        for (_, known) in state.machines.all_mut() {
            known.connection = ConnectionState::Off;
        }

        assert_eq!(
            NoAgentsReason::of(&state, &phone),
            NoAgentsReason::Disconnected
        );
    }

    #[test]
    fn a_server_that_answered_and_waits_for_the_user_says_so() {
        let (state, mut phone) = none_connected();
        let refused = NeedsUser::KeyRefused {
            user: "ops".to_owned(),
        };

        phone.stopped(MachineId::new(2), refused);

        assert_eq!(
            NoAgentsReason::of(&state, &phone),
            NoAgentsReason::WaitsForUser
        );
    }
}
