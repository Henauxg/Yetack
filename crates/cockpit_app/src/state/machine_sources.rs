//! Machines from a command: a `[[machine_sources]]` table names a command, run on this computer,
//! that prints the machines to reach, such as a cloud's workspaces. The app runs it every minute,
//! and adds, stops and removes the machines it lists.
//!
//! - A machine the list says runs is reached over SSH, as a server is. Its `yetack` is the
//!   source's `remote_command`, else the app looks for it on the machine, and installs it when
//!   it finds none, at once or once the user asks.
//! - A machine in another state shows that state and is not reached: a retry over SSH could
//!   start a stopped cloud machine.
//! - A machine the list no longer names goes, with what the preferences kept for it.
//! - A run that fails keeps the machines of the last list that worked.

use std::collections::BTreeMap;
use std::time::Instant;

use serde::Deserialize;
use strum::{Display, EnumString, IntoStaticStr, VariantArray};

use super::app_state::{AppState, MachineState};
use super::claude_command;
use super::machines::MachineChange;
use super::requests::Outgoing;
use super::server_setup::{ServerSetup, SetupStage};
use super::ui_state::SourceMenu;
use crate::machine::MachineId;
use crate::machine_config::{InstallChoice, MachineSourceConfig, UpdateChoice};
use crate::path_style::PathStyle;

/// `cmd /C`, which runs a source's commands on Windows, runs only their first line.
const ONE_LINE_COMMANDS: bool = cfg!(windows);
/// What a source's host template replaces with a machine's name.
pub const NAME_PLACEHOLDER: &str = "{name}";
/// How much of a failed run's output the Machines page shows, from its end.
const KEPT_OUTPUT_LINES: usize = 12;

/// A source's runs and what they found.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SourceState {
    pub config: MachineSourceConfig,
    /// When the last run that worked ended. `None` until one did.
    pub listed_at: Option<Instant>,
    /// The last run, when it failed: the machines are then those of the run before.
    pub failure: Option<ListFailure>,
    /// A run is under way.
    pub listing: bool,
}

impl SourceState {
    pub fn new(config: MachineSourceConfig) -> Self {
        Self {
            config,
            listed_at: None,
            failure: None,
            listing: false,
        }
    }
}

/// Why a run of the list command did not give a list, and what it printed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ListFailure {
    pub at: Instant,
    pub reason: FailReason,
    /// The end of what the command wrote to its error output, else to its output, as it wrote it.
    pub output: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FailReason {
    /// The command could not start, as the system said.
    NotStarted(String),
    /// The command ran past the app's limit, and was stopped.
    TimedOut,
    /// The command ended with this code, or by a signal for `None`.
    Exited(Option<i32>),
    /// The command ended well, and its output is not the list, as the parser said.
    NotAList(String),
}

impl FailReason {
    /// Yetack's own sentence for the failure of `command` ("list command", "start command"),
    /// which the page keeps apart from the command's output.
    pub fn sentence(&self, command: &str) -> String {
        match self {
            Self::NotStarted(error) => format!("The {command} did not start: {error}."),
            Self::TimedOut => format!("The {command} ran too long, and the app stopped it."),
            Self::Exited(Some(code)) => format!("The {command} failed with exit code {code}."),
            Self::Exited(None) => format!("The {command} was stopped by a signal."),
            Self::NotAList(error) => {
                format!("The {command}'s output is not a JSON array of machines: {error}.")
            }
        }
    }
}

/// A machine as the list names it.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct ListedMachine {
    pub name: String,
    #[serde(default)]
    pub host: Option<String>,
    #[serde(default)]
    pub state: Option<String>,
}

impl ListedMachine {
    pub fn running(&self) -> bool {
        is_running(self.state.as_deref())
    }
}

fn is_running(state: Option<&str>) -> bool {
    state.is_none_or(|state| matches!(state.parse(), Ok(ListedState::Running)))
}

/// The states of a listed machine that the app tells apart. It shows another state as not
/// running.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Display, EnumString, IntoStaticStr, VariantArray)]
#[strum(serialize_all = "snake_case")]
pub enum ListedState {
    /// The state that makes the app reach a machine. A machine with no state runs.
    Running,
    /// Also the state a machine shows from its Start button until the next list says more.
    Starting,
    Pending,
    Stopping,
    Stopped,
    Failed,
    Deleting,
}

/// A machine that comes from a source, as `MachineState::source` holds it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SourceMachine {
    /// The source's name.
    pub source: String,
    /// The machine's name in the source's list, which the app's name for it may qualify.
    pub listed: String,
    /// The state the list gave, `None` for none.
    pub state: Option<String>,
    /// The source has a start command, which the machine offers while it does not run.
    pub startable: bool,
    /// The source has a stop command, which the machine offers while it runs.
    pub stoppable: bool,
    /// The stop the user asked for, until the stop command ends.
    pub stop: Option<MachineStop>,
    /// The search for `yetack` on the machine, and its install, while the app has no path for it.
    pub setup: Option<ServerSetup>,
}

/// Where a stop the user asked for stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MachineStop {
    /// "Stop when idle": the stop command runs once none of the machine's agents runs something.
    Waiting,
    /// The stop command runs.
    Running,
}

impl SourceMachine {
    pub fn running(&self) -> bool {
        is_running(self.state.as_deref())
    }

    /// Its Start runs the source's start command: the source has one, and this computer's shell
    /// can take the machine's name quoted.
    pub fn offers_start(&self) -> bool {
        self.startable && Shell::HERE.quoted(&self.listed).is_some()
    }

    /// Its stop command runs, or its source lists it as stopping: a start now would race the stop.
    pub fn stopping(&self) -> bool {
        self.stop == Some(MachineStop::Running)
            || self.state.as_deref().and_then(|state| state.parse().ok())
                == Some(ListedState::Stopping)
    }

    /// Its Stop runs the source's stop command: the machine runs, no stop command runs yet, the
    /// source has one, and this computer's shell can take the machine's name quoted.
    pub fn offers_stop(&self) -> bool {
        self.stoppable
            && self.running()
            && self.stop != Some(MachineStop::Running)
            && Shell::HERE.quoted(&self.listed).is_some()
    }

    /// The state a new list gives. A machine that no longer runs drops a stop that waits for its
    /// agents: it would stop the machine as soon as it runs again.
    pub fn listed_as(&mut self, state: Option<String>) {
        self.state = state;
        if !self.running() {
            self.stop.take_if(|stop| *stop == MachineStop::Waiting);
        }
    }

    /// Its source's config changed. A stop that waits ends with the stop command it would run.
    pub fn follow_config(&mut self, config: &MachineSourceConfig) {
        self.startable = config.start.is_some();
        self.stoppable = config.stop.is_some();
        if !self.stoppable {
            self.stop.take_if(|stop| *stop == MachineStop::Waiting);
        }
    }
}

/// Reads the list command's output: a JSON array of objects with a non-empty `name`. A second
/// entry with a name already listed is left out. A name or a host with a character that is not a
/// letter, a digit or one of `. - _ @ :` refuses the whole list: the host reaches the user's SSH
/// config, where a `ProxyCommand` with `%h` may hand it to a shell.
pub fn parse_list(output: &str) -> Result<Vec<ListedMachine>, String> {
    let entries: Vec<ListedMachine> =
        serde_json::from_str(output.trim()).map_err(|error| error.to_string())?;
    let mut machines: Vec<ListedMachine> = Vec::with_capacity(entries.len());
    for entry in entries {
        if entry.name.trim().is_empty() {
            return Err("an entry has an empty name".to_owned());
        }
        for (what, text) in [("name", Some(&entry.name)), ("host", entry.host.as_ref())] {
            if let Some(text) = text
                && !text.chars().all(is_plain_host_character)
            {
                return Err(format!(
                    "the {what} \"{}\" holds a character other than letters, digits and . - _ @ :",
                    text.escape_debug()
                ));
            }
        }
        if !machines.iter().any(|kept| kept.name == entry.name) {
            machines.push(entry);
        }
    }
    Ok(machines)
}

fn is_plain_host_character(character: char) -> bool {
    character.is_ascii_alphanumeric() || matches!(character, '.' | '-' | '_' | '@' | ':')
}

/// The end of a failed run's output, as the page shows it.
pub fn output_tail(output: &str) -> String {
    let lines: Vec<&str> = output.trim_end().lines().collect();
    let start = lines.len().saturating_sub(KEPT_OUTPUT_LINES);
    lines.get(start..).unwrap_or_default().join("\n")
}

/// The SSH host of `machine`: its own, else the source's template with its name, else its name.
pub fn host_of(source: &MachineSourceConfig, machine: &ListedMachine) -> String {
    match (&machine.host, &source.host) {
        (Some(host), _) => host.clone(),
        (None, Some(template)) => template.replace(NAME_PLACEHOLDER, &machine.name),
        (None, None) => machine.name.clone(),
    }
}

/// The shell that runs a source's commands on this computer, as the desktop starts it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Shell {
    /// `sh -c`.
    #[cfg_attr(
        all(windows, not(test)),
        expect(dead_code, reason = "the Windows app runs them with cmd")
    )]
    Sh,
    /// `cmd /C`, on Windows.
    #[cfg_attr(
        not(any(windows, test)),
        expect(dead_code, reason = "only the Windows app runs them with cmd")
    )]
    Cmd,
}

impl Shell {
    #[cfg(not(windows))]
    const HERE: Self = Self::Sh;
    #[cfg(windows)]
    const HERE: Self = Self::Cmd;

    /// `word` quoted as one argument. `None` when cmd cannot take it quoted: it expands `%` and
    /// `!` inside double quotes, and a program reads `\` before the closing quote as an escape.
    fn quoted(self, word: &str) -> Option<String> {
        match self {
            Self::Sh => Some(format!("'{}'", word.replace('\'', r"'\''"))),
            Self::Cmd => {
                let refused = |character: char| {
                    matches!(character, '"' | '%' | '!' | '\\') || character.is_control()
                };
                (!word.contains(refused)).then(|| format!("\"{word}\""))
            }
        }
    }
}

/// The source's start command for `name`, which goes in quoted for this computer's shell. `None`
/// without a start command, or on Windows for a name cmd cannot take quoted.
pub fn start_command(source: &MachineSourceConfig, name: &str) -> Option<String> {
    with_name(source.start.as_deref(), name, Shell::HERE)
}

/// The source's stop command for `name`, quoted as in [`start_command`].
pub fn stop_command(source: &MachineSourceConfig, name: &str) -> Option<String> {
    with_name(source.stop.as_deref(), name, Shell::HERE)
}

fn with_name(command: Option<&str>, name: &str, shell: Shell) -> Option<String> {
    Some(command?.replace(NAME_PLACEHOLDER, &shell.quoted(name)?))
}

/// What a new list changes in the app's machines.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SourceStep {
    /// A machine the app does not have yet, under `name`, which is unique among the machines.
    Add {
        name: String,
        host: String,
        machine: ListedMachine,
    },
    /// A machine the app has, whose host or state may have changed.
    Update {
        machine: MachineId,
        host: String,
        state: Option<String>,
    },
    /// A machine the list no longer names.
    Remove(MachineId),
}

/// Compares `listed`, a new list of `source`, with the machines the app has from it.
pub fn steps(
    state: &AppState,
    source: &MachineSourceConfig,
    listed: &[ListedMachine],
) -> Vec<SourceStep> {
    let ours: Vec<(MachineId, &MachineState, &SourceMachine)> = state
        .machines
        .all()
        .filter_map(|(machine, known)| {
            let from = known.source.as_ref()?;
            (from.source == source.name).then_some((machine, known, from))
        })
        .collect();
    let mut steps = Vec::new();
    let mut names: Vec<String> = state
        .machines
        .all()
        .filter(|(_, known)| {
            known
                .source
                .as_ref()
                .is_none_or(|from| from.source != source.name)
        })
        .map(|(_, known)| known.daemon.machine.clone())
        .collect();
    for (_, known, _) in &ours {
        names.push(known.daemon.machine.clone());
    }
    for entry in listed {
        let host = host_of(source, entry);
        match ours.iter().find(|(_, _, from)| from.listed == entry.name) {
            Some((machine, _, _)) => steps.push(SourceStep::Update {
                machine: *machine,
                host,
                state: entry.state.clone(),
            }),
            None => {
                let name = unique_name(&names, &entry.name, &source.name);
                names.push(name.clone());
                steps.push(SourceStep::Add {
                    name,
                    host,
                    machine: entry.clone(),
                });
            }
        }
    }
    for (machine, _, from) in &ours {
        if !listed.iter().any(|entry| entry.name == from.listed) {
            steps.push(SourceStep::Remove(*machine));
        }
    }
    steps
}

/// `name`, or `name (Source)` when another machine has it, so that the preferences, which the
/// name keys, never mix two machines.
fn unique_name(taken: &[String], name: &str, source: &str) -> String {
    if !taken.iter().any(|other| other == name) {
        return name.to_owned();
    }
    let qualified = format!("{name} ({source})");
    let mut candidate = qualified.clone();
    let mut count = 2;
    while taken.contains(&candidate) {
        candidate = format!("{qualified} {count}");
        count += 1;
    }
    candidate
}

/// The folder the new agent page starts on for `machine`, when its source names one.
pub fn default_folder(state: &AppState, machine: MachineId) -> Option<&str> {
    source_of(state, machine)?.config.default_folder.as_deref()
}

/// The source of `machine`, when it comes from one.
pub fn source_of(state: &AppState, machine: MachineId) -> Option<&SourceState> {
    let from = state.machines.get(machine)?.source.as_ref()?;
    state
        .machines
        .sources
        .iter()
        .find(|source| source.config.name == from.source)
}

/// A source machine's daemon answered: it gets its source's Claude command when it runs another
/// one. A source without a command leaves the daemon's alone.
pub fn connected(state: &mut AppState, machine: MachineId) {
    let Some(wanted) =
        source_of(state, machine).and_then(|source| source.config.claude_command.clone())
    else {
        return;
    };
    let Some(known) = state.machines.get(machine) else {
        return;
    };
    let waiting = known.claude_command_to_send.is_some();
    if waiting || known.claude_command.as_ref() == Some(&wanted) {
        return;
    }
    claude_command::send(state, machine, Some(wanted), 0);
}

/// Whether the source of `machine` updates its machines' daemons by itself.
pub fn updates_by_itself(state: &AppState, machine: MachineId) -> bool {
    source_of(state, machine).is_some_and(|source| source.config.update == UpdateChoice::Auto)
}

/// The source's Claude command changed: its machines that answer get it now, and the requests
/// that carry it.
pub fn claude_command_changed(state: &mut AppState, source: &str) -> Vec<Outgoing> {
    let ours: Vec<MachineId> = state
        .machines
        .all()
        .filter(|(_, known)| {
            known.is_connected()
                && known
                    .source
                    .as_ref()
                    .is_some_and(|from| from.source == source)
        })
        .map(|(machine, _)| machine)
        .collect();
    for machine in ours {
        connected(state, machine);
    }
    claude_command::needed_requests(state)
}

/// The Machines page's form for a machine source: a new one, or the one it edits.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct SourceForm {
    /// The name of the source the form edits, `None` for a new source.
    pub editing: Option<String>,
    pub name: String,
    pub list: String,
    pub host: String,
    pub start: String,
    pub stop: String,
    pub install: InstallChoice,
    pub update: UpdateChoice,
    pub claude_command: String,
    pub default_folder: String,
    /// The ssh environment, in the form's order.
    pub environment: Vec<EnvironmentRow>,
    pub error: Option<String>,
    pub test: SourceTest,
}

/// A variable of the form's ssh environment.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct EnvironmentRow {
    pub variable: String,
    pub value: String,
}

/// The form's Test: a run of its list command, apart from the source's own runs.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum SourceTest {
    #[default]
    NotRun,
    Running,
    Listed(Vec<TestedMachine>),
    Failed(ListFailure),
}

/// A machine the form's Test listed, with the host the form gives it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TestedMachine {
    pub name: String,
    pub host: String,
    pub state: Option<String>,
}

impl TestedMachine {
    /// Its state, `running` for none.
    pub fn shown_state(&self) -> &str {
        self.state.as_deref().unwrap_or(ListedState::Running.into())
    }
}

impl SourceForm {
    fn of(config: &MachineSourceConfig) -> Self {
        Self {
            editing: Some(config.name.clone()),
            name: config.name.clone(),
            list: config.list.clone(),
            host: config.host.clone().unwrap_or_default(),
            start: config.start.clone().unwrap_or_default(),
            stop: config.stop.clone().unwrap_or_default(),
            install: config.install,
            update: config.update,
            claude_command: config.claude_command.clone().unwrap_or_default(),
            default_folder: config.default_folder.clone().unwrap_or_default(),
            environment: config
                .ssh_environment
                .iter()
                .map(|(variable, value)| EnvironmentRow {
                    variable: variable.clone(),
                    value: value.clone(),
                })
                .collect(),
            error: None,
            test: SourceTest::NotRun,
        }
    }

    /// The source the form describes, or why it describes none. `kept` is the edited source's
    /// config, whose fields the form does not show stay as they were.
    pub fn config(
        &self,
        kept: Option<&MachineSourceConfig>,
    ) -> Result<MachineSourceConfig, String> {
        let optional = |text: &str| Some(text.trim().to_owned()).filter(|text| !text.is_empty());
        let name = self.name.trim();
        if name.is_empty() {
            return Err("Give the source a name.".to_owned());
        }
        let list = self.list.trim();
        if list.is_empty() {
            return Err("Give the command that lists the machines.".to_owned());
        }
        if ONE_LINE_COMMANDS && list.contains('\n') {
            return Err(
                "Write the list command on one line: cmd runs only the first line.".to_owned(),
            );
        }
        let mut ssh_environment = BTreeMap::new();
        for row in &self.environment {
            let variable = row.variable.trim();
            if variable.is_empty() && row.value.trim().is_empty() {
                continue;
            }
            let valid = variable
                .chars()
                .all(|character| character.is_ascii_alphanumeric() || character == '_')
                && variable
                    .chars()
                    .next()
                    .is_some_and(|first| !first.is_ascii_digit());
            if !valid {
                return Err(format!(
                    "\"{variable}\" is not a variable name: use letters, digits and _, not first a digit."
                ));
            }
            ssh_environment.insert(variable.to_owned(), row.value.clone());
        }
        let claude_command = claude_command::from_field(&self.claude_command)?;
        let default_folder = optional(&self.default_folder);
        if let Some(folder) = &default_folder
            && !PathStyle::of_text(folder).is_absolute(folder)
        {
            return Err(format!(
                "The default folder must be an absolute path, such as /home/me/work: {folder}"
            ));
        }
        Ok(MachineSourceConfig {
            name: name.to_owned(),
            list: list.to_owned(),
            host: optional(&self.host),
            start: optional(&self.start),
            stop: optional(&self.stop),
            remote_command: kept.and_then(|kept| kept.remote_command.clone()),
            install: self.install,
            update: self.update,
            claude_command,
            default_folder,
            ssh_environment,
        })
    }
}

fn with_form(state: &mut AppState, change: impl FnOnce(&mut SourceForm)) {
    if let Some(view) = state.ui.pages.machines_mut()
        && let Some(form) = view.source_form.as_mut()
    {
        change(form);
    }
}

/// Opens the form for a new source, or for the source named `editing`.
pub fn open_form(state: &mut AppState, editing: Option<&str>) {
    let form = match editing {
        Some(name) => {
            let Some(source) = state
                .machines
                .sources
                .iter()
                .find(|source| source.config.name == name)
            else {
                return;
            };
            SourceForm::of(&source.config)
        }
        None => SourceForm {
            environment: vec![EnvironmentRow::default()],
            ..SourceForm::default()
        },
    };
    if let Some(view) = state.ui.pages.machines_mut() {
        view.source_form = Some(Box::new(form));
        view.source_menu = None;
        view.adding = false;
        view.menu = None;
    }
}

pub fn close_form(state: &mut AppState) {
    if let Some(view) = state.ui.pages.machines_mut() {
        view.source_form = None;
    }
}

/// Changes the open form with `change`.
pub fn edit_form(state: &mut AppState, change: impl FnOnce(&mut SourceForm)) {
    with_form(state, change);
}

/// "Save the source": the new list of sources, once the form describes a source whose name no
/// other source has. Otherwise the form says why.
pub fn save_form(state: &mut AppState) -> Option<MachineChange> {
    let view = state.ui.pages.machines()?;
    let form = *view.source_form.clone()?;
    let kept = form.editing.as_ref().and_then(|name| {
        state
            .machines
            .sources
            .iter()
            .find(|source| source.config.name == *name)
            .map(|source| source.config.clone())
    });
    let config = match form.config(kept.as_ref()) {
        Ok(config) => config,
        Err(error) => {
            with_form(state, |form| form.error = Some(error));
            return None;
        }
    };
    let taken = state.machines.sources.iter().any(|source| {
        source.config.name == config.name && Some(&source.config.name) != form.editing.as_ref()
    });
    if taken {
        with_form(state, |form| {
            form.error = Some(format!("Another source is named {}.", config.name));
        });
        return None;
    }
    let mut configs: Vec<MachineSourceConfig> = state
        .machines
        .sources
        .iter()
        .map(|source| source.config.clone())
        .collect();
    match configs
        .iter_mut()
        .find(|kept| Some(&kept.name) == form.editing.as_ref())
    {
        Some(kept) => *kept = config,
        None => configs.push(config),
    }
    close_form(state);
    Some(MachineChange::Sources(configs))
}

/// Removes the source named `name`: its machines leave the app, and keep running.
pub fn remove(state: &mut AppState, name: &str) -> MachineChange {
    close_menu(state);
    MachineChange::Sources(
        state
            .machines
            .sources
            .iter()
            .filter(|source| source.config.name != name)
            .map(|source| source.config.clone())
            .collect(),
    )
}

/// Folds the source's card in the Machines page, or shows its machines again.
pub fn toggle_fold(state: &mut AppState, name: &str) {
    let folded = &mut state.prefs.folded_sources;
    if !folded.remove(name) {
        folded.insert(name.to_owned());
    }
}

/// Opens the source's ⋯ menu at `x`, `y`, or closes it when it is open already.
pub fn toggle_menu(state: &mut AppState, source: &str, x: i32, y: i32) {
    if let Some(view) = state.ui.pages.machines_mut() {
        view.source_menu = match &view.source_menu {
            Some(open) if open.source == source => None,
            Some(_) | None => Some(SourceMenu {
                source: source.to_owned(),
                x,
                y,
            }),
        };
        view.menu = None;
    }
}

pub fn close_menu(state: &mut AppState) {
    if let Some(view) = state.ui.pages.machines_mut() {
        view.source_menu = None;
    }
}

/// Starts the form's Test: the config to run, or `None` when the form describes no source yet,
/// which it then says.
pub fn start_test(state: &mut AppState) -> Option<MachineSourceConfig> {
    let view = state.ui.pages.machines()?;
    let form = view.source_form.as_ref()?;
    match form.config(None) {
        Ok(config) => {
            with_form(state, |form| {
                form.test = SourceTest::Running;
                form.error = None;
            });
            Some(config)
        }
        Err(error) => {
            with_form(state, |form| form.error = Some(error));
            None
        }
    }
}

/// The Test's run ended: what it listed, with each machine's host as the form names it. A form
/// that did not start this run keeps its own Test, and one whose list command changed meanwhile
/// shows none.
pub fn tested(
    state: &mut AppState,
    config: &MachineSourceConfig,
    result: Result<Vec<ListedMachine>, ListFailure>,
) {
    with_form(state, |form| {
        if form.test != SourceTest::Running {
            return;
        }
        if form.list.trim() != config.list {
            form.test = SourceTest::NotRun;
            return;
        }
        form.test = match result {
            Ok(machines) => SourceTest::Listed(
                machines
                    .iter()
                    .map(|machine| TestedMachine {
                        name: machine.name.clone(),
                        host: host_of(config, machine),
                        state: machine.state.clone(),
                    })
                    .collect(),
            ),
            Err(failure) => SourceTest::Failed(failure),
        };
    });
}

/// A source's card in the Machines page.
#[derive(Debug, Clone, PartialEq)]
pub struct SourceCard {
    pub name: String,
    pub folded: bool,
    pub listing: bool,
    pub listed_at: Option<Instant>,
    pub failure: Option<ListFailure>,
    /// Its machines, in the order the app added them.
    pub machines: Vec<MachineId>,
    /// How many machines answer, do not run, are being set up, and were disconnected by the user.
    pub connected: usize,
    pub not_running: usize,
    pub setting_up: usize,
    pub disconnected: usize,
}

pub fn cards(state: &AppState) -> Vec<SourceCard> {
    state
        .machines
        .sources
        .iter()
        .map(|source| {
            let ours: Vec<(MachineId, &MachineState)> = state
                .machines
                .all()
                .filter(|(_, known)| {
                    known
                        .source
                        .as_ref()
                        .is_some_and(|from| from.source == source.config.name)
                })
                .collect();
            let count = |test: &dyn Fn(&MachineState) -> bool| {
                ours.iter().filter(|(_, known)| test(known)).count()
            };
            SourceCard {
                name: source.config.name.clone(),
                folded: state.prefs.folded_sources.contains(&source.config.name),
                listing: source.listing,
                listed_at: source.listed_at,
                failure: source.failure.clone(),
                machines: ours.iter().map(|(machine, _)| *machine).collect(),
                connected: count(&|known| known.is_connected()),
                not_running: count(&|known| {
                    known.source.as_ref().is_some_and(|from| !from.running())
                }),
                setting_up: count(&|known| {
                    known.source.as_ref().is_some_and(|from| {
                        from.running()
                            && from.setup.as_ref().is_some_and(|setup| {
                                !matches!(setup.stage, SetupStage::Installed(_))
                            })
                    })
                }),
                disconnected: count(&|known| {
                    known.is_off() && known.source.as_ref().is_some_and(SourceMachine::running)
                }),
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::daemon_label::DaemonLabel;
    use crate::state::app_state::ConnectionState;
    use crate::state::fixtures::state_with;
    use crate::state::folder_field::FieldOwner;
    use crate::state::pages::{self, PageKey};

    fn cloud() -> MachineSourceConfig {
        MachineSourceConfig {
            name: "Cloud".to_owned(),
            list: "cloud ls".to_owned(),
            host: Some("cloud.{name}".to_owned()),
            start: Some("cloud start {name}".to_owned()),
            stop: Some("cloud stop {name}".to_owned()),
            remote_command: None,
            install: InstallChoice::Ask,
            update: UpdateChoice::Ask,
            claude_command: None,
            default_folder: None,
            ssh_environment: BTreeMap::new(),
        }
    }

    fn listed(name: &str, state: Option<&str>) -> ListedMachine {
        ListedMachine {
            name: name.to_owned(),
            host: None,
            state: state.map(str::to_owned),
        }
    }

    fn variable(variable: &str, value: &str) -> EnvironmentRow {
        EnvironmentRow {
            variable: variable.to_owned(),
            value: value.to_owned(),
        }
    }

    /// The app with `name` from the source `Cloud` as machine `number`.
    fn with_cloud_machine(state: &mut AppState, number: u16, name: &str) {
        let mut known = MachineState::new(DaemonLabel::ssh(name.to_owned()));
        known.source = Some(SourceMachine {
            source: "Cloud".to_owned(),
            listed: name.to_owned(),
            state: Some(ListedState::Running.to_string()),
            startable: true,
            stoppable: true,
            stop: None,
            setup: None,
        });
        state.machines.insert(MachineId::new(number), known);
    }

    #[test]
    fn a_card_counts_a_disconnected_machine_once() {
        let mut state = state_with(Vec::new());
        state.machines.sources = vec![SourceState::new(cloud())];
        for (number, name) in (1..).zip(["a1", "b2", "c3"]) {
            with_cloud_machine(&mut state, number, name);
        }
        let connections = [
            ConnectionState::Connected,
            ConnectionState::Off,
            ConnectionState::Off,
        ];
        for (number, connection) in (1..).zip(connections) {
            let known = state.machines.get_mut(MachineId::new(number)).unwrap();
            known.connection = connection;
        }
        let stopped = state.machines.get_mut(MachineId::new(3)).unwrap();
        stopped.source.as_mut().unwrap().state = Some(ListedState::Stopped.to_string());

        let cards = cards(&state);

        let counts: Vec<_> = cards
            .iter()
            .map(|card| (card.connected, card.not_running, card.disconnected))
            .collect();
        assert_eq!(counts, [(1, 1, 1)]);
    }

    #[test]
    fn a_list_reads_its_machines_and_leaves_out_a_second_entry_of_a_name() {
        let output = r#" [{"name": "a1", "state": "running"}, {"name": "b2", "host": "b2.lab"}, {"name": "a1", "state": "stopped"}] "#;

        let machines = parse_list(output).unwrap();

        assert_eq!(
            machines,
            [
                listed("a1", Some("running")),
                ListedMachine {
                    name: "b2".to_owned(),
                    host: Some("b2.lab".to_owned()),
                    state: None,
                },
            ]
        );
        assert!(machines.iter().all(ListedMachine::running));
        assert!(parse_list("[]").unwrap().is_empty());
        assert!(parse_list("a1\nb2\n").is_err());
        assert!(parse_list(r#"[{"host": "x"}]"#).is_err());
        assert!(parse_list(r#"[{"name": " "}]"#).is_err());
        assert!(parse_list(r#"[{"name": "a$(touch x)"}]"#).is_err());
        assert!(parse_list(r#"[{"name": "a1", "host": "a1.lab;ls"}]"#).is_err());
        assert!(parse_list(r#"[{"name": "a1", "host": "dev@a1.lab:22"}]"#).is_ok());
    }

    #[test]
    fn the_listed_states_are_pinned() {
        let words: Vec<&str> = ListedState::VARIANTS
            .iter()
            .map(|&state| state.into())
            .collect();

        assert_eq!(
            words,
            [
                "running", "starting", "pending", "stopping", "stopped", "failed", "deleting"
            ]
        );
    }

    #[test]
    fn a_host_comes_from_the_entry_else_the_template_else_the_name() {
        let mut source = cloud();
        let own = ListedMachine {
            host: Some("own.example".to_owned()),
            ..listed("a1", None)
        };

        let from_entry = host_of(&source, &own);
        let from_template = host_of(&source, &listed("a1", None));
        source.host = None;
        let from_name = host_of(&source, &listed("a1", None));

        assert_eq!(from_entry, "own.example");
        assert_eq!(from_template, "cloud.a1");
        assert_eq!(from_name, "a1");
    }

    #[test]
    fn the_start_and_stop_commands_quote_the_name_for_the_shell() {
        let name = "a1; rm -rf ~ 'x'";

        let start = with_name(cloud().start.as_deref(), name, Shell::Sh);
        let stop = with_name(cloud().stop.as_deref(), name, Shell::Sh);
        let no_stop = stop_command(
            &MachineSourceConfig {
                stop: None,
                ..cloud()
            },
            "a1",
        );

        assert_eq!(
            start.as_deref(),
            Some(r"cloud start 'a1; rm -rf ~ '\''x'\'''")
        );
        assert_eq!(
            stop.as_deref(),
            Some(r"cloud stop 'a1; rm -rf ~ '\''x'\'''")
        );
        assert_eq!(no_stop, None);
    }

    #[test]
    fn on_windows_the_start_command_quotes_the_name_for_cmd_or_refuses_it() {
        let start = |name| with_name(cloud().start.as_deref(), name, Shell::Cmd);

        assert_eq!(start("a1").as_deref(), Some(r#"cloud start "a1""#));
        assert_eq!(
            start("a1 & calc ^ |x").as_deref(),
            Some(r#"cloud start "a1 & calc ^ |x""#)
        );
        for refused in [r#"a1" & calc & ""#, "a1 %PATH%", "a1!", r"a1\", "a1\ncalc"] {
            assert_eq!(start(refused), None, "{refused:?}");
        }
    }

    #[test]
    fn a_new_list_adds_updates_and_removes_the_sources_machines_only() {
        let mut state = state_with(Vec::new());
        with_cloud_machine(&mut state, 1, "kept");
        with_cloud_machine(&mut state, 2, "gone");
        state.machines.insert(
            MachineId::new(3),
            MachineState::new(DaemonLabel::ssh("devbox".to_owned())),
        );

        let steps = steps(
            &state,
            &cloud(),
            &[listed("kept", Some("stopped")), listed("new", None)],
        );

        assert_eq!(
            steps,
            [
                SourceStep::Update {
                    machine: MachineId::new(1),
                    host: "cloud.kept".to_owned(),
                    state: Some("stopped".to_owned()),
                },
                SourceStep::Add {
                    name: "new".to_owned(),
                    host: "cloud.new".to_owned(),
                    machine: listed("new", None),
                },
                SourceStep::Remove(MachineId::new(2)),
            ]
        );
    }

    #[test]
    fn a_name_another_machine_has_takes_the_sources_name() {
        let mut state = state_with(Vec::new());
        state.machines.insert(
            MachineId::new(1),
            MachineState::new(DaemonLabel::ssh("devbox".to_owned())),
        );
        state.machines.insert(
            MachineId::new(2),
            MachineState::new(DaemonLabel::ssh("devbox (Cloud)".to_owned())),
        );

        let steps = steps(&state, &cloud(), &[listed("devbox", None)]);

        assert!(matches!(
            steps.as_slice(),
            [SourceStep::Add { name, .. }] if name == "devbox (Cloud) 2"
        ));
    }
    fn form(state: &AppState) -> SourceForm {
        match state.ui.pages.machines() {
            Some(view) => *view.source_form.clone().unwrap(),
            None => panic!("the Machines page is not open"),
        }
    }

    #[test]
    fn the_form_refuses_a_source_without_a_name_or_a_command_or_with_a_bad_variable() {
        let base = SourceForm {
            name: "Lab".to_owned(),
            list: "lab ls".to_owned(),
            ..SourceForm::default()
        };
        let refused = |change: fn(&mut SourceForm)| {
            let mut form = base.clone();
            change(&mut form);
            form.config(None).is_err()
        };

        assert!(refused(|form| form.name = "  ".to_owned()));
        assert!(refused(|form| form.list = String::new()));
        assert!(refused(
            |form| form.environment = vec![variable("1BAD", "x")]
        ));
        assert!(refused(|form| form.environment = vec![variable("A-B", "x")]));
        assert!(
            refused(|form| form.claude_command = "direnv exec . \"claude".to_owned()),
            "the daemon would refuse a command whose quote is not closed"
        );
        let mut kept = base.clone();
        kept.environment = vec![EnvironmentRow::default(), variable("NO_WAKE", "true")];
        kept.host = "  ".to_owned();
        kept.claude_command = "# direnv exec . claude".to_owned();
        let config = kept.config(None).unwrap();
        assert_eq!(config.host, None);
        assert_eq!(config.claude_command, None, "a comment names no command");
        assert_eq!(
            config.ssh_environment,
            BTreeMap::from([("NO_WAKE".to_owned(), "true".to_owned())])
        );
    }

    #[test]
    fn saving_adds_a_source_edits_one_in_place_and_refuses_a_name_another_has() {
        let mut state = state_with(Vec::new());
        state.machines.sources = vec![
            SourceState::new(cloud()),
            SourceState::new(MachineSourceConfig {
                name: "Lab".to_owned(),
                ..cloud()
            }),
        ];
        crate::state::machines::open_machines(&mut state);

        open_form(&mut state, Some("Cloud"));
        edit_form(&mut state, |form| form.name = "Lab".to_owned());
        let taken = save_form(&mut state);
        let said = form(&state).error;
        edit_form(&mut state, |form| form.name = "Sky".to_owned());
        let renamed = save_form(&mut state);
        open_form(&mut state, None);
        edit_form(&mut state, |form| {
            form.name = "New".to_owned();
            form.list = "new ls".to_owned();
        });
        let added = save_form(&mut state);

        let names = |change: Option<MachineChange>| match change {
            Some(MachineChange::Sources(configs)) => configs
                .into_iter()
                .map(|config| config.name)
                .collect::<Vec<_>>(),
            other => panic!("not a list of sources: {other:?}"),
        };
        assert_eq!(taken, None);
        assert_eq!(said.as_deref(), Some("Another source is named Lab."));
        assert_eq!(names(renamed), ["Sky", "Lab"]);
        assert_eq!(names(added), ["Cloud", "Lab", "New"]);
    }

    #[test]
    fn a_test_shows_in_the_form_that_ran_it_only() {
        let mut state = state_with(Vec::new());
        state.machines.sources = vec![
            SourceState::new(cloud()),
            SourceState::new(MachineSourceConfig {
                name: "Lab".to_owned(),
                list: "lab ls".to_owned(),
                ..cloud()
            }),
        ];
        crate::state::machines::open_machines(&mut state);
        let found = || Ok(vec![listed("a1", None)]);

        open_form(&mut state, Some("Cloud"));
        let cloud_test = start_test(&mut state).unwrap();
        open_form(&mut state, Some("Lab"));
        tested(&mut state, &cloud_test, found());
        let in_another_form = form(&state).test;
        let lab_test = start_test(&mut state).unwrap();
        edit_form(&mut state, |form| form.list = "lab ls --all".to_owned());
        tested(&mut state, &lab_test, found());
        let after_an_edit = form(&state).test;
        let lab_test = start_test(&mut state).unwrap();
        tested(&mut state, &lab_test, found());
        let ran = form(&state).test;

        assert_eq!(in_another_form, SourceTest::NotRun);
        assert_eq!(after_an_edit, SourceTest::NotRun);
        assert_eq!(
            ran,
            SourceTest::Listed(vec![TestedMachine {
                name: "a1".to_owned(),
                host: "cloud.a1".to_owned(),
                state: None,
            }])
        );
    }

    #[test]
    fn a_machine_ssh_did_not_reach_says_so_and_not_that_an_install_failed() {
        use crate::machine_config::MachineConfig;
        use crate::state::machine_status;
        use crate::state::machines::NewServer;
        use crate::state::server_setup::InstallStep;

        let mut state = state_with(Vec::new());
        with_cloud_machine(&mut state, 1, "kept");
        let known = state.machines.get_mut(MachineId::new(1)).unwrap();
        let failed = |step| ServerSetup {
            server: NewServer {
                config: MachineConfig {
                    name: "kept".to_owned(),
                    host: "cloud.kept".to_owned(),
                    remote_command: String::new(),
                    source_dir: None,
                },
                claude_command: None,
            },
            stage: SetupStage::Failed {
                step,
                message: "ssh: Could not resolve hostname cloud.kept".to_owned(),
            },
        };
        let mut status_after = |step| {
            known.source.as_mut().unwrap().setup = Some(failed(step));
            let status = machine_status::status(known);
            (status.chip, status.line.map(|line| line.text))
        };

        let not_reached = status_after(InstallStep::Reach);
        let not_installed = status_after(InstallStep::Send);

        assert_eq!(not_reached, ("Not connected", Some("Not connected.")));
        assert_eq!(
            not_installed,
            ("Install failed", Some("The install of yetack failed"))
        );
    }

    #[test]
    fn a_stopped_machine_shows_its_state_and_offers_start_only_with_a_start_command() {
        use crate::state::machine_status::{self, StatusAction, Tone};

        let mut state = state_with(Vec::new());
        with_cloud_machine(&mut state, 1, "kept");
        let known = state.machines.get_mut(MachineId::new(1)).unwrap();
        let from = known.source.as_mut().unwrap();
        from.state = Some("stopped".to_owned());

        let startable = machine_status::status(known);
        known.source.as_mut().unwrap().startable = false;
        let not_startable = machine_status::status(known);

        assert_eq!((startable.tone, startable.chip), (Tone::Quiet, "Stopped"));
        assert_eq!(
            startable.line.map(|line| line.actions),
            Some(vec![StatusAction::StartMachine])
        );
        assert_eq!(
            not_startable.line.map(|line| line.actions),
            Some(Vec::new())
        );
    }

    /// A start while the machine stops would race the stop: Start waits for the list to say
    /// "stopped".
    #[test]
    fn a_stopping_machine_offers_start_only_once_its_source_lists_it_as_stopped() {
        use crate::state::machine_picker;
        use crate::state::machine_status::{self, StatusAction};

        let mut state = state_with(Vec::new());
        with_cloud_machine(&mut state, 1, "kept");
        let a1 = MachineId::new(1);
        let shown = |state: &AppState| {
            let known = state.machines.get(a1).unwrap();
            let actions = machine_status::status(known)
                .line
                .map(|line| line.actions)
                .unwrap_or_default();
            let option = machine_picker::options(state, &[a1]).pop().unwrap();
            (
                actions.contains(&StatusAction::StartMachine),
                option.offers_start,
                option.blocked,
            )
        };
        fn from(state: &mut AppState) -> &mut SourceMachine {
            state
                .machines
                .get_mut(MachineId::new(1))
                .and_then(|known| known.source.as_mut())
                .unwrap()
        }

        from(&mut state).stop = Some(MachineStop::Running);
        let stop_runs = shown(&state);
        from(&mut state).stop = None;
        from(&mut state).listed_as(Some(ListedState::Stopping.to_string()));
        let listed_stopping = shown(&state);
        from(&mut state).listed_as(Some(ListedState::Stopped.to_string()));
        let listed_stopped = shown(&state);

        assert_eq!(stop_runs, (false, false, Some("stopping")));
        assert_eq!(listed_stopping, (false, false, Some("stopping")));
        assert_eq!(listed_stopped, (true, true, Some("stopped")));
    }

    #[test]
    fn a_connected_machine_gets_its_sources_claude_command_only_when_its_daemon_runs_another() {
        let wrapped = "direnv exec . claude".to_owned();
        let mut state = state_with(Vec::new());
        state.machines.sources = vec![SourceState::new(MachineSourceConfig {
            claude_command: Some(wrapped.clone()),
            ..cloud()
        })];
        with_cloud_machine(&mut state, 1, "plain");
        with_cloud_machine(&mut state, 2, "wrapped");
        state
            .machines
            .get_mut(MachineId::new(2))
            .unwrap()
            .claude_command = Some(wrapped.clone());

        connected(&mut state, MachineId::new(1));
        connected(&mut state, MachineId::new(2));
        state.machines.sources[0].config.claude_command = None;
        with_cloud_machine(&mut state, 3, "left");
        connected(&mut state, MachineId::new(3));

        let to_send = |number: u16| {
            state
                .machines
                .get(MachineId::new(number))
                .unwrap()
                .claude_command_to_send
                .as_ref()
                .map(|to_send| to_send.command.clone())
        };
        assert_eq!(to_send(1), Some(Some(wrapped)));
        assert_eq!(to_send(2), None);
        assert_eq!(to_send(3), None);
    }
    #[test]
    fn the_new_agent_page_starts_on_the_sources_folder_until_the_machine_has_one_of_its_own() {
        use cockpit_protocol::AgentStatus;

        use crate::state::app_state::ConnectionState;
        use crate::state::drafts::Drafts;
        use crate::state::{AgentEntry, actions, fixtures};

        let mut state = state_with(Vec::new());
        state.machines.sources = vec![SourceState::new(MachineSourceConfig {
            default_folder: Some("/work/app".to_owned()),
            ..cloud()
        })];
        with_cloud_machine(&mut state, 1, "a1");
        let machine = MachineId::new(1);
        state.machines.get_mut(machine).unwrap().connection = ConnectionState::Connected;
        let mut drafts = Drafts::default();
        actions::open_new_agent(&mut state, &mut drafts);

        let first = actions::pick_new_agent_machine(&mut state, &mut drafts, machine);
        let mut agent = fixtures::summary(1, AgentStatus::Idle);
        agent.id = machine.app_agent(agent.id);
        agent.folder = "/srv/other".into();
        state.agents.insert(agent.id, AgentEntry::new(agent));
        pages::close(&mut state, PageKey::NewAgent);
        actions::open_new_agent(&mut state, &mut drafts);
        let later = drafts.folder(FieldOwner::NewAgent).to_owned();

        assert_eq!(first.as_deref(), Some("/work/app"));
        assert_eq!(later, "/srv/other");
    }

    /// The machine's past sessions arrive after the page opened on the source's folder, and
    /// make another folder its last used one.
    #[test]
    fn the_sources_folder_leaves_with_its_machine_once_the_sessions_name_another() {
        use cockpit_protocol::{PastSession, ProfileId, SessionId, Timestamp};

        use crate::state::actions;
        use crate::state::app_state::{ConnectionState, Loadable};
        use crate::state::drafts::Drafts;

        let mut state = state_with(Vec::new());
        state.machines.sources = vec![SourceState::new(MachineSourceConfig {
            default_folder: Some("/work/app".to_owned()),
            ..cloud()
        })];
        with_cloud_machine(&mut state, 1, "a1");
        let machine = MachineId::new(1);
        state.machines.get_mut(machine).unwrap().connection = ConnectionState::Connected;
        let here = state.machines.first().unwrap();
        state.machines.get_mut(here).unwrap().connection = ConnectionState::Connected;
        let mut drafts = Drafts::default();
        actions::open_new_agent(&mut state, &mut drafts);
        actions::pick_new_agent_machine(&mut state, &mut drafts, machine);
        state.machines.get_mut(machine).unwrap().sessions = Loadable::Loaded(vec![PastSession {
            id: SessionId::new("old".to_owned()),
            title: "Old work".to_owned(),
            folder: "/srv/old".into(),
            last_activity: Timestamp::from_unix_millis(1_000),
            turns: 2,
            first_prompt: None,
            profile: ProfileId::DEFAULT,
        }]);

        let back = actions::pick_new_agent_machine(&mut state, &mut drafts, here);

        assert_eq!(back.as_deref(), Some(""));
        assert_eq!(drafts.folder(FieldOwner::NewAgent), "");
    }

    #[test]
    fn the_form_refuses_a_default_folder_that_is_not_absolute() {
        let form = |folder: &str| SourceForm {
            name: "Lab".to_owned(),
            list: "lab ls".to_owned(),
            default_folder: folder.to_owned(),
            ..SourceForm::default()
        };

        assert!(form("work/app").config(None).is_err());
        assert_eq!(
            form(" /work/app ")
                .config(None)
                .unwrap()
                .default_folder
                .as_deref(),
            Some("/work/app")
        );
        assert_eq!(form("").config(None).unwrap().default_folder, None);
    }

    #[test]
    fn the_form_gives_back_the_source_it_opened_with() {
        let source = MachineSourceConfig {
            install: InstallChoice::Auto,
            update: UpdateChoice::Auto,
            claude_command: Some("direnv exec . claude".to_owned()),
            default_folder: Some("/work/app".to_owned()),
            ssh_environment: BTreeMap::from([("CLOUD_NO_WAKE".to_owned(), "1".to_owned())]),
            ..cloud()
        };

        assert_eq!(SourceForm::of(&source).config(Some(&source)), Ok(source));
    }
}
