//! The agent list: a status filter, compact one-line rows in the order the user sets, a panel per
//! machine that says how it answers, and the foot's buttons.

use std::collections::BTreeMap;
use std::time::{Duration, SystemTime};

use cockpit_app::format;
use cockpit_app::keymap::{Command, Keymap};
use cockpit_app::machine::MachineId;
use cockpit_app::prefs::{NotificationLevel, ProfileColor, SidebarPrefs};
use cockpit_app::state::agent_badge::{self, AgentBadge};
use cockpit_app::state::grouping::GroupKey;
use cockpit_app::state::machine_status::{
    self, StatusAction, StatusLine, StripAction, StripSummary, Tone,
};
use cockpit_app::state::machines::MachineName;
use cockpit_app::state::profiles::{self, SignInLine};
use cockpit_app::state::projects::ProjectKey;
use cockpit_app::state::sidebar_keys::SidebarItem;
use cockpit_app::state::{
    AgentEntry, AppState, Popover, StatusChip, StatusChips, TitleEdit, TitlePlace, actions,
    agent_activity, grouping, machines, move_progress, notification_levels, project_menu, projects,
    settings, tasks, to_handle,
};
use cockpit_protocol::{AgentId, AgentStatus, AgentSummary, MAX_TITLE_CHARS, Mark, Timestamp};
use dioxus::prelude::*;

use crate::APP_NAME;
use crate::bridge::{self, ROW_TITLE_FIELD_ID};
use crate::connection::{Clock, Cockpit, use_local};
use crate::local::LocalDaemon;
use crate::machine_line::{self, LineAction, STRIP_TONES};
use crate::ui::app_update::ReleaseNotice;
use crate::ui::branch_card::CardHover;
use crate::ui::grouping::GroupButton;
use crate::ui::harness_tile::AgentBadgeView;
use crate::ui::icons::{Icon, IconKind};
use crate::ui::machines::{machine_icon, run_strip_action};
use crate::ui::notes::Notes;
use crate::ui::notification_levels::{self as levels_ui, AppBell, LevelIcon};
use crate::ui::presence::{Presence, use_presence};
use crate::ui::profiles::ProfilesButton;
use crate::ui::project_menu::ProjectNameField;
use crate::ui::projects_tab;
use crate::ui::reorder::{
    self, GROUP_END_CLASS, GROUP_HEAD_CLASS, KEPT_GROUP_ID_PREFIX, LIST_ID, PROJECT_DRAG_CLASS,
    ROW_CLASS,
};
use crate::ui::scheduled::ScheduledButton;
use crate::ui::splitter::SIDEBAR_ID;
use crate::voice_desk::VoiceDesk;

#[derive(Debug, Clone, PartialEq)]
struct AgentRow {
    id: AgentId,
    title: String,
    status_class: String,
    activity: String,
    pending: u16,
    unread: bool,
    selected: bool,
    /// "3/5".
    tasks: Option<String>,
    time: Option<RowTime>,
    /// "Run of Deps update", for an agent a scheduled task started.
    run_of: Option<String>,
    /// The title edit, while the agent is renamed in this row.
    edit: Option<TitleEdit>,
    badge: Option<AgentBadge>,
    /// The activity says the profile is not signed in.
    warns: bool,
    /// "2 of 4", in place of the activity while a move goes on with its dialog hidden.
    moving: Option<String>,
    /// The "to handle" mark you put on the agent.
    mark: Mark,
    /// The machine the agent runs on, when nothing above the row says it.
    machine: Option<RowMachine>,
    /// The agent's override of the app's notifications, `None` when it follows the app.
    notifications: Option<NotificationLevel>,
    /// The user disconnected its machine: the row is greyed.
    away: bool,
    /// The shortcut that closes the selected agent, for the close button's tooltip.
    close_keys: String,
}

impl AgentRow {
    fn new(state: &AppState, entry: &AgentEntry, edit: Option<TitleEdit>) -> Self {
        let summary = &entry.summary;
        let sign_in = profiles::sign_in_line(state, entry);
        Self {
            id: summary.id,
            title: summary.title.clone(),
            status_class: format::agent_status_class(summary),
            warns: matches!(sign_in, Some(SignInLine::NotSignedIn(_))),
            moving: move_progress::out_of_sight(state, entry.id()).and_then(|run| run.row_text()),
            activity: sign_in.map_or_else(
                || agent_activity::activity_line(state, entry),
                |line| line.text().to_owned(),
            ),
            pending: summary.pending_count,
            unread: state.is_unread(entry.id()),
            selected: state.ui.selected == Some(entry.id()),
            badge: agent_badge::of(state, summary),
            tasks: summary
                .task_progress
                .map(|progress| format!("{}/{}", progress.done, progress.total)),
            time: row_time(
                summary,
                tasks::next_run_to(state, entry.id()).map(|next| next.at),
            ),
            run_of: tasks::run_mark(state, entry.id()),
            mark: summary.mark,
            machine: grouping::machine_shown_on_row(state, entry.id())
                .and_then(|machine| RowMachine::new(state, machine)),
            notifications: notification_levels::agent_override(state, entry.id()),
            away: state.is_off(MachineId::of(entry.id())),
            close_keys: state.prefs.keys.shown(Command::CloseAgent),
            edit,
        }
    }
}

/// A machine on a row or a project's header: its short tag, the whole name on hover.
#[derive(Debug, Clone, PartialEq)]
struct RowMachine {
    name: String,
    tag: String,
}

impl RowMachine {
    fn new(state: &AppState, machine: MachineId) -> Option<Self> {
        Some(Self {
            name: state.machines.get(machine)?.daemon.machine.clone(),
            tag: grouping::machine_tag(state, machine)?,
        })
    }
}

/// What the time next to a row's title counts, from the daemon's clock.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RowTime {
    /// How long the agent's program or its model has been starting.
    Starting(Timestamp),
    /// How long the running turn has run.
    Turn(Timestamp),
    /// How long the agent has waited for you.
    Waiting(Timestamp),
    /// How long ago the agent last did something.
    LastActive(Timestamp),
    /// When the agent's next scheduled message goes.
    Scheduled(Timestamp),
    /// When a scheduled task next sends its prompt to the agent.
    TaskRun(Timestamp),
}

/// `None` from a daemon that does not send the times. `task_run` is the next run of a task that
/// sends its prompt to the agent.
fn row_time(summary: &AgentSummary, task_run: Option<Timestamp>) -> Option<RowTime> {
    if let Some(since) = agent_activity::starting_since(summary) {
        return Some(RowTime::Starting(since));
    }
    match summary.status {
        AgentStatus::Working => summary.turn_started_at.map(RowTime::Turn),
        AgentStatus::NeedsYou => summary.last_activity_at.map(RowTime::Waiting),
        AgentStatus::Idle | AgentStatus::Exited => {
            let soonest = match (summary.next_scheduled_at, task_run) {
                (Some(message), Some(run)) if run < message => Some(RowTime::TaskRun(run)),
                (Some(message), _) => Some(RowTime::Scheduled(message)),
                (None, run) => run.map(RowTime::TaskRun),
            };
            soonest.or_else(|| summary.last_activity_at.map(RowTime::LastActive))
        }
    }
}

/// The id of a machine header, which the arrow keys give the focus to.
fn head_id(machine: MachineId) -> String {
    format!("machine-head-{}", machine.get())
}

/// The id of the sidebar element the arrow keys give the focus to.
pub fn item_id(item: SidebarItem) -> String {
    match item {
        SidebarItem::Agent(agent) => reorder::row_id(agent),
        SidebarItem::Machine(machine) => head_id(machine),
        SidebarItem::Project(project) => project_head_id(&project),
    }
}

/// An idle row says "now" for this long after the agent's last activity.
const JUST_NOW: Duration = Duration::from_secs(60);

/// The room, in pixels, between the sidebar and a row's branch card.
const CARD_GAP: u16 = 8;

/// The short text next to the title, and its tooltip.
#[derive(Debug, Clone, PartialEq, Eq)]
struct RowTimeText {
    text: String,
    tooltip: String,
}

/// An idle row counts in minutes: a count of seconds ticking beside a quiet agent distracts.
fn row_time_text(time: RowTime, now: SystemTime) -> RowTimeText {
    if let RowTime::LastActive(moment) = time
        && format::since(moment, now) < JUST_NOW
    {
        return RowTimeText {
            text: "now".to_owned(),
            tooltip: "Last active less than a minute ago".to_owned(),
        };
    }
    let (moment, describe): (Timestamp, fn(&str) -> String) = match time {
        RowTime::Starting(moment) => (moment, |text| format!("Starting: {text}")),
        RowTime::Turn(moment) => (moment, |text| format!("Turn running: {text}")),
        RowTime::Waiting(moment) => (moment, |text| format!("Waiting for you: {text}")),
        RowTime::LastActive(moment) => (moment, |text| format!("Last active {text} ago")),
        RowTime::Scheduled(moment) => {
            let text = format::scheduled_time(moment, now).unwrap_or_default();
            let until = format::time_until(moment, now);
            let tooltip = format!("Sends a message at {text}, {until}");
            return RowTimeText { text, tooltip };
        }
        RowTime::TaskRun(moment) => {
            let text = format::scheduled_time(moment, now).unwrap_or_default();
            let until = format::time_until(moment, now);
            let tooltip = format!("A scheduled task sends its prompt at {text}, {until}");
            return RowTimeText { text, tooltip };
        }
    };
    let text = format::elapsed(format::since(moment, now));
    let tooltip = describe(&text);
    RowTimeText { text, tooltip }
}

/// The row's flag, as its tooltip says it.
fn mark_label(mark: Mark) -> &'static str {
    match mark {
        Mark::Unmarked => "",
        Mark::ToHandle => "To handle, until you send it a message",
        Mark::ToHandleKept => "To handle, until you clear the mark",
    }
}

const TO_HANDLE_CLASS: &str = "to-handle";

const PROJECT_GROUP_CLASS: &str = "machine-group project-group";

/// The bell of an agent that overrides the app's notifications. Always there, so that the style
/// sheet can grow it in and shrink it out, and it keeps its last bell while it shrinks.
#[component]
fn RowBell(level: Option<NotificationLevel>) -> Element {
    let shown = use_presence(level);
    let bell = shown.map_or(NotificationLevel::Off, |shown| shown.value);
    let label = level.map(levels_ui::override_label);
    rsx! {
        span {
            class: if level.is_some() { "row-bell on" } else { "row-bell" },
            title: label.clone(),
            aria_hidden: level.is_none(),
            LevelIcon { level: bell, size: 12 }
            if let Some(label) = &label {
                span { class: "visually-hidden", "{label}" }
            }
        }
    }
}

/// What the list says when it shows no row. `hidden` is how many agents the filter hides.
fn empty_list_text(sidebar: SidebarPrefs, hidden: usize, keys: &Keymap) -> String {
    if hidden == 0 {
        format!(
            "No agent yet. {} starts one.",
            keys.shown(Command::NewAgent)
        )
    } else if sidebar.to_handle_only && sidebar.hidden.is_empty() {
        format!(
            "No agent is marked to handle. {} marks the selected one.",
            keys.shown(Command::MarkToHandle)
        )
    } else {
        "The filter hides every agent.".to_owned()
    }
}

#[component]
pub fn Sidebar() -> Element {
    let cockpit: Cockpit = use_context();
    let local = use_local(cockpit);
    let state = cockpit.state.read();
    let sidebar = state.prefs.sidebar;
    let chips = state.status_chips();
    let hidden_agents = chips.as_ref().map_or(0, |chips| chips.hidden_agents);
    let shown_open = state.ui.popover == Some(Popover::ShownStatuses);
    let selected_hidden = state.selected_is_hidden();
    let find_title = format!(
        "Find an agent ({})",
        state.prefs.keys.shown(Command::Switcher)
    );
    let new_title = format!("New agent ({})", state.prefs.keys.shown(Command::NewAgent));
    let row = |entry: &AgentEntry| {
        let edit = state
            .ui
            .title_edit
            .as_ref()
            .filter(|edit| edit.agent == entry.id() && edit.place == TitlePlace::Sidebar)
            .cloned();
        AgentRow::new(&state, entry, edit)
    };
    let local = local.read();
    let groups: Vec<Panel> = state
        .sidebar_groups()
        .into_iter()
        .map(|group| {
            let rows = group.rows.into_iter().map(row).collect();
            match group.key {
                GroupKey::Machine(machine) => {
                    Panel::Machine(MachineGroup::new(&state, &local, machine, rows))
                }
                GroupKey::Project(project) => {
                    Panel::Project(ProjectGroup::new(&state, project, rows))
                }
            }
        })
        .collect();
    let rows: Vec<AgentRow> = if groups.is_empty() {
        state.sidebar_agents().into_iter().map(row).collect()
    } else {
        Vec::new()
    };
    rsx! {
        nav { id: SIDEBAR_ID, class: "sidebar", aria_label: "Agents",
            div { class: "sidebar-head",
                span { class: "app-name", "{APP_NAME}" }
                GroupButton {}
                AppBell {}
                button {
                    class: "icon-button",
                    title: "{find_title}",
                    aria_label: "{find_title}",
                    onclick: move |_| cockpit.update_with_drafts(actions::toggle_switcher),
                    Icon { kind: IconKind::Search, size: 16 }
                }
                ScheduledButton {}
                button {
                    class: "icon-button raised",
                    title: "{new_title}",
                    aria_label: "{new_title}",
                    onclick: move |_| cockpit.update_with_drafts(actions::open_new_agent),
                    Icon { kind: IconKind::Plus, size: 16 }
                }
            }
            if let Some(chips) = chips {
                StatusFilters { chips, to_handle_only: sidebar.to_handle_only, open: shown_open }
            }
            div { id: LIST_ID, class: "agent-list scroll",
                MachineStrip {}
                if selected_hidden {
                    p { class: "hidden-note",
                        "The filter hides the selected agent. "
                        button {
                            class: "link-button",
                            onclick: move |_| cockpit.update(actions::show_all_agents),
                            "Show all"
                        }
                    }
                }
                if rows.is_empty() && groups.is_empty() {
                    p { class: "sidebar-empty", "{empty_list_text(sidebar, hidden_agents, &state.prefs.keys)}" }
                }
                for row in rows {
                    AgentRowView { key: "{row.id.get()}", row }
                }
                for panel in groups {
                    match panel {
                        Panel::Machine(group) => rsx! {
                            MachineGroupView { key: "{group.key}", group }
                        },
                        Panel::Project(group) => rsx! {
                            ProjectGroupView { key: "{group.key}", group }
                        },
                    }
                }
            }
            SidebarFoot {}
        }
    }
}

/// A header and its rows: a machine's or a project's.
enum Panel {
    Machine(MachineGroup),
    Project(ProjectGroup),
}

/// A machine's panel in the sidebar: its header, a note when it does not answer, and its rows.
#[derive(Debug, Clone, PartialEq)]
struct MachineGroup {
    machine: MachineId,
    key: String,
    name: String,
    icon: IconKind,
    /// The machine source that lists the machine.
    source: Option<String>,
    folded: bool,
    /// The machine's agents, whatever the filter shows.
    count: usize,
    /// The machine's agents that wait for you, which a folded header still shows.
    needs_you: usize,
    /// The machine's agents marked to handle, which a folded header still shows.
    to_handle: usize,
    /// What the panel says while the machine does not answer or has an update to show. A folded
    /// panel hides it.
    line: Option<ShownLine>,
    look: PanelLook,
    rows: Vec<AgentRow>,
}

/// What a machine's panel shows of its connection.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PanelLook {
    Plain,
    /// The machine answers no request: the panel's edge turns red.
    Down,
    /// The user disconnected the machine, which the header says in place of a line, with Connect.
    Off,
}

impl PanelLook {
    fn class(self) -> &'static str {
        match self {
            Self::Plain => "machine-group",
            Self::Down => "machine-group down",
            Self::Off => "machine-group off",
        }
    }
}

/// The machine as a header or a machine line names it: "Local" with a laptop, or its name with a
/// server.
struct MachineLook {
    name: String,
    icon: IconKind,
}

impl MachineLook {
    fn new(state: &AppState, machine: MachineId) -> Self {
        let MachineName { name, local } = MachineName::of(state, machine);
        Self {
            name,
            icon: machine_icon(local),
        }
    }
}

impl MachineGroup {
    fn new(state: &AppState, local: &LocalDaemon, machine: MachineId, rows: Vec<AgentRow>) -> Self {
        let MachineLook { name, icon } = MachineLook::new(state, machine);
        let agents = state
            .agents
            .values()
            .filter(|entry| MachineId::of(entry.id()) == machine);
        let (mut count, mut needs_you, mut to_handle) = (0, 0, 0);
        for entry in agents {
            count += 1;
            needs_you += usize::from(entry.summary.status == AgentStatus::NeedsYou);
            to_handle += usize::from(entry.summary.mark.is_to_handle());
        }
        let known = state.machines.get(machine);
        let folded = state.ui.folded_machines.contains(&machine);
        let status = known.map(|known| machine_line::status(local, machine, known));
        let look = match &status {
            _ if state.is_off(machine) => PanelLook::Off,
            Some(status) if status.tone == Tone::Down => PanelLook::Down,
            Some(_) | None => PanelLook::Plain,
        };
        let says_line = !folded && look != PanelLook::Off;
        let line = status.filter(|_| says_line).and_then(|status| {
            let line = status.line?;
            Some(ShownLine {
                name: None,
                names: None,
                machines: vec![machine],
                tone: status.tone,
                actions: line
                    .actions
                    .iter()
                    .copied()
                    .map(StripAction::Machine)
                    .collect(),
                line,
            })
        });
        Self {
            machine,
            key: format!("{machine:?}"),
            name,
            icon,
            source: known
                .and_then(|known| known.source.as_ref())
                .map(|from| from.source.clone()),
            folded,
            count,
            needs_you,
            to_handle,
            line,
            look,
            rows,
        }
    }
}

#[component]
fn MachineGroupView(group: MachineGroup) -> Element {
    let cockpit: Cockpit = use_context();
    let MachineGroup {
        machine,
        name,
        icon,
        source,
        folded,
        count,
        needs_you,
        to_handle,
        line,
        look,
        rows,
        ..
    } = group;
    let off = look == PanelLook::Off;
    let fold_label = if folded {
        format!("Show the agents of {name}")
    } else {
        format!("Fold the agents of {name}")
    };
    rsx! {
        div { class: look.class(),
            div { class: "machine-head-row",
                button {
                    id: head_id(machine),
                    class: "machine-head",
                    "data-head-machine": "{machine.get()}",
                    aria_expanded: !folded,
                    title: "{fold_label}",
                    onclick: move |_| cockpit.update(|state| actions::toggle_machine(state, machine)),
                    Icon {
                        kind: if folded { IconKind::ChevronRight } else { IconKind::ChevronDown },
                        size: 13,
                    }
                    span { class: "machine-icon", Icon { kind: icon, size: 14 } }
                    span { class: "machine-name", "{name}" }
                    if let Some(source) = source {
                        span { class: "machine-source", title: "{source}", "{source}" }
                    }
                    if folded && !off && needs_you > 0 {
                        span { class: "machine-needs-you", title: "Agents that wait for you", "{needs_you}" }
                    }
                    if folded && !off && to_handle > 0 {
                        span { class: "machine-to-handle", title: "Agents marked to handle",
                            Icon { kind: IconKind::Flag, size: 11 }
                            "{to_handle}"
                        }
                    }
                    if off {
                        span { class: "machine-count", title: "Disconnected", "Disconnected" }
                    } else {
                        span { class: "machine-count", "{count}" }
                    }
                }
                // Beside the header: a button cannot hold another.
                ConnectLink { machine, name: name.clone(), off }
            }
            MachineLineView { line }
            if !folded {
                for row in rows {
                    AgentRowView { key: "{row.id.get()}", row }
                }
            }
        }
    }
}

/// The header's "Connect" while the user keeps the machine disconnected. It opens and closes by its
/// width, so the header's text moves with it.
#[component]
fn ConnectLink(machine: MachineId, name: String, off: bool) -> Element {
    let cockpit: Cockpit = use_context();
    let Some(shown) = use_presence(off.then_some(())) else {
        return rsx! {};
    };
    rsx! {
        div {
            class: if shown.leaving { "machine-connect leaving" } else { "machine-connect" },
            inert: shown.leaving.then_some(true),
            div { class: "machine-connect-clip",
                button {
                    class: "link-button",
                    title: "Try to reach {name} again",
                    onclick: move |_| cockpit.connect_machine(machine),
                    {StatusAction::Connect.label()}
                }
            }
        }
    }
}

/// A machine's line, as its panel or the strip shows it.
#[derive(Debug, Clone, PartialEq)]
struct ShownLine {
    /// The machine's name, or "3 machines", in the strip, where no header says it.
    name: Option<String>,
    /// The names of the machines of a line of several, as the name's tooltip.
    names: Option<String>,
    /// The machines its links act on.
    machines: Vec<MachineId>,
    tone: Tone,
    line: StatusLine<LineAction>,
    actions: Vec<StripAction<LineAction>>,
}

/// What a machine's line has on the row under it.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Under {
    /// What failed: a link to the Machines page on the machine, which shows the whole error.
    Error(MachineId, String),
    /// Words that are no failure, such as a list's own state: dim, with no link.
    Detail(String),
}

/// What is under a machine's line, on a row of its own: one line cut at its start, since the end
/// of an error such as ssh's says why, with the whole of it as the tooltip. An error is a link
/// that opens the Machines page on the machine, where its row shows the whole error. The row
/// folds open and shut as the words come and go.
#[component]
fn TroubleUnder(under: Option<Under>) -> Element {
    let cockpit: Cockpit = use_context();
    let Some(shown) = use_presence(under) else {
        return rsx! {};
    };
    let leaving = shown.leaving;
    match shown.value {
        Under::Error(machine, error) => rsx! {
            button {
                class: if leaving { "trouble-error leaving" } else { "trouble-error" },
                inert: leaving.then_some(true),
                title: "{error}",
                "aria-description": "Opens Machines",
                onclick: move |_| cockpit.update(|state| machines::open_machines_on(state, machine)),
                span { class: "trouble-error-arrow", aria_hidden: true, "↳" }
                // A new text starts its measures afresh, rather than show the old cut for a frame.
                StartCut { key: "{error}", text: error.clone() }
            }
        },
        Under::Detail(detail) => rsx! {
            span {
                class: if leaving { "trouble-error quiet leaving" } else { "trouble-error quiet" },
                title: "{detail}",
                span { class: "trouble-error-arrow", aria_hidden: true, "↳" }
                StartCut { key: "{detail}", text: detail.clone() }
            }
        },
    }
}

/// Whether a text `width` pixels wide is cut in `room` pixels. Half a pixel of rounding is no cut.
fn is_cut(width: f64, room: f64) -> bool {
    width > room + 0.5
}

/// `text` on one line, cut at its start when it is wider than its place, so that its end, which
/// says why, shows. A "…" before it marks the cut: WebKitGTK draws no ellipsis at the start of a
/// right-to-left box.
#[component]
fn StartCut(text: String) -> Element {
    let mut room = use_signal(|| 0.0_f64);
    let mut width = use_signal(|| 0.0_f64);
    let cut = is_cut(width(), room());
    rsx! {
        if cut {
            span { class: "trouble-error-ellipsis", aria_hidden: true, "…" }
        }
        // A button does not cut its own text at its start: the span inside it does.
        span {
            class: "trouble-error-cut",
            onresize: move |event: Event<ResizeData>| {
                if let Ok(size) = event.get_content_box_size() {
                    room.set(size.width);
                }
            },
            span {
                class: "trouble-error-text",
                onresize: move |event: Event<ResizeData>| {
                    // The event bubbles: the room above would take the text's width.
                    event.stop_propagation();
                    if let Ok(size) = event.get_content_box_size() {
                        width.set(size.width);
                    }
                },
                "{text}"
            }
        }
    }
}

/// What a machine says, with what to do about it: under its panel's head, or in the strip. The
/// line folds open and shut, so the rows under it move with it.
#[component]
fn MachineLineView(line: Option<ShownLine>) -> Element {
    let cockpit: Cockpit = use_context();
    let Some(shown) = use_presence(line) else {
        return rsx! {};
    };
    let ShownLine {
        name,
        names,
        machines,
        tone,
        line,
        actions,
    } = shown.value;
    let under = match (machines.first().copied(), line.error, line.detail) {
        (Some(machine), Some(error), _) => Some(Under::Error(machine, error)),
        (_, None, Some(detail)) => Some(Under::Detail(detail)),
        _ => None,
    };
    rsx! {
        div {
            class: if shown.leaving { "machine-trouble-fold leaving" } else { "machine-trouble-fold" },
            inert: shown.leaving.then_some(true),
            div { class: "machine-trouble-clip",
                p {
                    class: "machine-trouble {tone.class()}",
                    title: line.tooltip,
                    if tone == Tone::Busy {
                        span { class: "spinner", aria_hidden: true }
                    } else {
                        span { class: "trouble-mark", aria_hidden: true }
                    }
                    if let Some(name) = name {
                        span { class: "trouble-machine", title: names, "{name}" }
                    }
                    match &line.progress {
                        Some(progress) => rsx! {
                            span { class: "trouble-text", "{progress.text}" }
                        },
                        None => rsx! {
                            span { class: "trouble-text", "{line.text}" }
                        },
                    }
                    if !actions.is_empty() {
                        span { class: "trouble-links",
                            for action in actions {
                                button {
                                    key: "{action.label()}",
                                    class: "link-button",
                                    title: action.title(),
                                    onclick: {
                                        let machines = machines.clone();
                                        move |_| run_strip_action(cockpit, &machines, action)
                                    },
                                    "{action.label()}"
                                }
                            }
                        }
                    }
                    TroubleUnder { under }
                    if let Some(progress) = &line.progress {
                        span {
                            class: "update-bar",
                            role: "progressbar",
                            aria_valuenow: "{progress.percent}",
                            aria_valuemin: "0",
                            aria_valuemax: "100",
                            span {
                                style: format!("transform: scaleX({})", f32::from(progress.percent) / 100.0),
                            }
                        }
                    }
                }
            }
        }
    }
}

/// The machines with something to say, at the top of a sidebar without machine panels: a line
/// each, as its panel would say it, or one line for the machines that say the same. A row above
/// them folds them into their summary. Gone while every machine answers.
#[component]
fn MachineStrip() -> Element {
    let cockpit: Cockpit = use_context();
    let local = use_local(cockpit);
    let state = cockpit.state.read();
    let mut lines = machine_line::strip_lines(&state, &local.read());
    // A place per machine the app knows, so that each line leaves on its own. A line of several
    // machines takes the place of the first.
    let machines: Vec<MachineId> = state.machines.all().map(|(machine, _)| machine).collect();
    let shown = use_presence((!lines.is_empty()).then(|| machine_status::strip_summary(&lines)));
    let Some(shown) = shown else {
        return rsx! {};
    };
    let folded = state.prefs.sidebar.strip_folded;
    let StripSummary {
        count,
        needs,
        tones,
    } = shown.value;
    let mut line_of = |machine: MachineId| {
        let at = lines
            .iter()
            .position(|line| line.machines.first() == Some(&machine))?;
        let line = lines.remove(at);
        Some(ShownLine {
            name: Some(line.name()),
            names: line.tooltip(),
            actions: line.actions(),
            machines: line.machines,
            tone: line.tone,
            line: line.line,
        })
    };
    let strip: Vec<(MachineId, Option<ShownLine>)> = machines
        .into_iter()
        .map(|machine| (machine, line_of(machine)))
        .collect();
    rsx! {
        div {
            class: if shown.leaving { "machine-strip leaving" } else { "machine-strip" },
            inert: shown.leaving.then_some(true),
            role: "status",
            div { class: "machine-strip-clip",
                div { class: "machine-strip-box",
                    button {
                        class: "machine-strip-head",
                        aria_expanded: !folded,
                        title: if folded { "Show the machines" } else { "Fold the machines" },
                        onclick: move |_| cockpit.update(machine_status::toggle_strip),
                        Icon { kind: IconKind::ChevronDown, size: 13 }
                        span { class: "machine-strip-dots", aria_hidden: true,
                            for tone in STRIP_TONES {
                                span {
                                    key: "{tone.class()}",
                                    class: "machine-strip-dot {tone.class()}",
                                    class: if !tones.contains(&tone) { "gone" },
                                }
                            }
                        }
                        span { class: "machine-strip-text",
                            if folded { "{needs}" } else { "{count}" }
                        }
                    }
                    div {
                        class: if folded { "machine-strip-lines folded" } else { "machine-strip-lines" },
                        inert: folded.then_some(true),
                        div { class: "machine-strip-clip",
                            for (machine, line) in strip {
                                MachineLineView { key: "{machine.get()}", line }
                            }
                        }
                    }
                }
            }
        }
    }
}

/// A project's panel in the sidebar: its header, with Keep for a temporary project, and its rows.
#[derive(Debug, Clone, PartialEq)]
struct ProjectGroup {
    project: ProjectKey,
    key: String,
    name: String,
    /// The color's CSS value, `None` for "No project".
    color: Option<&'static str>,
    temporary: bool,
    folded: bool,
    /// The project's agents, whatever the filter shows.
    count: usize,
    needs_you: usize,
    to_handle: usize,
    /// The machine all its agents run on, when the header names it.
    machine: Option<RowMachine>,
    items: Vec<ProjectItem>,
}

/// What a project's panel lists under its header.
#[derive(Debug, Clone, PartialEq)]
enum ProjectItem {
    /// Split by machine: the line above that machine's rows.
    Machine(MachineLine),
    Row(Box<AgentRow>),
}

#[derive(Debug, Clone, PartialEq)]
struct MachineLine {
    machine: MachineId,
    name: String,
    icon: IconKind,
    /// The project's agents on the machine, whatever the filter shows.
    count: usize,
}

impl ProjectGroup {
    fn new(state: &AppState, project: ProjectKey, rows: Vec<AgentRow>) -> Self {
        let look = projects::look(state, &project);
        let (mut count, mut needs_you, mut to_handle) = (0, 0, 0);
        let mut on_machine: BTreeMap<MachineId, usize> = BTreeMap::new();
        for entry in state.agents.values() {
            if projects::project_of(state, entry) == project {
                count += 1;
                needs_you += usize::from(entry.summary.status == AgentStatus::NeedsYou);
                to_handle += usize::from(entry.summary.mark.is_to_handle());
                *on_machine.entry(MachineId::of(entry.id())).or_default() += 1;
            }
        }
        let split = grouping::splits_by_machine(state) && on_machine.len() > 1;
        let mut items = Vec::with_capacity(rows.len());
        let mut last_machine = None;
        // The rows come sorted by machine, so that each machine's line shows once.
        for row in rows {
            let machine = MachineId::of(row.id);
            if split && last_machine != Some(machine) {
                last_machine = Some(machine);
                let MachineLook { name, icon } = MachineLook::new(state, machine);
                items.push(ProjectItem::Machine(MachineLine {
                    machine,
                    name,
                    icon,
                    count: on_machine.get(&machine).copied().unwrap_or_default(),
                }));
            }
            items.push(ProjectItem::Row(Box::new(row)));
        }
        Self {
            key: project.to_string(),
            folded: state.prefs.projects.folded.contains(&project),
            machine: grouping::machine_on_project_head(state, &project)
                .and_then(|machine| RowMachine::new(state, machine)),
            project,
            name: look.name,
            color: look.color.map(ProfileColor::css),
            temporary: look.temporary,
            count,
            needs_you,
            to_handle,
            items,
        }
    }
}

/// The id of a project's header, which the arrow keys give the focus to.
fn project_head_id(project: &ProjectKey) -> String {
    format!("project-head-{project}")
}

#[component]
fn ProjectGroupView(group: ProjectGroup) -> Element {
    let cockpit: Cockpit = use_context();
    let ProjectGroup {
        project,
        key,
        name,
        color,
        temporary,
        folded,
        count,
        needs_you,
        to_handle,
        machine,
        items,
    } = group;
    let fold_label = if folded {
        format!("Show the agents of {name}")
    } else {
        format!("Fold the agents of {name}")
    };
    let toggled = GroupKey::Project(project.clone());
    let swatch_class = match (color, temporary) {
        (None, _) => "project-swatch none",
        (Some(_), true) => "project-swatch temporary",
        (Some(_), false) => "project-swatch",
    };
    let swatch_style = projects_tab::swatch_style(color);
    let head = project_head_id(&project);
    let renaming = match &project {
        ProjectKey::Kept(id) => {
            (cockpit.state.read().ui.project_rename == Some(*id)).then_some(*id)
        }
        ProjectKey::Repository(_) | ProjectKey::None => None,
    };
    let menu_project = project.clone();
    // Only a kept project has a place the user chose: a drag by its header moves it.
    let (group_id, group_class) = match &project {
        ProjectKey::Kept(id) => (
            Some(format!("{KEPT_GROUP_ID_PREFIX}{}", id.get())),
            format!("{PROJECT_GROUP_CLASS} {PROJECT_DRAG_CLASS}"),
        ),
        ProjectKey::Repository(_) | ProjectKey::None => (None, PROJECT_GROUP_CLASS.to_owned()),
    };
    rsx! {
        div { id: group_id, class: group_class, style: swatch_style,
            div { class: "project-head-row",
                if let Some(id) = renaming {
                    // A div: a button would take the field's Space and Enter. Without the header's
                    // class, which a drag starts from.
                    div { class: "project-head-field",
                        span { class: swatch_class, aria_hidden: true }
                        ProjectNameField { id, name: name.clone() }
                    }
                } else {
                    button {
                        id: head,
                        class: GROUP_HEAD_CLASS,
                        "data-head-project": "{key}",
                        aria_expanded: !folded,
                        title: "{fold_label} (right-click for the project's menu)",
                        onclick: move |_| cockpit.update(|state| grouping::toggle_folded(state, &toggled)),
                        oncontextmenu: move |event: MouseEvent| {
                            event.prevent_default();
                            let point = event.client_coordinates();
                            // Whole pixels are enough to place a menu.
                            #[expect(clippy::cast_possible_truncation, reason = "a window's pixels fit in i32")]
                            let (x, y) = (point.x.round() as i32, point.y.round() as i32);
                            let project = menu_project.clone();
                            cockpit.update(|state| project_menu::open(state, project, x, y));
                        },
                        Icon {
                            kind: if folded { IconKind::ChevronRight } else { IconKind::ChevronDown },
                            size: 13,
                        }
                        span { class: swatch_class, aria_hidden: true }
                        span { class: if temporary { "machine-name temporary" } else { "machine-name" }, "{name}" }
                        if let Some(machine) = &machine {
                            span { class: "head-machine", title: "Its agents run on {machine.name}",
                                Icon { kind: IconKind::Server, size: 11 }
                                span { class: "machine-tag-text", "{machine.tag}" }
                            }
                        }
                        if folded && needs_you > 0 {
                            span { class: "machine-needs-you", title: "Agents that wait for you", "{needs_you}" }
                        }
                        if folded && to_handle > 0 {
                            span { class: "machine-to-handle", title: "Agents marked to handle",
                                Icon { kind: IconKind::Flag, size: 11 }
                                "{to_handle}"
                            }
                        }
                        span { class: "machine-count", "{count}" }
                    }
                }
                if let ProjectKey::Repository(repository) = project {
                    button {
                        class: "keep-button",
                        title: "Keep this project when it has no agent left, with its name, color and rules",
                        onclick: move |_| {
                            let repository = repository.clone();
                            cockpit.update(move |state| {
                                projects::keep(state, &repository);
                            });
                        },
                        "Keep"
                    }
                }
            }
            if !folded {
                for item in items {
                    match item {
                        ProjectItem::Machine(line) => rsx! {
                            div {
                                key: "machine-{line.machine.get()}",
                                class: "machine-line",
                                Icon { kind: line.icon, size: 12 }
                                span { class: "machine-line-name", title: "{line.name}", "{line.name}" }
                                span { class: "machine-line-count", "{line.count}" }
                            }
                        },
                        ProjectItem::Row(row) => rsx! {
                            AgentRowView { key: "{row.id.get()}", row: *row }
                        },
                    }
                }
            }
            div { class: GROUP_END_CLASS, "data-end": "{key}", aria_hidden: true }
        }
    }
}

/// The sidebar's filter: "All", which shows every agent again, a chip per status, which shows or
/// hides its agents, the chip that keeps only the agents to handle, and the eye, which counts the
/// hidden agents and opens what is shown and hidden. A filter hides rows and never changes their
/// order.
#[component]
fn StatusFilters(chips: StatusChips, to_handle_only: bool, open: bool) -> Element {
    let cockpit: Cockpit = use_context();
    let hides_any = to_handle_only || chips.statuses.iter().any(|chip| chip.hidden);
    let hidden = chips.hidden_agents;
    let eye_title = match hidden {
        0 => "Every agent shows".to_owned(),
        _ => format!("{} hidden", format::count(hidden, "agent", "agents")),
    };
    let eye_class = match (open, hidden > 0) {
        (true, _) => "filter-eye open",
        (false, true) => "filter-eye some",
        (false, false) => "filter-eye",
    };
    rsx! {
        div { class: "status-filters", role: "group", aria_label: "Filter the agents",
            button {
                class: "filter-all",
                disabled: !hides_any,
                title: if hides_any { "Show every agent" } else { "Every agent shows" },
                onclick: move |_| cockpit.update(actions::show_all_agents),
                "All"
            }
            span { class: "filter-sep", aria_hidden: true }
            div { class: "status-segments",
                for chip in chips.statuses.iter().copied() {
                    StatusSegment { key: "{format::status_class(chip.status)}", chip }
                }
            }
            if let Some(marked) = chips.to_handle {
                span { class: "filter-sep", aria_hidden: true }
                button {
                    class: if to_handle_only { "filter-mark on" } else { "filter-mark" },
                    aria_pressed: to_handle_only,
                    aria_label: "Only the agents to handle: {marked}",
                    title: "Only the agents to handle: {marked}",
                    onclick: move |_| cockpit.update(actions::toggle_to_handle_only),
                    Icon { kind: IconKind::Flag, size: 12 }
                    span { class: "filter-count", "{marked}" }
                }
            }
            div { class: "filter-eye-anchor",
                button {
                    class: eye_class,
                    aria_haspopup: "menu",
                    aria_expanded: open,
                    aria_label: "{eye_title}",
                    title: if open { String::new() } else { eye_title.clone() },
                    onclick: move |_| cockpit.update(|state| state.ui.toggle_popover(Popover::ShownStatuses)),
                    Icon { kind: if hidden > 0 { IconKind::EyeOff } else { IconKind::Eye }, size: 14 }
                    // Always there, so that the bar keeps its width as agents hide.
                    span { class: if hidden > 0 { "filter-count" } else { "filter-count none" },
                        if hidden > 0 { "{hidden}" }
                    }
                }
            }
            // Under the whole bar, from its left edge: a narrow sidebar has no room left of the eye.
            Presence { open,
                ShownStatuses { chips: chips.clone(), to_handle_only }
            }
        }
    }
}

/// A status's part of the filter: lit while its agents show, dim and struck while hidden.
#[component]
fn StatusSegment(chip: StatusChip) -> Element {
    let cockpit: Cockpit = use_context();
    let label = format::status_label(chip.status);
    let state_word = if chip.hidden { "hidden" } else { "shown" };
    let status = chip.status;
    rsx! {
        button {
            class: format!(
                "status-segment {} {}",
                if chip.hidden { "hidden" } else { "shown" },
                format::status_class(status),
            ),
            aria_pressed: !chip.hidden,
            aria_label: "{label}: {chip.count}, {state_word}",
            title: "{label}: {chip.count}, {state_word}. A click shows or hides them, a double-click shows only them.",
            onclick: move |_| cockpit.update(|state| actions::toggle_status(state, status)),
            ondoubleclick: move |_| cockpit.update(|state| actions::show_only_status(state, status)),
            span { class: "status-dot", aria_hidden: true }
            span { class: "filter-count", "{chip.count}" }
        }
    }
}

/// What the eye opens: each status with an eye, crossed out while its agents are hidden, the
/// agents not marked to handle, and "Show all". A row's click switches it.
#[component]
fn ShownStatuses(chips: StatusChips, to_handle_only: bool) -> Element {
    let cockpit: Cockpit = use_context();
    let all: usize = chips.statuses.iter().map(|chip| chip.count).sum();
    rsx! {
        div { class: "popover menu shown-statuses", role: "menu",
            span { class: "menu-title", "Shown in the list" }
            for chip in chips.statuses.iter().copied() {
                ShownRow {
                    key: "{format::status_class(chip.status)}",
                    label: format::status_label(chip.status).to_owned(),
                    count: chip.count,
                    shown: !chip.hidden,
                    on_switch: move |()| cockpit.update(|state| actions::toggle_status(state, chip.status)),
                }
            }
            if let Some(marked) = chips.to_handle {
                div { class: "menu-divider" }
                ShownRow {
                    label: "Not to handle".to_owned(),
                    count: all.saturating_sub(marked),
                    shown: !to_handle_only,
                    on_switch: move |()| cockpit.update(actions::toggle_to_handle_only),
                }
            }
            div { class: "menu-divider" }
            button {
                class: "menu-item",
                role: "menuitem",
                disabled: !(to_handle_only || chips.statuses.iter().any(|chip| chip.hidden)),
                onclick: move |_| cockpit.update(actions::show_all_agents),
                span { class: "menu-label", "Show all" }
            }
        }
    }
}

#[component]
fn ShownRow(label: String, count: usize, shown: bool, on_switch: EventHandler<()>) -> Element {
    rsx! {
        button {
            class: if shown { "menu-item shown-row" } else { "menu-item shown-row hidden" },
            role: "menuitemcheckbox",
            aria_checked: shown,
            onclick: move |_| on_switch.call(()),
            span { class: "shown-eye", Icon { kind: if shown { IconKind::Eye } else { IconKind::EyeOff }, size: 14 } }
            span { class: "menu-label", "{label}" }
            span { class: "menu-hint", "{count}" }
        }
    }
}

#[component]
fn AgentRowView(row: AgentRow) -> Element {
    let cockpit: Cockpit = use_context();
    let hover: CardHover = use_context();
    let agent = row.id;
    let mut classes = vec![ROW_CLASS, row.status_class.as_str()];
    if row.selected {
        classes.push("selected");
    }
    if row.unread {
        classes.push("unread");
    }
    if row.mark.is_to_handle() {
        classes.push(TO_HANDLE_CLASS);
    }
    if row.away {
        classes.push("away");
    }
    if let Some(TitleEdit {
        title, select_all, ..
    }) = row.edit.clone()
    {
        classes.push("editing");
        let class = classes.join(" ");
        // A div, not a button: a button would take the field's Space and Enter as clicks.
        return rsx! {
            div { id: reorder::row_id(agent), class,
                span { class: "row-line",
                    span { class: "status-dot", aria_hidden: true }
                    if let Some(badge) = row.badge.clone() {
                        AgentBadgeView { badge }
                    }
                    input {
                        id: ROW_TITLE_FIELD_ID,
                        class: "row-title-field",
                        r#type: "text",
                        aria_label: "Agent title",
                        // Follows the keyboard alone: a render that lags behind typing would put
                        // an older title back.
                        initial_value: "{title}",
                        maxlength: "{MAX_TITLE_CHARS}",
                        onmounted: move |_| bridge::focus_title_field(ROW_TITLE_FIELD_ID, select_all),
                        oninput: move |event: FormEvent| cockpit.type_title(event.value()),
                        onkeydown: move |event: KeyboardEvent| {
                            if event.key() == Key::Enter {
                                cockpit.change_with_drafts(actions::finish_rename);
                            }
                        },
                        onfocus: move |_| cockpit.title_field_focused(),
                        onblur: move |_| cockpit.title_field_blurred(TitlePlace::Sidebar),
                    }
                }
            }
        };
    }
    let class = classes.join(" ");
    // The close button sits beside the row, over its corner: a button cannot hold another.
    rsx! {
        div {
            class: if row.selected { "row-wrap selected" } else { "row-wrap" },
            // The branch card shows beside the sidebar, level with the row. The close button counts
            // as the row: the pointer crosses it on its way to the card.
            onmouseenter: move |event: MouseEvent| {
                let width = cockpit.state.peek().prefs.sidebar.width();
                let top = event.client_coordinates().y - event.element_coordinates().y;
                // Whole pixels are enough to place a card.
                #[expect(clippy::cast_possible_truncation, reason = "a window's pixels fit in i32")]
                let y = top.round() as i32;
                hover.enter(cockpit, agent, i32::from(width) + i32::from(CARD_GAP), y);
            },
            onmouseleave: move |_| hover.leave(cockpit),
            AgentRowButton { row: row.clone(), class }
            button {
                class: "row-close",
                aria_label: "Close {row.title}",
                title: "Close the agent ({row.close_keys} when selected)",
                onclick: move |_| cockpit.change_with_drafts(|state, drafts| actions::request_close(state, drafts, agent)),
                Icon { kind: IconKind::Close, size: 12 }
            }
        }
    }
}

#[component]
fn AgentRowButton(row: AgentRow, class: String) -> Element {
    let cockpit: Cockpit = use_context();
    let voice: VoiceDesk = use_context();
    let agent = row.id;
    // A memo: the live words change the voice state several times a second.
    let dictating = use_memo(move || voice.state.read().dictating() == Some(agent))();
    rsx! {
        button {
            id: reorder::row_id(agent),
            class,
            aria_current: row.selected,
            "data-row-agent": "{agent.get()}",
            onclick: move |_| cockpit.update(|state| actions::select_agent(state, agent)),
            oncontextmenu: move |event: MouseEvent| {
                event.prevent_default();
                let point = event.client_coordinates();
                // Whole pixels are enough to place a menu.
                #[expect(clippy::cast_possible_truncation, reason = "a window's pixels fit in i32")]
                let (x, y) = (point.x.round() as i32, point.y.round() as i32);
                cockpit.update(|state| to_handle::open_menu(state, agent, x, y));
            },
            span { class: "row-line",
                if dictating {
                    span {
                        class: "row-mic",
                        title: "Dictating into this agent",
                        Icon { kind: IconKind::Mic, size: 10 }
                        span { class: "visually-hidden", "Dictating" }
                    }
                } else {
                    span { class: "status-dot", aria_hidden: true }
                }
                if let Some(run_of) = &row.run_of {
                    span { class: "row-run", title: "{run_of}",
                        Icon { kind: IconKind::CalendarClock, size: 12 }
                        span { class: "visually-hidden", "{run_of}" }
                    }
                }
                if let Some(machine) = &row.machine {
                    // The badge and the machine share one chip.
                    span { class: "row-chip",
                        if let Some(badge) = row.badge.clone() {
                            AgentBadgeView { badge }
                        }
                        span { class: "row-machine", title: "Runs on {machine.name}",
                            Icon { kind: IconKind::Server, size: 10 }
                            span { class: "machine-tag-text", aria_hidden: true, "{machine.tag}" }
                            span { class: "visually-hidden", "on {machine.name}" }
                        }
                    }
                } else if let Some(badge) = row.badge.clone() {
                    AgentBadgeView { badge }
                }
                span {
                    class: "row-title",
                    ondoubleclick: move |_| cockpit.change_with_drafts(|state, drafts| {
                        actions::start_rename_in_sidebar(state, drafts, agent);
                        Vec::new()
                    }),
                    "{row.title}"
                }
                RowBell { level: row.notifications }
                RowStatus {
                    agent,
                    activity: row.activity.clone(),
                    warns: row.warns,
                    tasks: row.tasks.clone(),
                    time: row.time,
                    moving: row.moving.clone(),
                }
                // Always there, so that the style sheet can grow it in and shrink it out.
                span {
                    class: if row.mark == Mark::ToHandleKept { "row-flag kept" } else { "row-flag" },
                    title: mark_label(row.mark),
                    aria_hidden: !row.mark.is_to_handle(),
                    Icon { kind: IconKind::Flag, size: 12 }
                    if row.mark.is_to_handle() {
                        span { class: "visually-hidden", {mark_label(row.mark)} }
                    }
                }
                if row.pending > 0 {
                    span { class: "pending-badge", "{row.pending}" }
                }
                if row.unread {
                    span { class: "unread-dot", aria_hidden: true }
                    span { class: "visually-hidden", "unread" }
                }
            }
        }
    }
}

/// The activity, the tasks and the time, or in their place how far a move with its dialog hidden
/// is. A click on the move shows its dialog. The activity, the tasks and the time fade back in once
/// the move's text has left.
#[component]
fn RowStatus(
    agent: AgentId,
    activity: String,
    warns: bool,
    tasks: Option<String>,
    time: Option<RowTime>,
    moving: Option<String>,
) -> Element {
    let cockpit: Cockpit = use_context();
    let mut moved = use_hook(|| CopyValue::new(false));
    let Some(shown) = use_presence(moving) else {
        let back = *moved.peek();
        return rsx! {
            RowActivity { activity, warns, back }
            if let Some(tasks) = &tasks {
                span {
                    class: if back { "row-tasks back" } else { "row-tasks" },
                    title: "Tasks done",
                    "{tasks}"
                }
            }
            if let Some(time) = time {
                RowTimeView { time, back }
            }
        };
    };
    moved.set(true);
    rsx! {
        span {
            class: if shown.leaving { "row-activity row-moving leaving" } else { "row-activity row-moving" },
            title: "Show the steps",
            onclick: move |event| {
                // The row would take the click as its own.
                event.stop_propagation();
                cockpit.update_with_drafts(|state, drafts| move_progress::reopen(state, drafts, agent));
            },
            "{shown.value}"
        }
    }
}

/// What the agent does, dimmed after its title, whole on hover. Empty, it still takes the line's
/// free width, which pushes the time and the marks after it to the right edge. `back` fades it in
/// after a move's text.
#[component]
fn RowActivity(activity: String, warns: bool, back: bool) -> Element {
    let class = match (activity.is_empty(), warns, back) {
        (true, _, _) => "row-activity empty",
        (false, true, true) => "row-activity warning back",
        (false, true, false) => "row-activity warning",
        (false, false, true) => "row-activity back",
        (false, false, false) => "row-activity",
    };
    rsx! {
        span { class, title: "{activity}",
            if activity.is_empty() {
                span { class: "visually-hidden", {format::status_label(AgentStatus::Idle)} }
            } else {
                "{activity}"
            }
        }
    }
}

/// The only part of a row that reads the clock, so its tick renders this text alone.
#[component]
fn RowTimeView(time: RowTime, back: bool) -> Element {
    let Clock(now) = use_context::<Clock>();
    let RowTimeText { text, tooltip } = row_time_text(time, now());
    let scheduled = matches!(time, RowTime::Scheduled(_) | RowTime::TaskRun(_));
    let class = match (scheduled, back) {
        (true, true) => "row-time scheduled back",
        (true, false) => "row-time scheduled",
        (false, true) => "row-time back",
        (false, false) => "row-time",
    };
    rsx! {
        span { class, title: "{tooltip}",
            if scheduled {
                Icon { kind: IconKind::Clock, size: 11 }
            }
            "{text}"
        }
    }
}

/// The notes, the one of a newer release, then Profiles, Machines and the Settings gear. Each machine's
/// panel, or the strip above the list, says how its machine answers.
#[component]
fn SidebarFoot() -> Element {
    let cockpit: Cockpit = use_context();
    rsx! {
        div { class: "sidebar-foot",
            Notes {}
            ReleaseNotice {}
            div { class: "foot-buttons",
                ProfilesButton {}
                button {
                    class: "foot-profiles",
                    title: "The machines the app reaches",
                    onclick: move |_| cockpit.update(machines::open_list),
                    Icon { kind: IconKind::Server, size: 14 }
                    "Machines"
                }
                span { class: "spacer" }
                button {
                    class: "icon-button foot-settings",
                    title: "Settings",
                    aria_label: "Settings",
                    onclick: move |_| cockpit.update(settings::open),
                    Icon { kind: IconKind::Gear, size: 16 }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use cockpit_app::daemon_label::DaemonLabel;
    use cockpit_app::state::{ConnectionState, MachineState, summary};

    use super::*;

    fn at(seconds: u64) -> Timestamp {
        Timestamp::from_unix_millis(seconds * 1000)
    }

    /// A hidden status with no agent of it hides nothing: the empty list says how to start one.
    #[test]
    fn an_empty_list_blames_the_filter_only_when_it_hides_agents() {
        let keys = Keymap::default();
        let sidebar = SidebarPrefs {
            hidden: [AgentStatus::Exited].into_iter().collect(),
            ..SidebarPrefs::default()
        };

        assert!(empty_list_text(sidebar, 0, &keys).starts_with("No agent yet."));
        assert_eq!(
            empty_list_text(sidebar, 2, &keys),
            "The filter hides every agent."
        );
    }

    #[test]
    fn a_folded_panel_hides_its_line_and_a_disconnected_one_is_not_red() {
        let server = MachineId::new(1);
        let mut state = AppState::new();
        let mut devbox = MachineState::new(DaemonLabel::ssh("devbox".to_owned()));
        devbox.lost("timed out".to_owned(), Some(Instant::now()));
        state.machines.insert(server, devbox);
        let shown = |state: &AppState| {
            let group = MachineGroup::new(state, &LocalDaemon::default(), server, Vec::new());
            (group.line.is_some(), group.look)
        };

        let open = shown(&state);
        state.ui.folded_machines.insert(server);
        let folded = shown(&state);
        state.ui.folded_machines.clear();
        state.machines.get_mut(server).unwrap().connection = ConnectionState::Off;
        let off = shown(&state);

        assert_eq!(open, (true, PanelLook::Down));
        assert_eq!(folded, (false, PanelLook::Down), "the red edge stays");
        assert_eq!(off, (false, PanelLook::Off), "the header says it");
    }

    #[test]
    fn a_text_is_cut_only_past_half_a_pixel_of_its_room() {
        assert!(!is_cut(163.5, 163.5));
        assert!(!is_cut(164.0, 163.5));
        assert!(is_cut(164.1, 163.5));
        assert!(is_cut(560.4, 163.8));
    }

    #[test]
    fn an_idle_agent_with_background_tasks_has_the_working_color() {
        let mut idle = summary(1, AgentStatus::Idle);
        idle.background_running = 2;
        let mut working = summary(2, AgentStatus::Working);
        working.background_running = 2;

        assert_eq!(
            format::agent_status_class(&idle),
            "status-idle background-work"
        );
        assert_eq!(format::agent_status_label(&working), "Working");
        assert_eq!(format::agent_status_class(&working), "status-working");
    }

    fn timed(status: AgentStatus) -> AgentSummary {
        AgentSummary {
            last_activity_at: Some(at(1_000)),
            quiet_since: None,
            turn_started_at: Some(at(700)),
            ..summary(1, status)
        }
    }

    #[test]
    fn a_working_row_counts_its_turn_and_the_others_their_last_activity() {
        assert_eq!(
            row_time(&timed(AgentStatus::Working), None),
            Some(RowTime::Turn(at(700)))
        );
        assert_eq!(
            row_time(&timed(AgentStatus::NeedsYou), None),
            Some(RowTime::Waiting(at(1_000)))
        );
        assert_eq!(
            row_time(&timed(AgentStatus::Idle), None),
            Some(RowTime::LastActive(at(1_000)))
        );
        assert_eq!(
            row_time(&timed(AgentStatus::Exited), None),
            Some(RowTime::LastActive(at(1_000)))
        );
    }

    #[test]
    fn a_row_counts_the_start_of_its_program_before_anything_else() {
        let now = SystemTime::UNIX_EPOCH + Duration::from_secs(1_252);
        for status in [AgentStatus::Idle, AgentStatus::Working] {
            let starting = AgentSummary {
                starting_since: Some(at(1_240)),
                next_scheduled_at: Some(at(5_000)),
                ..timed(status)
            };

            let time = row_time(&starting, None);

            assert_eq!(time, Some(RowTime::Starting(at(1_240))));
        }
        assert_eq!(
            row_time_text(RowTime::Starting(at(1_240)), now),
            RowTimeText {
                text: "12 s".to_owned(),
                tooltip: "Starting: 12 s".to_owned(),
            }
        );
    }

    #[test]
    fn an_agent_with_a_message_to_send_later_shows_its_time_unless_it_works_or_waits() {
        let scheduled = |status| AgentSummary {
            next_scheduled_at: Some(at(5_000)),
            ..timed(status)
        };

        assert_eq!(
            row_time(&scheduled(AgentStatus::Idle), None),
            Some(RowTime::Scheduled(at(5_000)))
        );
        assert_eq!(
            row_time(&scheduled(AgentStatus::Exited), None),
            Some(RowTime::Scheduled(at(5_000)))
        );
        assert_eq!(
            row_time(&scheduled(AgentStatus::Working), None),
            Some(RowTime::Turn(at(700)))
        );
        assert_eq!(
            row_time(&scheduled(AgentStatus::NeedsYou), None),
            Some(RowTime::Waiting(at(1_000)))
        );
    }

    #[test]
    fn an_existing_agent_of_a_task_shows_its_next_run_when_it_is_sooner_than_its_message() {
        let scheduled = |status| AgentSummary {
            next_scheduled_at: Some(at(5_000)),
            ..timed(status)
        };

        assert_eq!(
            row_time(&timed(AgentStatus::Idle), Some(at(9_000))),
            Some(RowTime::TaskRun(at(9_000)))
        );
        assert_eq!(
            row_time(&scheduled(AgentStatus::Idle), Some(at(4_000))),
            Some(RowTime::TaskRun(at(4_000)))
        );
        assert_eq!(
            row_time(&scheduled(AgentStatus::Exited), Some(at(6_000))),
            Some(RowTime::Scheduled(at(5_000)))
        );
        assert_eq!(
            row_time(&timed(AgentStatus::NeedsYou), Some(at(9_000))),
            Some(RowTime::Waiting(at(1_000))),
            "an agent that needs you shows how long it waits"
        );
    }

    #[test]
    fn a_scheduled_time_reads_as_the_clock_and_its_tooltip_says_how_long() {
        let now = SystemTime::UNIX_EPOCH + Duration::from_secs(1_000);
        let time = format::scheduled_time(at(4_720), now).unwrap();

        assert_eq!(
            row_time_text(RowTime::Scheduled(at(4_720)), now),
            RowTimeText {
                text: time.clone(),
                tooltip: format!("Sends a message at {time}, in 1 h 2 min"),
            }
        );
    }

    #[test]
    fn a_daemon_without_the_times_shows_none() {
        assert_eq!(row_time(&summary(1, AgentStatus::Working), None), None);
        assert_eq!(row_time(&summary(1, AgentStatus::Idle), None), None);
    }

    #[test]
    fn the_text_is_short_and_its_tooltip_says_what_it_counts() {
        let now = SystemTime::UNIX_EPOCH + Duration::from_secs(1_252);
        let shown = |text: &str, tooltip: &str| RowTimeText {
            text: text.to_owned(),
            tooltip: tooltip.to_owned(),
        };

        assert_eq!(
            row_time_text(RowTime::Turn(at(1_000)), now),
            shown("4 min", "Turn running: 4 min")
        );
        assert_eq!(
            row_time_text(RowTime::Waiting(at(1_240)), now),
            shown("12 s", "Waiting for you: 12 s")
        );
        assert_eq!(
            row_time_text(RowTime::LastActive(at(1_000)), now),
            shown("4 min", "Last active 4 min ago")
        );
    }

    #[test]
    fn an_idle_row_counts_no_seconds() {
        let now = SystemTime::UNIX_EPOCH + Duration::from_secs(1_252);
        let just_now = RowTimeText {
            text: "now".to_owned(),
            tooltip: "Last active less than a minute ago".to_owned(),
        };

        assert_eq!(row_time_text(RowTime::LastActive(at(1_240)), now), just_now);
        assert_eq!(row_time_text(RowTime::LastActive(at(1_300)), now), just_now);
        assert_eq!(
            row_time_text(RowTime::LastActive(at(1_192)), now).text,
            "1 min"
        );
    }
}
