//! What the phone has beside the shared state: its servers, its key, its screens and the filters
//! of its agents list.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::SystemTime;

use cockpit_app::machine::MachineId;
use cockpit_app::prefs::{GroupBy, PaneState, ProjectSplit};
use cockpit_app::state::docks::Dock;
use cockpit_app::state::file_tree::{self, RowKind, TreeFilter, TreeRow};
use cockpit_app::state::machine_load::LoadView;
use cockpit_app::state::projects::ProjectKey;
use cockpit_app::state::{
    AppState, SelectionRule, Shown, ShownServers, ViewMode, actions, grouping,
};
use cockpit_protocol::{AgentId, Image, is_pdf_name};
use strum::VariantArray;

use crate::add_server_form::{AddServerForm, FormError};
use crate::agents_view::FilterChoice;
use crate::blocks_places::AskedBlock;
use crate::key::PhoneKey;
use crate::needs_user::NeedsUser;
use crate::server::{ConfirmedKey, Server};

/// The most screens over the agents list: an agent's page, with its tabs, its files and a file, or
/// with its blocks, its MCP servers and one of them, each once. The other screens' own links stack
/// fewer.
pub const MAX_SCREENS: usize = 4;

/// A screen over the agents list, which is always at the bottom.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Screen {
    Machines,
    AddServer,
    SshKey,
    /// What a server waits for the user to settle.
    Stop(MachineId),
    Agent(AgentId),
    /// The agent's chat and its open files, as cards.
    Tabs(AgentId),
    /// The agent's folder as a tree.
    Files(AgentId),
    /// The file the agent's file view shows.
    File(AgentId),
    /// The agent's tasks, running work and messages, as cards.
    Blocks(AgentId),
    McpServers(AgentId),
    /// The page of the MCP server that the shared state shows.
    McpServer(AgentId),
}

/// A menu that slides up from the bottom.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Picker {
    Project,
    Machine,
    Grouping,
    /// The agent's model and effort.
    Model(AgentId),
    /// The agent's permission mode.
    Mode(AgentId),
    /// The slash button's menu: actions on the conversation, then the agent's commands.
    Commands(AgentId),
    /// The menu of the agent's page: what it shows beside the chat, and actions on the agent.
    Agent(AgentId),
    /// The field of the agent's title.
    Rename(AgentId),
    /// The actions on the MCP server whose page shows.
    McpServer(AgentId),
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
    /// The tab of the file under the tabs was closed: back skips the file.
    pub file_closed: bool,
    pub picker: Option<Picker>,
    /// The image shown over the whole screen.
    pub viewed_image: Option<Arc<Image>>,
    /// How many picks of images the page still reads, by the agent whose message gets them.
    pub attaching: BTreeMap<AgentId, u32>,
    pub servers: BTreeMap<MachineId, Server>,
    /// The servers that wait for the user.
    pub stops: BTreeMap<MachineId, NeedsUser>,
    pub loads: BTreeMap<MachineId, LoadView>,
    /// When the connection to a server that is away was lost.
    pub last_seen: BTreeMap<MachineId, SystemTime>,
    pub key: KeyState,
    pub form: AddServerForm,
    /// The project the list keeps to.
    pub project: Option<ProjectKey>,
    /// The machine the list keeps to.
    pub machine: Option<MachineId>,
    /// The agent opened last, which its row shows.
    pub opened: Option<AgentId>,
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
    /// Why the app cannot use its folder or read its servers file. It then saves nothing over them.
    pub problem: Option<String>,
}

impl PhoneState {
    /// The page reads images picked for `agent`'s message.
    pub fn is_attaching(&self, agent: AgentId) -> bool {
        self.attaching.contains_key(&agent)
    }

    pub fn attaching_started(&mut self, agent: AgentId) {
        let picks = self.attaching.entry(agent).or_default();
        *picks = picks.saturating_add(1);
    }

    pub fn attaching_ended(&mut self, agent: AgentId) {
        if let Some(picks) = self.attaching.get_mut(&agent) {
            *picks = picks.saturating_sub(1);
            if *picks == 0 {
                self.attaching.remove(&agent);
            }
        }
    }

    /// The phone that reaches `servers`, and their machines in the shared state. Numbers start at
    /// 1, as the desktop's servers do.
    /// The phone selects an agent only when the user opens it. It shows no git, no terminals
    /// and no versions of Claude Code, and does not dictate.
    pub fn with_servers(state: &mut AppState, servers: Vec<Server>) -> Self {
        state.ui.selection = SelectionRule::Explicit;
        state.ui.shown = Shown {
            git: false,
            terminals: false,
            dictation: false,
            harnesses: false,
            files: false,
            mcp: ShownServers::None,
        };
        // A phone is narrower than most code.
        state.prefs.file_view.wrap = true;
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
    }

    /// Shows `agent`'s tabs over the place they are opened from.
    pub fn open_tabs(&mut self, state: &mut AppState, agent: AgentId) {
        self.place(agent, Screen::Tabs(agent));
        self.follow_screens(state, agent);
    }

    /// Shows `agent`'s folder, whose listings the open files pane asks for. Leaving it goes to the
    /// chat.
    pub fn open_files(&mut self, state: &mut AppState, agent: AgentId) {
        self.screens.retain(|screen| *screen != Screen::File(agent));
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
        if under && !self.file_closed && shown.is_some_and(|view| view.path == path) {
            self.screens.pop();
        } else {
            actions::show_file(state, agent, path);
            self.show_file(state, agent);
        }
        self.follow_screens(state, agent);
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
            self.file_closed = self.screens.contains(&Screen::File(agent));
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
            Screen::Blocks(agent),
            Screen::McpServers(agent),
            Screen::McpServer(agent),
        ];
        self.screens.retain(|screen| !places.contains(screen));
        self.file_closed = false;
        self.follow_screens(state, agent);
    }

    /// Shows a place of `agent`'s over its page. Each place shows once: one already there comes to
    /// the top, so that ten files do not take ten presses of back.
    pub(crate) fn place(&mut self, agent: AgentId, place: Screen) {
        if !self.screens.contains(&Screen::Agent(agent)) {
            return;
        }
        self.picker = None;
        self.viewed_image = None;
        self.screens.retain(|screen| *screen != place);
        self.screens.push(place);
        if place != Screen::Tabs(agent) {
            self.file_closed = false;
        }
    }

    /// Has the daemons asked only for what a screen shows: the folders while the files are on top, and
    /// the text of the file while its place is among the screens. A PDF is not read: the phone does
    /// not show it. The MCP servers that need a sign-in are tried while their list or one's page
    /// shows.
    pub(crate) fn follow_screens(&self, state: &mut AppState, agent: AgentId) {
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
            reads && self.screens.contains(&Screen::File(agent)) && !self.file_closed;
        self.follow_mcp(state, agent);
    }

    /// The menu, unless it is about an agent the state no longer holds.
    pub fn shown_picker(&self, state: &AppState) -> Option<Picker> {
        self.picker.filter(|picker| match picker {
            Picker::Model(agent)
            | Picker::Mode(agent)
            | Picker::Commands(agent)
            | Picker::Agent(agent)
            | Picker::Rename(agent)
            | Picker::McpServer(agent) => state.agents.contains_key(agent),
            Picker::Project | Picker::Machine | Picker::Grouping => true,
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
                | Screen::Blocks(agent)
                | Screen::McpServers(agent)
                | Screen::McpServer(agent),
            ) if !self.is_covered() => Some(*agent),
            _ => None,
        }
    }

    /// Closes the image or the menu, else the top screen. The files and a file close with the tabs
    /// they were opened from, and the MCP servers with the blocks: back goes to the chat.
    pub fn back(&mut self) {
        if self.viewed_image.take().is_some() || self.picker.take().is_some() {
            return;
        }
        match self.screens.pop() {
            Some(Screen::Machines) => self.added = None,
            Some(Screen::Stop(_)) => self.confirm_error = None,
            Some(Screen::Files(agent) | Screen::File(agent)) => {
                self.screens.pop_if(|below| *below == Screen::Tabs(agent));
            }
            Some(Screen::Tabs(agent)) if self.file_closed => {
                self.file_closed = false;
                self.screens.pop_if(|below| *below == Screen::File(agent));
            }
            Some(Screen::McpServers(agent)) => {
                self.screens.pop_if(|below| *below == Screen::Blocks(agent));
            }
            Some(
                Screen::AddServer
                | Screen::SshKey
                | Screen::Agent(_)
                | Screen::Tabs(_)
                | Screen::Blocks(_)
                | Screen::McpServer(_),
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

    pub fn connected(&mut self, machine: MachineId) {
        self.last_seen.remove(&machine);
        self.added.take_if(|added| *added == machine);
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
        let agent = AgentId::new(1);

        phone.attaching_started(agent);
        phone.attaching_started(agent);
        phone.attaching_ended(agent);
        let one_left = phone.is_attaching(agent);
        phone.attaching_ended(agent);

        assert!(one_left);
        assert!(!phone.is_attaching(agent));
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
        assert_eq!(phone.screens.len(), MAX_SCREENS);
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
        assert!(!opened.file_closed);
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
