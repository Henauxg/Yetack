//! What the phone has beside the shared state: its servers, its key, its screens and the filters
//! of its agents list.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::SystemTime;

use cockpit_app::machine::MachineId;
use cockpit_app::prefs::{GroupBy, PaneState, ProjectId, ProjectSplit};
use cockpit_app::state::agent_map::MapView;
use cockpit_app::state::docks::Dock;
use cockpit_app::state::file_tree::{self, RowKind, TreeFilter, TreeRow};
use cockpit_app::state::machine_load::LoadView;
use cockpit_app::state::profiles::{self, ProfilesPage};
use cockpit_app::state::projects::{self, ProjectKey};
use cockpit_app::state::terminals::{self, DockedTerminal};
use cockpit_app::state::{
    AppState, FormMenu, GitShown, Outgoing, RelocateMenu, SelectionRule, Shown, ShownServers,
    TerminalsShown, ViewMode, actions, grouping, model_servers,
};
use cockpit_protocol::{AgentId, Image, ItemId, ModelServerId, ProfileId, TerminalId, is_pdf_name};
use strum::VariantArray;

use crate::add_server_form::{AddServerForm, FormError};
use crate::agents_view::FilterChoice;
use crate::banner::Banner;
use crate::blocks_places::AskedBlock;
use crate::key::PhoneKey;
use crate::map_view;
use crate::message_images::MessageTo;
use crate::needs_user::NeedsUser;
use crate::project_places::EditedProject;
use crate::server::{ConfirmedKey, Server};

/// The most screens over the agents list, each once: an agent's page, its blocks, its map, a
/// subagent's page, and a file opened from there, which leads to the tabs and the files. A terminal
/// takes the place of the files and the file, and the other screens' own links stack fewer.
pub const MAX_SCREENS: usize = 7;

/// A screen over the agents list, which is always at the bottom.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Screen {
    /// The form that starts an agent or resumes a session.
    NewAgent,
    /// The folder the form's agent starts in.
    NewAgentFolder,
    Machines,
    AddServer,
    SshKey,
    Settings,
    /// What a server waits for the user to settle.
    Stop(MachineId),
    /// The projects, each of which opens its page.
    Projects,
    /// The page that edits the project `PhoneState::edited_project` names.
    Project,
    /// The profiles and the model servers of a machine.
    Profiles,
    Profile(MachineId, ProfileId),
    AddProfile,
    /// The page that changes the order of the profiles.
    ProfileOrder,
    /// The page that copies the profiles to another machine.
    CopyProfiles,
    ModelServer(MachineId, ModelServerId),
    AddModelServer,
    Agent(AgentId),
    /// The agent's chat, its open files and its terminals, as cards.
    Tabs(AgentId),
    /// The agent's folder as a tree.
    Files(AgentId),
    /// The file the agent's file view shows.
    File(AgentId),
    /// The terminal the agent's side dock shows.
    Terminal(AgentId),
    /// The agent's tasks, running work and messages, as cards.
    Blocks(AgentId),
    McpServers(AgentId),
    /// The page of the MCP server that the shared state shows.
    McpServer(AgentId),
    /// The agent's subagents, under the ones that started them.
    AgentMap(AgentId),
    /// The agent's subagent whose call is this item.
    Subagent(AgentId, ItemId),
    /// The page that forks or moves the agent's conversation.
    Relocate(AgentId),
    /// The folder that conversation goes to.
    RelocateFolder(AgentId),
}

impl Screen {
    fn is_subagent_of(self, agent: AgentId) -> bool {
        matches!(self, Self::Subagent(owner, _) if owner == agent)
    }
}

/// A menu that slides up from the bottom.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Picker {
    /// A menu of the new agent form.
    NewAgent(FormMenu),
    Project,
    Machine,
    Grouping,
    /// The agent's model and effort.
    Model(AgentId),
    /// The agent's permission mode.
    Mode(AgentId),
    /// The slash button's menu: actions on the conversation, then the agent's commands.
    Commands(AgentId),
    /// A terminal's menu.
    Terminal(DockedTerminal),
    /// The field that names a terminal.
    TerminalName(DockedTerminal),
    /// The menu of the agent's page: what it shows beside the chat, and actions on the agent.
    Agent(AgentId),
    /// The menu of the agent's row in the list: the actions alone.
    AgentRow(AgentId),
    /// The projects the agent can move to.
    AgentProject(AgentId),
    /// The name of a new project for the agent.
    NewProject(AgentId),
    /// The question before the stop of the agent's session.
    StopSession(AgentId),
    /// The question before the agent closes.
    CloseAgent(AgentId),
    /// The agent's folder: its forks and moves, and its git.
    WorkingFolder(AgentId),
    /// A menu of the page that forks or moves the agent's conversation.
    Relocate(AgentId, RelocateMenu),
    /// The field of the agent's title.
    Rename(AgentId),
    /// The field of a new rule of the project.
    ProjectRule(ProjectId),
    /// The question before the project is deleted.
    DeleteProject(ProjectId),
    /// The machine whose profiles show.
    ProfilesMachine,
    /// The menu of the list of profiles: their order and their copy.
    Profiles,
    /// The machine that the profiles are copied to.
    CopyTarget,
    /// The program of the profile to add.
    ProfileProgram,
    /// The model server of the profile whose page or form shows.
    ModelServer,
    /// The question before the profile is removed.
    RemoveProfile(MachineId, ProfileId),
    /// The question before the model server is removed.
    RemoveModelServer(MachineId, ModelServerId),
    /// The actions on the MCP server whose page shows.
    McpServer(AgentId),
    /// The actions on the subagent whose page shows.
    Subagent(AgentId, ItemId),
    /// The languages to dictate in.
    DictationLanguage,
    /// The question before Android downloads a language.
    DictationDownload,
    /// The question before the voice goes to the phone's speech service.
    DictationService,
    /// How long the user may be away before the app locks.
    LockAfter,
}

/// A command that waits for the terminal it was asked with.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WaitingCommand {
    pub text: String,
    /// The agent's terminals as the command was asked: none of them is the one that opens.
    others: Vec<TerminalId>,
}

/// How the agents list groups its rows.
#[derive(Debug, Clone, Copy, PartialEq, Eq, VariantArray)]
pub enum Grouping {
    ProjectThenMachine,
    Project,
    Machine,
    OneList,
}

impl Grouping {
    pub fn of(state: &AppState) -> Self {
        let sidebar = &state.prefs.sidebar;
        match (sidebar.group_by, sidebar.project_split) {
            (GroupBy::Project, ProjectSplit::ByMachine) => Self::ProjectThenMachine,
            (GroupBy::Project, _) => Self::Project,
            (GroupBy::Machine, _) => Self::Machine,
            (GroupBy::None, _) => Self::OneList,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::ProjectThenMachine => "By project, then machine",
            Self::Project => "By project",
            Self::Machine => "By machine",
            Self::OneList => "Not grouped",
        }
    }

    pub fn apply(self, state: &mut AppState) {
        let (group_by, split) = match self {
            Self::ProjectThenMachine => (GroupBy::Project, Some(ProjectSplit::ByMachine)),
            Self::Project => (GroupBy::Project, Some(ProjectSplit::default())),
            Self::Machine => (GroupBy::Machine, None),
            Self::OneList => (GroupBy::None, None),
        };
        grouping::set_group_by(state, group_by);
        if let Some(split) = split {
            grouping::set_project_split(state, split);
        }
    }
}

/// The phone's key, as the app knows it.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum KeyState {
    /// It is being opened, or made at the first start.
    #[default]
    Opening,
    Ready(PhoneKey),
    Failed(String),
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct PhoneState {
    /// The screens over the agents list, from bottom to top.
    pub screens: Vec<Screen>,
    /// The tab of the file or the terminal under the tabs was closed: back skips that place.
    pub tab_closed: bool,
    /// The command that each agent's terminal on its way gets at its prompt, for the user to run.
    pub commands: BTreeMap<AgentId, WaitingCommand>,
    pub picker: Option<Picker>,
    /// Another agent needs the user.
    pub banner: Option<Banner>,
    /// Counts the banners raised.
    pub banners: u32,
    /// The image shown over the whole screen.
    pub viewed_image: Option<Arc<Image>>,
    /// How many picks of images the page still reads, by the message that gets them.
    pub attaching: BTreeMap<MessageTo, u32>,
    pub servers: BTreeMap<MachineId, Server>,
    /// The servers that wait for the user.
    pub stops: BTreeMap<MachineId, NeedsUser>,
    pub loads: BTreeMap<MachineId, LoadView>,
    /// When the connection to a server that is away was lost.
    pub last_seen: BTreeMap<MachineId, SystemTime>,
    /// How many times each server's connection came.
    pub connections: BTreeMap<MachineId, u32>,
    pub key: KeyState,
    pub form: AddServerForm,
    /// The project the list keeps to.
    pub project: Option<ProjectKey>,
    /// The project whose page opened last.
    pub edited_project: Option<EditedProject>,
    /// The machine the list keeps to.
    pub machine: Option<MachineId>,
    /// The agent opened last, which its row shows.
    pub opened: Option<AgentId>,
    /// The agent whose page was open when the web view ended: it opens again once its server lists
    /// it, unless the user opens something first.
    pub reopening: Option<AgentId>,
    /// The server just added: its question opens by itself.
    pub added: Option<MachineId>,
    /// The server whose stop the app is settling: it records the host key the user confirmed, or
    /// forgets all the host keys.
    pub confirming: Option<MachineId>,
    /// Why the last host key was not recorded, or the host keys not forgotten.
    pub confirm_error: Option<String>,
    /// The MCP server the user removes, of this agent: its page closes once Claude Code no longer
    /// lists it.
    pub removing: Option<(AgentId, String)>,
    /// The card the blocks' screen brings into view.
    pub asked_block: Option<AskedBlock>,
    /// What the map opened last folds.
    pub map: Option<MapView>,
    /// Why the app cannot use its folder or read its servers file. It then saves nothing over them.
    pub problem: Option<String>,
}

impl PhoneState {
    /// The page reads images picked for the message.
    pub fn is_attaching(&self, to: MessageTo) -> bool {
        self.attaching.contains_key(&to)
    }

    pub fn attaching_started(&mut self, to: MessageTo) {
        let picks = self.attaching.entry(to).or_default();
        *picks = picks.saturating_add(1);
    }

    pub fn attaching_ended(&mut self, to: MessageTo) {
        if let Some(picks) = self.attaching.get_mut(&to) {
            *picks = picks.saturating_sub(1);
            if *picks == 0 {
                self.attaching.remove(&to);
            }
        }
    }

    /// The phone that reaches `servers`, and their machines in the shared state. Numbers start at
    /// 1, as the desktop's servers do.
    /// The phone selects an agent only when the user opens it. It shows no versions of Claude Code,
    /// does not dictate, and shows git only where `shown_git` says.
    pub fn with_servers(state: &mut AppState, servers: Vec<Server>) -> Self {
        state.ui.selection = SelectionRule::Explicit;
        state.ui.shown = Shown {
            git: GitShown::None,
            terminals: TerminalsShown::OnScreens,
            dictation: false,
            harnesses: false,
            files: false,
            changed_tabs: false,
            mcp: ShownServers::None,
        };
        // A phone is narrower than most code.
        state.prefs.file_view.wrap = true;
        state.prefs.terminal.place = Dock::Side;
        let mut phone = Self::default();
        for server in servers {
            phone.insert(state, server);
        }
        phone
    }

    fn insert(&mut self, state: &mut AppState, server: Server) -> Option<MachineId> {
        let last = self.servers.keys().next_back();
        let machine = last.map_or(1, |last| last.get().saturating_add(1));
        let machine =
            Some(MachineId::new(machine)).filter(|machine| *machine <= MachineId::LAST)?;
        state.machines.insert(machine, server.machine());
        self.servers.insert(machine, server);
        Some(machine)
    }

    pub fn open(&mut self, screen: Screen) {
        self.reopening = None;
        self.picker = None;
        self.viewed_image = None;
        if self.screens.last() != Some(&screen) && self.screens.len() < MAX_SCREENS {
            self.screens.push(screen);
        }
    }

    pub fn open_add_server(&mut self) {
        self.form = AddServerForm::default();
        self.open(Screen::AddServer);
    }

    /// Opens the agent's page, and selects the agent, which reads it.
    pub fn open_agent(&mut self, state: &mut AppState, agent: AgentId) {
        self.opened = Some(agent);
        self.open(Screen::Agent(agent));
        actions::select_agent(state, agent);
        self.follow_screens(state, agent);
    }

    /// The agent whose page is open, or about to open again.
    pub fn open_page(&self) -> Option<AgentId> {
        let open = self.screens.iter().find_map(|screen| match screen {
            Screen::Agent(agent) => Some(*agent),
            _ => None,
        });
        open.or(self.reopening)
    }

    /// Whether the page to open again can: `state` holds its agent.
    pub fn can_reopen(&self, state: &AppState) -> bool {
        self.reopening
            .is_some_and(|agent| state.agents.contains_key(&agent))
    }

    /// Opens the page to open again, unless a menu shows, which the user opened meanwhile.
    pub fn reopen(&mut self, state: &mut AppState) {
        if let Some(agent) = self.reopening.take()
            && !self.is_covered()
        {
            self.open_agent(state, agent);
        }
    }

    /// Shows `agent`'s tabs over the place they are opened from.
    pub fn open_tabs(&mut self, state: &mut AppState, agent: AgentId) {
        self.place(agent, Screen::Tabs(agent));
        self.follow_screens(state, agent);
    }

    /// Shows `agent`'s folder, whose listings the open files pane asks for. Leaving it goes to the
    /// chat.
    pub fn open_files(&mut self, state: &mut AppState, agent: AgentId) {
        self.place(agent, Screen::Files(agent));
        self.follow_screens(state, agent);
    }

    /// Opens the file at `path`, at `line` when a link names one.
    pub fn open_file(
        &mut self,
        state: &mut AppState,
        agent: AgentId,
        path: PathBuf,
        line: Option<u32>,
    ) {
        actions::open_file(state, agent, path, line);
        self.show_file(state, agent);
    }

    /// Shows the file of a tab. The file right under the tabs shows again as it was left.
    pub fn show_tab(&mut self, state: &mut AppState, agent: AgentId, path: PathBuf) {
        let shown = state.ui.file_view_in(agent, Dock::Side);
        let under = self
            .screens
            .ends_with(&[Screen::File(agent), Screen::Tabs(agent)]);
        if under && !self.tab_closed && shown.is_some_and(|view| view.path == path) {
            self.screens.pop();
        } else {
            actions::show_file(state, agent, path);
            self.show_file(state, agent);
        }
        self.follow_screens(state, agent);
    }

    /// Shows a terminal of `agent`'s. The one right under the tabs shows again as it was left.
    pub fn show_terminal(&mut self, state: &mut AppState, agent: AgentId, terminal: TerminalId) {
        let shown = state.ui.side_terminal.get(&agent);
        let under = self
            .screens
            .ends_with(&[Screen::Terminal(agent), Screen::Tabs(agent)]);
        if under && !self.tab_closed && shown == Some(&terminal) {
            self.screens.pop();
        } else {
            terminals::show(state, agent, terminal);
            self.place(agent, Screen::Terminal(agent));
        }
        self.follow_screens(state, agent);
    }

    /// Opens a new terminal of `agent`'s, with the server's default shell, and shows it.
    pub fn new_terminal(&mut self, state: &mut AppState, agent: AgentId) -> Vec<Outgoing> {
        let opening = state
            .agents
            .get(&agent)
            .is_some_and(|entry| entry.terminals.opening);
        let sent = if opening {
            Vec::new()
        } else {
            self.commands.remove(&agent);
            state.ui.side_terminal.remove(&agent);
            terminals::open(state, agent, None, Dock::Side)
        };
        self.place(agent, Screen::Terminal(agent));
        self.follow_screens(state, agent);
        sent
    }

    /// Opens a new terminal of `agent`'s with `command` at its prompt, or gives it to the one that
    /// opens already. The user runs it. A line end or another control character in it would act at
    /// once.
    pub fn new_terminal_with(
        &mut self,
        state: &mut AppState,
        agent: AgentId,
        command: &str,
    ) -> Vec<Outgoing> {
        let sent = self.new_terminal(state, agent);
        let characters = command.chars();
        let text = characters
            .filter(|character| !character.is_control())
            .collect();
        let others = state.agents.get(&agent).map_or_else(Vec::new, |entry| {
            let tabs = entry.terminals.tabs.iter();
            tabs.map(|tab| tab.terminal).collect()
        });
        self.commands.insert(agent, WaitingCommand { text, others });
        sent
    }

    /// Whether a command waits for `terminal`, whose screen asks for its first output.
    pub fn has_command_for(&self, state: &AppState, terminal: DockedTerminal) -> bool {
        let DockedTerminal { agent, terminal } = terminal;
        let new = state
            .agents
            .get(&agent)
            .is_some_and(|entry| entry.terminals.fresh.contains(&terminal));
        let waiting = self.commands.get(&agent);
        new && waiting.is_some_and(|waiting| !waiting.others.contains(&terminal))
    }

    /// Closes a terminal of `agent`'s, which ends its shell. From its own screen it goes back to
    /// the chat. From the tabs, back then skips that screen, as for a file.
    pub fn close_terminal(
        &mut self,
        state: &mut AppState,
        agent: AgentId,
        terminal: TerminalId,
    ) -> Vec<Outgoing> {
        let shown = state.ui.side_terminal.get(&agent) == Some(&terminal);
        let sent = terminals::close(state, agent, terminal);
        if self.screens.last() == Some(&Screen::Terminal(agent)) {
            self.back_to_chat(state, agent);
        } else if shown {
            self.tab_closed |= self.screens.contains(&Screen::Terminal(agent));
        }
        self.follow_screens(state, agent);
        sent
    }

    /// Opens `choice`, one of the files that may be the one named `name`, in the place of the list.
    pub fn pick_file(
        &mut self,
        state: &mut AppState,
        agent: AgentId,
        name: &Path,
        choice: PathBuf,
        line: Option<u32>,
    ) {
        actions::pick_file(state, agent, name, choice, line);
        self.show_file(state, agent);
    }

    /// As `pick_file`, for a file git ignores.
    pub fn pick_ignored_file(
        &mut self,
        state: &mut AppState,
        agent: AgentId,
        name: &Path,
        choice: PathBuf,
        line: Option<u32>,
    ) {
        actions::pick_ignored_file(state, agent, name, choice, line);
        self.show_file(state, agent);
    }

    /// Shows the file `agent`'s side dock shows.
    fn show_file(&mut self, state: &mut AppState, agent: AgentId) {
        self.place(agent, Screen::File(agent));
        self.follow_screens(state, agent);
    }

    /// Opens a file of the tree, a changed one on its diff, or opens or closes a folder.
    pub fn activate_row(&mut self, state: &mut AppState, agent: AgentId, row: &TreeRow) {
        let changes = state
            .agents
            .get(&agent)
            .is_some_and(|entry| entry.tree.shown_filter() == TreeFilter::Changed);
        if changes && row.kind == RowKind::File {
            file_tree::open_diff(state, agent, row);
        } else {
            file_tree::activate(state, agent, row);
        }
        if row.kind == RowKind::File {
            self.show_file(state, agent);
        }
    }

    /// Opens another file the agent changed, on its diff, in the place of the one shown.
    pub fn open_change(&mut self, state: &mut AppState, agent: AgentId, path: PathBuf) {
        self.open_file(state, agent, path, None);
        actions::set_view_mode(state, agent, ViewMode::Diff);
    }

    /// Closes a file's tab. Back from the tabs then skips the place that showed the file. That place
    /// stays until then: without it, the tabs would come in afresh while their card leaves.
    pub fn close_tab(&mut self, state: &mut AppState, agent: AgentId, path: &Path) {
        let shown = state.ui.file_view_in(agent, Dock::Side);
        if shown.is_some_and(|view| view.path == path) {
            self.tab_closed |= self.screens.contains(&Screen::File(agent));
        }
        actions::close_tab(state, agent, path);
        self.follow_screens(state, agent);
    }

    /// Closes every place over `agent`'s chat.
    pub fn back_to_chat(&mut self, state: &mut AppState, agent: AgentId) {
        let places = [
            Screen::Tabs(agent),
            Screen::Files(agent),
            Screen::File(agent),
            Screen::Terminal(agent),
            Screen::Blocks(agent),
            Screen::McpServers(agent),
            Screen::McpServer(agent),
            Screen::AgentMap(agent),
        ];
        self.screens
            .retain(|screen| !places.contains(screen) && !screen.is_subagent_of(agent));
        self.tab_closed = false;
        self.follow_screens(state, agent);
    }

    /// Shows a place of `agent`'s over its page. Each place shows once: one already there comes to
    /// the top, so that ten files do not take ten presses of back. A terminal and the files take
    /// each other's place: a terminal under a file would go on getting its output.
    pub(crate) fn place(&mut self, agent: AgentId, place: Screen) {
        if !self.screens.contains(&Screen::Agent(agent)) {
            return;
        }
        self.picker = None;
        self.viewed_image = None;
        let replaced: &[Screen] = match place {
            Screen::Files(_) => &[Screen::File(agent), Screen::Terminal(agent)],
            Screen::File(_) => &[Screen::Terminal(agent)],
            Screen::Terminal(_) => &[Screen::Files(agent), Screen::File(agent)],
            _ => &[],
        };
        let subagent = place.is_subagent_of(agent);
        self.screens.retain(|screen| {
            *screen != place
                && !replaced.contains(screen)
                && !(subagent && screen.is_subagent_of(agent))
        });
        self.screens.push(place);
        if place != Screen::Tabs(agent) {
            self.tab_closed = false;
        }
    }

    /// Has the daemons asked only for what a screen shows: the folders while the files are on top, and
    /// the text of the file while its place is among the screens. A PDF is not read: the phone does
    /// not show it. The agent's terminals are listed while its page is open, since every place of
    /// it counts them. The kept output of a terminal is asked for by its screen alone. The MCP
    /// servers that need a sign-in are tried while their list or one's page shows.
    pub(crate) fn follow_screens(&mut self, state: &mut AppState, agent: AgentId) {
        if self.screens.contains(&Screen::Agent(agent)) {
            state.ui.terminal_docks.insert((agent, Dock::Side));
        }
        let pane = if self.screens.last() == Some(&Screen::Files(agent)) {
            PaneState::Open
        } else {
            PaneState::Closed
        };
        file_tree::set_pane(state, agent, pane);
        let reads = state
            .ui
            .file_view_in(agent, Dock::Side)
            .is_some_and(|view| !is_pdf_name(&view.path.to_string_lossy()));
        state.ui.shown.files =
            reads && self.screens.contains(&Screen::File(agent)) && !self.tab_closed;
        self.follow_mcp(state, agent);
    }

    /// The menu, unless it is about an agent the state no longer holds.
    pub fn shown_picker(&self, state: &AppState) -> Option<Picker> {
        self.picker.filter(|picker| match picker {
            Picker::Model(agent)
            | Picker::Mode(agent)
            | Picker::Commands(agent)
            | Picker::Agent(agent)
            | Picker::AgentRow(agent)
            | Picker::AgentProject(agent)
            | Picker::NewProject(agent)
            | Picker::StopSession(agent)
            | Picker::CloseAgent(agent)
            | Picker::WorkingFolder(agent)
            | Picker::Rename(agent)
            | Picker::McpServer(agent) => state.agents.contains_key(agent),
            Picker::Terminal(shown) | Picker::TerminalName(shown) => state
                .agents
                .get(&shown.agent)
                .is_some_and(|entry| entry.terminals.tab(shown.terminal).is_some()),
            Picker::Subagent(agent, item) => {
                map_view::is_listed(state, *agent, *item) == Some(true)
            }
            Picker::NewAgent(_) => state.ui.pages.new_agent().is_some(),
            Picker::ProjectRule(project) | Picker::DeleteProject(project) => {
                projects::kept(state, *project).is_some()
            }
            Picker::Relocate(agent, _) => state.ui.pages.relocate(*agent).is_some(),
            Picker::ProfilesMachine | Picker::Profiles | Picker::ModelServer => {
                state.ui.pages.profiles().is_some()
            }
            Picker::CopyTarget => {
                matches!(state.ui.pages.profiles(), Some(ProfilesPage::Copy(_)))
            }
            Picker::ProfileProgram => {
                matches!(state.ui.pages.profiles(), Some(ProfilesPage::Add(_)))
            }
            Picker::RemoveProfile(machine, profile) => {
                profiles::profile(state, *machine, *profile).is_some()
            }
            Picker::RemoveModelServer(machine, server) => {
                model_servers::server(state, *machine, *server).is_some()
            }
            Picker::Project
            | Picker::Machine
            | Picker::Grouping
            | Picker::DictationLanguage
            | Picker::DictationDownload
            | Picker::DictationService
            | Picker::LockAfter => true,
        })
    }

    /// Whether the menu or an image covers the screens.
    pub fn is_covered(&self) -> bool {
        self.picker.is_some() || self.viewed_image.is_some()
    }

    /// The agent whose page `back` leaves, or a place over it. The shared state follows the screens
    /// of an agent, so it changes too.
    pub fn leaves_agent(&self) -> Option<AgentId> {
        match self.screens.last() {
            Some(
                Screen::Agent(agent)
                | Screen::Tabs(agent)
                | Screen::Files(agent)
                | Screen::File(agent)
                | Screen::Terminal(agent)
                | Screen::Blocks(agent)
                | Screen::McpServers(agent)
                | Screen::McpServer(agent)
                | Screen::AgentMap(agent)
                | Screen::Subagent(agent, _),
            ) if !self.is_covered() => Some(*agent),
            _ => None,
        }
    }

    /// Closes the image or the menu, else the top screen. The files, a file and a terminal close with
    /// the tabs they were opened from, and the MCP servers with the blocks: back goes to the chat.
    pub fn back(&mut self) {
        if self.viewed_image.take().is_some() || self.picker.take().is_some() {
            return;
        }
        match self.screens.pop() {
            Some(Screen::Machines) => self.added = None,
            Some(Screen::Stop(_)) => self.confirm_error = None,
            Some(Screen::Files(agent) | Screen::File(agent) | Screen::Terminal(agent)) => {
                self.screens.pop_if(|below| *below == Screen::Tabs(agent));
            }
            Some(Screen::Tabs(agent)) if self.tab_closed => {
                self.tab_closed = false;
                self.screens
                    .pop_if(|below| [Screen::File(agent), Screen::Terminal(agent)].contains(below));
            }
            Some(Screen::McpServers(agent)) => {
                self.screens.pop_if(|below| *below == Screen::Blocks(agent));
            }
            Some(
                Screen::NewAgent
                | Screen::NewAgentFolder
                | Screen::Relocate(_)
                | Screen::RelocateFolder(_)
                | Screen::AddServer
                | Screen::SshKey
                | Screen::Settings
                | Screen::Projects
                | Screen::Project
                | Screen::Profiles
                | Screen::Profile(..)
                | Screen::AddProfile
                | Screen::ProfileOrder
                | Screen::CopyProfiles
                | Screen::ModelServer(..)
                | Screen::AddModelServer
                | Screen::Agent(_)
                | Screen::Tabs(_)
                | Screen::Blocks(_)
                | Screen::McpServer(_)
                | Screen::AgentMap(_)
                | Screen::Subagent(..),
            )
            | None => {}
        }
    }

    /// As `back`, from a screen of `agent`'s. Leaving its page selects no agent.
    pub fn leave(&mut self, state: &mut AppState, agent: AgentId) {
        self.back();
        self.follow_screens(state, agent);
        if !self.screens.contains(&Screen::Agent(agent)) {
            actions::select_none(state);
        }
    }

    /// Adds the server the form names, and shows it among the machines. `save` keeps the servers.
    /// When the form or `save` refuses, the form says why, and nothing is added.
    pub fn add_server(
        &mut self,
        state: &mut AppState,
        save: impl FnOnce(Vec<Server>) -> Result<(), String>,
    ) -> Option<MachineId> {
        let added = self.form.check(self.servers.values()).and_then(|server| {
            let mut servers: Vec<Server> = self.servers.values().cloned().collect();
            servers.push(server.clone());
            save(servers).map_err(FormError::NotSaved)?;
            self.insert(state, server)
                .ok_or_else(|| FormError::NotSaved("The app has no room for more servers.".into()))
        });
        match added {
            Ok(machine) => {
                self.added = Some(machine);
                self.screens = vec![Screen::Machines];
                Some(machine)
            }
            Err(error) => {
                self.form.error = Some(error);
                None
            }
        }
    }

    /// The connection to `machine` stopped for the user. A server just added shows why at once.
    pub fn stopped(&mut self, machine: MachineId, needs: NeedsUser) {
        self.stops.insert(machine, needs);
        self.confirming.take_if(|confirming| *confirming == machine);
        if self.added.take_if(|added| *added == machine).is_some() {
            self.open(Screen::Stop(machine));
        }
    }

    /// The app tries `machine` again.
    pub fn resumed(&mut self, machine: MachineId) {
        self.stops.remove(&machine);
        self.confirming.take_if(|confirming| *confirming == machine);
        self.confirm_error = None;
        self.screens
            .retain(|screen| *screen != Screen::Stop(machine));
    }

    /// The user disconnected `machine`: nothing there waits for them.
    pub fn disconnected(&mut self, machine: MachineId, was_connected: bool) {
        self.resumed(machine);
        self.added.take_if(|added| *added == machine);
        if was_connected {
            self.last_seen.insert(machine, SystemTime::now());
        }
    }

    pub fn connected(&mut self, machine: MachineId) {
        self.last_seen.remove(&machine);
        self.added.take_if(|added| *added == machine);
        let count = self.connections.entry(machine).or_default();
        *count = count.wrapping_add(1);
    }

    /// The user confirmed a host key of `machine`, and the app recorded it.
    pub fn confirmed(&mut self, machine: MachineId, key: ConfirmedKey) {
        if let Some(server) = self.servers.get_mut(&machine) {
            server.confirmed = Some(key);
        }
    }

    pub fn not_confirmed(&mut self, machine: MachineId, error: String) {
        self.confirming.take_if(|confirming| *confirming == machine);
        self.confirm_error = Some(error);
    }

    /// The key the user confirmed for `machine`'s host, through this server or another of the
    /// same host.
    pub fn confirmed_key(&self, machine: MachineId) -> Option<&ConfirmedKey> {
        let server = self.servers.get(&machine)?;
        server.confirmed.as_ref().or_else(|| {
            let others = self.servers.values();
            others
                .filter(|other| other.same_host(server))
                .find_map(|other| other.confirmed.as_ref())
        })
    }

    /// The servers that wait for the user to forget all the host keys, with the damaged line each
    /// read.
    pub fn host_keys_damaged(&self) -> impl Iterator<Item = (MachineId, usize)> {
        self.stops
            .iter()
            .filter_map(|(machine, needs)| match needs {
                NeedsUser::KnownHostsDamaged { line } => Some((*machine, *line)),
                _ => None,
            })
    }

    /// Shows every agent again.
    pub fn show_all(&mut self, state: &mut AppState) {
        self.project = None;
        self.machine = None;
        FilterChoice::All.choose(state);
    }
}

#[cfg(test)]
mod tests {
    use cockpit_app::state::file_reread;
    use cockpit_client::ssh_key::PublicKey;
    use cockpit_protocol::{Method, Timestamp};

    use super::*;

    const KEY: &str =
        "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAID0o7o/Tsk9iPIMFMw13k/npUcF3TBbplGrfVSYSgQyW";

    fn server(name: &str) -> Server {
        Server {
            name: name.to_owned(),
            host: format!("{name}.example.org"),
            port: 22,
            user: "ops".to_owned(),
            remote_command: "/opt/yetack/bin/yetack".to_owned(),
            confirmed: None,
        }
    }

    fn filled_form(phone: &mut PhoneState) {
        phone.open_add_server();
        phone.form.address = "ops@lark.example.org".to_owned();
        phone.form.name = "lark".to_owned();
        phone.form.path = "/opt/yetack/bin/yetack".to_owned();
    }

    fn unknown_key() -> NeedsUser {
        NeedsUser::UnknownHostKey(PublicKey::from_openssh(KEY).unwrap())
    }

    #[test]
    fn an_agents_picks_are_read_until_the_last_one_ends() {
        let mut phone = PhoneState::default();
        let to = MessageTo::Agent(AgentId::new(1));

        phone.attaching_started(to);
        phone.attaching_started(to);
        phone.attaching_ended(to);
        let one_left = phone.is_attaching(to);
        phone.attaching_ended(to);

        assert!(one_left);
        assert!(!phone.is_attaching(to));
    }

    #[test]
    fn the_servers_are_machines_from_one_on() {
        let mut state = AppState::new();

        let phone = PhoneState::with_servers(&mut state, vec![server("atlas"), server("moth")]);

        let names: Vec<(u16, &str)> = state
            .machines
            .all()
            .map(|(machine, known)| (machine.get(), known.daemon.machine.as_str()))
            .collect();
        assert_eq!(names, [(1, "atlas"), (2, "moth")]);
        assert_eq!(phone.servers.len(), 2);
    }

    #[test]
    fn an_added_server_is_saved_then_shown_among_the_machines() {
        let mut state = AppState::new();
        let mut phone = PhoneState::with_servers(&mut state, vec![server("atlas")]);
        filled_form(&mut phone);
        let mut saved = Vec::new();

        let machine = phone.add_server(&mut state, |servers| {
            saved = servers;
            Ok(())
        });

        assert_eq!(machine, Some(MachineId::new(2)));
        assert_eq!(saved, [server("atlas"), server("lark")]);
        assert_eq!(phone.screens, [Screen::Machines]);
        assert_eq!(state.machines.len(), 2);
    }

    #[test]
    fn a_server_that_is_not_saved_is_not_added() {
        let mut state = AppState::new();
        let mut phone = PhoneState::default();
        filled_form(&mut phone);

        let machine = phone.add_server(&mut state, |_| Err("The disk is full.".to_owned()));

        assert_eq!(machine, None);
        assert_eq!(
            phone.form.error,
            Some(FormError::NotSaved("The disk is full.".to_owned()))
        );
        assert_eq!(phone.screens, [Screen::AddServer]);
        assert!(state.machines.is_empty());
    }

    #[test]
    fn a_wrong_form_is_not_saved() {
        let mut state = AppState::new();
        let mut phone = PhoneState::default();
        filled_form(&mut phone);
        phone.form.path = "yetack".to_owned();

        let machine = phone.add_server(&mut state, |_| panic!("nothing to save"));

        assert_eq!(machine, None);
        assert_eq!(phone.form.error, Some(FormError::Path));
    }

    #[test]
    fn a_server_just_added_asks_at_once_and_another_waits() {
        let mut state = AppState::new();
        let mut phone = PhoneState::with_servers(&mut state, vec![server("atlas")]);
        filled_form(&mut phone);
        let lark = phone.add_server(&mut state, |_| Ok(())).unwrap();

        phone.stopped(MachineId::new(1), NeedsUser::SignTimeout);
        assert_eq!(phone.screens, [Screen::Machines]);
        phone.stopped(lark, unknown_key());
        assert_eq!(phone.screens, [Screen::Machines, Screen::Stop(lark)]);

        phone.back();
        phone.stopped(lark, unknown_key());
        assert_eq!(phone.screens, [Screen::Machines], "it asks by itself once");
    }

    #[test]
    fn a_menu_about_an_agent_that_left_shows_no_more() {
        let (mut state, mut phone) = crate::demo::agents();
        let agent = state.agents.keys().copied().next().unwrap();
        phone.picker = Some(Picker::Model(agent));
        let open = phone.shown_picker(&state);

        state.agents.remove(&agent);

        assert_eq!(open, Some(Picker::Model(agent)));
        assert_eq!(phone.shown_picker(&state), None);
    }

    #[test]
    fn an_opened_agent_is_selected_and_read_and_nothing_else_is() {
        let (mut state, mut phone) = crate::demo::agents();
        let agent = state.agents.keys().copied().next().unwrap();
        state.ui.unread.insert(agent);
        state.fix_selection();
        let at_start = state.ui.selected;

        phone.open_agent(&mut state, agent);

        assert_eq!(at_start, None, "the phone selects no agent by itself");
        assert_eq!(state.ui.selected, Some(agent));
        assert!(!state.is_unread(agent));
        assert_eq!(phone.leaves_agent(), Some(agent));
    }

    #[test]
    fn a_confirmed_key_closes_its_question_once_the_app_tries_again() {
        let mut state = AppState::new();
        let mut phone = PhoneState::with_servers(&mut state, vec![server("atlas")]);
        let atlas = MachineId::new(1);
        phone.stopped(atlas, unknown_key());
        phone.open(Screen::Machines);
        phone.open(Screen::Stop(atlas));
        phone.confirming = Some(atlas);

        phone.not_confirmed(atlas, "The file cannot be written.".to_owned());
        assert_eq!(phone.confirming, None);
        assert_eq!(phone.screens, [Screen::Machines, Screen::Stop(atlas)]);

        phone.resumed(atlas);
        assert_eq!(phone.screens, [Screen::Machines]);
        assert!(phone.stops.is_empty());
        assert_eq!(phone.confirm_error, None);
    }

    /// A confirmation the link no longer waits for ends with the stop that replaces it, so its
    /// button does not stay busy.
    #[test]
    fn a_new_stop_ends_a_confirmation_under_way() {
        let mut state = AppState::new();
        let mut phone = PhoneState::with_servers(&mut state, vec![server("atlas"), server("moth")]);
        let (atlas, moth) = (MachineId::new(1), MachineId::new(2));
        phone.stopped(atlas, unknown_key());
        phone.confirming = Some(atlas);

        phone.stopped(moth, NeedsUser::SignTimeout);
        assert_eq!(phone.confirming, Some(atlas), "another server's stop");
        phone.stopped(atlas, NeedsUser::SignTimeout);

        assert_eq!(phone.confirming, None);
    }

    #[test]
    fn the_servers_that_wait_for_the_host_keys_are_listed_with_the_line() {
        let mut state = AppState::new();
        let servers = vec![server("atlas"), server("moth"), server("heron")];
        let mut phone = PhoneState::with_servers(&mut state, servers);
        let (atlas, moth, heron) = (MachineId::new(1), MachineId::new(2), MachineId::new(3));
        phone.stopped(atlas, NeedsUser::KnownHostsDamaged { line: 3 });
        phone.stopped(moth, unknown_key());
        phone.stopped(heron, NeedsUser::KnownHostsDamaged { line: 3 });

        let damaged: Vec<_> = phone.host_keys_damaged().collect();

        assert_eq!(damaged, [(atlas, 3), (heron, 3)]);
    }

    #[test]
    fn two_servers_of_a_host_share_its_confirmed_key() {
        let mut state = AppState::new();
        let mut other_user = server("atlas");
        other_user.name = "atlas as root".to_owned();
        other_user.host = other_user.host.to_uppercase();
        let servers = vec![server("atlas"), other_user, server("moth")];
        let mut phone = PhoneState::with_servers(&mut state, servers);
        let key = ConfirmedKey {
            fingerprint: "SHA256:aTlAs".to_owned(),
            at: Timestamp::from_unix_millis(1_000),
        };

        phone.confirmed(MachineId::new(1), key.clone());

        assert_eq!(phone.confirmed_key(MachineId::new(2)), Some(&key));
        assert_eq!(phone.confirmed_key(MachineId::new(3)), None);
    }

    #[test]
    fn back_closes_the_menu_then_one_screen_at_a_time() {
        let mut phone = PhoneState::default();
        phone.open(Screen::Machines);
        phone.open_add_server();
        phone.picker = Some(Picker::Machine);

        phone.back();
        assert_eq!(phone.screens, [Screen::Machines, Screen::AddServer]);
        phone.back();
        assert_eq!(phone.screens, [Screen::Machines]);
        phone.back();
        phone.back();
        assert!(phone.screens.is_empty());
    }

    #[test]
    fn a_page_to_open_again_gives_way_to_what_the_user_opens() {
        let (mut state, phone) = crate::demo::agents();
        let agent = *state.agents.keys().next().unwrap();
        let mut starting = phone;
        starting.reopening = Some(agent);
        assert!(starting.can_reopen(&state));
        assert_eq!(starting.open_page(), Some(agent), "it is kept meanwhile");

        let mut on_a_screen = starting.clone();
        on_a_screen.open(Screen::Machines);
        assert!(!on_a_screen.can_reopen(&state));
        assert_eq!(on_a_screen.open_page(), None);

        let mut in_a_menu = starting;
        in_a_menu.picker = Some(Picker::Machine);
        in_a_menu.reopen(&mut state);
        assert!(in_a_menu.screens.is_empty());
        assert!(!in_a_menu.can_reopen(&state));
    }

    #[test]
    fn back_closes_an_image_before_it_leaves_the_agents_page() {
        use cockpit_protocol::{Base64, ImageMediaType};

        let agent = AgentId::new(1);
        let mut phone = PhoneState::default();
        phone.open(Screen::Agent(agent));
        phone.viewed_image = Some(Arc::new(Image {
            media_type: ImageMediaType::Png,
            data: Base64::encode(b"shot"),
        }));

        assert_eq!(phone.leaves_agent(), None);
        phone.back();

        assert_eq!(phone.viewed_image, None);
        assert_eq!(phone.screens, [Screen::Agent(agent)]);
        assert_eq!(phone.leaves_agent(), Some(agent));
    }

    /// An agent of the demo with its page open.
    fn on_a_page() -> (AppState, PhoneState, AgentId) {
        let (mut state, mut phone) = crate::demo::agents();
        let agent = state.agents.keys().copied().next().unwrap();
        phone.open_agent(&mut state, agent);
        (state, phone, agent)
    }

    fn back(state: &mut AppState, phone: &mut PhoneState) {
        match phone.leaves_agent() {
            Some(agent) => phone.leave(state, agent),
            None => phone.back(),
        }
    }

    #[test]
    fn a_file_goes_back_to_the_chat_or_to_the_files_it_was_opened_from() {
        let (mut state, mut phone, agent) = on_a_page();
        let chat = Screen::Agent(agent);
        let file = |phone: &mut PhoneState, state: &mut AppState| {
            phone.open_file(state, agent, "src/lexer.rs".into(), Some(17));
        };

        file(&mut phone, &mut state);
        back(&mut state, &mut phone);
        assert_eq!(phone.screens, [chat], "from the chat");

        phone.open_tabs(&mut state, agent);
        file(&mut phone, &mut state);
        back(&mut state, &mut phone);
        assert_eq!(phone.screens, [chat], "from the tabs too");

        phone.open_files(&mut state, agent);
        file(&mut phone, &mut state);
        back(&mut state, &mut phone);
        assert_eq!(phone.screens.last(), Some(&Screen::Files(agent)));
        back(&mut state, &mut phone);
        assert_eq!(phone.screens, [chat], "the files go back to the chat");
    }

    #[test]
    fn each_place_shows_once_over_the_chat() {
        let (mut state, mut phone, agent) = on_a_page();
        let places = |phone: &PhoneState| phone.screens[1..].to_vec();
        let (tabs, files, file) = (
            Screen::Tabs(agent),
            Screen::Files(agent),
            Screen::File(agent),
        );

        phone.open_files(&mut state, agent);
        phone.open_file(&mut state, agent, "src/lexer.rs".into(), None);
        phone.open_tabs(&mut state, agent);
        assert_eq!(places(&phone), [files, file, tabs]);
        assert!(phone.screens.len() <= MAX_SCREENS);
        phone.show_tab(&mut state, agent, "src/error.rs".into());
        assert_eq!(places(&phone), [files, tabs, file]);
        phone.open_tabs(&mut state, agent);
        assert_eq!(places(&phone), [files, file, tabs]);
        phone.open_files(&mut state, agent);
        assert_eq!(places(&phone), [tabs, files]);
    }

    #[test]
    fn the_folders_are_listed_only_while_the_files_are_on_top() {
        let (mut state, mut phone, agent) = on_a_page();
        let listed = |state: &AppState| file_tree::pane_open(state, agent);

        phone.open_files(&mut state, agent);
        assert!(listed(&state));
        phone.open_file(&mut state, agent, "src/lexer.rs".into(), None);
        assert!(!listed(&state), "the file covers them");
        back(&mut state, &mut phone);
        assert!(listed(&state), "back shows them again");
        back(&mut state, &mut phone);
        assert!(!listed(&state));
        assert_eq!(state.ui.selected, Some(agent));

        phone.open_files(&mut state, agent);
        phone.open_tabs(&mut state, agent);
        assert!(!listed(&state), "the tabs cover them");
        back(&mut state, &mut phone);
        assert!(listed(&state));
        phone.open_tabs(&mut state, agent);
        phone.back_to_chat(&mut state, agent);
        assert!(!listed(&state));
        assert_eq!(phone.screens, [Screen::Agent(agent)]);
        back(&mut state, &mut phone);
        assert_eq!(state.ui.selected, None);
    }

    /// How many files the phone asks the daemon to read now.
    fn reads(state: &mut AppState) -> usize {
        let asked = cockpit_app::state::needed_requests(state);
        let reads = asked
            .iter()
            .filter(|outgoing| outgoing.request.method() == Method::AgentReadFile);
        reads.count()
    }

    #[test]
    fn a_file_is_read_only_while_its_screen_is_open() {
        let (mut state, mut phone, agent) = on_a_page();
        phone.open_file(&mut state, agent, "src/lexer.rs".into(), None);
        crate::demo::settle(&mut state);
        let read = state.agents[&agent].files.len();

        back(&mut state, &mut phone);
        file_reread::reread(&mut state, agent);
        let in_the_chat = reads(&mut state);
        back(&mut state, &mut phone);
        phone.open_agent(&mut state, agent);
        let page_opened_again = reads(&mut state);
        phone.show_tab(&mut state, agent, "src/lexer.rs".into());
        let shown_again = reads(&mut state);

        assert_eq!(read, 1);
        assert_eq!((in_the_chat, page_opened_again), (0, 0));
        assert_eq!(shown_again, 1, "what changed meanwhile is read once");
    }

    #[test]
    fn closing_the_shown_files_tab_reads_no_other_file() {
        let (mut state, mut phone, agent) = on_a_page();
        crate::demo::settle(&mut state);
        phone.open_file(&mut state, agent, "src/error.rs".into(), None);
        phone.open_file(&mut state, agent, "src/lexer.rs".into(), None);
        crate::demo::settle(&mut state);
        phone.open_tabs(&mut state, agent);

        phone.close_tab(&mut state, agent, Path::new("src/lexer.rs"));
        let closed = reads(&mut state);
        back(&mut state, &mut phone);
        let in_the_chat = reads(&mut state);
        let next = state.ui.file_view_in(agent, Dock::Side).unwrap();
        let next = next.path.clone();
        phone.show_tab(&mut state, agent, next);

        assert_eq!(phone.screens, [Screen::Agent(agent), Screen::File(agent)]);
        assert_eq!((closed, in_the_chat), (0, 0));
        assert_eq!(reads(&mut state), 1);
    }

    #[test]
    fn a_pdf_is_never_read() {
        let (mut state, mut phone, agent) = on_a_page();

        phone.open_file(&mut state, agent, "docs/grammar.PDF".into(), None);
        let pdf = reads(&mut state);
        phone.open_file(&mut state, agent, "docs/grammar.md".into(), None);

        assert_eq!((pdf, reads(&mut state)), (0, 1));
    }

    #[test]
    fn the_file_right_under_the_tabs_comes_back_as_it_was() {
        let (mut state, mut phone, agent) = on_a_page();
        phone.open_files(&mut state, agent);
        phone.open_file(&mut state, agent, "src/lexer.rs".into(), Some(17));
        phone.open_tabs(&mut state, agent);

        phone.show_tab(&mut state, agent, "src/lexer.rs".into());

        let places = [Screen::Files(agent), Screen::File(agent)];
        assert_eq!(phone.screens[1..], places, "back goes on from the file");
    }

    #[test]
    fn back_skips_a_file_whose_tab_was_closed() {
        let (mut state, mut phone, agent) = on_a_page();
        phone.open_file(&mut state, agent, "README.md".into(), None);
        phone.open_file(&mut state, agent, "src/lexer.rs".into(), None);
        phone.open_tabs(&mut state, agent);

        phone.close_tab(&mut state, agent, Path::new("README.md"));
        let mut other = phone.clone();
        other.back();
        phone.close_tab(&mut state, agent, Path::new("src/lexer.rs"));
        let mut opened = phone.clone();
        opened.show_tab(&mut state, agent, "src/error.rs".into());
        opened.back();
        phone.back();

        let (chat, file) = (Screen::Agent(agent), Screen::File(agent));
        assert_eq!(other.screens, [chat, file], "the shown file stays");
        assert_eq!(phone.screens, [chat]);
        assert_eq!(opened.screens, [chat], "another file is no closed one");
        assert!(!opened.tab_closed);
    }

    /// The agent's two terminals, as the demo's daemon lists them.
    fn two_terminals(state: &mut AppState, agent: AgentId) -> [TerminalId; 2] {
        crate::demo::settle(state);
        let tabs = &state.agents[&agent].terminals.tabs;
        [tabs[0].terminal, tabs[1].terminal]
    }

    #[test]
    fn a_terminal_goes_back_to_the_chat_and_keeps_running() {
        let (mut state, mut phone, agent) = on_a_page();
        let [first, _] = two_terminals(&mut state, agent);
        let chat = Screen::Agent(agent);

        phone.open_files(&mut state, agent);
        phone.open_file(&mut state, agent, "src/lexer.rs".into(), None);
        phone.open_tabs(&mut state, agent);
        phone.show_terminal(&mut state, agent, first);
        let opened = phone.screens.clone();
        back(&mut state, &mut phone);

        assert_eq!(opened, [chat, Screen::Tabs(agent), Screen::Terminal(agent)]);
        assert_eq!(phone.screens, [chat]);
        assert_eq!(state.agents[&agent].terminals.tabs.len(), 2);
    }

    /// A terminal under a file would go on getting its output.
    #[test]
    fn a_file_opened_from_the_tabs_takes_the_terminals_place() {
        let (mut state, mut phone, agent) = on_a_page();
        let [first, second] = two_terminals(&mut state, agent);
        phone.show_terminal(&mut state, agent, first);

        phone.open_tabs(&mut state, agent);
        let mut same = (state.clone(), phone.clone());
        same.1.show_terminal(&mut same.0, agent, first);
        let mut other = (state.clone(), phone.clone());
        other.1.show_terminal(&mut other.0, agent, second);
        phone.open_file(&mut state, agent, "src/lexer.rs".into(), None);

        let [tabs, terminal] = [Screen::Tabs(agent), Screen::Terminal(agent)];
        assert_eq!(same.1.screens[1..], [terminal], "as it was left");
        assert_eq!(other.1.screens[1..], [tabs, terminal]);
        assert_eq!(phone.screens[1..], [tabs, Screen::File(agent)]);
        assert_eq!(state.ui.side_terminal.get(&agent), None);
    }

    #[test]
    fn a_closed_terminal_leaves_its_screen_or_is_skipped_by_back() {
        let (mut state, mut phone, agent) = on_a_page();
        let [first, second] = two_terminals(&mut state, agent);
        phone.show_terminal(&mut state, agent, first);

        let sent = phone.close_terminal(&mut state, agent, first);
        let from_its_screen = phone.screens.clone();
        phone.show_terminal(&mut state, agent, second);
        phone.open_tabs(&mut state, agent);
        phone.close_terminal(&mut state, agent, second);
        let from_the_tabs = phone.screens.clone();
        back(&mut state, &mut phone);

        assert_eq!(sent.len(), 1);
        assert_eq!(sent[0].request.method(), Method::TerminalClose);
        assert_eq!(from_its_screen, [Screen::Agent(agent)]);
        assert_eq!(from_the_tabs.len(), 3, "the tabs stay as they are");
        assert_eq!(phone.screens, [Screen::Agent(agent)]);
        let after = methods(&mut state);
        assert_eq!(after, [], "the phone opens no terminal by itself");
    }

    fn methods(state: &mut AppState) -> Vec<Method> {
        let asked = cockpit_app::state::needed_requests(state);
        let asked = asked.iter().map(|outgoing| outgoing.request.method());
        asked.collect()
    }

    /// Every place of an agent counts its terminals, and no other agent's are listed.
    #[test]
    fn an_agents_terminals_are_listed_once_while_its_page_is_open() {
        let (mut state, mut phone) = crate::demo::agents();
        let agent = crate::demo::first_agent();
        let lists = |state: &mut AppState| {
            let asked = methods(state);
            let lists = asked.iter().filter(|method| {
                matches!(method, Method::AgentTerminals | Method::MachineTerminals)
            });
            lists.count()
        };

        let on_the_list = lists(&mut state);
        phone.open_agent(&mut state, agent);
        let on_its_page = lists(&mut state);
        terminals::listed(&mut state, agent, Some(Vec::new()), Vec::new());
        phone.open_tabs(&mut state, agent);
        phone.new_terminal(&mut state, agent);

        assert_eq!((on_the_list, on_its_page, lists(&mut state)), (0, 1, 0));
    }

    /// The next terminal of `agent`'s, whose shell runs.
    fn started(state: &mut AppState, agent: AgentId, number: u32) -> DockedTerminal {
        let terminal = MachineId::of(agent).app_terminal(TerminalId::new(number));
        terminals::opened(state, agent, Some(terminal));
        DockedTerminal { agent, terminal }
    }

    #[test]
    fn a_command_waits_for_its_own_terminal_wherever_the_user_goes_meanwhile() {
        let (mut state, mut phone, agent) = on_a_page();
        let [first, _] = two_terminals(&mut state, agent);

        let sent = phone.new_terminal_with(&mut state, agent, "claude auth login\r\n");
        phone.open_tabs(&mut state, agent);
        phone.show_terminal(&mut state, agent, first);
        back(&mut state, &mut phone);
        let opened = started(&mut state, agent, 7);
        phone.show_terminal(&mut state, agent, opened.terminal);

        assert_eq!(sent.len(), 1);
        assert_eq!(phone.commands[&agent].text, "claude auth login");
        assert!(phone.has_command_for(&state, opened));
        let other = DockedTerminal {
            agent,
            terminal: first,
        };
        assert!(!phone.has_command_for(&state, other));
    }

    #[test]
    fn a_command_asked_while_a_terminal_opens_goes_to_it_and_not_to_the_next_one() {
        let (mut state, mut phone, agent) = on_a_page();
        two_terminals(&mut state, agent);

        phone.new_terminal(&mut state, agent);
        let sent = phone.new_terminal_with(&mut state, agent, "claude auth login");
        let opened = started(&mut state, agent, 7);
        let waits = phone.has_command_for(&state, opened);
        phone.new_terminal(&mut state, agent);
        let next = started(&mut state, agent, 8);

        assert!(sent.is_empty(), "the one on its way takes it");
        assert!(waits);
        assert!(!phone.has_command_for(&state, next));
    }

    #[test]
    fn a_second_card_closed_leaves_the_first_ones_place_closed() {
        let (mut state, mut phone, agent) = on_a_page();
        let [terminal, _] = two_terminals(&mut state, agent);
        phone.open_file(&mut state, agent, "src/lexer.rs".into(), None);
        phone.show_terminal(&mut state, agent, terminal);
        phone.open_tabs(&mut state, agent);

        phone.close_terminal(&mut state, agent, terminal);
        phone.close_tab(&mut state, agent, Path::new("src/lexer.rs"));
        back(&mut state, &mut phone);

        assert_eq!(phone.screens, [Screen::Agent(agent)]);
    }

    #[test]
    fn a_menu_about_a_closed_terminal_shows_no_more() {
        let (mut state, mut phone, agent) = on_a_page();
        let [terminal, _] = two_terminals(&mut state, agent);
        let picker = Picker::Terminal(DockedTerminal { agent, terminal });
        phone.picker = Some(picker);
        let open = phone.shown_picker(&state);

        terminals::close(&mut state, agent, terminal);

        assert_eq!((open, phone.shown_picker(&state)), (Some(picker), None));
    }

    #[test]
    fn each_grouping_reads_back() {
        let mut state = AppState::new();
        for &grouping in Grouping::VARIANTS {
            grouping.apply(&mut state);

            assert_eq!(Grouping::of(&state), grouping);
        }
    }
}
