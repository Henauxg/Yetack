//! The model servers of a machine: the ones its daemon starts for the agents of the profiles that
//! pick one. The Profiles page lists them, and an agent's chat says when its messages wait for
//! one.

use std::collections::{BTreeMap, VecDeque};
use std::sync::Arc;
use std::time::{Duration, SystemTime};

use cockpit_protocol::{
    AgentId, AgentStatus, AgentSummary, ClaudeCommandLine, DEFAULT_IDLE_MINUTES, HarnessKind,
    ModelFailure, ModelServer, ModelServerChangeParams, ModelServerChoice, ModelServerId,
    ModelServerLogin, ModelServerParams, ModelServerSettings, ModelServerState, ModelServerStatus,
    ModelWait, Profile, ProfileChangeParams, ProfileId, PromptId, QueuedPromptParams, ReadyAddress,
    Request, ResponseBody, StartedBy, Timestamp, WaitingPrompt, WaitingState,
};

use super::app_state::{AgentEntry, AppState, MachineState};
use super::drafts::{Draft, Drafts};
use super::pages::Page;
use super::profiles::{self, AddProfileForm, ProfilesPage, ProfilesView};
use super::requests::{Outgoing, Purpose};
use super::send_later::{self, Pending};
use super::sending;
use super::waiting_messages::QueuedFor;
use crate::format;
use crate::machine::MachineId;

/// The times without use the page offers. `None` is never.
pub const IDLE_CHOICES: [Option<u32>; 5] = [Some(5), Some(15), Some(30), Some(60), None];
pub const ANOTHER_COMPUTER_NOTE: &str = "This address is on another computer. Yetack only asks it whether the model is ready. Your messages go to the address in the program's own settings: use a tunnel or https there, since anyone on the network can read plain http.";
pub const START_HINT: &str = "Runs on this machine as you, without a shell. It may end once the server runs, or stay with it.";
pub const ADDRESS_HINT: &str =
    "Yetack sends a message once this address answers 200. It sends no message and no key there.";
pub const STOP_HINT: &str = "Optional. Without one, Yetack ends what the start command started. A server on another machine needs one.";
const PICKER_HINT: &str =
    "Yetack starts it for the first message, and stops it when no agent uses it.";
const CLAUDE_ADDRESS_HINT: &str = "Claude Code finds the model by ANTHROPIC_BASE_URL, under \"env\" in this profile's settings.json.";
const OTHER_ADDRESS_HINT: &str = "The program finds the model by its own settings.";
pub const SERVERS_HELP: &str = "A model server serves a model on this machine, or on another one through a tunnel, such as llama.cpp. Yetack starts it for the first message of an agent whose profile picks it, and stops it when no agent uses it.";
pub const SWITCH_LABEL: &str = "Use a custom model server";
/// What the button of the list says until a server is picked.
pub const PICK_LABEL: &str = "Pick a server";
pub const ADD_LABEL: &str = "Add a server…";
pub const IDLE_LABEL: &str = "Stop after this long without use";
/// What the empty fields of a new server show.
pub const NAME_EXAMPLE: &str = "Coder Large";
pub const START_EXAMPLE: &str = "/home/me/models/coder.sh start";
pub const ADDRESS_EXAMPLE: &str = "http://127.0.0.1:8080/health";
pub const STOP_EXAMPLE: &str = "/home/me/models/coder.sh stop";
const SWITCH_OFF_NOTE: &str = "Off: its agents use the program's own models.";
const SWITCH_ON_NOTE: &str = "On: its agents use the model of this server.";
pub const LOGIN_LABEL: &str = "Send this profile's Claude login to the model server";
/// What the box does, when it is off and on, and who needs it.
pub const LOGIN_OFF_NOTE: &str = "Off: the server gets a made-up token, and your Claude login stays on this machine. Right for a model you run yourself.";
pub const LOGIN_ON_NOTE: &str = "On: the server gets your real Claude login with every message, and could use your account. Turn it on only for a proxy you trust that passes the messages on to Anthropic with your subscription.";
pub const LOGIN_HELP: &str = "Claude Code sends the login of its folder to whatever server its settings name. A model you run yourself needs no login, so Yetack sends a made-up one. A token or a key in the profile's own settings.json goes in its place.";

/// What a list says of an agent whose server refused the made-up token.
pub const REFUSED_LINE: &str = "Its model server refused the sign-in";

const UNSURE_TAKE_BACK: &str = "The connection dropped as the message came back. It may still wait too: check before you send it again.";

/// What the app knows of a machine's servers.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum ServerListing {
    #[default]
    NotAsked,
    Asking,
    /// The daemon predates model servers: the app offers none.
    OlderDaemon,
    Failed,
    Listed(Vec<ModelServerStatus>),
    /// The machine connected again: its last servers show until it answers.
    ListedBefore {
        servers: Vec<ModelServerStatus>,
        asked: bool,
    },
}

impl ServerListing {
    fn servers(&self) -> &[ModelServerStatus] {
        match self {
            Self::Listed(servers) | Self::ListedBefore { servers, .. } => servers,
            Self::NotAsked | Self::Asking | Self::OlderDaemon | Self::Failed => &[],
        }
    }

    fn servers_mut(&mut self) -> Option<&mut Vec<ModelServerStatus>> {
        match self {
            Self::Listed(servers) | Self::ListedBefore { servers, .. } => Some(servers),
            Self::NotAsked | Self::Asking | Self::OlderDaemon | Self::Failed => None,
        }
    }

    /// The next requests ask again.
    fn ask_again(&mut self) {
        *self = match std::mem::take(self) {
            Self::Listed(servers) | Self::ListedBefore { servers, .. } => Self::ListedBefore {
                servers,
                asked: false,
            },
            Self::NotAsked | Self::Asking | Self::OlderDaemon | Self::Failed => Self::NotAsked,
        };
    }

    /// Marks the list as asked. Returns whether it still had to be.
    fn mark_asked(&mut self) -> bool {
        match self {
            Self::NotAsked => {
                *self = Self::Asking;
                true
            }
            Self::ListedBefore { asked, .. } => !std::mem::replace(asked, true),
            Self::Asking | Self::OlderDaemon | Self::Failed | Self::Listed(_) => false,
        }
    }
}

/// The changes of a machine's servers. A change sends every setting of its server, so each waits
/// for the answer to the one before.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ServerEdits {
    on_its_way: bool,
    waiting: VecDeque<ServerEdit>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct ServerEdit {
    server: ModelServerId,
    change: ServerChange,
}

/// The profile that picks a server just added.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ServerPick {
    profile: ProfileId,
    server: ModelServerId,
}

/// The servers picked for a machine's profiles, until the daemon answers. Its own word on a profile
/// may be older meanwhile.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct UnansweredPicks {
    last: BTreeMap<ProfileId, UnansweredPick>,
    sent: u32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct UnansweredPick {
    server: Option<ModelServerId>,
    pick: u32,
}

impl UnansweredPicks {
    /// Returns the number of the pick, which its answer brings back.
    fn add(&mut self, profile: ProfileId, server: Option<ModelServerId>) -> u32 {
        self.sent = self.sent.wrapping_add(1);
        let pick = self.sent;
        self.last.insert(profile, UnansweredPick { server, pick });
        pick
    }

    /// An answer to a pick before the last one ends no wait.
    fn answered(&mut self, profile: ProfileId, pick: u32) {
        if self
            .last
            .get(&profile)
            .is_some_and(|last| last.pick == pick)
        {
            self.last.remove(&profile);
        }
    }
}

/// What `model_servers.list` gave.
#[derive(Debug)]
pub enum ListAnswer {
    Servers(Vec<ModelServerStatus>),
    OlderDaemon,
    /// The connection dropped: the next one asks again.
    Lost,
    Failed(String),
}

/// The machine connected: its servers may have changed while the app was away.
pub fn connected(state: &mut AppState, machine: MachineId) {
    if let Some(known) = state.machines.get_mut(machine) {
        known.model_servers.ask_again();
    }
}

/// `ModelServersChanged` from the machine's daemon.
pub fn changed(state: &mut AppState, machine: MachineId, servers: Vec<ModelServerStatus>) {
    if let Some(known) = state.machines.get_mut(machine) {
        known.model_servers = ServerListing::Listed(servers);
    }
    unpick_removed(state, machine);
}

pub fn listed(state: &mut AppState, machine: MachineId, answer: ListAnswer) {
    let Some(known) = state.machines.get_mut(machine) else {
        return;
    };
    match answer {
        ListAnswer::Servers(servers) => known.model_servers = ServerListing::Listed(servers),
        ListAnswer::OlderDaemon => known.model_servers = ServerListing::OlderDaemon,
        ListAnswer::Lost => known.model_servers.ask_again(),
        ListAnswer::Failed(message) => {
            known.model_servers = ServerListing::Failed;
            state
                .ui
                .report(format!("The model servers did not load: {message}"));
        }
    }
    unpick_removed(state, machine);
}

/// The "Add a profile" form lets go of a server that another window removed.
fn unpick_removed(state: &mut AppState, machine: MachineId) {
    let Some(ServerListing::Listed(servers)) = state
        .machines
        .get(machine)
        .map(|known| &known.model_servers)
    else {
        return;
    };
    let mut page = state.ui.pages.profiles_mut();
    if let Some(ProfilesPage::Server(form)) = page {
        page = Some(&mut form.back);
    }
    if let Some(ProfilesPage::Add(form)) = page
        && form.machine == machine
        && let Some(picked) = form.model_server
        && !servers.iter().any(|status| status.server.id == picked)
    {
        form.pick_server(None);
    }
}

/// `model_servers.list` to each connected machine that was not asked since it connected, the pick
/// of a server just added for a profile, and the change that waited for the one before.
pub fn needed_requests(state: &mut AppState) -> Vec<Outgoing> {
    let mut requests = Vec::new();
    for (machine, known) in state.machines.all_mut() {
        if known.is_connected() && known.model_servers.mark_asked() {
            requests.push(Outgoing {
                request: Request::ModelServersList,
                purpose: Purpose::ModelServers,
                to: machine,
            });
        }
        if let Some(ServerPick { profile, server }) = known.server_to_pick.take() {
            requests.push(pick_request(known, machine, profile, Some(server)));
        }
        while !known.server_edits.on_its_way
            && let Some(ServerEdit { server, change }) = known.server_edits.waiting.pop_front()
        {
            let mut servers = known.model_servers.servers().iter();
            let settings = servers.find(|status| status.server.id == server);
            let settings = settings.map(|status| status.server.settings.clone());
            let request =
                settings.and_then(|settings| change_request(server, &settings, change).ok());
            if let Some(request) = request.flatten() {
                known.server_edits.on_its_way = true;
                requests.push(Outgoing {
                    request,
                    purpose: Purpose::ModelServerChanged,
                    to: machine,
                });
            }
        }
    }
    requests
}

/// Whether the machine's daemon knows model servers.
pub fn offered(state: &AppState, machine: MachineId) -> bool {
    state.machines.get(machine).is_some_and(|known| {
        matches!(
            known.model_servers,
            ServerListing::Listed(_) | ServerListing::ListedBefore { .. }
        )
    })
}

pub fn servers(state: &AppState, machine: MachineId) -> &[ModelServerStatus] {
    state
        .machines
        .get(machine)
        .map_or(&[], |known| known.model_servers.servers())
}

pub fn server(
    state: &AppState,
    machine: MachineId,
    id: ModelServerId,
) -> Option<&ModelServerStatus> {
    servers(state, machine)
        .iter()
        .find(|status| status.server.id == id)
}

/// The server the profile picks.
pub fn of_profile(
    state: &AppState,
    machine: MachineId,
    profile: ProfileId,
) -> Option<&ModelServerStatus> {
    let id = profiles::profile(state, machine, profile)?.model_server?;
    server(state, machine, id)
}

/// Whether the profile's model server gets a made-up token: no login of the profile's helps then.
pub fn needs_no_login(profile: &Profile) -> bool {
    profile.model_server.is_some() && profile.model_server_login.is_placeholder()
}

/// What picking a server does, and what is left to the program's own settings.
pub fn picker_hint(harness: HarnessKind) -> String {
    let address = match harness {
        HarnessKind::ClaudeCode => CLAUDE_ADDRESS_HINT,
        HarnessKind::Codex | HarnessKind::Acp => OTHER_ADDRESS_HINT,
    };
    format!("{PICKER_HINT} {address}")
}

/// The switch of a profile that uses a model server. It is on while the user picks one too, so it
/// goes back off when the list closes without a pick.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ServerSwitch {
    pub picked: Option<ModelServerId>,
    /// The list of servers is open.
    pub menu: bool,
}

impl ServerSwitch {
    /// The switch of a profile's card.
    pub fn of_card(state: &AppState, machine: MachineId, profile: ProfileId) -> Self {
        let view = match state.ui.pages.profiles() {
            Some(ProfilesPage::List(view)) if view.expanded == Some(profile) => Some(view),
            _ => None,
        };
        Self {
            picked: picked(state, machine, profile),
            menu: view.is_some_and(|view| view.server_menu),
        }
    }

    /// The switch of "Add a profile".
    pub fn of_form(form: &AddProfileForm) -> Self {
        Self {
            picked: form.model_server,
            menu: form.server_menu,
        }
    }

    pub fn is_on(self) -> bool {
        self.picked.is_some() || self.menu
    }

    pub fn note(self) -> &'static str {
        if self.is_on() {
            SWITCH_ON_NOTE
        } else {
            SWITCH_OFF_NOTE
        }
    }
}

/// The server picked for the profile, also before the daemon answers.
fn picked(state: &AppState, machine: MachineId, profile: ProfileId) -> Option<ModelServerId> {
    let picks = state.machines.get(machine).map(|known| &known.server_picks);
    match picks.and_then(|picks| picks.last.get(&profile)) {
        Some(unanswered) => unanswered.server,
        None => profiles::profile(state, machine, profile)?.model_server,
    }
}

/// Turns the switch of a profile's card: on opens the list of servers, off picks none.
pub fn turn_card_switch(
    state: &mut AppState,
    machine: MachineId,
    profile: ProfileId,
) -> Vec<Outgoing> {
    if picked(state, machine, profile).is_some() {
        return pick(state, machine, profile, None);
    }
    toggle_menu(state);
    Vec::new()
}

/// Turns the switch of "Add a profile", as [`turn_card_switch`] does.
pub fn turn_form_switch(state: &mut AppState) {
    let has_server = matches!(
        state.ui.pages.profiles(),
        Some(ProfilesPage::Add(form)) if form.model_server.is_some()
    );
    if has_server {
        profiles::with_add_form(state, |form| {
            form.program_menu = false;
            form.pick_server(None);
        });
    } else {
        toggle_menu(state);
    }
}

/// A server in the list that a profile picks from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServerChoice {
    pub id: ModelServerId,
    pub name: String,
    /// "127.0.0.1:8080, stops after 15 min without use".
    pub detail: String,
}

pub fn choices(state: &AppState, machine: MachineId) -> Vec<ServerChoice> {
    let servers = servers(state, machine).iter();
    let choices = servers.map(|status| {
        let settings = &status.server.settings;
        let place = settings.ready_address.place();
        ServerChoice {
            id: status.server.id,
            name: settings.name.clone(),
            detail: match settings.idle_minutes {
                Some(_) => format!(
                    "{place}, stops after {} without use",
                    idle_label(settings.idle_minutes)
                ),
                None => format!("{place}, never stops by itself"),
            },
        }
    });
    choices.collect()
}

/// How a server stands, for the dot beside its words.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tone {
    Quiet,
    Working,
    Good,
    Bad,
}

/// "Running", with what the page adds under it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StateWords {
    pub tone: Tone,
    pub word: &'static str,
    pub detail: String,
}

/// `users` is how many profiles pick the server.
pub fn state_words(status: &ModelServerStatus, users: usize, now: SystemTime) -> StateWords {
    let words = |tone, word, detail: String| StateWords { tone, word, detail };
    match &status.state {
        ModelServerState::Stopped => words(
            Tone::Quiet,
            "Stopped",
            match users {
                0 => "No profile uses it.",
                _ => "It starts with the next message.",
            }
            .to_owned(),
        ),
        ModelServerState::Starting { since } => words(
            Tone::Working,
            "Starting",
            format::duration(format::since(*since, now)),
        ),
        ModelServerState::Stopping => words(Tone::Working, "Stopping", String::new()),
        ModelServerState::Failed(failure) => words(
            Tone::Bad,
            "Did not start",
            format::sentence(&failure.reason),
        ),
        ModelServerState::Running {
            stop_failed: Some(reason),
            ..
        } => words(Tone::Bad, "Did not stop", format::sentence(reason)),
        ModelServerState::Running {
            started_by: StartedBy::User,
            ..
        } => words(
            Tone::Good,
            "Running",
            "Yetack did not start it, so it never stops it.".to_owned(),
        ),
        ModelServerState::Running {
            started_by: StartedBy::Yetack,
            idle_since,
            ..
        } => words(
            Tone::Good,
            "Running",
            idle_words(*idle_since, status.server.settings.idle_minutes, now),
        ),
    }
}

fn idle_words(idle_since: Option<Timestamp>, minutes: Option<u32>, now: SystemTime) -> String {
    match (idle_since, minutes) {
        (None, _) => "An agent works with it.".to_owned(),
        (Some(_), None) => {
            "No agent uses it. It stops with Yetack, or when you stop it.".to_owned()
        }
        (Some(since), Some(minutes)) => {
            let limit = Duration::from_secs(u64::from(minutes) * 60);
            let left = limit.saturating_sub(format::since(since, now));
            // A round number, which does not change each second.
            let left = left.as_secs().div_ceil(60).max(1);
            let unit = if left == 1 { "minute" } else { "minutes" };
            format!("No agent uses it. It stops in {left} {unit}.")
        }
    }
}

/// "15 min", or "Never".
pub fn idle_label(minutes: Option<u32>) -> String {
    match minutes {
        None => "Never".to_owned(),
        Some(minutes) if minutes >= 60 && minutes.is_multiple_of(60) => {
            format!("{} h", minutes / 60)
        }
        Some(minutes) => format!("{minutes} min"),
    }
}

/// The times to choose from, the server's own among them.
pub fn idle_choices(own: Option<u32>) -> Vec<Option<u32>> {
    let mut choices = IDLE_CHOICES.to_vec();
    if !choices.contains(&own) {
        choices.insert(0, own);
    }
    choices
}

/// How many profiles of the machine pick the server.
pub fn users(state: &AppState, machine: MachineId, id: ModelServerId) -> usize {
    state.machines.get(machine).map_or(0, |known| {
        let profiles = known.profiles.iter();
        profiles
            .filter(|profile| profile.model_server == Some(id))
            .count()
    })
}

/// Why the server cannot be removed now.
pub fn remove_block(
    state: &AppState,
    machine: MachineId,
    status: &ModelServerStatus,
) -> Option<String> {
    let users = users(state, machine, status.server.id);
    if users > 0 {
        let profiles = format::count(users, "profile uses", "profiles use");
        return Some(format!("{profiles} it: pick another server there first."));
    }
    // The daemon never stops one that the user started, and lets go of it at any time.
    let lets_go = matches!(
        status.state,
        ModelServerState::Stopped
            | ModelServerState::Failed(_)
            | ModelServerState::Running {
                started_by: StartedBy::User,
                ..
            }
    );
    (!lets_go).then(|| "Stop it first.".to_owned())
}

/// What to ask before the removal.
pub fn remove_question(state: &AppState, machine: MachineId, id: ModelServerId) -> Option<String> {
    let name = &server(state, machine, id)?.server.settings.name;
    let machine = &state.machines.get(machine)?.daemon.machine;
    Some(format!(
        "Remove {name} from {machine}? No profile uses it. Its commands and its model stay there."
    ))
}

/// Whether the page offers "Stop now": the daemon stops only what it started.
pub fn can_stop(status: &ModelServerStatus) -> bool {
    matches!(
        status.state,
        ModelServerState::Running {
            started_by: StartedBy::Yetack,
            ..
        }
    )
}

/// Whether the page offers "Start now".
pub fn can_start(status: &ModelServerStatus) -> bool {
    matches!(
        status.state,
        ModelServerState::Stopped | ModelServerState::Failed(_)
    )
}

pub fn start(machine: MachineId, server: ModelServerId) -> Vec<Outgoing> {
    act(
        machine,
        Request::ModelServersStart(ModelServerParams { server }),
    )
}

pub fn stop(machine: MachineId, server: ModelServerId) -> Vec<Outgoing> {
    act(
        machine,
        Request::ModelServersStop(ModelServerParams { server }),
    )
}

pub fn remove(state: &mut AppState, machine: MachineId, server: ModelServerId) -> Vec<Outgoing> {
    if let Some(ProfilesPage::List(view)) = state.ui.pages.profiles_mut() {
        view.server.take_if(|open| *open == server);
    }
    act(
        machine,
        Request::ModelServersRemove(ModelServerParams { server }),
    )
}

fn act(machine: MachineId, request: Request) -> Vec<Outgoing> {
    vec![Outgoing {
        request,
        purpose: Purpose::Action,
        to: machine,
    }]
}

/// Opens or closes a server's card.
pub fn toggle_card(state: &mut AppState, id: ModelServerId) {
    if let Some(ProfilesPage::List(view)) = state.ui.pages.profiles_mut() {
        view.server = (view.server != Some(id)).then_some(id);
        view.server_menu = false;
    }
}

/// Opens or closes the list of servers of the open card or of the form.
pub fn toggle_menu(state: &mut AppState) {
    let menu = match state.ui.pages.profiles_mut() {
        Some(ProfilesPage::List(view)) => {
            view.machine_menu = false;
            &mut view.server_menu
        }
        Some(ProfilesPage::Add(form)) => {
            form.program_menu = false;
            &mut form.server_menu
        }
        Some(ProfilesPage::Copy(_) | ProfilesPage::Server(_)) | None => return,
    };
    *menu = !*menu;
}

/// Closes that list, as a click elsewhere does.
pub fn close_menu(state: &mut AppState) {
    match state.ui.pages.profiles_mut() {
        Some(ProfilesPage::List(view)) => view.server_menu = false,
        Some(ProfilesPage::Add(form)) => form.server_menu = false,
        Some(ProfilesPage::Copy(_) | ProfilesPage::Server(_)) | None => {}
    }
}

/// Shows the server's card in the Profiles page.
pub fn open_card(state: &mut AppState, machine: MachineId, id: ModelServerId) {
    super::pages::replace(
        state,
        Page::Profiles(ProfilesPage::List(ProfilesView {
            machine,
            server: Some(id),
            ..ProfilesView::default()
        })),
    );
    profiles::check_again(state, machine);
}

/// The profile's next messages wait for this server, or for none.
pub fn pick(
    state: &mut AppState,
    machine: MachineId,
    profile: ProfileId,
    server: Option<ModelServerId>,
) -> Vec<Outgoing> {
    if let Some(ProfilesPage::List(view)) = state.ui.pages.profiles_mut() {
        view.server_menu = false;
    }
    if picked(state, machine, profile) == server {
        return Vec::new();
    }
    let Some(known) = state.machines.get_mut(machine) else {
        return Vec::new();
    };
    vec![pick_request(known, machine, profile, server)]
}

fn pick_request(
    known: &mut MachineState,
    machine: MachineId,
    profile: ProfileId,
    server: Option<ModelServerId>,
) -> Outgoing {
    let choice = server.map_or(ModelServerChoice::None, ModelServerChoice::Server);
    Outgoing {
        request: Request::ProfilesChange(ProfileChangeParams {
            model_server: Some(choice),
            // The user agreed to send the login to the server picked before.
            model_server_login: Some(ModelServerLogin::Placeholder),
            ..no_change(profile)
        }),
        purpose: Purpose::ModelServerPicked {
            profile,
            pick: known.server_picks.add(profile, server),
        },
        to: machine,
    }
}

/// An answer to the pick of a server for a profile.
pub fn pick_answered(
    state: &mut AppState,
    machine: MachineId,
    profile: ProfileId,
    pick: u32,
    result: Result<ResponseBody, String>,
) {
    if let Some(known) = state.machines.get_mut(machine) {
        known.server_picks.answered(profile, pick);
    }
    profiles::changed(state, machine, result);
}

pub fn set_login(machine: MachineId, profile: ProfileId, login: ModelServerLogin) -> Vec<Outgoing> {
    profiles::change_request(
        machine,
        ProfileChangeParams {
            model_server_login: Some(login),
            ..no_change(profile)
        },
    )
}

fn no_change(profile: ProfileId) -> ProfileChangeParams {
    ProfileChangeParams {
        profile,
        name: None,
        credentials: None,
        program: None,
        model_server: None,
        model_server_login: None,
    }
}

/// Whether the login box applies: only Claude Code sends the login of its folder.
pub fn asks_about_login(harness: HarnessKind) -> bool {
    harness == HarnessKind::ClaudeCode
}

/// The "Add a model server" page. Its text fields are in the drafts.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AddServerForm {
    pub machine: MachineId,
    pub idle_minutes: Option<u32>,
    /// `model_servers.add` is on its way.
    pub adding: bool,
    pub error: Option<String>,
    /// The page it came from, and goes back to.
    pub back: Box<ProfilesPage>,
    /// The profile that picks the server once it is added.
    pub picks: Option<ProfileId>,
}

/// The fields of the "Add a model server" page, while it is open.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct AddServerDraft {
    pub name: String,
    pub start: String,
    pub ready_address: String,
    pub stop: String,
}

/// Opens "Add a model server", which goes back to the page it came from.
pub fn open_add(state: &mut AppState, drafts: &mut Drafts, picks: Option<ProfileId>) {
    let Some(page) = state.ui.pages.profiles() else {
        return;
    };
    // The answer finds the form only while its page shows.
    if matches!(page, ProfilesPage::Add(form) if form.adding) {
        return;
    }
    let mut back = page.clone();
    back.close_menu();
    let form = AddServerForm {
        machine: back.machine(),
        idle_minutes: Some(DEFAULT_IDLE_MINUTES),
        adding: false,
        error: None,
        back: Box::new(back),
        picks,
    };
    drafts.add_server = AddServerDraft::default();
    state
        .ui
        .pages
        .replace(Page::Profiles(ProfilesPage::Server(form)));
}

pub fn close_add(state: &mut AppState) {
    if let Some(ProfilesPage::Server(form)) = state.ui.pages.profiles() {
        let back = (*form.back).clone();
        state.ui.pages.replace(Page::Profiles(back));
    }
}

pub fn with_add_form(state: &mut AppState, change: impl FnOnce(&mut AddServerForm)) {
    if let Some(ProfilesPage::Server(form)) = state.ui.pages.profiles_mut() {
        change(form);
    }
}

pub fn can_add(form: &AddServerForm, draft: &AddServerDraft) -> bool {
    let filled = [&draft.name, &draft.start, &draft.ready_address];
    !form.adding && filled.iter().all(|text| !text.trim().is_empty())
}

fn start_command(text: &str) -> Result<ClaudeCommandLine, String> {
    command("start command", text)?.ok_or_else(|| "The start command is empty.".to_owned())
}

/// `None` for an empty text.
fn command(what: &str, text: &str) -> Result<Option<ClaudeCommandLine>, String> {
    if has_bare_backslash(text) {
        return Err(format!(
            "The {what}: write / in place of \\ in a path, or put the path between quotes."
        ));
    }
    ClaudeCommandLine::parse(text).map_err(|error| {
        let error = error.to_string();
        let why = error.trim_start_matches("the Claude command ");
        format!("The {what} {why}.")
    })
}

/// Whether a backslash stands outside quotes, where the split into words drops it.
fn has_bare_backslash(text: &str) -> bool {
    let mut quote = None;
    let mut characters = text.chars();
    while let Some(character) = characters.next() {
        match (quote, character) {
            (None, '\\') => return true,
            (None, '\'' | '"') => quote = Some(character),
            // It escapes the next one.
            (Some('"'), '\\') => {
                characters.next();
            }
            (Some(open), _) if open == character => quote = None,
            (Some(_) | None, _) => {}
        }
    }
    false
}

fn address(text: &str) -> Result<ReadyAddress, String> {
    ReadyAddress::parse(text).map_err(|error| format::sentence(&error.to_string()))
}

/// Whether what is typed leads to another computer.
pub fn is_elsewhere(typed: &str) -> bool {
    ReadyAddress::parse(typed).is_ok_and(|address| !address.is_local())
}

pub fn add(state: &mut AppState, drafts: &Drafts) -> Vec<Outgoing> {
    let draft = &drafts.add_server;
    let Some(ProfilesPage::Server(form)) = state.ui.pages.profiles_mut() else {
        return Vec::new();
    };
    if !can_add(form, draft) {
        return Vec::new();
    }
    let settings = start_command(&draft.start).and_then(|start| {
        Ok(ModelServerSettings {
            name: draft.name.trim().to_owned(),
            start,
            ready_address: address(&draft.ready_address)?,
            stop: command("stop command", &draft.stop)?,
            idle_minutes: form.idle_minutes,
        })
    });
    let settings = match settings {
        Ok(settings) => settings,
        Err(error) => {
            form.error = Some(error);
            return Vec::new();
        }
    };
    form.adding = true;
    form.error = None;
    vec![Outgoing {
        request: Request::ModelServersAdd(settings),
        purpose: Purpose::ModelServerAdded,
        to: form.machine,
    }]
}

/// An answer to `model_servers.add`: the page goes back, where the new server is picked.
pub fn added(state: &mut AppState, machine: MachineId, result: Result<ResponseBody, String>) {
    let outcome = kept(state, machine, result);
    let form = match state.ui.pages.profiles_mut() {
        Some(ProfilesPage::Server(form)) if form.machine == machine && form.adding => form,
        _ => {
            if let Err(error) = outcome {
                state
                    .ui
                    .report(format!("The daemon did not add the model server: {error}"));
            }
            return;
        }
    };
    form.adding = false;
    let id = match outcome {
        Ok(id) => id,
        Err(error) => {
            form.error = Some(format!("The daemon did not add the server: {error}"));
            return;
        }
    };
    let picks = form.picks;
    match &mut *form.back {
        ProfilesPage::Add(back) => back.pick_server(Some(id)),
        ProfilesPage::List(view) if picks.is_none() => view.server = Some(id),
        ProfilesPage::List(_) | ProfilesPage::Copy(_) | ProfilesPage::Server(_) => {}
    }
    close_add(state);
    if let Some(known) = state.machines.get_mut(machine) {
        known.server_to_pick = picks.map(|profile| ServerPick {
            profile,
            server: id,
        });
    }
}

/// Keeps the server an answer tells, which `ModelServersChanged` also brings.
fn kept(
    state: &mut AppState,
    machine: MachineId,
    result: Result<ResponseBody, String>,
) -> Result<ModelServerId, String> {
    let status = match result? {
        ResponseBody::ModelServer(status) => *status,
        other => return Err(format!("unexpected {other:?}")),
    };
    let id = status.server.id;
    if let Some(known) = state.machines.get_mut(machine)
        && let Some(servers) = known.model_servers.servers_mut()
    {
        match servers.iter_mut().find(|kept| kept.server.id == id) {
            Some(kept) => *kept = status,
            None => servers.push(status),
        }
    }
    Ok(id)
}

/// A field of a server's card, as typed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ServerChange {
    Name(String),
    Start(String),
    ReadyAddress(String),
    /// An empty one removes the stop command.
    Stop(String),
    Idle(Option<u32>),
}

/// Changes one setting of a server. A field left as it was changes nothing, and one that does not
/// read says why.
pub fn change(
    state: &mut AppState,
    machine: MachineId,
    id: ModelServerId,
    change: ServerChange,
) -> Vec<Outgoing> {
    let Some(ModelServer { settings, .. }) =
        server(state, machine, id).map(|status| status.server.clone())
    else {
        return Vec::new();
    };
    let request = match change_request(id, &settings, change.clone()) {
        Ok(request) => request,
        Err(error) => {
            state
                .ui
                .report(format!("The server did not change. {error}"));
            return Vec::new();
        }
    };
    let Some(known) = state.machines.get_mut(machine) else {
        return Vec::new();
    };
    if known.server_edits.on_its_way {
        known
            .server_edits
            .waiting
            .push_back(ServerEdit { server: id, change });
        return Vec::new();
    }
    let Some(request) = request else {
        return Vec::new();
    };
    known.server_edits.on_its_way = true;
    vec![Outgoing {
        request,
        purpose: Purpose::ModelServerChanged,
        to: machine,
    }]
}

/// `None` for a change that leaves the settings as they are.
fn change_request(
    server: ModelServerId,
    before: &ModelServerSettings,
    change: ServerChange,
) -> Result<Option<Request>, String> {
    let settings = with_change(before.clone(), change)?;
    let params = ModelServerChangeParams { server, settings };
    Ok((params.settings != *before).then_some(Request::ModelServersChange(params)))
}

fn with_change(
    mut settings: ModelServerSettings,
    change: ServerChange,
) -> Result<ModelServerSettings, String> {
    match change {
        ServerChange::Name(name) if name.trim().is_empty() => {}
        ServerChange::Name(name) => name.trim().clone_into(&mut settings.name),
        ServerChange::Start(text) => settings.start = start_command(&text)?,
        ServerChange::ReadyAddress(text) => settings.ready_address = address(&text)?,
        ServerChange::Stop(text) => settings.stop = command("stop command", &text)?,
        ServerChange::Idle(minutes) => settings.idle_minutes = minutes,
    }
    Ok(settings)
}

/// An answer to `model_servers.change`.
pub fn change_answered(
    state: &mut AppState,
    machine: MachineId,
    result: Result<ResponseBody, String>,
) {
    if let Some(known) = state.machines.get_mut(machine) {
        known.server_edits.on_its_way = false;
    }
    if let Err(error) = kept(state, machine, result) {
        state
            .ui
            .report(format!("The server did not change: {error}"));
    }
}

/// Whether a message of the agent waits for its model, which a stop, a close or a restart loses.
pub fn waits(summary: &AgentSummary) -> bool {
    summary.model_wait.is_some()
}

/// What the messages that the daemon holds for the agent wait for. It asks the model server before
/// each turn, and tells of the wait only once the server starts.
pub fn queued_for(state: &AppState, entry: &AgentEntry) -> QueuedFor {
    let summary = &entry.summary;
    let asks = || {
        let profile = profiles::profile(state, MachineId::of(entry.id()), summary.profile);
        profiles::turn_status(summary) == AgentStatus::Idle
            && profile.is_some_and(|profile| profile.model_server.is_some())
    };
    if waits(summary) || asks() {
        QueuedFor::Model
    } else {
        QueuedFor::TurnEnd
    }
}

/// The card in the chat of an agent whose model did not start.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FailureCard {
    pub machine: MachineId,
    pub server: ModelServerId,
    /// "Coder Large did not start".
    pub heading: String,
    pub reason: String,
    /// The last lines of the start command.
    pub output: String,
    /// "Your message waits.", when one does.
    pub waiting: Option<String>,
    /// The messages can go back to the composer: this window has all their images.
    pub can_take_back: bool,
    /// They are on their way back.
    pub taking_back: bool,
}

pub fn failure_card(state: &AppState, agent: AgentId) -> Option<FailureCard> {
    let entry = state.agents.get(&agent)?;
    let Some(ModelWait::Failed(ModelFailure { reason, output })) = &entry.summary.model_wait else {
        return None;
    };
    let machine = MachineId::of(agent);
    let id = profiles::profile(state, machine, entry.summary.profile)?.model_server?;
    let name = server(state, machine, id).map_or("The model server", |status| {
        status.server.settings.name.as_str()
    });
    let waiting = queued(entry);
    let is_pending = |prompt: &&WaitingPrompt| {
        send_later::is_pending(
            state,
            Pending::Queued {
                agent,
                prompt: prompt.id,
            },
        )
    };
    Some(FailureCard {
        machine,
        server: id,
        heading: format!("{name} did not start"),
        reason: format::sentence(reason),
        output: output.clone(),
        waiting: match waiting.len() {
            0 => None,
            1 => Some("Your message waits until it runs.".to_owned()),
            count => Some(format!("Your {count} messages wait until it runs.")),
        },
        can_take_back: !waiting.is_empty()
            && waiting
                .iter()
                .all(|prompt| draft_of(entry, prompt).is_some()),
        taking_back: waiting.iter().any(is_pending),
    })
}

fn queued(entry: &AgentEntry) -> Vec<&WaitingPrompt> {
    let waiting = entry.waiting_prompts().iter();
    waiting
        .filter(|prompt| prompt.state == WaitingState::Queued)
        .collect()
}

/// The message as the composer takes it. `None` when another window sent its images.
fn draft_of(entry: &AgentEntry, prompt: &WaitingPrompt) -> Option<Draft> {
    let images = match prompt.image_count {
        0 => &[],
        _ => entry.sending.waiting_images(prompt.id)?,
    };
    Some(Draft {
        text: prompt.text.clone(),
        images: images
            .iter()
            .map(|image| Arc::unwrap_or_clone(Arc::clone(image)))
            .collect(),
        ..Draft::default()
    })
}

/// "Edit the message": cancels what waits. Each message goes back to the composer once the daemon
/// let go of it, since the model can start meanwhile.
pub fn take_back(state: &mut AppState, agent: AgentId) -> Vec<Outgoing> {
    if !failure_card(state, agent).is_some_and(|card| card.can_take_back) {
        return Vec::new();
    }
    let Some(entry) = state.agents.get(&agent) else {
        return Vec::new();
    };
    let waiting: Vec<(PromptId, Draft)> = queued(entry)
        .into_iter()
        .filter_map(|prompt| Some((prompt.id, draft_of(entry, prompt)?)))
        .collect();
    let mut requests = Vec::new();
    for (prompt, draft) in waiting {
        if state.ui.pending.insert(Pending::Queued { agent, prompt }) {
            requests.push(Outgoing {
                request: Request::AgentCancelQueued(QueuedPromptParams { agent, prompt }),
                purpose: Purpose::TakeBack {
                    agent,
                    prompt,
                    draft,
                },
                to: MachineId::of(agent),
            });
        }
    }
    requests
}

/// How the daemon answered the cancel of a message to edit.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TakeBackAnswer {
    Cancelled,
    /// The connection dropped before the answer: the daemon may have let go of the message.
    Unknown,
    /// The message stays where it is, or went to the agent.
    Refused(String),
}

pub fn taken_back(
    state: &mut AppState,
    drafts: &mut Drafts,
    agent: AgentId,
    draft: Draft,
    answer: TakeBackAnswer,
) {
    match answer {
        TakeBackAnswer::Cancelled => sending::restore_draft(drafts, agent, draft),
        TakeBackAnswer::Unknown => {
            sending::restore_draft(drafts, agent, draft);
            state.ui.report(UNSURE_TAKE_BACK.to_owned());
        }
        TakeBackAnswer::Refused(error) => {
            state
                .ui
                .report(format!("The message did not come back: {error}"));
        }
    }
}

#[cfg(test)]
mod tests {
    use std::time::Instant;

    use cockpit_client::RequestError;
    use cockpit_protocol::{
        AgentDetails, Base64, ClaudeRoute, ErrorBody, ErrorCode, Image, ImageMediaType, Method,
        ProfileState, Prompt, PromptDelivery, SignIn, Timestamp,
    };

    use super::*;
    use crate::daemon_label::DaemonLabel;
    use crate::state::app_state::{Loadable, MachineState};
    use crate::state::fixtures::{MACHINE, acp_state, profile_of, summary, the_machine_mut};
    use crate::state::profiles::Billing;
    use crate::state::{ConnectionState, apply_response, requests};

    const PROFILE: ProfileId = ProfileId::DEFAULT;

    fn coder() -> ModelServerId {
        ModelServerId::new(1)
    }

    fn settings() -> ModelServerSettings {
        ModelServerSettings {
            name: "Coder".to_owned(),
            start: start_command("/srv/coder.sh start").unwrap(),
            ready_address: address("http://127.0.0.1:8080/health").unwrap(),
            stop: None,
            idle_minutes: Some(15),
        }
    }

    fn status(state: ModelServerState) -> ModelServerStatus {
        ModelServerStatus {
            server: ModelServer {
                id: coder(),
                settings: settings(),
            },
            state,
        }
    }

    /// Agent 1 of opencode, on a machine with the server Coder, which `picks` tells whether its
    /// profile uses.
    fn state(picks: bool) -> AppState {
        let mut state = acp_state("opencode acp", vec![summary(1, AgentStatus::Idle)]);
        let machine = the_machine_mut(&mut state);
        machine.connection = ConnectionState::Connected;
        machine.model_servers = ServerListing::Listed(vec![status(ModelServerState::Stopped)]);
        machine.profiles[0].model_server = picks.then(coder);
        state
    }

    fn methods(requests: &[Outgoing]) -> Vec<Method> {
        let requests = requests.iter();
        requests.map(|sent| sent.request.method()).collect()
    }

    #[test]
    fn a_connected_machine_is_asked_once_and_an_older_daemon_offers_none() {
        let mut state = state(false);
        connected(&mut state, MACHINE);

        let first = methods(&needed_requests(&mut state));
        let again = methods(&needed_requests(&mut state));
        listed(&mut state, MACHINE, ListAnswer::OlderDaemon);
        let after = methods(&needed_requests(&mut state));

        assert_eq!(first, [Method::ModelServersList]);
        assert!(again.is_empty() && after.is_empty());
        assert!(!offered(&state, MACHINE));
    }

    #[test]
    fn a_profile_with_a_server_bills_nothing() {
        assert_eq!(
            profiles::billing(&state(true), MACHINE, PROFILE),
            Billing::ModelServer
        );
        assert_eq!(
            profiles::billing(&state(false), MACHINE, PROFILE),
            Billing::OwnModels
        );
    }

    #[test]
    fn removing_a_server_asks_with_its_name_and_its_machine() {
        let state = state(false);
        let machine = &state.machines.get(MACHINE).unwrap().daemon.machine;
        let name = settings().name;

        let question = remove_question(&state, MACHINE, coder()).unwrap();

        assert!(question.starts_with(&format!("Remove {name} from {machine}?")));
        assert_eq!(
            remove_question(&state, MACHINE, ModelServerId::new(9)),
            None
        );
    }

    #[test]
    fn a_running_server_says_when_it_stops() {
        let now = SystemTime::UNIX_EPOCH + Duration::from_secs(3600);
        let running = |idle: Option<u64>, minutes| {
            let mut status = status(ModelServerState::Running {
                started_by: StartedBy::Yetack,
                idle_since: idle
                    .map(|seconds| Timestamp::from_unix_millis((3600 - seconds) * 1000)),
                stop_failed: None,
            });
            status.server.settings.idle_minutes = minutes;
            state_words(&status, 1, now).detail
        };

        assert_eq!(running(None, Some(15)), "An agent works with it.");
        assert_eq!(
            running(Some(170), Some(15)),
            "No agent uses it. It stops in 13 minutes."
        );
        assert_eq!(
            running(Some(899), Some(15)),
            "No agent uses it. It stops in 1 minute."
        );
        assert!(running(Some(60), None).contains("stops with Yetack"));
    }

    #[test]
    fn a_stopped_server_waits_for_a_message_only_when_a_profile_picks_it() {
        let detail = |users| {
            let stopped = status(ModelServerState::Stopped);
            state_words(&stopped, users, SystemTime::UNIX_EPOCH).detail
        };

        assert_eq!(detail(0), "No profile uses it.");
        assert_eq!(detail(2), "It starts with the next message.");
    }

    #[test]
    fn a_server_the_user_started_can_be_removed_while_it_runs() {
        let state = acp_state("example-agent acp", Vec::new());
        let block = |started_by| {
            let running = status(ModelServerState::Running {
                started_by,
                idle_since: None,
                stop_failed: None,
            });
            remove_block(&state, MACHINE, &running)
        };

        assert_eq!(block(StartedBy::User), None);
        assert_eq!(block(StartedBy::Yetack).as_deref(), Some("Stop it first."));
    }

    #[test]
    fn the_switch_opens_the_list_and_goes_back_off_without_a_pick() {
        let mut state = state(false);
        profiles::open_profiles(&mut state, Some(PROFILE));
        let before = is_on(&state);

        let sent = turn_card_switch(&mut state, MACHINE, PROFILE);
        let while_open = (is_on(&state), sent.len());
        close_menu(&mut state);

        assert!(!before);
        assert_eq!(while_open, (true, 0));
        assert!(!is_on(&state));
    }

    /// The daemon's answer to a change of the profile, which then picks `server`.
    fn picks(server: Option<ModelServerId>) -> Result<ResponseBody, RequestError> {
        let mut profile = profile_of(HarnessKind::Acp, PROFILE.get(), "Local models");
        profile.model_server = server;
        Ok(ResponseBody::Profile(ProfileState {
            profile,
            sign_in: SignIn::Unknown,
            sign_in_command: String::new(),
            console_sign_in_command: None,
            login: None,
            spend: None,
            route: ClaudeRoute::default(),
        }))
    }

    /// Answers requests that change no draft.
    fn answer_all(
        state: &mut AppState,
        sent: Vec<Outgoing>,
        result: impl Fn() -> Result<ResponseBody, RequestError>,
    ) {
        answer(state, &mut Drafts::default(), sent, result);
    }

    fn is_on(state: &AppState) -> bool {
        ServerSwitch::of_card(state, MACHINE, PROFILE).is_on()
    }

    /// Else the switch goes back, then over again.
    #[test]
    fn the_switch_keeps_its_place_until_the_daemon_answers() {
        for (before, server) in [(false, Some(coder())), (true, None)] {
            for lost in [false, true] {
                let mut state = state(before);
                profiles::open_profiles(&mut state, Some(PROFILE));

                let sent = pick(&mut state, MACHINE, PROFILE, server);
                let on_its_way = is_on(&state);
                answer_all(&mut state, sent, || {
                    if lost {
                        Err(RequestError::Disconnected)
                    } else {
                        picks(server)
                    }
                });

                assert_eq!(on_its_way, !before, "lost: {lost}");
                assert_eq!(is_on(&state), before == lost, "lost: {lost}");
            }
        }
    }

    #[test]
    fn only_its_own_answer_ends_the_wait_of_a_pick() {
        let mut state = state(false);
        profiles::open_profiles(&mut state, Some(PROFILE));
        let renamed = profiles::rename_profile(&state, MACHINE, PROFILE, "Renamed");
        let first = pick(&mut state, MACHINE, PROFILE, Some(coder()));

        answer_all(&mut state, renamed, || picks(None));
        let after_the_rename = is_on(&state);
        let second = pick(&mut state, MACHINE, PROFILE, Some(ModelServerId::new(2)));
        answer_all(&mut state, first, || picks(Some(coder())));
        let picked = ServerSwitch::of_card(&state, MACHINE, PROFILE).picked;
        answer_all(&mut state, second, || Err(RequestError::Disconnected));

        assert!(after_the_rename);
        assert_eq!(picked, Some(ModelServerId::new(2)));
        let last = ServerSwitch::of_card(&state, MACHINE, PROFILE).picked;
        assert_eq!(last, Some(coder()), "the second was lost");
    }

    #[test]
    fn a_pick_waits_for_its_answer_while_another_page_shows() {
        let mut state = state(false);
        let mut drafts = Drafts::default();
        profiles::open_profiles(&mut state, Some(PROFILE));
        let sent = pick(&mut state, MACHINE, PROFILE, Some(coder()));

        profiles::toggle_profile(&mut state, PROFILE);
        profiles::toggle_profile(&mut state, PROFILE);
        let opened_again = is_on(&state);
        open_add(&mut state, &mut drafts, Some(PROFILE));
        answer_all(&mut state, sent, || Err(RequestError::Disconnected));
        close_add(&mut state);

        assert!(opened_again);
        assert!(!is_on(&state));
    }

    /// The daemon still says that the profile picks none.
    #[test]
    fn a_pick_taken_back_before_its_answer_asks_for_none() {
        let mut state = state(false);
        profiles::open_profiles(&mut state, Some(PROFILE));
        pick(&mut state, MACHINE, PROFILE, Some(coder()));

        let sent = turn_card_switch(&mut state, MACHINE, PROFILE);

        assert!(matches!(
            sent.as_slice(),
            [Outgoing { request: Request::ProfilesChange(params), .. }]
                if params.model_server == Some(ModelServerChoice::None)
        ));
        assert!(!is_on(&state));
    }

    /// The page never shows two lists at once.
    #[test]
    fn the_switch_closes_the_other_lists() {
        let mut state = state(false);
        profiles::open_profiles(&mut state, Some(PROFILE));
        profiles::toggle_machine_menu(&mut state);
        turn_card_switch(&mut state, MACHINE, PROFILE);
        let machines_open = matches!(
            state.ui.pages.profiles(),
            Some(ProfilesPage::List(view)) if view.machine_menu
        );
        profiles::open_add_profile(&mut state, &mut Drafts::default());
        profiles::with_add_form(&mut state, |form| {
            form.pick_server(Some(coder()));
            form.program_menu = true;
        });
        turn_form_switch(&mut state);

        assert!(!machines_open);
        assert!(!state.ui.pages.menus_open(None));
    }

    #[test]
    fn the_switch_of_a_profile_with_a_server_picks_none() {
        let mut state = state(true);
        profiles::open_profiles(&mut state, Some(PROFILE));

        let sent = turn_card_switch(&mut state, MACHINE, PROFILE);

        let [
            Outgoing {
                request: Request::ProfilesChange(params),
                ..
            },
        ] = &sent[..]
        else {
            panic!("it asks the daemon: {sent:?}");
        };
        assert_eq!(params.model_server, Some(ModelServerChoice::None));
    }

    /// Claude Code asks Anthropic until its settings name the server.
    #[test]
    fn the_picker_tells_a_claude_code_profile_where_its_address_goes() {
        assert!(picker_hint(HarnessKind::ClaudeCode).contains("ANTHROPIC_BASE_URL"));
        assert!(!picker_hint(HarnessKind::Acp).contains("ANTHROPIC_BASE_URL"));
    }

    #[test]
    fn only_a_server_that_yetack_started_can_be_stopped() {
        let running = |started_by| {
            status(ModelServerState::Running {
                started_by,
                idle_since: None,
                stop_failed: None,
            })
        };

        assert!(can_stop(&running(StartedBy::Yetack)));
        assert!(!can_stop(&running(StartedBy::User)));
        assert!(!can_start(&running(StartedBy::User)));
        assert!(can_start(&status(ModelServerState::Stopped)));
    }

    #[test]
    fn a_server_that_a_profile_uses_or_that_runs_stays() {
        let starting = status(ModelServerState::Starting {
            since: Timestamp::from_unix_millis(0),
        });
        let block =
            |picks, status: &ModelServerStatus| remove_block(&state(picks), MACHINE, status);

        assert!(block(true, &status(ModelServerState::Stopped)).is_some());
        assert_eq!(block(false, &starting).as_deref(), Some("Stop it first."));
        assert_eq!(block(false, &status(ModelServerState::Stopped)), None);
    }

    fn filled(start: &str, ready_address: &str) -> Drafts {
        let mut drafts = Drafts::default();
        drafts.add_server = AddServerDraft {
            name: "Coder Small".to_owned(),
            start: start.to_owned(),
            ready_address: ready_address.to_owned(),
            stop: String::new(),
        };
        drafts
    }

    /// From a profile's card: the profile picks the new server.
    #[test]
    fn a_server_added_for_a_profile_is_picked_there() {
        let mut state = state(false);
        let mut drafts = Drafts::default();
        profiles::open_profiles(&mut state, Some(PROFILE));
        open_add(&mut state, &mut drafts, Some(PROFILE));
        let drafts = filled("/srv/small.sh start", "http://127.0.0.1:8081/health");

        let sent = add(&mut state, &drafts);
        let twice = add(&mut state, &drafts);
        let mut small = status(ModelServerState::Stopped);
        small.server.id = ModelServerId::new(2);
        added(
            &mut state,
            MACHINE,
            Ok(ResponseBody::ModelServer(Box::new(small))),
        );
        let picked = requests::needed_requests(&mut state);

        assert!(is_on(&state), "the pick is on its way");
        assert_eq!(methods(&sent), [Method::ModelServersAdd]);
        assert!(twice.is_empty(), "one at a time");
        assert_eq!(servers(&state, MACHINE).len(), 2);
        assert!(matches!(
            state.ui.pages.profiles(),
            Some(ProfilesPage::List(view)) if view.expanded == Some(PROFILE)
        ));
        let choices: Vec<_> = picked
            .iter()
            .filter_map(|sent| match &sent.request {
                Request::ProfilesChange(params) => params.model_server,
                _ => None,
            })
            .collect();
        assert_eq!(choices, [ModelServerChoice::Server(ModelServerId::new(2))]);
    }

    #[test]
    fn a_field_that_does_not_read_says_why() {
        let cases = [
            ("", "http://127.0.0.1:1/", None),
            (
                "'open",
                "http://127.0.0.1:1/",
                Some("The start command has a quote"),
            ),
            (
                r"C:\models\start.cmd",
                "http://127.0.0.1:1/",
                Some("write / in place of"),
            ),
            (
                "coder",
                "https://127.0.0.1:1/",
                Some("must start with http://"),
            ),
        ];
        for (start, address, error) in cases {
            let mut state = state(false);
            profiles::open_profiles(&mut state, None);
            open_add(&mut state, &mut Drafts::default(), None);

            let sent = add(&mut state, &filled(start, address));

            let Some(ProfilesPage::Server(form)) = state.ui.pages.profiles() else {
                panic!("the page stays");
            };
            assert!(sent.is_empty(), "{start}");
            match (error, &form.error) {
                (Some(part), Some(said)) => assert!(said.contains(part), "{said}"),
                (None, None) => {}
                other => panic!("{start}: {other:?}"),
            }
        }
    }

    #[test]
    fn a_change_sends_every_setting_and_no_change_sends_none() {
        let mut state = state(true);

        let same = change(
            &mut state,
            MACHINE,
            coder(),
            ServerChange::Start(" /srv/coder.sh start ".to_owned()),
        );
        let stop = change(
            &mut state,
            MACHINE,
            coder(),
            ServerChange::Stop("/srv/coder.sh stop".to_owned()),
        );

        assert!(same.is_empty());
        let [
            Outgoing {
                request: Request::ModelServersChange(params),
                ..
            },
        ] = stop.as_slice()
        else {
            panic!("one change: {stop:?}");
        };
        assert_eq!(params.settings.start, settings().start);
        assert!(params.settings.stop.is_some());
    }

    #[test]
    fn only_an_address_elsewhere_warns() {
        assert!(is_elsewhere("http://devbox:8080/health"));
        assert!(!is_elsewhere("http://localhost:8080/health"));
        assert!(!is_elsewhere("http://"), "still typing");
    }

    fn waiting(id: u32, text: &str, image_count: u32) -> WaitingPrompt {
        WaitingPrompt {
            id: PromptId::new(id),
            text: text.to_owned(),
            image_count,
            state: WaitingState::Queued,
            sent_at: None,
        }
    }

    /// Agent 1, whose model did not start, with these messages.
    fn failed(prompts: Vec<WaitingPrompt>) -> AppState {
        let mut state = state(true);
        let entry = state.agents.get_mut(&AgentId::new(1)).unwrap();
        entry.summary = AgentSummary {
            model_wait: Some(ModelWait::Failed(ModelFailure {
                reason: "the start command ended with code 1".to_owned(),
                output: "not enough memory".to_owned(),
            })),
            ..entry.summary.clone()
        };
        entry.details = Loadable::Loaded(AgentDetails {
            waiting_prompts: prompts,
            ..AgentDetails::default()
        });
        state
    }

    #[test]
    fn a_failure_shows_its_reason_and_what_waits() {
        let agent = AgentId::new(1);
        let card = failure_card(&failed(vec![waiting(1, "Hello", 0)]), agent).unwrap();

        assert_eq!(card.heading, "Coder did not start");
        assert_eq!(card.reason, "The start command ended with code 1.");
        assert_eq!(card.output, "not enough memory");
        assert_eq!(
            card.waiting.as_deref(),
            Some("Your message waits until it runs.")
        );
        assert!(card.can_take_back);
        assert_eq!(failure_card(&state(true), agent), None);
    }

    /// The daemon's answer to each cancel of `sent`, in order.
    fn answer(
        state: &mut AppState,
        drafts: &mut Drafts,
        sent: Vec<Outgoing>,
        result: impl Fn() -> Result<ResponseBody, RequestError>,
    ) {
        for sent in sent {
            let method = sent.request.method();
            apply_response(state, drafts, method, sent.purpose, result(), MACHINE);
        }
    }

    fn typed(drafts: &Drafts) -> &str {
        let draft = drafts.draft(AgentId::new(1));
        draft.map_or("", |draft| draft.text.as_str())
    }

    #[test]
    fn the_messages_come_back_in_their_order_after_what_is_typed() {
        let agent = AgentId::new(1);
        let mut drafts = Drafts::default();
        drafts.draft_mut(agent).text = "Typed".to_owned();
        let mut state = failed(vec![waiting(1, "One", 0), waiting(2, "Two", 0)]);

        let sent = take_back(&mut state, agent);
        let twice = take_back(&mut state, agent);
        let busy = failure_card(&state, agent).unwrap().taking_back;
        let before_the_answer = typed(&drafts).to_owned();
        let cancels = methods(&sent);
        answer(&mut state, &mut drafts, sent, || Ok(ResponseBody::Done));

        assert_eq!(
            cancels,
            [Method::AgentCancelQueued, Method::AgentCancelQueued]
        );
        assert!(twice.is_empty() && busy, "a second click sends nothing");
        assert_eq!(before_the_answer, "Typed");
        assert_eq!(typed(&drafts), "Typed\n\nOne\n\nTwo");
        assert!(state.ui.errors.is_empty());
    }

    /// The model started meanwhile, as after "Try again" on another device.
    #[test]
    fn a_message_that_left_meanwhile_does_not_come_back_too() {
        let agent = AgentId::new(1);
        let mut drafts = Drafts::default();
        let mut state = failed(vec![waiting(1, "One", 0)]);

        let sent = take_back(&mut state, agent);
        answer(&mut state, &mut drafts, sent, || {
            let gone = "no such message waits".to_owned();
            Err(RequestError::Failed(ErrorBody::new(
                ErrorCode::NotFound,
                gone,
            )))
        });

        assert_eq!(typed(&drafts), "");
        assert!(state.ui.errors[0].text.contains("no such message waits"));
    }

    /// The daemon may have let go of it: nothing else holds its text then.
    #[test]
    fn a_connection_that_drops_loses_no_message() {
        let agent = AgentId::new(1);
        let mut drafts = Drafts::default();
        let mut state = failed(vec![waiting(1, "One", 0)]);

        let sent = take_back(&mut state, agent);
        answer(&mut state, &mut drafts, sent, || {
            Err(RequestError::Disconnected)
        });

        assert_eq!(typed(&drafts), "One");
        assert_eq!(state.ui.errors.len(), 1);
    }

    /// The daemon tells their count alone.
    #[test]
    fn messages_whose_images_another_window_sent_stay() {
        let agent = AgentId::new(1);
        let mut state = failed(vec![waiting(1, "One", 2)]);

        assert!(!failure_card(&state, agent).unwrap().can_take_back);
        assert!(take_back(&mut state, agent).is_empty());
    }

    #[test]
    fn a_message_comes_back_with_the_images_this_window_sent() {
        let agent = AgentId::new(1);
        let image = Image {
            media_type: ImageMediaType::Png,
            data: Base64::new("iVBORw0KGgo=".to_owned()),
        };
        let mut drafts = Drafts::default();
        let mut state = failed(Vec::new());
        let prompt = Prompt {
            text: "One".to_owned(),
            images: vec![image.clone()],
        };
        sending::start(
            &mut state,
            agent,
            &prompt,
            PromptDelivery::Queue,
            &Draft::default(),
            Duration::ZERO,
            Instant::now(),
        );
        let entry = state.agents.get_mut(&agent).unwrap();
        entry.details = Loadable::Loaded(AgentDetails {
            waiting_prompts: vec![waiting(1, "One", 1)],
            ..AgentDetails::default()
        });
        sending::waiting_changed(entry);

        let sent = take_back(&mut state, agent);
        answer(&mut state, &mut drafts, sent, || Ok(ResponseBody::Done));

        let draft = drafts.draft(agent).unwrap();
        assert_eq!((draft.text.as_str(), &draft.images), ("One", &vec![image]));
    }

    #[test]
    fn a_message_waits_for_the_model_while_the_daemon_asks_the_server() {
        let held = |picks, status| {
            let mut state = state(picks);
            let entry = state.agents.get_mut(&AgentId::new(1)).unwrap();
            entry.summary.status = status;
            queued_for(&state, &state.agents[&AgentId::new(1)])
        };

        assert_eq!(held(true, AgentStatus::Idle), QueuedFor::Model);
        assert_eq!(held(true, AgentStatus::Working), QueuedFor::TurnEnd);
        assert_eq!(held(false, AgentStatus::Idle), QueuedFor::TurnEnd);
    }

    /// The details of the servers come after the agents'.
    #[test]
    fn a_failure_shows_before_the_servers_are_listed() {
        let agent = AgentId::new(1);
        let mut state = failed(vec![waiting(1, "One", 0)]);
        the_machine_mut(&mut state).model_servers = ServerListing::Asking;

        let card = failure_card(&state, agent).unwrap();

        assert_eq!(card.heading, "The model server did not start");
        assert_eq!(card.server, coder());
        assert_eq!(
            profiles::billing(&state, MACHINE, PROFILE),
            Billing::ModelServer
        );
    }

    #[test]
    fn the_servers_stay_on_screen_while_the_machine_connects_again() {
        let mut state = state(true);

        connected(&mut state, MACHINE);
        let first = methods(&needed_requests(&mut state));
        let again = needed_requests(&mut state);
        let meanwhile = (offered(&state, MACHINE), servers(&state, MACHINE).len());
        listed(&mut state, MACHINE, ListAnswer::Lost);
        let after_a_loss = methods(&needed_requests(&mut state));
        listed(&mut state, MACHINE, ListAnswer::Servers(Vec::new()));

        assert_eq!(first, [Method::ModelServersList]);
        assert!(again.is_empty());
        assert_eq!(meanwhile, (true, 1));
        assert_eq!(after_a_loss, [Method::ModelServersList]);
        assert_eq!(servers(&state, MACHINE), []);
    }

    #[test]
    fn a_list_that_does_not_load_says_why() {
        let mut state = state(false);
        connected(&mut state, MACHINE);
        needed_requests(&mut state);

        listed(
            &mut state,
            MACHINE,
            ListAnswer::Failed("an unknown state".to_owned()),
        );

        assert!(!offered(&state, MACHINE));
        assert!(state.ui.errors[0].text.contains("an unknown state"));
    }

    /// The name's field is left by the click on a time: both changes go before an answer.
    #[test]
    fn a_change_made_before_the_last_ones_answer_keeps_it() {
        let mut state = state(true);

        let renamed = change(
            &mut state,
            MACHINE,
            coder(),
            ServerChange::Name("Small".to_owned()),
        );
        let meanwhile = change(&mut state, MACHINE, coder(), ServerChange::Idle(Some(30)));
        let too_early = needed_requests(&mut state);
        let mut small = status(ModelServerState::Stopped);
        small.server.settings.name = "Small".to_owned();
        change_answered(
            &mut state,
            MACHINE,
            Ok(ResponseBody::ModelServer(Box::new(small))),
        );
        let after = needed_requests(&mut state);

        assert_eq!(methods(&renamed), [Method::ModelServersChange]);
        assert!(meanwhile.is_empty() && too_early.is_empty());
        let [
            Outgoing {
                request: Request::ModelServersChange(params),
                ..
            },
        ] = after.as_slice()
        else {
            panic!("one change: {after:?}");
        };
        assert_eq!(params.settings.name, "Small");
        assert_eq!(params.settings.idle_minutes, Some(30));
    }

    #[test]
    fn a_refused_change_does_not_hold_the_next_one() {
        let mut state = state(true);
        let name = |name: &str| ServerChange::Name(name.to_owned());

        change(&mut state, MACHINE, coder(), name("Taken"));
        change(&mut state, MACHINE, coder(), ServerChange::Idle(None));
        change_answered(&mut state, MACHINE, Err("the name is taken".to_owned()));
        let next = needed_requests(&mut state);

        assert_eq!(state.ui.errors.len(), 1);
        assert!(matches!(
            next.as_slice(),
            [Outgoing { request: Request::ModelServersChange(params), .. }]
                if params.settings.name == "Coder" && params.settings.idle_minutes.is_none()
        ));
    }

    /// Another window removed it. Two machines give their servers the same ids.
    #[test]
    fn a_form_lets_go_of_a_server_its_machine_removed() {
        let mut state = state(false);
        let other = MachineId::new(1);
        let known = MachineState::new(DaemonLabel::ssh("devbox".to_owned()));
        state.machines.insert(other, known);
        let mut drafts = Drafts::default();
        profiles::open_add_profile(&mut state, &mut drafts);
        profiles::with_add_form(&mut state, |form| {
            form.pick_server(Some(coder()));
            form.server_login = ModelServerLogin::Own;
        });
        let picked = |state: &AppState| match state.ui.pages.profiles() {
            Some(ProfilesPage::Add(form)) => (form.model_server, form.server_login),
            other => panic!("the form shows: {other:?}"),
        };

        changed(&mut state, other, Vec::new());
        let after_the_other = picked(&state);
        open_add(&mut state, &mut drafts, None);
        changed(&mut state, MACHINE, Vec::new());
        close_add(&mut state);

        assert_eq!(after_the_other, (Some(coder()), ModelServerLogin::Own));
        assert_eq!(picked(&state), (None, ModelServerLogin::Placeholder));
    }

    /// The consent was for the server picked before.
    #[test]
    fn another_server_starts_without_the_profiles_login() {
        let mut state = state(true);
        the_machine_mut(&mut state).profiles[0].model_server_login = ModelServerLogin::Own;

        let sent = pick(&mut state, MACHINE, PROFILE, Some(ModelServerId::new(2)));

        assert!(matches!(
            sent.as_slice(),
            [Outgoing { request: Request::ProfilesChange(params), .. }]
                if params.model_server_login == Some(ModelServerLogin::Placeholder)
        ));
    }

    /// The answer looks for the form on its page.
    #[test]
    fn a_profile_on_its_way_keeps_its_page() {
        let mut state = state(false);
        let mut drafts = Drafts::default();
        profiles::open_add_profile(&mut state, &mut drafts);
        profiles::with_add_form(&mut state, |form| form.adding = true);

        open_add(&mut state, &mut drafts, None);

        assert!(matches!(
            state.ui.pages.profiles(),
            Some(ProfilesPage::Add(_))
        ));
    }

    #[test]
    fn a_refusal_shows_after_its_page_closed() {
        let mut state = state(false);
        profiles::open_profiles(&mut state, None);
        open_add(&mut state, &mut Drafts::default(), None);
        add(
            &mut state,
            &filled("/srv/small.sh start", "http://127.0.0.1:8081/"),
        );
        close_add(&mut state);

        added(&mut state, MACHINE, Err("the port is taken".to_owned()));

        assert!(state.ui.errors[0].text.contains("the port is taken"));
    }

    #[test]
    fn the_page_knows_its_open_list_of_servers() {
        let mut state = state(false);
        profiles::open_profiles(&mut state, None);
        let closed = state.ui.pages.menus_open(None);
        toggle_menu(&mut state);
        let on_a_card = state.ui.pages.menus_open(None);
        profiles::open_add_profile(&mut state, &mut Drafts::default());
        toggle_menu(&mut state);
        let in_the_form = state.ui.pages.menus_open(None);

        assert!(!closed && on_a_card && in_the_form);
    }

    /// A shell's rules drop a backslash outside quotes.
    #[test]
    fn a_backslash_outside_quotes_is_refused() {
        let reads = |text: &str| start_command(text).is_ok();

        assert!(!reads(r#"C:\models\start.cmd "Coder Large""#));
        assert!(!reads(r"'C:\models\start.cmd' \big"));
        assert!(reads(r"'C:\models\start.cmd' big"));
        assert!(reads(r#""C:\models\start.cmd" "say \"hi\"" "#));
    }
}
