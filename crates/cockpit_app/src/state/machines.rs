//! The machines as the interface names them, and the "Machines" page: a row per machine, and
//! the servers the app reaches beside this computer, which it adds, edits and removes in the
//! config.

use std::fmt;
use std::time::Instant;

use cockpit_protocol::{AgentId, PROGRAM};

use super::app_state::{AppState, ConnectionState, MachineState};
use super::apply::forget_agent;
use super::daemon_update::{self, DaemonUpdate};
use super::disconnect;
use super::drafts::Drafts;
use super::folder_field::FieldOwner;
use super::harnesses::HarnessNote;
use super::machine_sources::{MachineStop, SourceMachine};
use super::machine_status::{LineLink, MachineStatus, StatusAction, Tone};
use super::pages::{self, Page, PageKey, TaskTab};
use super::server_setup::{self, InstallReport, SetupRun};
use super::source_stop::StopRun;
use super::ui_state::{Dialog, FormMenu, MachineEdit, MachineMenu, MachinesView};

use super::update_offer::ProgramBuild;
use super::{
    claude_command, daemon_start, file_tree, harnesses, machine_terminals, saved_files, terminals,
    update_offer,
};
use crate::daemon_label::{DaemonLabel, DaemonPlace};
use crate::format;
use crate::machine::MachineId;
use crate::machine_config::{MachineConfig, MachineSourceConfig};

/// Whether `agent` runs on this computer, with its files here: its daemon is not over SSH.
pub fn on_this_computer(state: &AppState, agent: AgentId) -> bool {
    state
        .machines
        .get(MachineId::of(agent))
        .is_some_and(|machine| machine.daemon.place != DaemonPlace::Ssh)
}

/// A machine as the interface names it.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct MachineName {
    pub name: String,
    /// This computer, which shows a laptop where the others show a server.
    pub local: bool,
}

impl MachineName {
    pub fn new(known: &MachineState) -> Self {
        match known.daemon.place {
            DaemonPlace::Here { name, .. } => Self {
                name: name.to_owned(),
                local: true,
            },
            DaemonPlace::Ssh => Self {
                name: known.daemon.machine.clone(),
                local: false,
            },
        }
    }

    /// The name of `machine`, empty for a machine the app does not know.
    pub fn of(state: &AppState, machine: MachineId) -> Self {
        state
            .machines
            .get(machine)
            .map(Self::new)
            .unwrap_or_default()
    }
}

/// A machine's row in the Machines page.
#[derive(Debug, Clone, PartialEq)]
pub struct MachineRow<A = StatusAction> {
    pub machine: MachineId,
    pub name: MachineName,
    /// Where its daemon runs: "Background service", or the SSH host "dev@devbox".
    pub place: String,
    pub agents: usize,
    /// A line under the place: when the app tries again, a line of the app's own, or that the
    /// machine stops once its agents are idle.
    pub note: Option<RowNote>,
    pub tone: Tone,
    pub chip: &'static str,
    /// The error, whole under the row, and as the chip's tooltip.
    pub error: Option<String>,
    /// Words under the row that are no failure, dim: a list's own state, or a system the app has
    /// no build for.
    pub detail: Option<String>,
    pub version: Option<RowVersion>,
    /// Its button: the first link of its line in the sidebar.
    pub action: Option<A>,
    /// A server the config names, which its ⋯ menu edits, copies and removes.
    pub server: Option<ServerRow>,
    /// The machine source that lists the machine.
    pub source: Option<String>,
    /// A Stop beside its chip runs its source's stop command.
    pub offers_stop: bool,
    /// What its programs, such as Claude Code, do now or failed to do.
    pub harness_note: Option<HarnessNote>,
    /// "Claude Code 2.1.354 is available", for the row's mark.
    pub harness_update: Option<String>,
    /// After a start without systemd, the start at boot the row offers under it.
    pub boot_offer: Option<InstallReport>,
}

/// The build a row shows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RowVersion {
    /// The build its daemon runs, while it is connected: an earlier connection's may no longer
    /// be the one it runs.
    Runs(ProgramBuild),
    /// The app can update its daemon from `from` to `to`, this app's build. `from` is `None` for
    /// a daemon of protocol 8 or older, which does not name its build as it refuses the app.
    Update {
        from: Option<ProgramBuild>,
        to: ProgramBuild,
    },
}

/// The cell in words, as a screen reader reads it: "0.2.0 (eb65d4e)", "0.1.0 (743d664) to 0.2.0
/// (eb65d4e)", or "to 0.2.0 (eb65d4e)" when the daemon did not name its build.
impl fmt::Display for RowVersion {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Runs(build) => write!(formatter, "{build}"),
            Self::Update {
                from: Some(from),
                to,
            } => write!(formatter, "{from} to {to}"),
            Self::Update { from: None, to } => write!(formatter, "to {to}"),
        }
    }
}

/// The version cell's text: the releases, and under them the commits. A commit line shows when a
/// build knows its commit, and the releases are the main line otherwise.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum VersionCell {
    /// A connected daemon's build, in one column.
    Runs {
        release: String,
        commit: Option<String>,
    },
    Update {
        releases: UpdateLine,
        commits: Option<UpdateLine>,
    },
}

/// A line of an update: the daemon's side, an arrow, then this app's. A side the app does not
/// know is `None`, and shows empty.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UpdateLine {
    pub from: Option<String>,
    pub to: Option<String>,
}

impl RowVersion {
    fn of(state: &AppState, machine: MachineId, known: &MachineState) -> Option<Self> {
        let update = update_offer::offer(state, machine).filter(|offer| offer.plan.is_some());
        match update {
            Some(offer) => Some(Self::Update {
                from: offer.daemon,
                to: offer.app,
            }),
            None => ProgramBuild::daemon_of(known).map(Self::Runs),
        }
    }

    pub fn cell(&self) -> VersionCell {
        let short = |build: &ProgramBuild| {
            build
                .commit
                .as_ref()
                .map(|commit| commit.short().to_owned())
        };
        match self {
            Self::Runs(build) => VersionCell::Runs {
                release: build.version.to_string(),
                commit: short(build),
            },
            Self::Update { from, to } => {
                let commits = UpdateLine {
                    from: from.as_ref().and_then(short),
                    to: short(to),
                };
                VersionCell::Update {
                    releases: UpdateLine {
                        from: from.as_ref().map(|build| build.version.to_string()),
                        to: Some(to.version.to_string()),
                    },
                    commits: (commits.from.is_some() || commits.to.is_some()).then_some(commits),
                }
            }
        }
    }
}

/// What a server's ⋯ menu acts on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServerRow {
    /// The SSH host, which the menu copies.
    pub host: String,
    /// Whether its form can open (`can_edit`).
    pub editable: bool,
    /// The user disconnected it: the menu offers Connect in place of Disconnect.
    pub off: bool,
}

/// The page's rows, in the machines' order. `status` is what the app says of a machine, as the
/// sidebar shows it.
pub fn rows<A: LineLink>(
    state: &AppState,
    status: impl Fn(MachineId, &MachineState) -> MachineStatus<A>,
) -> Vec<MachineRow<A>> {
    let retry = A::from(StatusAction::Retry);
    state
        .machines
        .all()
        .map(|(machine, known)| {
            let MachineStatus { tone, chip, line } = status(machine, known);
            let agents = state
                .agents
                .keys()
                .filter(|agent| MachineId::of(**agent) == machine)
                .count();
            // A countdown to the next try shows only where the row offers to try again.
            let retries = line
                .as_ref()
                .is_some_and(|line| line.actions.contains(&retry));
            let (error, detail, action) = match line {
                Some(line) => (line.error, line.detail, line.actions.first().copied()),
                None => (None, None, None),
            };
            MachineRow {
                machine,
                name: MachineName::new(known),
                place: place(known),
                agents,
                note: RowNote::of(known)
                    .filter(|note| retries || !matches!(note, RowNote::RetryAt(_))),
                tone,
                chip,
                error,
                detail,
                version: RowVersion::of(state, machine, known),
                action,
                source: known.source.as_ref().map(|from| from.source.clone()),
                offers_stop: known
                    .source
                    .as_ref()
                    .is_some_and(SourceMachine::offers_stop),
                // A source's list decides its machines: no menu edits or removes them.
                server: known
                    .server
                    .as_ref()
                    .filter(|_| known.source.is_none())
                    .map(|config| ServerRow {
                        host: config.host.clone(),
                        editable: can_edit(known),
                        off: known.is_off(),
                    }),
                harness_note: harnesses::list_note(known),
                harness_update: harnesses::available(state, known),
                boot_offer: known.boot_offer.clone(),
            }
        })
        .collect()
}

fn place(known: &MachineState) -> String {
    match known.daemon.place {
        DaemonPlace::Here { how, .. } => how.to_owned(),
        DaemonPlace::Ssh => {
            let host = known
                .server
                .as_ref()
                .map_or(&known.daemon.machine, |config| &config.host);
            host.clone()
        }
    }
}

/// The line under a row's place.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RowNote {
    /// The app tries the machine again then.
    RetryAt(Instant),
    /// An attempt the app makes by itself runs.
    Retrying,
    /// The user disconnected the machine.
    Off,
    /// The app has tried this many times since the machine last answered.
    Attempt(u32),
    /// A line whose text the app gives.
    Text(&'static str),
    /// "Stop when idle": its source's stop command runs once its agents are idle.
    StopsWhenIdle,
}

impl RowNote {
    fn of(known: &MachineState) -> Option<Self> {
        let waits = known
            .source
            .as_ref()
            .is_some_and(|from| from.stop == Some(MachineStop::Waiting));
        if waits {
            return Some(Self::StopsWhenIdle);
        }
        match &known.connection {
            ConnectionState::Disconnected { retry_at, .. } => retry_at.map(Self::RetryAt),
            ConnectionState::Connecting { .. } if known.retries_by_itself() => Some(Self::Retrying),
            ConnectionState::Connecting { attempt } if *attempt > 1 => {
                Some(Self::Attempt(*attempt))
            }
            ConnectionState::Connecting { .. } | ConnectionState::Connected => None,
            ConnectionState::Off => Some(Self::Off),
        }
    }

    /// Its text at `now`, which a countdown needs.
    pub fn text(self, now: Instant) -> String {
        match self {
            Self::RetryAt(retry_at) => format!(
                "Retrying in {}.",
                format::duration(retry_at.saturating_duration_since(now))
            ),
            Self::Retrying => "Retrying now.".to_owned(),
            Self::Off => "The app does not try to reach it.".to_owned(),
            Self::Attempt(attempt) => format!("Attempt {attempt}."),
            Self::Text(text) => text.to_owned(),
            Self::StopsWhenIdle => "Stops once its agents are idle.".to_owned(),
        }
    }
}

/// A change to the machines, which the connection task carries out and writes to the config.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MachineChange {
    Add(NewServer),
    /// The server reaches its daemon otherwise, or takes another name: its connection starts
    /// again.
    Edit(MachineId, MachineConfig),
    Remove(MachineId),
    /// Tries a machine that does not answer again now.
    Retry(MachineId),
    /// Stops trying the machine, which `disconnect` already marked.
    Disconnect(MachineId),
    /// Reaches the machine again, which `disconnect` already marked.
    Connect(MachineId),
    /// The machine sources as the Machines page left them: the app saves them, lists their
    /// machines again, and drops the machines of a source that went.
    Sources(Vec<MachineSourceConfig>),
    /// Runs a source's list command now.
    RefreshSource(String),
    /// Runs the source's start command for a stopped machine.
    StartSourceMachine(MachineId),
    /// Runs the source's stop command for a running machine, whose state says so already.
    StopSourceMachine(MachineId, StopRun),
    /// Installs the app's daemon on a source machine that has none.
    SourceInstall(MachineId),
    /// The daemon of a source machine is at this path: the app reaches it.
    SourceReady(MachineId, String),
}

/// A server "Add a server" names.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewServer {
    pub config: MachineConfig,
    /// The Claude command its daemon gets once it answers. The daemon keeps it, not the config.
    pub claude_command: Option<String>,
}

/// A server joined the app as `machine`: its daemon gets the form's Claude command from its
/// first connection on.
pub fn added(state: &mut AppState, machine: MachineId, server: &NewServer) {
    if let Some(command) = &server.claude_command {
        claude_command::send(state, machine, Some(command.clone()), 1);
    }
}

/// The user asks for a new attempt: until it ends, `machine` says that it connects.
pub fn ask_attempt(state: &mut AppState, machine: MachineId) {
    if let Some(known) = state.machines.get_mut(machine)
        && !known.is_connected()
        && !known.is_off()
    {
        known.attempt_asked = true;
    }
}

/// Shows the Machines page, as it was when its tab is open.
pub fn open_machines(state: &mut AppState) {
    harnesses::ask_again(state);
    pages::open(state, Page::Machines(MachinesView::default()));
}

/// Shows the Machines page on its list, from a "Machines" button. An update's screens stay.
pub fn open_list(state: &mut AppState) {
    open_machines(state);
    with_view(state, |view| view.opened = None);
}

/// Shows the Machines page on `machine`'s list, whose row shows its whole error.
pub fn open_machines_on(state: &mut AppState, machine: MachineId) {
    open_machines(state);
    if let Some(view) = state.ui.pages.machines_mut() {
        view.focus = Some(machine);
        view.opened = None;
        view.update = None;
    }
}

/// Shows `machine`'s own page in place of the list.
pub fn open_machine(state: &mut AppState, machine: MachineId) {
    harnesses::ask_again(state);
    with_view(state, |view| {
        view.menu = None;
        view.source_menu = None;
        view.opened = Some(machine);
    });
}

/// "Machines", on a machine's page or an update's screens: the list shows again.
pub fn back_to_list(state: &mut AppState) {
    with_view(state, |view| {
        view.menu = None;
        view.opened = None;
        view.update = None;
    });
}

/// The page scrolled to the machine it opened on: a row that mounts again, as when its form
/// closes, leaves the list where it is.
pub fn focus_shown(state: &mut AppState) {
    with_view(state, |view| view.focus = None);
}

pub fn with_view(state: &mut AppState, change: impl FnOnce(&mut MachinesView)) {
    if let Some(view) = state.ui.pages.machines_mut() {
        change(view);
    }
}

/// Shows the form for a new server, from "Add a server".
pub fn open_add_form(state: &mut AppState) {
    with_view(state, |view| {
        view.adding = true;
        view.menu = None;
    });
}

/// Closes the form for a new server, and empties it.
pub fn close_add_form(state: &mut AppState) {
    with_view(state, |view| {
        *view = MachinesView {
            editing: view.editing.take(),
            source_form: view.source_form.take(),
            ..MachinesView::default()
        };
    });
}

/// Opens a server's ⋯ menu at `x`, `y`, or closes it when it is open already.
pub fn toggle_menu(state: &mut AppState, machine: MachineId, x: i32, y: i32) {
    with_view(state, |view| {
        view.menu = match view.menu {
            Some(open) if open.machine == machine => None,
            Some(_) | None => Some(MachineMenu { machine, x, y }),
        };
    });
}

pub fn close_menu(state: &mut AppState) {
    with_view(state, |view| view.menu = None);
}

/// What "Add the server" does.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Adding {
    /// The form names the daemon's path: the server joins the app.
    Add(MachineChange),
    /// The form names no path: the app looks for `yetack` on the server first.
    Setup(SetupRun),
}

/// The server the form names, once it holds what the app needs to reach it. Otherwise the form
/// says why, and nothing is added. An empty name takes the host's. Without a path, the setup
/// takes the form's place.
pub fn add(state: &mut AppState) -> Option<Adding> {
    let view = state.ui.pages.machines()?;
    let path = if view.remote_command.trim().is_empty() {
        DaemonPath::MayLook
    } else {
        DaemonPath::Required
    };
    let checked = check(
        state,
        &view.name,
        &view.host,
        &view.remote_command,
        None,
        path,
    )
    .and_then(|config| {
        let claude_command = claude_command::from_field(&view.claude_command)?;
        Ok(NewServer {
            config,
            claude_command,
        })
    });
    let view = state.ui.pages.machines_mut()?;
    match (checked, path) {
        (Ok(server), DaemonPath::Required) => {
            *view = MachinesView::default();
            Some(Adding::Add(MachineChange::Add(server)))
        }
        (Ok(server), DaemonPath::MayLook) => {
            view.error = None;
            Some(Adding::Setup(server_setup::start(state, server)))
        }
        (Err(error), _) => {
            view.error = Some(error);
            None
        }
    }
}

/// Whether a form must name the daemon's path.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DaemonPath {
    Required,
    /// A new server's form may leave it empty: the app looks for the daemon.
    MayLook,
}

/// Whether the server's Edit button shows: a server the config names, whose update is not under
/// way. An update runs with the config it started with, and its cancel must reach that server.
pub fn can_edit(known: &MachineState) -> bool {
    let updating = matches!(
        known.update,
        Some(DaemonUpdate::Running(_) | DaemonUpdate::Reconnecting(_))
    );
    known.server.is_some() && !updating
}

/// Opens the server's form in its page, filled from its config.
pub fn start_edit(state: &mut AppState, machine: MachineId) {
    let Some(config) = state
        .machines
        .get(machine)
        .filter(|known| can_edit(known))
        .and_then(|known| known.server.clone())
    else {
        return;
    };
    let claude_command_before = claude_command::current(state, machine);
    with_view(state, |view| {
        view.menu = None;
        view.editing = Some(MachineEdit {
            machine,
            name: config.name,
            host: config.host,
            remote_command: config.remote_command,
            source_dir: config.source_dir.unwrap_or_default(),
            claude_command: claude_command_before.clone().unwrap_or_default(),
            claude_command_before,
            error: None,
        });
    });
}

pub fn cancel_edit(state: &mut AppState) {
    with_view(state, |view| view.editing = None);
}

/// The server as its form now names it, checked as a new one is. A form that changes nothing
/// closes without a change, so the server keeps its connection. A new Claude command goes to the
/// daemon once it answers, after the reconnection when the config changed.
pub fn save_edit(state: &mut AppState) -> Option<MachineChange> {
    let view = state.ui.pages.machines()?;
    let edit = view.editing.as_ref()?;
    let machine = edit.machine;
    let source_dir = edit.source_dir.trim();
    let checked = if source_dir.is_empty() || source_dir.starts_with('/') {
        check(
            state,
            &edit.name,
            &edit.host,
            &edit.remote_command,
            Some(machine),
            DaemonPath::Required,
        )
        .map(|config| MachineConfig {
            source_dir: (!source_dir.is_empty()).then(|| source_dir.to_owned()),
            ..config
        })
    } else {
        Err("Give the absolute path of the checkout on the server, or leave it empty.".to_owned())
    };
    let before = state
        .machines
        .get(machine)
        .and_then(|known| known.server.as_ref());
    let change = checked
        .map(|config| (before != Some(&config)).then_some(MachineChange::Edit(machine, config)));
    let command = claude_command::from_field(&edit.claude_command);
    let (change, command) = match (change, command) {
        (Ok(change), Ok(command)) => (Ok(change), command),
        (Err(error), _) | (Ok(_), Err(error)) => (Err(error), None),
    };
    if change.is_ok() && command != edit.claude_command_before {
        let connections = state
            .machines
            .get(machine)
            .map_or(0, |known| known.connections);
        let from_connection = match &change {
            Ok(Some(_)) => connections.saturating_add(1),
            Ok(None) | Err(_) => 0,
        };
        claude_command::send(state, machine, command, from_connection);
    }
    let view = state.ui.pages.machines_mut()?;
    match change {
        Ok(change) => {
            view.editing = None;
            change
        }
        Err(error) => {
            if let Some(edit) = &mut view.editing {
                edit.error = Some(error);
            }
            None
        }
    }
}

/// What a saved edit changes in the window: the server's name and config, the plan of its next
/// update, and the preferences its old name held.
pub fn apply_edit(state: &mut AppState, machine: MachineId, config: &MachineConfig) {
    let Some(known) = state.machines.get_mut(machine) else {
        return;
    };
    let old = known.daemon.machine.clone();
    known.daemon = DaemonLabel::ssh(config.name.clone());
    daemon_start::follow_config(known, config);
    known.server = Some(config.clone());
    daemon_update::follow_config(known, config);
    state.prefs.rename_machine(&old, &config.name);
}

/// A server's config from a form's fields, or why the app could not reach it. `editing` is the
/// server the form edits, whose own name is free.
fn check(
    state: &AppState,
    name: &str,
    host: &str,
    remote_command: &str,
    editing: Option<MachineId>,
    path: DaemonPath,
) -> Result<MachineConfig, String> {
    let host = host.trim();
    let remote_command = remote_command.trim();
    let name = match name.trim() {
        "" => host,
        name => name,
    };
    // ssh would read such a host as an option.
    if host.is_empty() || host.starts_with('-') {
        return Err("Name the SSH host, such as devbox or dev@devbox.".to_owned());
    }
    let looks = path == DaemonPath::MayLook && remote_command.is_empty();
    if !looks && !remote_command.starts_with('/') {
        return Err(format!(
            "Give the absolute path of {PROGRAM} on the server, or leave it empty."
        ));
    }
    // A name keys the preferences, and the interface shows another one for this computer.
    let taken = state.machines.all().any(|(machine, known)| {
        Some(machine) != editing
            && (known.daemon.machine == name || MachineName::new(known).name == name)
    });
    if taken {
        return Err("Another machine has this name.".to_owned());
    }
    Ok(MachineConfig {
        name: name.to_owned(),
        host: host.to_owned(),
        remote_command: remote_command.to_owned(),
        source_dir: None,
    })
}

/// Forgets a machine the app no longer reaches, and its agents with what the window holds of
/// them: drafts, file views, the undo of a close.
pub fn forget(state: &mut AppState, drafts: &mut Drafts, machine: MachineId) {
    file_tree::forget_machine_panes(state, machine);
    saved_files::forget_machine(state, machine);
    terminals::forget_machine_places(state, machine);
    state.machines.remove(machine);
    let on_machine = |agent: &AgentId| MachineId::of(*agent) == machine;
    let agents: Vec<AgentId> = state.agents.keys().copied().filter(on_machine).collect();
    for agent in agents {
        forget_agent(state, drafts, agent);
    }
    // The other machines' agents lose the tabs of its terminals.
    machine_terminals::place(state);
    state.ui.closing.retain(|agent| !on_machine(agent));
    state.ui.closed.take_if(|closed| on_machine(&closed.agent));
    state.ui.folded_machines.remove(&machine);
    disconnect::drop_note(state, machine);
    state.ui.dialog.take_if(|dialog| {
        matches!(dialog, Dialog::ConfirmUpdate(shown) | Dialog::ConfirmStop(shown) if *shown == machine)
    });
    daemon_update::leave_update(state, machine);
    let of_machine = |tab: &TaskTab| matches!(tab, TaskTab::Saved(key) if key.machine == machine);
    state
        .ui
        .pages
        .close_where(|open| matches!(&open.key, PageKey::Task(tab) if of_machine(tab)));
    pages::settle_windows(state);
    drafts.tasks.retain(|tab, _| !of_machine(tab));
    drafts
        .folders
        .retain(|owner, _| !matches!(owner, FieldOwner::Task(tab) if of_machine(tab)));
    with_view(state, |view| {
        view.menu.take_if(|menu| menu.machine == machine);
        view.editing.take_if(|edit| edit.machine == machine);
        view.opened.take_if(|opened| *opened == machine);
    });
    // The pages hide their machine picker while one machine is left.
    if !state.machines.several() {
        if let Some(form) = state.ui.pages.new_agent_mut() {
            form.menu.take_if(|menu| *menu == FormMenu::Machine);
        }
        if let Some(page) = state.ui.pages.profiles_mut() {
            page.close_menu();
        }
    }
    state.fix_selection();
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use cockpit_protocol::{AgentStatus, BuildCommit, PROTOCOL_VERSION, ReleaseVersion};

    use super::*;
    use crate::prefs::Dock;
    use crate::state::claude_command::ClaudeCommandToSend;
    use crate::state::daemon_probe::DaemonProbe;
    use crate::state::daemon_update::UpdateLink;
    use crate::state::fixtures::{here, state_on, state_with, summary, the_machine_mut};
    use crate::state::profiles::{ProfilesPage, ProfilesView};
    use crate::state::update_offer::{GapKind, ProgramBuild, VersionGap};
    use crate::state::update_plan::{CarriedDaemons, ServerPlan, UpdatePlan};
    use crate::state::{AgentEntry, LastError, MachineState, machine_status};

    fn typed(state: &mut AppState, name: &str, host: &str, remote_command: &str) {
        open_machines(state);
        with_view(state, |view| {
            view.name = name.to_owned();
            view.host = host.to_owned();
            view.remote_command = remote_command.to_owned();
        });
    }

    fn error(state: &AppState) -> Option<String> {
        state
            .ui
            .pages
            .machines()
            .and_then(|view| view.error.clone())
    }

    /// The daemon's made-up commit.
    const OLD_COMMIT: &str = "743d6640000000000000000000000000000000aa";
    /// The app's made-up commit.
    const NEW_COMMIT: &str = "eb65d4e1111111111111111111111111111111bb";

    fn build(version: &str, commit: Option<&str>) -> ProgramBuild {
        ProgramBuild {
            version: ReleaseVersion::new(version.to_owned()),
            commit: commit.map(|commit| BuildCommit::new(commit.to_owned())),
        }
    }

    fn line(from: Option<&str>, to: Option<&str>) -> UpdateLine {
        UpdateLine {
            from: from.map(str::to_owned),
            to: to.map(str::to_owned),
        }
    }

    /// A click on the error under a machine's line opens the page on that machine, where its
    /// row shows the whole error.
    #[test]
    fn the_page_opens_on_the_machine_whose_error_was_clicked() {
        let mut state = state_with(Vec::new());
        let focus = |state: &AppState| state.ui.pages.machines().map(|view| view.focus);

        open_machines(&mut state);
        assert_eq!(focus(&state), Some(None));

        open_machines_on(&mut state, MachineId::new(1));
        assert_eq!(focus(&state), Some(Some(MachineId::new(1))));

        open_machines(&mut state);
        assert_eq!(
            focus(&state),
            Some(Some(MachineId::new(1))),
            "the open page shows as it was"
        );
    }

    #[test]
    fn a_machines_page_gives_way_to_the_list_and_goes_with_its_machine() {
        let mut state = state_with(Vec::new());
        let devbox = MachineId::new(1);
        state.machines.insert(
            devbox,
            MachineState::new(DaemonLabel::ssh("devbox".to_owned())),
        );
        let opened = |state: &AppState| state.ui.pages.machines().and_then(|view| view.opened);

        open_machines(&mut state);
        open_machine(&mut state, devbox);
        let shown = opened(&state);
        open_list(&mut state);
        let from_the_sidebar = opened(&state);
        open_machine(&mut state, devbox);
        daemon_update::open(&mut state, devbox);
        daemon_update::leave_update(&mut state, devbox);
        let after_its_update = opened(&state);
        back_to_list(&mut state);
        let back = opened(&state);
        open_machine(&mut state, devbox);
        forget(&mut state, &mut Drafts::default(), devbox);

        assert_eq!(shown, Some(devbox));
        assert_eq!(from_the_sidebar, None);
        assert_eq!(after_its_update, Some(devbox));
        assert_eq!(back, None);
        assert_eq!(opened(&state), None);
    }

    /// The page scrolls to the machine it opened on once: its row mounts again as its form
    /// closes, and the list stays where the user left it then.
    #[test]
    fn the_page_scrolls_to_its_machine_once() {
        let mut state = state_with(Vec::new());
        open_machines_on(&mut state, MachineId::new(1));

        focus_shown(&mut state);

        assert_eq!(state.ui.pages.machines(), Some(&MachinesView::default()));
    }

    #[test]
    fn a_release_update_shows_the_releases_over_the_commits() {
        let version = RowVersion::Update {
            from: Some(build("0.1.0", Some(OLD_COMMIT))),
            to: build("0.2.0", Some(NEW_COMMIT)),
        };

        assert_eq!(
            version.cell(),
            VersionCell::Update {
                releases: line(Some("0.1.0"), Some("0.2.0")),
                commits: Some(line(Some("743d664"), Some("eb65d4e"))),
            }
        );
        assert_eq!(version.to_string(), "0.1.0 (743d664) to 0.2.0 (eb65d4e)");
    }

    #[test]
    fn a_build_update_of_one_release_shows_the_release_on_both_sides() {
        let version = RowVersion::Update {
            from: Some(build("0.1.0", Some(OLD_COMMIT))),
            to: build("0.1.0", Some(NEW_COMMIT)),
        };

        assert_eq!(
            version.cell(),
            VersionCell::Update {
                releases: line(Some("0.1.0"), Some("0.1.0")),
                commits: Some(line(Some("743d664"), Some("eb65d4e"))),
            }
        );
        assert_eq!(version.to_string(), "0.1.0 (743d664) to 0.1.0 (eb65d4e)");
    }

    #[test]
    fn an_up_to_date_daemon_shows_its_release_over_its_commit() {
        let with_commit = RowVersion::Runs(build("0.2.0", Some(NEW_COMMIT)));
        let without = RowVersion::Runs(build("0.2.0", None));

        assert_eq!(
            with_commit.cell(),
            VersionCell::Runs {
                release: "0.2.0".to_owned(),
                commit: Some("eb65d4e".to_owned()),
            }
        );
        assert_eq!(with_commit.to_string(), "0.2.0 (eb65d4e)");
        assert_eq!(
            without.cell(),
            VersionCell::Runs {
                release: "0.2.0".to_owned(),
                commit: None,
            }
        );
        assert_eq!(without.to_string(), "0.2.0");
    }

    #[test]
    fn a_daemon_that_names_nothing_leaves_its_side_empty() {
        let version = RowVersion::Update {
            from: None,
            to: build("0.2.0", Some(NEW_COMMIT)),
        };

        assert_eq!(
            version.cell(),
            VersionCell::Update {
                releases: line(None, Some("0.2.0")),
                commits: Some(line(None, Some("eb65d4e"))),
            }
        );
        assert_eq!(version.to_string(), "to 0.2.0 (eb65d4e)");
    }

    #[test]
    fn a_commit_one_build_does_not_know_stays_empty_and_without_both_only_the_releases_show() {
        let cell =
            |from: Option<ProgramBuild>, to: ProgramBuild| RowVersion::Update { from, to }.cell();
        let releases = line(Some("0.1.0"), Some("0.2.0"));

        assert_eq!(
            cell(Some(build("0.1.0", None)), build("0.2.0", Some(NEW_COMMIT))),
            VersionCell::Update {
                releases: releases.clone(),
                commits: Some(line(None, Some("eb65d4e"))),
            }
        );
        assert_eq!(
            cell(Some(build("0.1.0", Some(OLD_COMMIT))), build("0.2.0", None)),
            VersionCell::Update {
                releases: releases.clone(),
                commits: Some(line(Some("743d664"), None)),
            }
        );
        assert_eq!(
            cell(Some(build("0.1.0", None)), build("0.2.0", None)),
            VersionCell::Update {
                releases,
                commits: None,
            }
        );
        assert_eq!(
            cell(None, build("0.2.0", None)),
            VersionCell::Update {
                releases: line(None, Some("0.2.0")),
                commits: None,
            }
        );
    }

    #[test]
    fn a_server_needs_a_host_and_an_absolute_path_and_takes_the_hosts_name() {
        let mut state = state_with(Vec::new());

        typed(&mut state, "", "-oProxyCommand=x", "/opt/yetack");
        let option = add(&mut state);
        let option_error = error(&state);
        typed(&mut state, "", "devbox", "yetack");
        let relative = add(&mut state);
        typed(&mut state, " ", " dev@devbox ", " /opt/yetack ");
        let added = add(&mut state);

        assert_eq!(option, None);
        assert!(option_error.is_some());
        assert_eq!(relative, None);
        assert_eq!(
            added,
            Some(Adding::Add(MachineChange::Add(NewServer {
                config: MachineConfig {
                    name: "dev@devbox".to_owned(),
                    host: "dev@devbox".to_owned(),
                    remote_command: "/opt/yetack".to_owned(),
                    source_dir: None,
                },
                claude_command: None,
            })))
        );
        assert_eq!(
            error(&state),
            None,
            "the form empties once the server is added"
        );
    }

    #[test]
    fn a_server_without_a_path_is_looked_at_first() {
        let mut state = state_with(Vec::new());

        typed(&mut state, "lab", "lab", "  ");
        let adding = add(&mut state);

        assert_eq!(
            adding,
            Some(Adding::Setup(SetupRun::Look {
                host: "lab".to_owned()
            }))
        );
        assert_eq!(
            state
                .machines
                .setup
                .as_ref()
                .map(|setup| &setup.server.config.name),
            Some(&"lab".to_owned())
        );
    }

    /// A server known as `name`, with its config.
    fn server(state: &mut AppState, machine: u16, name: &str) {
        let mut known = MachineState::new(DaemonLabel::ssh(name.to_owned()));
        known.server = Some(MachineConfig {
            name: name.to_owned(),
            host: format!("dev@{name}"),
            remote_command: "/opt/yetack".to_owned(),
            source_dir: None,
        });
        state.machines.insert(MachineId::new(machine), known);
    }

    fn edit(state: &mut AppState, change: impl FnOnce(&mut MachineEdit)) {
        with_view(state, |view| {
            if let Some(edit) = &mut view.editing {
                change(edit);
            }
        });
    }

    fn edit_error(state: &AppState) -> Option<String> {
        state
            .ui
            .pages
            .machines()
            .and_then(|view| view.editing.as_ref()?.error.clone())
    }

    #[test]
    fn an_edit_starts_from_the_config_and_saves_only_a_change() {
        let mut state = state_with(Vec::new());
        server(&mut state, 1, "devbox");
        open_machines(&mut state);

        start_edit(&mut state, MachineId::new(1));
        assert_eq!(save_edit(&mut state), None, "nothing changed");

        start_edit(&mut state, MachineId::new(1));
        edit(&mut state, |edit| {
            edit.name = "lab".to_owned();
            edit.source_dir = " /src/yetack ".to_owned();
        });
        assert_eq!(
            save_edit(&mut state),
            Some(MachineChange::Edit(
                MachineId::new(1),
                MachineConfig {
                    name: "lab".to_owned(),
                    host: "dev@devbox".to_owned(),
                    remote_command: "/opt/yetack".to_owned(),
                    source_dir: Some("/src/yetack".to_owned()),
                }
            ))
        );
        assert!(
            state
                .ui
                .pages
                .machines()
                .is_some_and(|view| view.editing.is_none())
        );
    }

    /// The changes of the Claude command waiting for `machine`'s daemon, which the app sends
    /// once it answers.
    fn to_send(state: &AppState, machine: u16) -> Option<ClaudeCommandToSend> {
        let known = state.machines.get(MachineId::new(machine))?;
        known.claude_command_to_send.clone()
    }

    #[test]
    fn a_new_servers_claude_command_waits_for_its_first_connection() {
        let mut state = state_with(Vec::new());
        typed(&mut state, "", "devbox", "/opt/yetack");
        with_view(&mut state, |view| {
            view.claude_command = "direnv exec '. claude".to_owned();
        });

        let refused = add(&mut state);
        let refusal = error(&state);
        with_view(&mut state, |view| {
            view.claude_command = " direnv exec . claude ".to_owned();
        });
        let added_server = add(&mut state);
        let Some(Adding::Add(MachineChange::Add(new))) = &added_server else {
            panic!("expected an added server, got {added_server:?}");
        };
        server(&mut state, 1, "devbox");
        added(&mut state, MachineId::new(1), new);

        assert_eq!(refused, None);
        assert_eq!(
            refusal.as_deref(),
            Some("The Claude command has a quote that is not closed.")
        );
        assert_eq!(new.claude_command.as_deref(), Some("direnv exec . claude"));
        assert_eq!(
            to_send(&state, 1),
            Some(ClaudeCommandToSend {
                command: Some("direnv exec . claude".to_owned()),
                from_connection: 1,
            })
        );
    }

    #[test]
    fn an_edit_shows_the_daemons_claude_command_and_sends_only_a_change() {
        let mut state = state_with(Vec::new());
        server(&mut state, 1, "devbox");
        let machine = MachineId::new(1);
        if let Some(known) = state.machines.get_mut(machine) {
            known.claude_command = Some("direnv exec . claude".to_owned());
            known.connections = 3;
        }
        open_machines(&mut state);

        start_edit(&mut state, machine);
        let shown = state
            .ui
            .pages
            .machines()
            .and_then(|view| view.editing.as_ref())
            .map(|edit| edit.claude_command.clone());
        let unchanged = save_edit(&mut state);
        let nothing_sent = to_send(&state, 1);

        start_edit(&mut state, machine);
        edit(&mut state, |edit| edit.claude_command = "  ".to_owned());
        let command_only = save_edit(&mut state);
        let sent_now = to_send(&state, 1);

        start_edit(&mut state, machine);
        edit(&mut state, |edit| {
            edit.host = "dev".to_owned();
            edit.claude_command = "nix develop -c claude".to_owned();
        });
        let reconnects = save_edit(&mut state);
        let sent_after = to_send(&state, 1);

        start_edit(&mut state, machine);
        edit(&mut state, |edit| {
            edit.claude_command = "wrap 'claude".to_owned()
        });
        let refused = save_edit(&mut state);

        assert_eq!(shown.as_deref(), Some("direnv exec . claude"));
        assert_eq!((unchanged, nothing_sent), (None, None));
        assert_eq!(command_only, None, "the connection stays");
        assert_eq!(
            sent_now,
            Some(ClaudeCommandToSend {
                command: None,
                from_connection: 0,
            })
        );
        assert!(matches!(reconnects, Some(MachineChange::Edit(..))));
        assert_eq!(
            sent_after,
            Some(ClaudeCommandToSend {
                command: Some("nix develop -c claude".to_owned()),
                from_connection: 4,
            }),
            "the new address's connection takes it"
        );
        assert_eq!(refused, None);
        assert_eq!(
            edit_error(&state).as_deref(),
            Some("The Claude command has a quote that is not closed.")
        );
    }

    #[test]
    fn an_edit_leaves_a_claude_command_the_daemon_gave_after_the_form_opened() {
        let mut state = state_with(Vec::new());
        server(&mut state, 1, "devbox");
        let machine = MachineId::new(1);
        open_machines(&mut state);
        start_edit(&mut state, machine);
        if let Some(known) = state.machines.get_mut(machine) {
            known.claude_command = Some("direnv exec . claude".to_owned());
        }
        edit(&mut state, |edit| {
            edit.source_dir = "/srv/yetack".to_owned()
        });

        let change = save_edit(&mut state);

        assert!(matches!(change, Some(MachineChange::Edit(..))));
        assert_eq!(to_send(&state, 1), None, "the field was not touched");
    }

    #[test]
    fn an_edit_keeps_its_own_name_but_not_another_machines() {
        let mut state = state_with(Vec::new());
        server(&mut state, 1, "devbox");
        server(&mut state, 2, "lab");
        open_machines(&mut state);

        start_edit(&mut state, MachineId::new(1));
        edit(&mut state, |edit| edit.host = "dev@devbox2".to_owned());
        assert!(save_edit(&mut state).is_some(), "its own name is free");

        start_edit(&mut state, MachineId::new(1));
        edit(&mut state, |edit| edit.name = "lab".to_owned());
        assert_eq!(save_edit(&mut state), None);
        assert!(edit_error(&state).is_some());

        edit(&mut state, |edit| {
            edit.name = "devbox".to_owned();
            edit.source_dir = "src/yetack".to_owned();
        });
        assert_eq!(save_edit(&mut state), None, "a relative checkout");
        assert!(edit_error(&state).is_some());
    }

    #[test]
    fn a_saved_edit_renames_the_server_and_moves_its_preferences() {
        let mut state = state_with(Vec::new());
        server(&mut state, 1, "devbox");
        state
            .prefs
            .notifications
            .agents
            .insert("devbox".to_owned(), Default::default());
        let config = MachineConfig {
            name: "lab".to_owned(),
            host: "dev@lab".to_owned(),
            remote_command: "/opt/yetack".to_owned(),
            source_dir: None,
        };

        apply_edit(&mut state, MachineId::new(1), &config);

        let known = &state.machines.get(MachineId::new(1)).unwrap();
        assert_eq!(known.daemon.machine, "lab");
        assert_eq!(known.server.as_ref(), Some(&config));
        assert!(state.prefs.notifications.agents.contains_key("lab"));
        assert!(!state.prefs.notifications.agents.contains_key("devbox"));
    }

    fn devbox_plan() -> ServerPlan {
        ServerPlan {
            host: "dev@devbox".to_owned(),
            remote_command: "/opt/yetack".to_owned(),
            source_dir: None,
            commit: BuildCommit::new("3f9c2e1a7b4d5c6e".to_owned()),
            carried: CarriedDaemons::default(),
            daemon: None,
        }
    }

    /// Makes the server at `devbox` refuse the app for an older protocol.
    fn refuses_as_older(state: &mut AppState, devbox: MachineId) {
        if let Some(known) = state.machines.get_mut(devbox) {
            known.version_gap = Some(VersionGap {
                kind: GapKind::OlderProtocol,
                details: "protocol 3, the app speaks 4".to_owned(),
                daemon: None,
                protocol: PROTOCOL_VERSION - 1,
            });
            known.update_plan = Some(UpdatePlan::Server(devbox_plan()));
            known.daemon_probe = DaemonProbe::owned_at("/opt/yetack");
        }
    }

    #[test]
    fn a_server_whose_update_runs_cannot_be_edited() {
        let mut state = state_with(Vec::new());
        server(&mut state, 1, "devbox");
        let devbox = MachineId::new(1);
        refuses_as_older(&mut state, devbox);
        assert!(can_edit(state.machines.get(devbox).unwrap()));

        daemon_update::start(&mut state, devbox);
        open_machines(&mut state);
        start_edit(&mut state, devbox);

        assert!(!can_edit(state.machines.get(devbox).unwrap()));
        assert!(
            !disconnect::disconnect(&mut state, devbox),
            "the app follows the update through its connection"
        );
        assert!(
            state
                .ui
                .pages
                .machines()
                .is_some_and(|view| view.editing.is_none())
        );
        daemon_update::finished(&mut state, devbox, Some(1));
        assert!(
            can_edit(state.machines.get(devbox).unwrap()),
            "a failed update allows an edit"
        );

        daemon_update::start(&mut state, devbox);
        daemon_update::finished(&mut state, devbox, Some(0));
        assert!(
            !can_edit(state.machines.get(devbox).unwrap()),
            "an update that waits for the new daemon still holds its config"
        );
    }

    #[test]
    fn update_again_after_an_edit_runs_with_the_new_checkout() {
        let mut state = state_with(Vec::new());
        server(&mut state, 1, "devbox");
        let devbox = MachineId::new(1);
        refuses_as_older(&mut state, devbox);
        let source_dir = |plan: Option<UpdatePlan>| match plan {
            Some(UpdatePlan::Server(plan)) => plan.source_dir,
            other => panic!("expected a server's plan, got {other:?}"),
        };
        assert_eq!(
            daemon_update::start(&mut state, devbox).map(|run| run.plan),
            Some(UpdatePlan::Server(devbox_plan()))
        );
        daemon_update::finished(&mut state, devbox, Some(1));
        let config = MachineConfig {
            source_dir: Some("/src/yetack".to_owned()),
            ..state.machines.get(devbox).unwrap().server.clone().unwrap()
        };

        apply_edit(&mut state, devbox, &config);
        assert_eq!(
            state.machines.get(devbox).unwrap().daemon_probe,
            DaemonProbe::Unknown,
            "the edited server's daemon may be another"
        );
        state.machines.get_mut(devbox).unwrap().daemon_probe = DaemonProbe::owned_at("/opt/yetack");

        let again = daemon_update::start(&mut state, devbox);
        assert_eq!(
            source_dir(again.map(|run| run.plan)),
            Some("/src/yetack".to_owned())
        );
        assert_eq!(
            source_dir(state.machines.get(devbox).unwrap().update_plan.clone()),
            Some("/src/yetack".to_owned())
        );
    }

    #[test]
    fn a_name_another_machine_has_is_refused() {
        let mut state = state_with(Vec::new());
        state.machines.insert(
            MachineId::new(1),
            MachineState::new(DaemonLabel::ssh("devbox".to_owned())),
        );

        typed(&mut state, "devbox", "other-host", "/opt/yetack");

        assert_eq!(add(&mut state), None);
        assert!(error(&state).is_some());
    }

    #[test]
    fn a_forgotten_machine_takes_its_agents_panes_and_only_them() {
        let devbox = MachineId::new(1);
        let mut state = state_with(vec![summary(1, AgentStatus::Idle)]);
        state.machines.insert(
            devbox,
            MachineState::new(DaemonLabel::ssh("devbox".to_owned())),
        );
        let mut remote = summary(1, AgentStatus::Idle);
        remote.id = devbox.app_agent(AgentId::new(1));
        state
            .agents
            .insert(remote.id, AgentEntry::new(remote.clone()));
        for agent in [AgentId::new(1), remote.id] {
            state.ui.selected = Some(agent);
            crate::state::file_tree::toggle_pane(&mut state);
            let machine = state.daemon_machine(agent).unwrap().to_owned();
            state
                .prefs
                .terminal
                .set_agent(&machine, MachineId::daemon_agent(agent), Dock::Side);
        }
        let local_machine = state.daemon_machine(AgentId::new(1)).map(str::to_owned);

        forget(&mut state, &mut Drafts::default(), devbox);

        let machines: Vec<Option<String>> = state
            .prefs
            .files_pane
            .agents
            .keys()
            .cloned()
            .map(Some)
            .collect();
        let terminal_machines: Vec<Option<String>> = state
            .prefs
            .terminal
            .agents
            .keys()
            .cloned()
            .map(Some)
            .collect();
        assert_eq!(terminal_machines, machines);
        assert_eq!(machines, [local_machine]);
    }

    #[test]
    fn a_forgotten_machine_takes_its_agents_and_only_them() {
        let devbox = MachineId::new(1);
        let mut state = state_with(vec![summary(1, AgentStatus::Idle)]);
        state.machines.insert(
            devbox,
            MachineState::new(DaemonLabel::ssh("devbox".to_owned())),
        );
        let mut remote = summary(1, AgentStatus::Working);
        remote.id = devbox.app_agent(AgentId::new(1));
        state
            .agents
            .insert(remote.id, AgentEntry::new(remote.clone()));
        state.ui.selected = Some(remote.id);
        state.ui.unread.insert(remote.id);
        let mut closed = summary(2, AgentStatus::Idle);
        closed.id = devbox.app_agent(AgentId::new(2));
        state.ui.note_closed(&closed, None, None);
        let mut drafts = Drafts::default();
        drafts.draft_mut(remote.id).text = "Half a message".to_owned();

        forget(&mut state, &mut drafts, devbox);

        assert_eq!(state.machines.len(), 1);
        let agents: Vec<AgentId> = state.agents.keys().copied().collect();
        assert_eq!(agents, [AgentId::new(1)]);
        assert_eq!(state.ui.selected, Some(AgentId::new(1)));
        assert!(state.ui.unread.is_empty());
        assert_eq!(
            state.ui.closed, None,
            "no undo brings back an agent of a removed server"
        );
        assert_eq!(drafts.draft(remote.id), None);
    }

    /// Local in the app with agent 1, devbox connected with agent 1 of its own, and gpu-box not
    /// connected, trying again in 8 seconds.
    fn page_state(now: Instant) -> AppState {
        let mut state = state_on(here());
        the_machine_mut(&mut state).connection = ConnectionState::Connected;
        the_machine_mut(&mut state).daemon_version = Some(ReleaseVersion::new("0.2.0".to_owned()));
        state.agents.insert(
            AgentId::new(1),
            AgentEntry::new(summary(1, AgentStatus::Idle)),
        );
        server(&mut state, 1, "devbox");
        server(&mut state, 2, "gpu-box");
        let devbox = MachineId::new(1);
        if let Some(known) = state.machines.get_mut(devbox) {
            known.connection = ConnectionState::Connected;
            known.daemon_version = Some(ReleaseVersion::new("0.2.0".to_owned()));
            known.daemon_commit = Some(BuildCommit::new(NEW_COMMIT.to_owned()));
        }
        if let Some(known) = state.machines.get_mut(MachineId::new(2)) {
            known.connection = ConnectionState::Disconnected {
                error: "ssh: connection refused".to_owned(),
                retry_at: Some(now + Duration::from_secs(8)),
            };
            known.daemon_version = Some(ReleaseVersion::new("0.1.0".to_owned()));
        }
        let mut remote = summary(1, AgentStatus::Working);
        remote.id = devbox.app_agent(AgentId::new(1));
        state.agents.insert(remote.id, AgentEntry::new(remote));
        state
    }

    fn shared_status(_: MachineId, known: &MachineState) -> MachineStatus {
        machine_status::status(known)
    }

    #[test]
    fn a_row_says_where_the_daemon_runs_and_how_many_agents_it_has() {
        let now = Instant::now();
        let state = page_state(now);

        let shown: Vec<(String, bool, String, usize)> = rows(&state, shared_status)
            .into_iter()
            .map(|row| (row.name.name, row.name.local, row.place, row.agents))
            .collect();

        assert_eq!(
            shown,
            [
                ("Local".to_owned(), true, "In this app".to_owned(), 1),
                ("devbox".to_owned(), false, "dev@devbox".to_owned(), 1),
                ("gpu-box".to_owned(), false, "dev@gpu-box".to_owned(), 0),
            ]
        );
    }

    #[test]
    fn a_row_shows_its_status_its_version_while_connected_and_the_action_its_line_offers() {
        let now = Instant::now();
        let state = page_state(now);

        let rows = rows(&state, shared_status);

        let chips: Vec<&str> = rows.iter().map(|row| row.chip).collect();
        let versions: Vec<Option<String>> = rows
            .iter()
            .map(|row| row.version.as_ref().map(ToString::to_string))
            .collect();
        let actions: Vec<Option<StatusAction>> = rows.iter().map(|row| row.action).collect();
        let notes: Vec<Option<String>> = rows
            .iter()
            .map(|row| row.note.map(|note| note.text(now)))
            .collect();
        assert_eq!(chips, ["Connected", "Connected", "Not connected"]);
        assert_eq!(
            versions,
            [
                Some("0.2.0".to_owned()),
                Some("0.2.0 (eb65d4e)".to_owned()),
                None
            ]
        );
        assert_eq!(actions, [None, None, Some(StatusAction::Retry)]);
        assert_eq!(notes, [None, None, Some("Retrying in 8 s.".to_owned()),]);
    }

    #[test]
    fn a_row_says_that_the_app_retries_without_a_new_chip_and_that_it_no_longer_tries() {
        let now = Instant::now();
        let mut state = page_state(now);
        let gpu_box = MachineId::new(2);
        let shown = |state: &AppState| {
            let row = rows(state, shared_status).remove(2);
            (row.chip, row.action, row.note.map(|note| note.text(now)))
        };

        let known = state.machines.get_mut(gpu_box).unwrap();
        known.connecting(1, LastError::Keep);
        let retrying = shown(&state);
        assert!(disconnect::disconnect(&mut state, gpu_box));
        let off = shown(&state);

        assert_eq!(
            retrying,
            (
                "Not connected",
                Some(StatusAction::Retry),
                Some("Retrying now.".to_owned())
            )
        );
        assert_eq!(
            off,
            (
                "Disconnected",
                Some(StatusAction::Connect),
                Some("The app does not try to reach it.".to_owned())
            )
        );
    }

    #[test]
    fn an_older_daemons_row_offers_its_update_from_the_release_it_named_with_no_countdown() {
        let now = Instant::now();
        let mut state = page_state(now);
        state.app_build = build("0.2.0", Some(NEW_COMMIT));
        let gpu_box = MachineId::new(2);
        refuses_as_older(&mut state, gpu_box);
        let row = |state: &AppState| {
            rows(state, shared_status)
                .into_iter()
                .find(|row| row.machine == gpu_box)
                .map(|row| (row.version, row.action, row.note))
        };

        let unnamed = row(&state);
        if let Some(gap) = state
            .machines
            .get_mut(gpu_box)
            .and_then(|known| known.version_gap.as_mut())
        {
            gap.daemon = Some(build("0.0.1", Some(OLD_COMMIT)));
        }
        let named = row(&state);

        assert_eq!(
            unnamed,
            Some((
                Some(RowVersion::Update {
                    from: None,
                    to: build("0.2.0", Some(NEW_COMMIT)),
                }),
                Some(StatusAction::Update(UpdateLink::Update)),
                None
            ))
        );
        assert_eq!(
            named,
            Some((
                Some(RowVersion::Update {
                    from: Some(build("0.0.1", Some(OLD_COMMIT))),
                    to: build("0.2.0", Some(NEW_COMMIT)),
                }),
                Some(StatusAction::Update(UpdateLink::Update)),
                None
            ))
        );
    }

    #[test]
    fn only_a_server_has_a_menu_and_it_copies_its_ssh_host() {
        let now = Instant::now();
        let mut state = page_state(now);
        *the_machine_mut(&mut state) = MachineState::new(DaemonLabel::ssh("build-box".to_owned()));

        let menus: Vec<Option<String>> = rows(&state, shared_status)
            .into_iter()
            .map(|row| row.server.map(|server| server.host))
            .collect();

        assert_eq!(
            menus,
            [
                None,
                Some("dev@devbox".to_owned()),
                Some("dev@gpu-box".to_owned())
            ]
        );
    }

    #[test]
    fn a_menu_opens_on_one_server_at_a_time_and_its_edit_closes_it() {
        let mut state = page_state(Instant::now());
        open_machines(&mut state);
        let menu = |state: &AppState| state.ui.pages.machines()?.menu.map(|menu| menu.machine);

        toggle_menu(&mut state, MachineId::new(1), 600, 300);
        let first = menu(&state);
        toggle_menu(&mut state, MachineId::new(2), 600, 360);
        let second = menu(&state);
        start_edit(&mut state, MachineId::new(2));

        assert_eq!(first, Some(MachineId::new(1)));
        assert_eq!(second, Some(MachineId::new(2)));
        assert_eq!(menu(&state), None);
        assert!(
            state.ui.close_page_step(PageKey::Machines),
            "Esc closes the form"
        );
        assert!(state.ui.pages.machines().is_some());
    }

    #[test]
    fn the_add_form_opens_from_its_button_and_esc_closes_it_and_leaves_the_page() {
        let mut state = state_with(Vec::new());
        typed(&mut state, "lab", "dev@lab", "");
        open_add_form(&mut state);
        let adding = state.ui.pages.machines().is_some_and(|view| view.adding);

        let first_escape = state.ui.close_page_step(PageKey::Machines);

        assert!(adding);
        assert!(first_escape);
        assert!(state.ui.pages.machines().is_some_and(|view| !view.adding));
        state.ui.close_page_step(PageKey::Machines);
        assert!(
            state.ui.pages.machines().is_some(),
            "Esc never closes a page"
        );
    }

    #[test]
    fn a_server_cannot_take_the_name_the_interface_gives_this_computer() {
        let mut state = state_on(here());

        typed(&mut state, "Local", "dev@lab", "/opt/yetack");

        assert_eq!(add(&mut state), None);
        assert!(error(&state).is_some());
    }

    #[test]
    fn a_removed_server_takes_its_menu_and_its_form_with_it() {
        let mut state = page_state(Instant::now());
        open_machines(&mut state);
        start_edit(&mut state, MachineId::new(2));
        toggle_menu(&mut state, MachineId::new(2), 600, 360);

        forget(&mut state, &mut Drafts::default(), MachineId::new(2));

        assert!(
            state
                .ui
                .pages
                .machines()
                .is_some_and(|view| view.menu.is_none() && view.editing.is_none())
        );
    }

    #[test]
    fn the_machine_dropdown_closes_when_the_last_other_machine_goes() {
        let mut state = state_on(here());
        let devbox = MachineId::new(1);
        state.machines.insert(
            devbox,
            MachineState::new(DaemonLabel::ssh("devbox".to_owned())),
        );
        pages::open(
            &mut state,
            Page::Profiles(ProfilesPage::List(ProfilesView {
                machine_menu: true,
                ..ProfilesView::default()
            })),
        );

        forget(&mut state, &mut Drafts::default(), devbox);

        assert!(matches!(
            state.ui.pages.profiles(),
            Some(ProfilesPage::List(view)) if !view.machine_menu
        ));
        assert!(!state.ui.close_one_step(), "Esc has nothing left to close");
    }
}
