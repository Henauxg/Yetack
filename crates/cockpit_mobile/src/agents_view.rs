//! The agents list as its screen draws it: the filters, the groups and their rows.

use std::time::{Duration, SystemTime};

use cockpit_app::format;
use cockpit_app::machine::MachineId;
use cockpit_app::prefs::{HiddenStatuses, ProfileColor, SidebarPrefs};
use cockpit_app::state::agent_badge::{self, AgentBadge};
use cockpit_app::state::grouping::{self, GroupKey};
use cockpit_app::state::machines::MachineName;
use cockpit_app::state::profiles::{self, SignInLine};
use cockpit_app::state::projects::{self, ProjectKey};
use cockpit_app::state::{AgentEntry, AppState, actions, agent_activity, move_progress};
use cockpit_protocol::{AgentId, AgentStatus, AgentSummary, Mark, Timestamp};

use crate::phone_state::{Grouping, PhoneState, Picker};

/// The context's share from which its ring turns amber, in percent.
const FULL_CONTEXT: u8 = 70;

/// An idle row says "now" for this long after the agent's last activity.
const JUST_NOW: Duration = Duration::from_secs(60);

#[derive(Debug, Clone, PartialEq)]
pub struct AgentsView {
    /// Empty when "All" would show alone.
    pub chips: Vec<FilterChip>,
    /// `None` where the app knows no agent or a single choice.
    pub project: Option<FilterPill>,
    pub machine: Option<FilterPill>,
    pub grouping: Option<Grouping>,
    pub groups: Vec<Group>,
}

/// What the status chips keep to, one at a time. The shared filter can hide any set of statuses,
/// which the phone's chips do not offer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FilterChoice {
    All,
    Status(AgentStatus),
    /// The agents marked to handle, whatever their status.
    ToHandle,
}

/// The chips' order.
const CHOICES: [FilterChoice; 6] = [
    FilterChoice::All,
    FilterChoice::Status(AgentStatus::NeedsYou),
    FilterChoice::Status(AgentStatus::Working),
    FilterChoice::Status(AgentStatus::Idle),
    FilterChoice::Status(AgentStatus::Exited),
    FilterChoice::ToHandle,
];

impl FilterChoice {
    /// The choice the filter holds, or `None` for a filter the chips cannot show.
    pub fn of(sidebar: &SidebarPrefs) -> Option<Self> {
        if !sidebar.hides_any() {
            return Some(Self::All);
        }
        if sidebar.to_handle_only {
            return sidebar.hidden.is_empty().then_some(Self::ToHandle);
        }
        CHOICES.into_iter().find(|choice| match choice {
            Self::Status(status) => sidebar.hidden == HiddenStatuses::all_but(*status),
            Self::All | Self::ToHandle => false,
        })
    }

    /// Makes the filter keep to this choice alone.
    pub fn choose(self, state: &mut AppState) {
        actions::show_all_agents(state);
        match self {
            Self::All => {}
            Self::Status(status) => actions::show_only_status(state, status),
            Self::ToHandle => actions::toggle_to_handle_only(state),
        }
    }

    fn admits(self, summary: &AgentSummary) -> bool {
        match self {
            Self::All => true,
            Self::Status(status) => summary.status == status,
            Self::ToHandle => summary.mark.is_to_handle(),
        }
    }
}

/// A chip of the status filter.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct FilterChip {
    pub choice: FilterChoice,
    pub count: usize,
    pub chosen: bool,
}

impl FilterChip {
    pub fn label(&self) -> &'static str {
        match self.choice {
            FilterChoice::All => "All",
            FilterChoice::Status(status) => format::status_label(status),
            FilterChoice::ToHandle => "To handle",
        }
    }

    /// The class that gives it its color.
    pub fn class(&self) -> &'static str {
        match self.choice {
            FilterChoice::All => "",
            FilterChoice::Status(status) => format::status_class(status),
            FilterChoice::ToHandle => "to-handle",
        }
    }
}

/// What the list keeps to: "All", or a choice.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FilterPill {
    pub chosen: Option<String>,
}

/// A panel of rows. A list that is not grouped is one panel without a head.
#[derive(Debug, Clone, PartialEq)]
pub struct Group {
    pub key: String,
    pub head: Option<GroupHead>,
    pub items: Vec<GroupItem>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct GroupHead {
    pub group: GroupKey,
    pub name: String,
    pub icon: GroupIcon,
    /// The machine all the project's agents run on.
    pub machine: Option<String>,
    pub folded: bool,
    /// The rows that show.
    pub count: usize,
    /// The agents that wait for the user, which a folded head still shows.
    pub needs_you: usize,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum GroupIcon {
    Machine,
    /// The project's color, `None` for "No project".
    Project(Option<ProfileColor>),
}

#[derive(Debug, Clone, PartialEq)]
pub enum GroupItem {
    /// Split by machine: the line above that machine's rows.
    Machine {
        machine: MachineId,
        name: String,
        count: usize,
    },
    Row(Box<AgentRow>),
}

#[derive(Debug, Clone, PartialEq)]
pub struct AgentRow {
    pub id: AgentId,
    pub title: String,
    pub status_class: String,
    pub exited: bool,
    pub activity: String,
    /// How far a fork or a move out of sight is, in the activity's place.
    pub moving: Option<String>,
    /// The activity says the profile is not signed in.
    pub warns: bool,
    pub pending: u16,
    pub unread: bool,
    pub to_handle: bool,
    /// The agent opened last, or the one whose menu shows.
    pub opened: bool,
    /// "3/5".
    pub tasks: Option<String>,
    pub time: Option<RowTime>,
    pub badge: Option<AgentBadge>,
    pub context: Option<ContextShare>,
    /// The machine, when nothing above the row says it.
    pub machine: Option<String>,
    /// The user disconnected its machine: the row is greyed.
    pub away: bool,
}

/// The share of the context window in use.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ContextShare {
    pub percent: u8,
    pub full: bool,
}

impl ContextShare {
    fn new(percent: u8) -> Self {
        let percent = percent.min(100);
        Self {
            percent,
            full: percent >= FULL_CONTEXT,
        }
    }
}

/// What the time of a row counts, from the daemon's clock.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RowTime {
    /// How long the agent's program or its model has been starting.
    Starting(Timestamp),
    /// How long the running turn has run.
    Turn(Timestamp),
    /// How long the agent has waited for the user.
    Waiting(Timestamp),
    /// How long ago the agent last did something.
    LastActive(Timestamp),
}

impl RowTime {
    /// `None` from a daemon that does not send the times.
    fn of(summary: &AgentSummary) -> Option<Self> {
        if let Some(since) = agent_activity::starting_since(summary) {
            return Some(Self::Starting(since));
        }
        match summary.status {
            AgentStatus::Working => summary.turn_started_at.map(Self::Turn),
            AgentStatus::NeedsYou => summary.last_activity_at.map(Self::Waiting),
            AgentStatus::Idle | AgentStatus::Exited => {
                summary.last_activity_at.map(Self::LastActive)
            }
        }
    }

    /// An idle row counts in minutes: a count of seconds beside a quiet agent distracts.
    pub fn text(self, now: SystemTime) -> String {
        let (Self::Starting(moment)
        | Self::Turn(moment)
        | Self::Waiting(moment)
        | Self::LastActive(moment)) = self;
        let since = format::since(moment, now);
        if matches!(self, Self::LastActive(_)) && since < JUST_NOW {
            return "now".to_owned();
        }
        format::elapsed(since)
    }
}

impl AgentRow {
    fn new(state: &AppState, phone: &PhoneState, entry: &AgentEntry) -> Self {
        let summary = &entry.summary;
        let id = summary.id;
        let sign_in = profiles::sign_in_line(state, entry);
        Self {
            id,
            title: summary.title.clone(),
            status_class: format::agent_status_class(summary),
            exited: summary.status == AgentStatus::Exited,
            warns: matches!(sign_in, Some(SignInLine::NotSignedIn(_))),
            activity: sign_in.map_or_else(
                || agent_activity::activity_line(state, entry),
                |line| line.text().to_owned(),
            ),
            pending: summary.pending_count,
            unread: state.is_unread(id),
            to_handle: summary.mark != Mark::Unmarked,
            moving: move_progress::out_of_sight(state, id).and_then(|run| run.row_words()),
            opened: phone.opened == Some(id) || phone.picker == Some(Picker::AgentRow(id)),
            tasks: summary
                .task_progress
                .map(|progress| format!("{}/{}", progress.done, progress.total)),
            time: RowTime::of(summary),
            badge: agent_badge::of(state, summary),
            context: summary.context_percent.map(ContextShare::new),
            machine: row_machine(state, entry),
            away: state.is_off(MachineId::of(id)),
        }
    }
}

/// The machine a row names, when the app has several and nothing above the row names it.
fn row_machine(state: &AppState, entry: &AgentEntry) -> Option<String> {
    let named_above = match Grouping::of(state) {
        Grouping::Machine | Grouping::ProjectThenMachine => true,
        Grouping::Project => {
            grouping::project_machine(state, &projects::project_of(state, entry)).is_some()
        }
        Grouping::OneList => false,
    };
    (state.machines.several() && !named_above)
        .then(|| MachineName::of(state, MachineId::of(entry.id())).name)
}

/// The project the list keeps to, while it still has agents.
fn kept_project(state: &AppState, phone: &PhoneState) -> Option<ProjectKey> {
    let project = phone.project.as_ref()?;
    projects::shown_projects(state)
        .contains(project)
        .then(|| project.clone())
}

/// The machine the list keeps to, while the app has it.
fn kept_machine(state: &AppState, phone: &PhoneState) -> Option<MachineId> {
    phone
        .machine
        .filter(|machine| state.machines.get(*machine).is_some())
}

pub fn view(state: &AppState, phone: &PhoneState) -> AgentsView {
    let project = kept_project(state, phone);
    let machine = kept_machine(state, phone);
    let keeps = |entry: &AgentEntry| {
        project
            .as_ref()
            .is_none_or(|project| projects::project_of(state, entry) == *project)
            && machine.is_none_or(|machine| MachineId::of(entry.id()) == machine)
    };
    let row = |entry: &AgentEntry| AgentRow::new(state, phone, entry);
    let sidebar = state.sidebar_groups();
    let groups = if sidebar.is_empty() {
        let rows: Vec<GroupItem> = state
            .sidebar_agents()
            .into_iter()
            .filter(|entry| keeps(entry))
            .map(|entry| GroupItem::Row(Box::new(row(entry))))
            .collect();
        let group = Group {
            key: "list".to_owned(),
            head: None,
            items: rows,
        };
        Vec::from_iter((!group.items.is_empty()).then_some(group))
    } else {
        let mut groups = Vec::new();
        for group in sidebar {
            let rows: Vec<&AgentEntry> = group
                .rows
                .into_iter()
                .filter(|entry| keeps(entry))
                .collect();
            if !rows.is_empty() {
                groups.push(panel(state, phone, group.key, &rows));
            }
        }
        groups
    };
    let pill = |chosen: Option<String>| FilterPill { chosen };
    let shown = !state.agents.is_empty();
    AgentsView {
        chips: chips(state),
        // Its menu also leads to the projects, one without an agent included.
        project: (shown
            && (project.is_some()
                || !state.prefs.projects.list.is_empty()
                || projects::shown_projects(state).len() > 1))
            .then(|| pill(project.map(|project| projects::look(state, &project).name))),
        machine: (shown && (machine.is_some() || state.machines.several()))
            .then(|| pill(machine.map(|machine| MachineName::of(state, machine).name))),
        grouping: shown.then(|| Grouping::of(state)),
        groups,
    }
}

/// A status's chip shows while an agent has that status or the filter keeps it, and "All" shows
/// beside them. When "All" would show alone, no chip shows.
fn chips(state: &AppState) -> Vec<FilterChip> {
    let chosen = FilterChoice::of(&state.prefs.sidebar);
    let chips: Vec<FilterChip> = CHOICES
        .into_iter()
        .map(|choice| FilterChip {
            choice,
            count: state
                .agents
                .values()
                .filter(|entry| choice.admits(&entry.summary))
                .count(),
            chosen: chosen == Some(choice),
        })
        .filter(|chip| chip.choice == FilterChoice::All || chip.chosen || chip.count > 0)
        .collect();
    if chips.len() > 1 { chips } else { Vec::new() }
}

fn panel(state: &AppState, phone: &PhoneState, key: GroupKey, rows: &[&AgentEntry]) -> Group {
    let (name, icon, machine) = match &key {
        GroupKey::Machine(machine) => (
            MachineName::of(state, *machine).name,
            GroupIcon::Machine,
            None,
        ),
        GroupKey::Project(project) => {
            let look = projects::look(state, project);
            let machine = grouping::project_machine(state, project)
                .filter(|_| state.machines.several())
                .map(|machine| MachineName::of(state, machine).name);
            (look.name, GroupIcon::Project(look.color), machine)
        }
    };
    let split = matches!(key, GroupKey::Project(_))
        && grouping::splits_by_machine(state)
        && machine.is_none();
    let waits = |entry: &&&AgentEntry| entry.summary.status == AgentStatus::NeedsYou;
    let mut items = Vec::with_capacity(rows.len());
    let mut last_machine = None;
    // The rows come sorted by machine when they are split.
    for entry in rows {
        let machine = MachineId::of(entry.id());
        if split && last_machine != Some(machine) {
            last_machine = Some(machine);
            let count = rows
                .iter()
                .filter(|entry| MachineId::of(entry.id()) == machine)
                .count();
            items.push(GroupItem::Machine {
                machine,
                name: MachineName::of(state, machine).name,
                count,
            });
        }
        items.push(GroupItem::Row(Box::new(AgentRow::new(state, phone, entry))));
    }
    Group {
        key: match &key {
            GroupKey::Machine(machine) => format!("machine-{}", machine.get()),
            GroupKey::Project(project) => format!("project-{project}"),
        },
        head: Some(GroupHead {
            folded: grouping::is_folded(state, &key),
            group: key,
            name,
            icon,
            machine,
            count: rows.len(),
            needs_you: rows.iter().filter(waits).count(),
        }),
        items,
    }
}

/// A choice of the project's or the machine's menu. `key` is `None` for "All".
#[derive(Debug, Clone, PartialEq)]
pub struct Choice<K> {
    pub key: Option<K>,
    pub name: String,
    pub color: Option<ProfileColor>,
    pub count: usize,
    pub chosen: bool,
}

pub fn project_choices(state: &AppState, phone: &PhoneState) -> Vec<Choice<ProjectKey>> {
    let kept = kept_project(state, phone);
    let mut choices = vec![Choice {
        key: None,
        name: "All projects".to_owned(),
        color: None,
        count: state.agents.len(),
        chosen: kept.is_none(),
    }];
    choices.extend(projects::shown_projects(state).into_iter().map(|project| {
        let look = projects::look(state, &project);
        let agents = state.agents.values();
        Choice {
            name: look.name,
            color: look.color,
            count: agents
                .filter(|entry| projects::project_of(state, entry) == project)
                .count(),
            chosen: kept.as_ref() == Some(&project),
            key: Some(project),
        }
    }));
    choices
}

pub fn machine_choices(state: &AppState, phone: &PhoneState) -> Vec<Choice<MachineId>> {
    let kept = kept_machine(state, phone);
    let mut choices = vec![Choice {
        key: None,
        name: "All machines".to_owned(),
        color: None,
        count: state.agents.len(),
        chosen: kept.is_none(),
    }];
    choices.extend(state.machines.all().map(|(machine, known)| {
        let agents = state.agents.keys();
        Choice {
            key: Some(machine),
            name: MachineName::new(known).name,
            color: None,
            count: agents
                .filter(|agent| MachineId::of(**agent) == machine)
                .count(),
            chosen: kept == Some(machine),
        }
    }));
    choices
}

/// What the list says when its filters leave no row.
pub fn nothing_text(choice: Option<FilterChoice>) -> &'static str {
    match choice {
        Some(FilterChoice::All) | None => "No agent here.",
        Some(FilterChoice::Status(AgentStatus::NeedsYou)) => "No agent needs you.",
        Some(FilterChoice::Status(AgentStatus::Working)) => "No agent is working.",
        Some(FilterChoice::Status(AgentStatus::Idle)) => "No agent is idle.",
        Some(FilterChoice::Status(AgentStatus::Exited)) => "No agent has exited.",
        Some(FilterChoice::ToHandle) => "No agent is marked to handle.",
    }
}

#[cfg(test)]
mod tests {
    use cockpit_app::state::{actions, summary};

    use super::*;
    use crate::demo;

    /// The names of the panels, and the titles of each one's rows.
    fn shown(view: &AgentsView) -> Vec<(String, Vec<String>)> {
        view.groups
            .iter()
            .map(|group| {
                let name = group.head.as_ref().map(|head| head.name.clone());
                let rows = group.items.iter().filter_map(|item| match item {
                    GroupItem::Row(row) => Some(row.title.clone()),
                    GroupItem::Machine { .. } => None,
                });
                (name.unwrap_or_default(), rows.collect())
            })
            .collect()
    }

    fn names(view: &AgentsView) -> Vec<String> {
        shown(view).into_iter().map(|(name, _)| name).collect()
    }

    fn rows(view: &AgentsView) -> Vec<&AgentRow> {
        view.groups
            .iter()
            .flat_map(|group| &group.items)
            .filter_map(|item| match item {
                GroupItem::Row(row) => Some(row.as_ref()),
                GroupItem::Machine { .. } => None,
            })
            .collect()
    }

    #[test]
    fn a_project_on_one_machine_names_it_and_another_has_a_line_per_machine() {
        let (state, phone) = demo::agents();

        let view = view(&state, &phone);

        assert_eq!(names(&view), ["Tide charts", "Ledger", "Orchard ML"]);
        let heads: Vec<Option<&str>> = view
            .groups
            .iter()
            .filter_map(|group| group.head.as_ref())
            .map(|head| head.machine.as_deref())
            .collect();
        assert_eq!(heads, [None, Some("atlas"), Some("moth")]);
        let lines: Vec<(&str, usize)> = view.groups[0]
            .items
            .iter()
            .filter_map(|item| match item {
                GroupItem::Machine { name, count, .. } => Some((name.as_str(), *count)),
                GroupItem::Row(_) => None,
            })
            .collect();
        assert_eq!(lines, [("kestrel", 2), ("atlas", 3)]);
    }

    #[test]
    fn the_filters_keep_the_rows_that_pass_them_all() {
        let (mut state, mut phone) = demo::agents();
        FilterChoice::Status(AgentStatus::NeedsYou).choose(&mut state);
        let ledger = project_choices(&state, &phone)
            .into_iter()
            .find(|choice| choice.name == "Ledger")
            .unwrap();
        phone.project = ledger.key;

        let filtered = view(&state, &phone);

        assert_eq!(
            shown(&filtered),
            [(
                "Ledger".to_owned(),
                vec![
                    "Deploy preview".to_owned(),
                    "Migrate the invoices table".to_owned(),
                    "Invoice export".to_owned()
                ]
            )]
        );
        assert_eq!(filtered.project.unwrap().chosen.as_deref(), Some("Ledger"));
        let all = filtered.chips.iter().find(|chip| chip.label() == "All");
        assert_eq!(all.map(|chip| chip.count), Some(12));
    }

    /// The chips keep one choice in the shared filter, which hides statuses, and read it back.
    #[test]
    fn each_chip_reads_back_its_choice_from_the_shared_filter() {
        let (mut state, _) = demo::agents();

        for choice in CHOICES {
            choice.choose(&mut state);

            assert_eq!(FilterChoice::of(&state.prefs.sidebar), Some(choice));
            let chosen: Vec<FilterChoice> = chips(&state)
                .into_iter()
                .filter(|chip| chip.chosen)
                .map(|chip| chip.choice)
                .collect();
            assert_eq!(chosen, [choice], "{choice:?}");
        }
        FilterChoice::Status(AgentStatus::Exited).choose(&mut state);
        FilterChoice::ToHandle.choose(&mut state);
        assert!(
            !state.prefs.sidebar.hidden.contains(AgentStatus::Exited),
            "a choice replaces the one before"
        );
    }

    /// The desktop can hide any set of statuses: the phone then shows no chip as chosen.
    #[test]
    fn a_filter_the_chips_cannot_show_chooses_no_chip() {
        let (mut state, _) = demo::agents();
        actions::toggle_status(&mut state, AgentStatus::Exited);
        actions::toggle_status(&mut state, AgentStatus::Idle);

        assert_eq!(FilterChoice::of(&state.prefs.sidebar), None);
        assert!(chips(&state).iter().all(|chip| !chip.chosen));
        assert_eq!(nothing_text(None), "No agent here.");
    }

    #[test]
    fn a_machine_keeps_its_own_agents() {
        let (state, mut phone) = demo::agents();
        let moth = machine_choices(&state, &phone)
            .into_iter()
            .find(|choice| choice.name == "moth")
            .unwrap();
        phone.machine = moth.key;

        let view = view(&state, &phone);

        assert_eq!(names(&view), ["Orchard ML"]);
        assert_eq!(rows(&view).len(), moth.count);
    }

    #[test]
    fn a_filter_whose_project_or_machine_is_gone_keeps_everything() {
        let (mut state, mut phone) = demo::agents();
        let orchard = project_choices(&state, &phone)
            .into_iter()
            .find(|choice| choice.name == "Orchard ML")
            .unwrap();
        phone.project = orchard.key;
        phone.machine = Some(MachineId::new(99));
        state
            .agents
            .retain(|agent, _| MachineId::of(*agent) != MachineId::new(3));

        let view = view(&state, &phone);

        assert_eq!(names(&view), ["Tide charts", "Ledger"]);
        assert_eq!(view.project.unwrap().chosen, None);
        assert_eq!(view.machine.unwrap().chosen, None);
    }

    /// The menu is the way to the projects' page.
    #[test]
    fn the_project_menu_shows_for_a_kept_project_without_an_agent() {
        let (mut state, phone) = demo::agents();
        state
            .agents
            .retain(|agent, _| MachineId::of(*agent) == MachineId::new(3));
        let orchard = view(&state, &phone);
        state.prefs.projects.list.clear();
        let temporary = view(&state, &phone);

        assert_eq!(names(&orchard), ["Orchard ML"]);
        assert!(orchard.project.is_some());
        assert_eq!(
            temporary.project, None,
            "one temporary project, and nothing to edit"
        );
    }

    #[test]
    fn in_one_list_each_row_names_its_machine() {
        let (mut state, phone) = demo::agents();
        Grouping::OneList.apply(&mut state);

        let view = view(&state, &phone);

        assert_eq!(names(&view), [""]);
        assert!(rows(&view).iter().all(|row| row.machine.is_some()));
    }

    #[test]
    fn grouped_by_machine_a_machine_without_rows_has_no_panel() {
        let (mut state, phone) = demo::agents();
        Grouping::Machine.apply(&mut state);

        let view = view(&state, &phone);

        assert_eq!(names(&view), ["kestrel", "atlas", "moth"]);
        assert!(rows(&view).iter().all(|row| row.machine.is_none()));
    }

    #[test]
    fn one_machine_is_named_nowhere() {
        let (mut state, phone) = demo::agents();
        let kestrel = MachineId::new(1);
        for machine in 2..=4 {
            state.machines.remove(MachineId::new(machine));
        }
        state
            .agents
            .retain(|agent, _| MachineId::of(*agent) == kestrel);

        let view = view(&state, &phone);

        assert_eq!(view.machine, None);
        let heads = view.groups.iter().filter_map(|group| group.head.as_ref());
        assert!(heads.into_iter().all(|head| head.machine.is_none()));
    }

    #[test]
    fn no_agent_shows_no_filter() {
        let view = view(&AppState::new(), &PhoneState::default());

        assert!(view.chips.is_empty() && view.groups.is_empty());
        assert_eq!(
            (view.project, view.machine, view.grouping),
            (None, None, None)
        );
    }

    #[test]
    fn a_context_is_full_from_its_threshold_on() {
        assert!(!ContextShare::new(69).full);
        assert!(ContextShare::new(70).full);
        assert_eq!(ContextShare::new(250).percent, 100);
    }

    #[test]
    fn a_row_counts_the_start_of_its_program_before_anything_else() {
        let at = |seconds: u64| Timestamp::from_unix_millis(seconds * 1000);
        let now = SystemTime::UNIX_EPOCH + Duration::from_secs(1_252);
        for status in [AgentStatus::Idle, AgentStatus::Working] {
            let mut starting = summary(1, status);
            starting.last_activity_at = Some(at(1_000));
            starting.turn_started_at = Some(at(1_100));
            starting.starting_since = Some(at(1_240));

            let time = RowTime::of(&starting);

            assert_eq!(time, Some(RowTime::Starting(at(1_240))));
        }
        assert_eq!(RowTime::Starting(at(1_240)).text(now), "12 s");
    }

    #[test]
    fn an_idle_row_counts_no_seconds_and_the_others_do() {
        let at = |seconds: u64| Timestamp::from_unix_millis(seconds * 1000);
        let now = SystemTime::UNIX_EPOCH + Duration::from_secs(1_252);

        assert_eq!(RowTime::LastActive(at(1_240)).text(now), "now");
        assert_eq!(RowTime::LastActive(at(1_192)).text(now), "1 min");
        assert_eq!(RowTime::Waiting(at(1_240)).text(now), "12 s");
        assert_eq!(RowTime::Turn(at(1_000)).text(now), "4 min");
    }
}
