//! The profiles in the window: their colors and labels, the new agent page's profile,
//! the plan chip and card, the resume list's filter, an agent that waits for a sign-in, and the
//! "Add a profile" and "Profiles" pages.

use std::collections::BTreeMap;
use std::time::SystemTime;

use cockpit_protocol::{
    AcpProgram, AgentId, AgentStatus, AgentSummary, CLAUDE_HOME_FOLDER, Capability,
    ClaudeCommandLine, ClaudeRoute, CostUsd, CredentialSource, EnvironmentCredentials,
    FOLDER_SEPARATOR, FolderVariable, HarnessKind, ItemBody, ItemId, LoginKind, ModelServerId,
    ModelServerLogin, NoticeKind, PlanUsage, Profile, ProfileAddParams, ProfileChangeParams,
    ProfileId, ProfileParams, ProfileSpend, ProfileState, Prompt, PromptDelivery, PromptParams,
    Request, ResponseBody, SignIn, SignInWait, Timestamp, TranscriptItem, TurnOutcome, UsageWindow,
    UserMessage, WindowUsage, profile_folder_name,
};
use strum::VariantArray;

use super::actions::{self, Direction};
use super::app_state::{AgentEntry, AppState, MachineState};
use super::drafts::{AddProfileDraft, Drafts};
use super::model_servers::AddServerForm;
use super::pages::{self, Page, PageKey};
use super::product::Product;
use super::profile_copy::CopyProfilesForm;
use super::requests::{Outgoing, Purpose};
use super::ui_state::NewAgentForm;
use super::{
    claude_defaults, folder_field, harnesses, model_servers, past_sessions, relocate, sign_in_card,
    usage_words,
};
use crate::format;
use crate::machine::MachineId;
use crate::path_style::PathStyle;
use crate::prefs::{ProfileColor, ProfileLetters};

/// What `profiles.list` last answered.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct SignIns {
    pub states: BTreeMap<ProfileId, ProfileState>,
    /// Whether the daemon's environment has `ANTHROPIC_API_KEY` or `ANTHROPIC_AUTH_TOKEN`.
    pub environment_credentials: EnvironmentCredentials,
    /// When the daemon last answered. `None` asks it again.
    pub checked_at: Option<SystemTime>,
    /// A `profiles.list` is on its way.
    pub checking: bool,
    /// Something changed while the daemon was asked: its answer may predate it.
    pub ask_again: bool,
}

impl SignIns {
    pub fn sign_in(&self, profile: ProfileId) -> Option<SignIn> {
        self.states.get(&profile).map(|state| state.sign_in)
    }

    /// Where the profile's agents send their requests, as the daemon last answered.
    pub fn route(&self, profile: ProfileId) -> Option<ClaudeRoute> {
        self.states.get(&profile).map(|state| state.route)
    }

    /// The command that signs in to the profile with a login of `kind`. `None` for a Console
    /// login when the daemon predates it.
    pub fn command(&self, profile: ProfileId, kind: LoginKind) -> Option<&str> {
        let state = self.states.get(&profile)?;
        match kind {
            LoginKind::Subscription => Some(state.sign_in_command.as_str()),
            LoginKind::Console => state.console_sign_in_command.as_deref(),
        }
    }

    /// The kind of login the daemon last found for the profile. `None` without a login, when the
    /// daemon cannot tell, and with an older daemon.
    pub fn login(&self, profile: ProfileId) -> Option<LoginKind> {
        self.states.get(&profile)?.login
    }

    /// What the profile's agents spent on this machine since the count started. `None` until
    /// the daemon answered, and from an older daemon.
    pub fn spend(&self, profile: ProfileId) -> Option<ProfileSpend> {
        self.states.get(&profile)?.spend
    }

    /// Asks the daemon again, at once or once its answer on the way arrives.
    pub fn refresh(&mut self) {
        if self.checking {
            self.ask_again = true;
        } else {
            self.checked_at = None;
        }
    }
}

/// The choice of a login, as the user picks it before copying its sign-in command.
pub fn login_label(kind: LoginKind) -> &'static str {
    match kind {
        LoginKind::Subscription => "Claude subscription",
        LoginKind::Console => "API billing (Console)",
    }
}

/// What signing in with a login of `kind` means, under its command.
pub fn login_note(kind: LoginKind) -> &'static str {
    match kind {
        LoginKind::Subscription => {
            "Signs in with a Claude Pro, Max, Team or Enterprise plan: agents use its limits."
        }
        LoginKind::Console => {
            "Signs in with an Anthropic Console account: agents bill per token, like an API key."
        }
    }
}

/// A profile's name in its color, as the sidebar, the header and the lists show it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProfileLabel {
    pub id: ProfileId,
    pub name: String,
    pub color: ProfileColor,
    pub letters: ProfileLetters,
}

/// What the app knows of `machine`, whose daemon has the profiles, else of the first machine.
/// Each machine numbers its own profiles, so a profile id means something only with its machine.
/// `None` while the app knows no machine.
pub(super) fn known(state: &AppState, machine: MachineId) -> Option<&MachineState> {
    state.machines.get_or_first(machine)
}

/// Labels show once there is a choice: two profiles or more on the machine.
pub fn shows_labels(state: &AppState, machine: MachineId) -> bool {
    known(state, machine).is_some_and(|known| known.profiles.len() >= 2)
}

pub fn profile(state: &AppState, machine: MachineId, id: ProfileId) -> Option<&Profile> {
    known(state, machine)?
        .profiles
        .iter()
        .find(|profile| profile.id == id)
}

/// The program the profile's agents run in: Claude Code for a profile the app does not know.
pub fn harness(state: &AppState, machine: MachineId, id: ProfileId) -> HarnessKind {
    profile(state, machine, id).map_or_else(HarnessKind::default, |profile| profile.harness)
}

/// The same as the interface names it.
pub fn product(state: &AppState, machine: MachineId, id: ProfileId) -> Product {
    profile(state, machine, id).map_or(Product::ClaudeCode, Product::of_profile)
}

pub fn color(state: &AppState, machine: MachineId, id: ProfileId) -> ProfileColor {
    match known(state, machine) {
        Some(known) => state.prefs.profiles.color(&known.daemon.machine, id),
        None => ProfileColor::for_id(id),
    }
}

/// The profile's label, whatever the number of profiles.
pub fn label_of(state: &AppState, machine: MachineId, id: ProfileId) -> Option<ProfileLabel> {
    let known = known(state, machine)?;
    let profile = profile(state, machine, id)?;
    let prefs = &state.prefs.profiles;
    Some(ProfileLabel {
        id,
        name: profile.name.clone(),
        color: color(state, machine, id),
        letters: prefs.letters(&known.daemon.machine, id, &profile.name),
    })
}

/// The label an agent, a folder or a session shows: `None` with fewer than two profiles.
pub fn label(state: &AppState, machine: MachineId, id: ProfileId) -> Option<ProfileLabel> {
    shows_labels(state, machine)
        .then(|| label_of(state, machine, id))
        .flatten()
}

/// Every profile's label, in the order chosen in the Profiles page.
pub fn labels(state: &AppState, machine: MachineId) -> Vec<ProfileLabel> {
    ordered_ids(state, machine)
        .into_iter()
        .filter_map(|id| label_of(state, machine, id))
        .collect()
}

/// The machine's profiles in the order chosen in the Profiles page, else the daemon's, those of one
/// program together.
pub fn ordered_ids(state: &AppState, machine: MachineId) -> Vec<ProfileId> {
    let Some(known) = known(state, machine) else {
        return Vec::new();
    };
    let ids: Vec<ProfileId> = known.profiles.iter().map(|profile| profile.id).collect();
    let mut ordered = state.prefs.profiles.ordered(&known.daemon.machine, &ids);
    ordered.sort_by_key(|id| product(state, machine, *id));
    ordered
}

/// Puts `profile` just above `before`, or last, in the order of the machine the Profiles page
/// shows, as a drop there does.
pub fn drop_profile(state: &mut AppState, profile: ProfileId, before: Option<ProfileId>) {
    let Some(ProfilesPage::List(view)) = state.ui.pages.profiles() else {
        return;
    };
    let machine = view.machine;
    let mut order = ordered_ids(state, machine);
    if !order.contains(&profile) {
        return;
    }
    order.retain(|other| *other != profile);
    let at = before
        .and_then(|before| order.iter().position(|other| *other == before))
        .unwrap_or(order.len());
    order.insert(at, profile);
    save_order(state, machine, order);
}

/// Moves `profile` past the next profile of its program up or down, as Alt+Up and Alt+Down on its
/// card do.
pub fn step_profile(
    state: &mut AppState,
    machine: MachineId,
    profile: ProfileId,
    direction: Direction,
) {
    let mut order = ordered_ids(state, machine);
    let Some(at) = order.iter().position(|other| *other == profile) else {
        return;
    };
    let to = match direction {
        Direction::Up => at.checked_sub(1),
        Direction::Down => Some(at + 1).filter(|to| *to < order.len()),
    };
    let Some(to) = to else {
        return;
    };
    order.swap(at, to);
    save_order(state, machine, order);
}

pub(super) fn save_order(state: &mut AppState, machine: MachineId, order: Vec<ProfileId>) {
    let Some(name) = known(state, machine).map(|known| known.daemon.machine.clone()) else {
        return;
    };
    state.prefs.profiles.set_order(&name, order);
}

/// How a profile's agents pay for their model.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Billing {
    /// A Claude subscription's plan, with its windows. Also a profile whose sign-in the daemon
    /// cannot tell, or has not told yet.
    Plan,
    /// An Anthropic Console login: billed per token at API prices, with no plan limits.
    Console,
    /// The daemon's `ANTHROPIC_API_KEY` or `ANTHROPIC_AUTH_TOKEN`: no plan limits.
    Environment,
    NotSignedIn,
    /// Another provider, such as Amazon Bedrock, which the profile's settings choose: it needs no
    /// Claude login, and has no plan limits.
    Provider(ClaudeRoute),
    /// An ACP program's own sign-in and models: the program tells no plan.
    OwnModels,
    /// A model server that Yetack starts: nothing is billed, and no sign-in is needed.
    ModelServer,
}

/// What the app says of the usage of an ACP profile.
pub const OWN_MODELS_NOTE: &str =
    "Its own settings choose its models and its sign-in. It reports no plan usage.";

const MODEL_SERVER_NOTE: &str =
    "Its model runs on a server that Yetack starts. It has no plan and no limits.";
const SENT_LOGIN_NOTE: &str = "Its model server gets your Claude login. The account's limits and prices still apply, and do not show here.";

/// What the app says of the usage of a profile with a model server.
pub fn model_server_note(state: &AppState, machine: MachineId, id: ProfileId) -> &'static str {
    match profile(state, machine, id) {
        Some(profile) if !model_servers::needs_no_login(profile) => SENT_LOGIN_NOTE,
        _ => MODEL_SERVER_NOTE,
    }
}

pub fn billing(state: &AppState, machine: MachineId, id: ProfileId) -> Billing {
    if picks_server(state, machine, id) {
        return Billing::ModelServer;
    }
    let sign_ins = known(state, machine).map(|known| &known.sign_ins);
    if let Some(route) = sign_ins
        .and_then(|sign_ins| sign_ins.route(id))
        .filter(|route| *route != ClaudeRoute::Anthropic)
    {
        return Billing::Provider(route);
    }
    if profile(state, machine, id)
        .is_some_and(|profile| profile.credentials == CredentialSource::Environment)
    {
        return Billing::Environment;
    }
    if harness(state, machine, id) == HarnessKind::Acp {
        return Billing::OwnModels;
    }
    match sign_ins.and_then(|sign_ins| sign_ins.sign_in(id)) {
        Some(SignIn::NotSignedIn) => Billing::NotSignedIn,
        _ if sign_ins.and_then(|sign_ins| sign_ins.login(id)) == Some(LoginKind::Console) => {
            Billing::Console
        }
        Some(SignIn::SignedIn | SignIn::Unknown) | None => Billing::Plan,
    }
}

/// Whether the profile picks a model server, also before the machine listed its servers.
fn picks_server(state: &AppState, machine: MachineId, id: ProfileId) -> bool {
    profile(state, machine, id).is_some_and(|profile| profile.model_server.is_some())
}

/// What the profile's agents spent on `machine`, at API prices, since the count started. `None` too
/// for a program that says no cost.
pub fn spend(state: &AppState, machine: MachineId, id: ProfileId) -> Option<ProfileSpend> {
    if harnesses::lacks(
        state,
        machine,
        harness(state, machine, id),
        Capability::Cost,
    ) {
        return None;
    }
    known(state, machine)?.sign_ins.spend(id)
}

/// The profile's plan usage: the default profile's comes apart from the others'. A profile with a
/// model server has none, though the daemon may have read one before it picked the server.
pub fn plan_usage(state: &AppState, machine: MachineId, id: ProfileId) -> Option<&PlanUsage> {
    if picks_server(state, machine, id) {
        return None;
    }
    let known = known(state, machine)?;
    if id.is_default() {
        return Some(&known.plan_usage);
    }
    known.other_plan_usage.get(&id)
}

/// Whether the window reset after Claude Code last reported it: its numbers are from a window
/// that ended, and no turn of the profile has reported the new one yet.
pub fn has_reset(window: &WindowUsage, now: SystemTime) -> bool {
    window
        .resets_at
        .and_then(Timestamp::to_system_time)
        .is_some_and(|reset| reset <= now)
}

/// The window's utilization, unless it [`has_reset`].
pub fn current_utilization(window: &WindowUsage, now: SystemTime) -> Option<f64> {
    if has_reset(window, now) {
        return None;
    }
    window.utilization
}

/// When Claude Code last reported the profile's plan: its latest window's update. `None` from a
/// daemon that predates it.
pub fn updated_at(usage: &PlanUsage) -> Option<Timestamp> {
    usage
        .windows
        .values()
        .filter_map(|window| window.updated_at)
        .max()
}

pub fn window_percent(
    usage: Option<&PlanUsage>,
    window: UsageWindow,
    now: SystemTime,
) -> Option<u8> {
    let utilization = current_utilization(usage?.windows.get(&window)?, now)?;
    Some(format::percent(utilization))
}

/// The five-hour window, which the chip shows; another window when Claude Code reported only
/// that one, or when the five-hour one has reset since.
pub fn plan_percent(usage: &PlanUsage, now: SystemTime) -> Option<u8> {
    let any = || {
        usage
            .windows
            .values()
            .find_map(|window| current_utilization(window, now))
    };
    window_percent(Some(usage), UsageWindow::FiveHour, now).or_else(|| any().map(format::percent))
}

/// What the header's Plan chip shows for the selected agent's profile.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum PlanChip {
    /// The plan's percent, `None` while Claude Code has reported none.
    Percent(Option<u8>),
    /// What a Console login's agents spent on the machine, `None` from an older daemon.
    Console(Option<CostUsd>),
    Environment,
    NotSignedIn,
    Provider(ClaudeRoute),
    OwnModels,
    ModelServer,
}

pub fn plan_chip(state: &AppState, machine: MachineId, id: ProfileId, now: SystemTime) -> PlanChip {
    match billing(state, machine, id) {
        Billing::Console => PlanChip::Console(spend(state, machine, id).map(|spend| spend.spent)),
        Billing::Environment => PlanChip::Environment,
        Billing::NotSignedIn => PlanChip::NotSignedIn,
        Billing::Provider(route) => PlanChip::Provider(route),
        Billing::OwnModels => PlanChip::OwnModels,
        Billing::ModelServer => PlanChip::ModelServer,
        Billing::Plan => PlanChip::Percent(
            plan_usage(state, machine, id).and_then(|usage| plan_percent(usage, now)),
        ),
    }
}

/// The short note of usage on a closed card of the Profiles page, before the profile's state.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CardUsage {
    /// "$5.47 on devbox" for a Console login, the fullest window for a plan: "7-day 53%".
    pub text: String,
    /// The fullest window is close to its limit.
    pub near_limit: bool,
}

/// `None` for a profile that is neither a plan with a window reported nor a Console login
/// with a spend.
pub fn card_usage(
    state: &AppState,
    machine: MachineId,
    id: ProfileId,
    now: SystemTime,
) -> Option<CardUsage> {
    match billing(state, machine, id) {
        Billing::Console => {
            let spent = spend(state, machine, id)?.spent;
            let machine_name = &known(state, machine)?.daemon.machine;
            Some(CardUsage {
                text: format!("{} on {machine_name}", format::cost(spent)),
                near_limit: false,
            })
        }
        Billing::Plan => {
            let windows = plan_usage(state, machine, id)?.windows.iter();
            let (window, percent) = windows
                .filter(|(window, _)| **window != UsageWindow::Overage)
                .filter_map(|(window, usage)| {
                    let utilization = current_utilization(usage, now)?;
                    Some((*window, format::percent(utilization)))
                })
                .max_by_key(|(_, percent)| *percent)?;
            Some(CardUsage {
                text: format!("{} {percent}%", format::window_short_label(window)),
                near_limit: percent >= format::CLOSE_TO_LIMIT_PERCENT,
            })
        }
        Billing::Environment
        | Billing::NotSignedIn
        | Billing::Provider(_)
        | Billing::OwnModels
        | Billing::ModelServer => None,
    }
}

/// The plan card's profiles: the agent's first, then the others in the chosen order.
pub fn plan_card_profiles(
    state: &AppState,
    machine: MachineId,
    agent_profile: ProfileId,
) -> Vec<ProfileId> {
    let ordered = ordered_ids(state, machine);
    let mut ids: Vec<ProfileId> = Vec::with_capacity(ordered.len());
    if ordered.contains(&agent_profile) {
        ids.push(agent_profile);
    }
    ids.extend(ordered.into_iter().filter(|&id| id != agent_profile));
    ids
}

/// The agent whose profile the new agent copies: the agent selected when the page opened, when
/// it runs on the page's machine, else the last one started there.
fn copied_profile_agent<'state>(
    state: &'state AppState,
    form: &NewAgentForm,
) -> Option<&'state AgentSummary> {
    let machine = form.machine;
    let on_machine = |agent: &AgentId| MachineId::of(*agent) == machine;
    form.selected
        .filter(on_machine)
        .and_then(|agent| state.agents.get(&agent))
        .or_else(|| {
            state
                .agents
                .values()
                .filter(|entry| on_machine(&entry.id()))
                .max_by_key(|entry| entry.summary.started_at)
        })
        .map(|entry| &entry.summary)
}

/// The profile a new agent runs with: the one picked, else the copied agent's, else the default
/// one. A profile the daemon no longer has counts as none. The folder plays no part.
pub fn new_agent_profile(state: &AppState, form: &NewAgentForm) -> ProfileId {
    let machine = form.machine;
    let has = |id: &ProfileId| profile(state, machine, *id).is_some();
    form.profile
        .filter(has)
        .or_else(|| {
            copied_profile_agent(state, form)
                .map(|agent| agent.profile)
                .filter(has)
        })
        .unwrap_or(ProfileId::DEFAULT)
}

/// The profile menu's title: why the button shows the profile it shows.
pub fn picker_title(state: &AppState, form: &NewAgentForm) -> String {
    let copied = copied_profile_agent(state, form).and_then(|agent| {
        let profile = profile(state, form.machine, agent.profile)?;
        Some((agent.id, profile))
    });
    match copied {
        Some((agent, profile)) if form.selected == Some(agent) => {
            format!("Profile · {} runs the selected agent", profile.name)
        }
        Some((_, profile)) => format!("Profile · {} ran the last agent started", profile.name),
        None => "Profile · the default profile".to_owned(),
    }
}

/// What the profile menu says under a profile's name.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChoiceDetail {
    Plan {
        five_hour: Option<u8>,
        seven_day: Option<u8>,
    },
    /// A Console login, billed per token.
    Console,
    Environment,
    NotSignedIn,
    Provider(ClaudeRoute),
    OwnModels,
    ModelServer,
}

/// A part of what the menu says under a profile's name.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DetailPart {
    pub text: String,
    /// It calls for a look: no login, or a plan window close to its limit.
    pub warns: bool,
}

impl ChoiceDetail {
    /// The words for a profile of `harness`, one part after the other.
    pub fn parts(self, harness: HarnessKind) -> Vec<DetailPart> {
        let plain = |text: &str| DetailPart {
            text: text.to_owned(),
            warns: false,
        };
        match self {
            Self::OwnModels => vec![plain("Its own sign-in and models")],
            Self::ModelServer => vec![plain("A model server that starts with the first message")],
            Self::Console => vec![plain(match harness {
                HarnessKind::ClaudeCode => "API billing (Console), billed per token",
                HarnessKind::Codex | HarnessKind::Acp => "API key, billed per token",
            })],
            Self::Environment => vec![plain(
                "API key or token from the environment, no plan limits",
            )],
            Self::NotSignedIn => vec![DetailPart {
                text: sign_in_card::NOT_SIGNED_IN.to_owned(),
                warns: true,
            }],
            Self::Provider(route) => vec![plain(&format!(
                "{}, no Claude login needed",
                format::route_label(route)
            ))],
            Self::Plan {
                five_hour,
                seven_day,
            } => vec![
                plain("Subscription · "),
                DetailPart {
                    text: format!("5-hour {}", usage_words::percent_text(five_hour)),
                    warns: five_hour
                        .is_some_and(|percent| percent >= format::CLOSE_TO_LIMIT_PERCENT),
                },
                plain(&format!(
                    " · 7-day {}",
                    usage_words::percent_text(seven_day)
                )),
            ],
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProfileChoice {
    pub label: ProfileLabel,
    pub program: Product,
    pub detail: ChoiceDetail,
}

/// `items` by program, each in its own order. The programs come in the order of `Product`.
pub fn by_program<T>(items: Vec<T>, program: impl Fn(&T) -> Product) -> Vec<(Product, Vec<T>)> {
    let mut groups: BTreeMap<Product, Vec<T>> = BTreeMap::new();
    for item in items {
        groups.entry(program(&item)).or_default().push(item);
    }
    groups.into_iter().collect()
}

pub fn choices(state: &AppState, machine: MachineId, now: SystemTime) -> Vec<ProfileChoice> {
    let all = labels(state, machine).into_iter();
    let choices = all.map(|label| {
        let detail = match billing(state, machine, label.id) {
            Billing::Console => ChoiceDetail::Console,
            Billing::Environment => ChoiceDetail::Environment,
            Billing::NotSignedIn => ChoiceDetail::NotSignedIn,
            Billing::Provider(route) => ChoiceDetail::Provider(route),
            Billing::OwnModels => ChoiceDetail::OwnModels,
            Billing::ModelServer => ChoiceDetail::ModelServer,
            Billing::Plan => {
                let usage = plan_usage(state, machine, label.id);
                ChoiceDetail::Plan {
                    five_hour: window_percent(usage, UsageWindow::FiveHour, now),
                    seven_day: window_percent(usage, UsageWindow::SevenDay, now),
                }
            }
        };
        ProfileChoice {
            program: product(state, machine, label.id),
            label,
            detail,
        }
    });
    choices.collect()
}

/// The new agent page's profile menu picks a profile for as long as the page stays on its
/// machine. The resume list then shows that profile's sessions, with the first one highlighted.
pub fn pick_new_agent_profile(state: &mut AppState, drafts: &mut Drafts, id: ProfileId) {
    actions::change_new_agent_profile(state, |form| {
        form.profile = Some(id);
        form.menu = None;
        form.defaults_folder = claude_defaults::field_folder(drafts);
        drafts.new_agent.sessions.highlighted = 0;
    });
}

/// The profile whose sessions the "Resume a session" tab lists: the page's profile. `None` when
/// the machine has one profile, and the tab then lists every session.
pub fn resume_profile(state: &AppState) -> Option<ProfileId> {
    let form = state.ui.pages.new_agent()?;
    shows_labels(state, form.machine).then(|| new_agent_profile(state, form))
}

/// The turn of an agent that found no login, while no message went after it: the chat shows it
/// as a card, in place of its notice and its turn end.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SignInTurn {
    pub turn_end: ItemId,
    /// The daemon's notice, which says the same in text.
    pub notice: Option<ItemId>,
    /// The message Claude Code did not get.
    pub message: Option<UserMessage>,
}

/// `None` in a profile whose model server refused the made-up token: the notice says what to do,
/// and no sign-in helps.
pub fn sign_in_turn(state: &AppState, entry: &AgentEntry) -> Option<SignInTurn> {
    let machine = MachineId::of(entry.id());
    if profile(state, machine, entry.summary.profile).is_some_and(model_servers::needs_no_login) {
        return None;
    }
    let items: Vec<&TranscriptItem> = entry
        .transcript
        .items()
        .filter(|item| item.parent.is_none())
        .collect();
    let end = items
        .iter()
        .rposition(|item| matches!(item.body, ItemBody::TurnEnd(_) | ItemBody::UserMessage(_)))?;
    let turn_end = items.get(end)?;
    let ItemBody::TurnEnd(ended) = &turn_end.body else {
        return None;
    };
    if ended.outcome != TurnOutcome::NotSignedIn {
        return None;
    }
    let before = items.get(..end).unwrap_or_default();
    let notice = before
        .last()
        .filter(|item| {
            matches!(
                item.body,
                ItemBody::Notice {
                    kind: NoticeKind::Plain,
                    ..
                }
            )
        })
        .map(|item| item.id);
    let message = before.iter().rev().find_map(|item| match &item.body {
        ItemBody::UserMessage(message) => Some(message.clone()),
        _ => None,
    });
    Some(SignInTurn {
        turn_end: turn_end.id,
        notice,
        message,
    })
}

/// Whether Claude Code refused the API key or token the profile takes from the daemon's
/// environment. With neither variable set, Claude Code used the folder's login instead. The daemon
/// says nothing of Codex's variables.
pub fn credentials_refused(state: &AppState, machine: MachineId, id: ProfileId) -> bool {
    known(state, machine)
        .is_some_and(|known| known.sign_ins.environment_credentials == EnvironmentCredentials::Set)
        && profile(state, machine, id).is_some_and(|profile| {
            profile.credentials == CredentialSource::Environment
                && profile.harness == HarnessKind::ClaudeCode
        })
}

/// Whether "Send the message again" sends: the profile signed in since the turn failed, or no
/// check can end the wait; the app holds the message, and the card has not sent it yet. No check
/// ends the wait when the daemon cannot see the sign-in (a login in the macOS Keychain, or a
/// Console key, which it cannot date), or when the profile's credentials come from the
/// environment. A login from before the failure keeps the wait: Claude Code failed on it, as on
/// an OAuth session it could not refresh, and the same message would fail again at once.
pub fn can_send_again(state: &AppState, entry: &AgentEntry, turn: &SignInTurn) -> bool {
    let id = entry.summary.profile;
    let machine = MachineId::of(entry.id());
    let checked = known(state, machine).and_then(|known| known.sign_ins.sign_in(id));
    let cannot_tell = checked == Some(SignIn::Unknown)
        || profile(state, machine, id)
            .is_some_and(|profile| profile.credentials == CredentialSource::Environment);
    let signed_in = entry.summary.sign_in_wait == SignInWait::NotWaiting || cannot_tell;
    signed_in && turn.message.is_some() && entry.sent_again != Some(turn.turn_end)
}

/// Whether the agent's sign-in card shows, and its "Send the message again" sends.
pub fn sends_again(state: &AppState, agent: AgentId) -> bool {
    let Some(entry) = state.agents.get(&agent) else {
        return false;
    };
    sign_in_turn(state, entry).is_some_and(|turn| can_send_again(state, entry, &turn))
}

/// Sends the message of the turn that found no login again, once.
pub fn send_again(state: &mut AppState, agent: AgentId) -> Vec<Outgoing> {
    let Some(entry) = state.agents.get(&agent) else {
        return Vec::new();
    };
    let Some(turn) = sign_in_turn(state, entry).filter(|turn| can_send_again(state, entry, turn))
    else {
        return Vec::new();
    };
    let Some(message) = turn.message else {
        return Vec::new();
    };
    if let Some(entry) = state.agents.get_mut(&agent) {
        entry.sent_again = Some(turn.turn_end);
    }
    state.ui.chat_scrolled_up.remove(&agent);
    state.ui.jump_chat();
    let prompt = Prompt {
        text: message.text,
        images: message.images,
    };
    vec![Outgoing {
        request: Request::AgentPrompt(PromptParams {
            agent,
            prompt,
            delivery: PromptDelivery::Steer,
        }),
        purpose: Purpose::SendAgain {
            agent,
            turn_end: turn.turn_end,
        },
        to: MachineId::of(agent),
    }]
}

/// The message did not go: the card offers to send it again.
pub fn send_again_failed(state: &mut AppState, agent: AgentId, turn_end: ItemId, error: &str) {
    if let Some(entry) = state.agents.get_mut(&agent) {
        entry.sent_again.take_if(|sent| *sent == turn_end);
    }
    state
        .ui
        .report(format!("The message was not sent: {error}"));
}

/// The agent's status as its turn sees it: an agent that waits only for its profile's sign-in
/// has no turn running, so the composer sends, and nothing stops or is lost on close.
pub fn turn_status(summary: &AgentSummary) -> AgentStatus {
    let only_sign_in = summary.sign_in_wait == SignInWait::Waiting && summary.pending_count == 0;
    if only_sign_in && summary.status == AgentStatus::NeedsYou {
        return AgentStatus::Idle;
    }
    summary.status
}

/// The sidebar's second line for an agent whose turn found no login.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SignInLine {
    /// The agent waits for its profile's sign-in: "Work is not signed in".
    NotSignedIn(String),
    /// The profile signed in, and the message waits to go again.
    SendAgain,
}

impl SignInLine {
    pub fn text(&self) -> &str {
        match self {
            Self::NotSignedIn(text) => text,
            Self::SendAgain => "Signed in: send the message again",
        }
    }
}

/// The sidebar's line for an agent whose turn found no login, until its message goes again.
pub fn sign_in_line(state: &AppState, entry: &AgentEntry) -> Option<SignInLine> {
    if entry.summary.sign_in_wait == SignInWait::NotWaiting {
        return sends_again(state, entry.id()).then_some(SignInLine::SendAgain);
    }
    let line = match profile(state, MachineId::of(entry.id()), entry.summary.profile) {
        Some(profile) if model_servers::needs_no_login(profile) => {
            model_servers::REFUSED_LINE.to_owned()
        }
        Some(profile) => format!("{} is not signed in", profile.name),
        None => sign_in_card::NOT_SIGNED_IN.to_owned(),
    };
    Some(SignInLine::NotSignedIn(line))
}

/// How many agents besides `agent`, on its machine, wait for the same profile's sign-in.
pub fn others_waiting(state: &AppState, agent: AgentId, id: ProfileId) -> usize {
    let machine = MachineId::of(agent);
    let others = state.agents.values().filter(|entry| {
        entry.id() != agent
            && MachineId::of(entry.id()) == machine
            && entry.summary.profile == id
            && entry.summary.sign_in_wait == SignInWait::Waiting
    });
    others.count()
}

/// The agents of a profile of `machine`, running or not.
pub fn agent_count(state: &AppState, machine: MachineId, id: ProfileId) -> usize {
    let agents = state.agents.values();
    agents
        .filter(|entry| MachineId::of(entry.id()) == machine && entry.summary.profile == id)
        .count()
}

/// `profiles.list` to `machine`, when the window needs its sign-in states and they are not on
/// their way.
pub fn list_request(state: &mut AppState, machine: MachineId) -> Option<Outgoing> {
    let known = state.machines.get_mut(machine)?;
    let sign_ins = &mut known.sign_ins;
    if known.profiles.is_empty() || sign_ins.checked_at.is_some() || sign_ins.checking {
        return None;
    }
    sign_ins.checking = true;
    Some(Outgoing {
        request: Request::ProfilesList,
        purpose: Purpose::Profiles,
        to: machine,
    })
}

/// "Check again": the daemon looks at the profiles' folders, and ends the waits of the agents
/// whose profile signed in since.
pub fn check_again(state: &mut AppState, machine: MachineId) {
    if let Some(known) = state.machines.get_mut(machine) {
        known.sign_ins.refresh();
    }
}

/// The Profiles page: a machine's profiles, or one of the page's steps.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProfilesPage {
    List(ProfilesView),
    /// "Add a profile".
    Add(AddProfileForm),
    /// "Copy to another machine".
    Copy(CopyProfilesForm),
    /// "Add a model server".
    Server(AddServerForm),
}

impl ProfilesPage {
    /// The machine whose profiles the page is about.
    pub fn machine(&self) -> MachineId {
        match self {
            Self::List(view) => view.machine,
            Self::Add(form) => form.machine,
            Self::Copy(form) => form.back.machine,
            Self::Server(form) => form.machine,
        }
    }

    /// Closes the open machine dropdown. Returns whether one was open.
    pub fn close_menu(&mut self) -> bool {
        match self {
            Self::List(view) => {
                std::mem::take(&mut view.machine_menu) | std::mem::take(&mut view.server_menu)
            }
            Self::Copy(form) => std::mem::take(&mut form.menu),
            Self::Add(form) => {
                std::mem::take(&mut form.program_menu) | std::mem::take(&mut form.server_menu)
            }
            Self::Server(_) => false,
        }
    }
}

/// The Profiles page's list: which machine's profiles it shows, and which card is open.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ProfilesView {
    pub machine: MachineId,
    pub expanded: Option<ProfileId>,
    /// The machine dropdown is open.
    pub machine_menu: bool,
    /// The login the user picked for the open card's sign-in command. `None` shows the one the
    /// daemon finds for the profile, which may arrive after the card opened.
    pub login: Option<LoginKind>,
    /// The model server whose card is open.
    pub server: Option<ModelServerId>,
    /// The open card's list of model servers is open.
    pub server_menu: bool,
}

/// Shows the Profiles page's list, with the card of `expanded` open. A Profiles page already
/// open is shown as it is, on its list or one of its steps, unless a card is to open.
///
/// It shows the profiles of the machine the page is about, else the new agent page's when it has
/// the focus, else the selected agent's.
pub fn open_profiles(state: &mut AppState, expanded: Option<ProfileId>) {
    if let Some(form) = state.ui.pages.new_agent_mut() {
        form.menu = None;
    }
    state.ui.popover = None;
    let machine = match state.ui.pages.profiles() {
        Some(_) if expanded.is_none() => {
            pages::show(state, PageKey::Profiles);
            return;
        }
        Some(page) => page.machine(),
        None => match (state.ui.pages.focused(), state.ui.pages.new_agent()) {
            (Some(PageKey::NewAgent), Some(form)) => form.machine,
            _ => match state.selected_machine() {
                Some(machine) => machine,
                // No machine has profiles to list.
                None => return,
            },
        },
    };
    show_list(state, machine, expanded);
}

/// Shows the Profiles page's list of `machine`, whatever the page showed.
pub fn open_profiles_of(state: &mut AppState, machine: MachineId) {
    show_list(state, machine, None);
}

fn show_list(state: &mut AppState, machine: MachineId, expanded: Option<ProfileId>) {
    pages::replace(
        state,
        Page::Profiles(ProfilesPage::List(ProfilesView {
            machine,
            expanded,
            ..ProfilesView::default()
        })),
    );
    check_again(state, machine);
}

/// Closes the open cards of the list, a profile's and a model server's.
pub fn close_cards(state: &mut AppState) {
    if let Some(ProfilesPage::List(view)) = state.ui.pages.profiles_mut() {
        *view = ProfilesView {
            machine: view.machine,
            ..ProfilesView::default()
        };
    }
}

/// Shows another machine's profiles in the "Profiles" page.
pub fn pick_profiles_machine(state: &mut AppState, machine: MachineId) {
    let Some(ProfilesPage::List(view)) = state.ui.pages.profiles_mut() else {
        return;
    };
    view.machine_menu = false;
    if view.machine != machine {
        view.machine = machine;
        view.expanded = None;
        view.server = None;
        view.server_menu = false;
        check_again(state, machine);
    }
}

/// Opens or closes the page's machine dropdown.
pub fn toggle_machine_menu(state: &mut AppState) {
    if let Some(ProfilesPage::List(view)) = state.ui.pages.profiles_mut() {
        view.machine_menu = !view.machine_menu;
    }
}

/// A click elsewhere in the page closes its machine dropdown.
pub fn close_machine_menu(state: &mut AppState) {
    if let Some(ProfilesPage::List(view)) = state.ui.pages.profiles_mut() {
        view.machine_menu = false;
    }
}

pub fn toggle_profile(state: &mut AppState, id: ProfileId) {
    if let Some(ProfilesPage::List(view)) = state.ui.pages.profiles_mut() {
        view.expanded = (view.expanded != Some(id)).then_some(id);
        view.login = None;
        view.server_menu = false;
    }
}

/// The login a profile's sign-in command makes: the one the user `picked`, else the one the
/// daemon last found, else a subscription's.
pub fn shown_login(
    state: &AppState,
    machine: MachineId,
    id: ProfileId,
    picked: Option<LoginKind>,
) -> LoginKind {
    picked
        .or_else(|| state.machines.get(machine)?.sign_ins.login(id))
        .unwrap_or_default()
}

/// Picks the login the open card's sign-in command makes.
pub fn pick_card_login(state: &mut AppState, kind: LoginKind) {
    if let Some(ProfilesPage::List(view)) = state.ui.pages.profiles_mut() {
        view.login = Some(kind);
    }
}

pub fn set_color(state: &mut AppState, machine: MachineId, id: ProfileId, color: ProfileColor) {
    let Some(name) = known(state, machine).map(|known| known.daemon.machine.clone()) else {
        return;
    };
    state.prefs.profiles.set_color(&name, id, color);
}

/// Sets the letters that stand for the profile, those of its name when `typed` holds none.
pub fn set_letters(state: &mut AppState, machine: MachineId, id: ProfileId, typed: &str) {
    let Some(name) = known(state, machine).map(|known| known.daemon.machine.clone()) else {
        return;
    };
    let letters = ProfileLetters::new(typed);
    state.prefs.profiles.set_letters(&name, id, letters);
}

/// Renames the profile, when the name changed and is not empty.
pub fn rename_profile(
    state: &AppState,
    machine: MachineId,
    id: ProfileId,
    name: &str,
) -> Vec<Outgoing> {
    let name = name.trim();
    let unchanged = profile(state, machine, id).is_none_or(|profile| profile.name == name);
    if name.is_empty() || unchanged {
        return Vec::new();
    }
    change_request(
        machine,
        ProfileChangeParams {
            profile: id,
            name: Some(name.to_owned()),
            credentials: None,
            program: None,
            model_server: None,
            model_server_login: None,
        },
    )
}

pub fn set_environment_credentials(machine: MachineId, id: ProfileId, uses: bool) -> Vec<Outgoing> {
    change_request(
        machine,
        ProfileChangeParams {
            profile: id,
            name: None,
            credentials: Some(credentials(uses)),
            program: None,
            model_server: None,
            model_server_login: None,
        },
    )
}

fn credentials(uses_environment: bool) -> CredentialSource {
    if uses_environment {
        CredentialSource::Environment
    } else {
        CredentialSource::SignIn
    }
}

pub(super) fn change_request(machine: MachineId, params: ProfileChangeParams) -> Vec<Outgoing> {
    vec![Outgoing {
        request: Request::ProfilesChange(params),
        purpose: Purpose::ProfileChanged,
        to: machine,
    }]
}

/// Why a profile cannot be removed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RemoveBlock {
    /// The default profile is the login `claude` has without the cockpit.
    Default,
    /// Agents use it, running or not: an agent keeps its profile.
    InUse(usize),
}

pub fn remove_block(state: &AppState, machine: MachineId, id: ProfileId) -> Option<RemoveBlock> {
    if id.is_default() {
        return Some(RemoveBlock::Default);
    }
    let count = agent_count(state, machine, id);
    (count > 0).then_some(RemoveBlock::InUse(count))
}

pub fn remove_profile(state: &mut AppState, machine: MachineId, id: ProfileId) -> Vec<Outgoing> {
    if remove_block(state, machine, id).is_some() {
        return Vec::new();
    }
    if let Some(ProfilesPage::List(view)) = state.ui.pages.profiles_mut() {
        view.expanded.take_if(|expanded| *expanded == id);
    }
    vec![Outgoing {
        request: Request::ProfilesRemove(ProfileParams { profile: id }),
        purpose: Purpose::Action,
        to: machine,
    }]
}

/// The "Add a profile" page. Its text fields are in the drafts.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AddProfileForm {
    /// The machine whose daemon adds the profile.
    pub machine: MachineId,
    /// The program its agents run in.
    pub program: Product,
    /// The list of programs is open.
    pub program_menu: bool,
    pub color: ProfileColor,
    pub use_environment: bool,
    /// The login the user picked for the sign-in command. `None` shows the one the daemon finds.
    pub login: Option<LoginKind>,
    /// The `profiles.add` request is on its way.
    pub adding: bool,
    /// The model server its agents wait for.
    pub model_server: Option<ModelServerId>,
    /// The list of model servers is open.
    pub server_menu: bool,
    pub server_login: ModelServerLogin,
    /// The profile, once the daemon added it: the page then shows how to sign in to it.
    pub added: Option<ProfileId>,
    /// Why the daemon refused the profile.
    pub error: Option<String>,
}

impl AddProfileForm {
    /// Another server starts without the profile's login: the user agreed to send it to the one
    /// picked before.
    pub fn pick_server(&mut self, server: Option<ModelServerId>) {
        self.server_menu = false;
        if self.model_server != server {
            self.model_server = server;
            self.server_login = ModelServerLogin::Placeholder;
        }
    }
}

pub fn open_add_profile(state: &mut AppState, drafts: &mut Drafts) {
    let Some(machine) = state
        .ui
        .pages
        .profiles()
        .map(ProfilesPage::machine)
        .or_else(|| state.selected_machine())
    else {
        return;
    };
    state.ui.popover = None;
    state
        .ui
        .pages
        .replace(Page::Profiles(ProfilesPage::Add(AddProfileForm {
            machine,
            program: Product::ClaudeCode,
            program_menu: false,
            color: free_color(state, machine),
            use_environment: false,
            login: None,
            adding: false,
            model_server: None,
            server_menu: false,
            server_login: ModelServerLogin::Placeholder,
            added: None,
            error: None,
        })));
    drafts.add_profile = Default::default();
}

/// The first color no profile has, else the one the next id would take.
pub fn free_color(state: &AppState, machine: MachineId) -> ProfileColor {
    let profiles = known(state, machine).map_or(&[][..], |known| known.profiles.as_slice());
    let taken: Vec<ProfileColor> = profiles
        .iter()
        .map(|profile| color(state, machine, profile.id))
        .collect();
    let free = ProfileColor::VARIANTS
        .iter()
        .copied()
        .find(|color| !taken.contains(color));
    let next = profiles.iter().map(|profile| profile.id).max();
    let next_id = next.and_then(ProfileId::next).unwrap_or(ProfileId::DEFAULT);
    free.unwrap_or_else(|| ProfileColor::for_id(next_id))
}

/// The programs a new profile of `machine` can run, as its daemon lists them: for the ACP, those
/// the app knows and any other.
pub fn programs(state: &AppState, machine: MachineId) -> Vec<Product> {
    let known = state.machines.get(machine);
    let offered = |product: &Product| {
        known.is_some_and(|known| {
            let mut harnesses = known.harnesses.iter();
            harnesses.any(|info| info.kind == product.harness())
        })
    };
    Product::VARIANTS.iter().copied().filter(offered).collect()
}

/// Picks the program of the profile to add, with its usual command, unless the daemon is adding
/// it. Returns the folder field's new text while the folder follows the name.
pub fn pick_program(state: &mut AppState, drafts: &mut Drafts, program: Product) -> Option<String> {
    match state.ui.pages.profiles_mut() {
        Some(ProfilesPage::Add(form)) if !form.adding => {
            form.program_menu = false;
            if form.program == program {
                return None;
            }
            form.program = program;
            form.error = None;
        }
        _ => return None,
    }
    let setup = program.acp_setup();
    let draft = &mut drafts.add_profile;
    draft.command = setup.map_or_else(String::new, |setup| setup.command.to_owned());
    draft.folder_variables =
        setup.map_or_else(String::new, |setup| setup.folder_variables.join(" "));
    let name = drafts.add_profile.name.clone();
    if name.trim().is_empty() {
        return None;
    }
    type_profile_name(state, drafts, name)
}

/// The folder the daemon proposes for a new profile named `name`: `.claude-<name>`, or
/// `.codex-<name>` for Codex, in the home folder, which the default profile's `.claude` shows,
/// with a number added when another profile has it. `None` when the default profile's folder is
/// elsewhere, as with `CLAUDE_CONFIG_DIR`, or relative, as from a home folder that is: the daemon
/// then proposes none.
pub fn proposed_folder(
    state: &AppState,
    machine: MachineId,
    name: &str,
    harness: HarnessKind,
) -> Option<String> {
    proposed_folder_after(state, machine, name, harness, &[])
}

/// The folder the daemon proposes, as [`proposed_folder`] says, once it has added profiles in the
/// folders `added`.
pub(super) fn proposed_folder_after(
    state: &AppState,
    machine: MachineId,
    name: &str,
    harness: HarnessKind,
    added: &[String],
) -> Option<String> {
    let default = profile(state, machine, ProfileId::DEFAULT)?;
    let text = default.folder.to_string_lossy();
    let style = PathStyle::of_text(&text);
    if style.file_name(&text) != Some(CLAUDE_HOME_FOLDER) || !style.is_absolute(&text) {
        return None;
    }
    let home = style.parent(&text)?;
    let folder_name = profile_folder_name(name, harness);
    let taken = |folder: &str| {
        let mut folders = known(state, machine)
            .into_iter()
            .flat_map(|known| &known.profiles);
        folders.any(|profile| style.same_path(&profile.folder.to_string_lossy(), folder))
            || added.iter().any(|other| style.same_path(other, folder))
    };
    let mut folder = style.join(home, &folder_name);
    let mut number: u32 = 2;
    while taken(&folder) {
        folder = style.join(home, &format!("{folder_name}{FOLDER_SEPARATOR}{number}"));
        number = number.saturating_add(1);
    }
    Some(style.shown(&folder).into_owned())
}

/// Keeps the typed name. Returns the folder field's new text while the folder follows the name.
pub fn type_profile_name(state: &AppState, drafts: &mut Drafts, name: String) -> Option<String> {
    let draft = &mut drafts.add_profile;
    draft.name = name;
    if draft.folder_typed {
        return None;
    }
    let (machine, harness) = match state.ui.pages.profiles() {
        Some(ProfilesPage::Add(form)) => (form.machine, form.program.harness()),
        _ => (state.selected_machine()?, HarnessKind::ClaudeCode),
    };
    let folder = proposed_folder(state, machine, &draft.name, harness).unwrap_or_default();
    draft.folder.clone_from(&folder);
    Some(folder)
}

pub fn type_profile_folder(drafts: &mut Drafts, folder: String) {
    let draft = &mut drafts.add_profile;
    draft.folder = folder;
    draft.folder_typed = true;
}

/// How the daemon runs the agents of the profile to add, as the form says it. `None` for a program
/// that is not of the ACP.
fn typed_program(program: Product, draft: &AddProfileDraft) -> Result<Option<AcpProgram>, String> {
    if program.harness() != HarnessKind::Acp {
        return Ok(None);
    }
    let command = ClaudeCommandLine::try_from(draft.command.trim().to_owned())
        .map_err(|error| format!("The command: {error}"))?;
    let names = draft
        .folder_variables
        .split(|character: char| character.is_whitespace() || character == ',')
        .filter(|name| !name.is_empty());
    let folder_variables = names
        .map(|name| FolderVariable::try_from(name.to_owned()))
        .collect::<Result<Vec<_>, _>>()
        .map_err(|error| format!("The folder's variables: {error}"))?;
    Ok(Some(AcpProgram {
        command,
        folder_variables,
    }))
}

/// Whether the form of a new profile has all that the daemon needs.
pub fn can_add_profile(form: &AddProfileForm, draft: &AddProfileDraft) -> bool {
    let has_command =
        form.program.harness() != HarnessKind::Acp || !draft.command.trim().is_empty();
    has_command && !draft.name.trim().is_empty() && !form.adding && form.added.is_none()
}

/// The program with another command. When that starts another program the app knows, the variables
/// that give it the profile's folder become its own, unless the user picked the present ones.
fn with_command(own: AcpProgram, command: ClaudeCommandLine) -> AcpProgram {
    let variables = |product: Product| -> Option<Vec<FolderVariable>> {
        let names = product.acp_setup()?.folder_variables.iter();
        let names = names.map(|&name| FolderVariable::try_from(name.to_owned()));
        names.collect::<Result<_, _>>().ok()
    };
    let before = Product::of_command(&own.command);
    let after = Product::of_command(&command);
    let untouched = variables(before).is_some_and(|names| names == own.folder_variables);
    let folder_variables = match variables(after) {
        Some(names) if after != before && untouched => names,
        _ => own.folder_variables,
    };
    AcpProgram {
        command,
        folder_variables,
    }
}

/// Changes the command of an ACP profile, which its agents run from their next start on. An empty
/// one, and the one it has, change nothing.
pub fn change_command(
    state: &mut AppState,
    machine: MachineId,
    id: ProfileId,
    typed: &str,
) -> Vec<Outgoing> {
    let own = profile(state, machine, id).and_then(|profile| profile.program.clone());
    let Some(own) = own.filter(|_| !typed.trim().is_empty()) else {
        return Vec::new();
    };
    let command = match ClaudeCommandLine::try_from(typed.trim().to_owned()) {
        Ok(command) if command == own.command => return Vec::new(),
        Ok(command) => command,
        Err(error) => {
            state
                .ui
                .report(format!("The command did not change: {error}"));
            return Vec::new();
        }
    };
    change_request(
        machine,
        ProfileChangeParams {
            profile: id,
            name: None,
            credentials: None,
            program: Some(with_command(own, command)),
            model_server: None,
            model_server_login: None,
        },
    )
}

pub fn with_add_form(state: &mut AppState, change: impl FnOnce(&mut AddProfileForm)) {
    if let Some(ProfilesPage::Add(form)) = state.ui.pages.profiles_mut() {
        change(form);
    }
}

/// Asks the daemon to add the profile. A folder left as proposed goes as none, so the daemon
/// picks a free one.
pub fn add_profile(state: &mut AppState, drafts: &Drafts) -> Vec<Outgoing> {
    let (style, home) = match state.ui.pages.profiles() {
        Some(ProfilesPage::Add(form)) => {
            let known = state.machines.get(form.machine);
            let style = known.map_or(PathStyle::Unix, |known| known.daemon.path_style());
            let home = known
                .and_then(|known| known.home.as_ref())
                .map(|home| home.to_string_lossy().into_owned());
            (style, home)
        }
        _ => return Vec::new(),
    };
    let Some(ProfilesPage::Add(form)) = state.ui.pages.profiles_mut() else {
        return Vec::new();
    };
    let draft = &drafts.add_profile;
    let name = draft.name.trim();
    if !can_add_profile(form, draft) {
        return Vec::new();
    }
    let program = match typed_program(form.program, draft) {
        Ok(program) => program,
        Err(error) => {
            form.error = Some(error);
            return Vec::new();
        }
    };
    let folder = if draft.folder_typed && !draft.folder.trim().is_empty() {
        match folder_field::checked(style, home.as_deref(), &draft.folder) {
            Ok(folder) => Some(folder),
            Err(error) => {
                form.error = Some(error.to_owned());
                return Vec::new();
            }
        }
    } else {
        None
    };
    form.adding = true;
    form.error = None;
    vec![Outgoing {
        request: Request::ProfilesAdd(ProfileAddParams {
            name: name.to_owned(),
            folder,
            // The page shows no box for it beside a model server.
            credentials: credentials(form.use_environment && form.model_server.is_none()),
            harness: form.program.harness(),
            program,
            model_server: form.model_server,
            model_server_login: if model_servers::asks_about_login(form.program.harness())
                && form.model_server.is_some()
            {
                form.server_login
            } else {
                ModelServerLogin::Placeholder
            },
        }),
        purpose: Purpose::ProfileAdded {
            color: form.color,
            letters: ProfileLetters::new(&draft.letters),
        },
        to: form.machine,
    }]
}

/// Leaves "Add a profile" for the list of the Profiles page, on the profile just added.
pub fn close_add_profile(state: &mut AppState) {
    let Some(ProfilesPage::Add(form)) = state.ui.pages.profiles() else {
        return;
    };
    let view = ProfilesView {
        machine: form.machine,
        expanded: form.added,
        login: form.login,
        ..ProfilesView::default()
    };
    state
        .ui
        .pages
        .replace(Page::Profiles(ProfilesPage::List(view)));
}

/// Keeps what the daemon says of a profile, and the profile itself, which the
/// `ProfilesChanged` event also brings.
pub(super) fn keep_state(state: &mut AppState, machine: MachineId, profile_state: ProfileState) {
    let Some(known) = state.machines.get_mut(machine) else {
        return;
    };
    let profile = profile_state.profile.clone();
    let mut profiles = known.profiles.clone();
    match profiles.iter_mut().find(|kept| kept.id == profile.id) {
        Some(kept) => *kept = profile,
        None => profiles.push(profile),
    }
    past_sessions::profiles_changed(known, &profiles);
    known.profiles = profiles;
    let states = &mut known.sign_ins.states;
    known
        .claude_defaults
        .profile_seen(states.get(&profile_state.profile.id), &profile_state);
    known
        .models
        .profile_seen(states.get(&profile_state.profile.id), &profile_state);
    states.insert(profile_state.profile.id, profile_state);
}

/// An answer to `profiles.list` from `machine`.
pub fn listed(state: &mut AppState, machine: MachineId, result: Result<ResponseBody, String>) {
    keep_listed(state, machine, result);
    relocate::profiles_listed(state, machine);
}

fn keep_listed(state: &mut AppState, machine: MachineId, result: Result<ResponseBody, String>) {
    let Some(known) = state.machines.get_mut(machine) else {
        return;
    };
    let sign_ins = &mut known.sign_ins;
    sign_ins.checking = false;
    sign_ins.checked_at = (!sign_ins.ask_again).then(SystemTime::now);
    sign_ins.ask_again = false;
    match result {
        Ok(ResponseBody::Profiles {
            profiles,
            environment_credentials,
        }) => {
            sign_ins.environment_credentials = environment_credentials;
            for now in &profiles {
                let before = sign_ins.states.get(&now.profile.id);
                known.claude_defaults.profile_seen(before, now);
                known.models.profile_seen(before, now);
            }
            sign_ins.states = profiles
                .into_iter()
                .map(|profile| (profile.profile.id, profile))
                .collect();
        }
        Ok(other) => state
            .ui
            .report(format!("The profiles did not load: unexpected {other:?}")),
        Err(error) => state
            .ui
            .report(format!("The profiles did not load: {error}")),
    }
}

/// An answer to `profiles.add`: the page shows how to sign in to the profile, which keeps the
/// color and the letters picked. A form that did not send this request, on another machine or opened
/// since, stays as it is.
pub fn added(
    state: &mut AppState,
    machine: MachineId,
    color: ProfileColor,
    letters: &ProfileLetters,
    result: Result<ResponseBody, String>,
) {
    let outcome = match result {
        Ok(ResponseBody::Profile(profile_state)) => {
            let id = profile_state.profile.id;
            set_color(state, machine, id, color);
            set_letters(state, machine, id, letters.as_str());
            keep_state(state, machine, profile_state);
            Ok(id)
        }
        Ok(other) => Err(format!("unexpected {other:?}")),
        Err(error) => Err(error),
    };
    with_add_form(state, |form| {
        if form.machine != machine || !form.adding {
            return;
        }
        form.adding = false;
        match outcome {
            Ok(id) => form.added = Some(id),
            Err(error) => form.error = Some(format!("The daemon did not add the profile: {error}")),
        }
    });
}

/// An answer to `profiles.change`.
pub fn changed(state: &mut AppState, machine: MachineId, result: Result<ResponseBody, String>) {
    match result {
        Ok(ResponseBody::Profile(profile_state)) => keep_state(state, machine, profile_state),
        Ok(other) => state
            .ui
            .report(format!("The profile did not change: unexpected {other:?}")),
        Err(error) => state
            .ui
            .report(format!("The profile did not change: {error}")),
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;
    use std::time::Duration;

    use cockpit_client::RequestError;
    use cockpit_protocol::{
        CostUsd, Event, EventRecord, HarnessInfo, HarnessKind, HistoryPage, Method, NoticeKind,
        OlderItems, PastSession, PermissionMode, RateLimitStatus, Seq, SessionId, Timestamp,
        TokenUsage, TurnEnd, WindowUsage,
    };

    use super::*;
    use crate::daemon_label::DaemonLabel;
    use crate::machine::MachineId;
    use crate::state::app_state::Loadable;
    use crate::state::drafts::NewAgentDraft;
    use crate::state::fixtures::{MACHINE, codex_state, profile_of, the_machine, the_machine_mut};
    use crate::state::folder_field::FieldOwner;
    use crate::state::ui_state::{Dialog, FormMenu};
    use crate::state::{ConnectionState, actions, folder_field, requests, state_with, summary};

    fn work() -> ProfileId {
        ProfileId::new(1)
    }

    fn lab() -> ProfileId {
        ProfileId::new(2)
    }

    fn named(id: ProfileId, name: &str, folder: &str) -> Profile {
        Profile {
            id,
            name: name.to_owned(),
            folder: PathBuf::from(folder),
            credentials: CredentialSource::SignIn,
            harness: HarnessKind::ClaudeCode,
            program: None,
            model_server: None,
            model_server_login: ModelServerLogin::Placeholder,
        }
    }

    /// Three profiles: the default "Personal", "Work", and "Lab", which uses the environment's
    /// API key or token.
    fn three_profiles(state: &mut AppState) {
        the_machine_mut(state).profiles = vec![
            named(ProfileId::DEFAULT, "Personal", "/home/sam/.claude"),
            named(work(), "Work", "/home/sam/.claude-work"),
            Profile {
                credentials: CredentialSource::Environment,
                ..named(lab(), "Lab", "/home/sam/.claude-lab")
            },
        ];
    }

    /// This computer with three profiles, and devbox, whose profile 1 is "Build", connected.
    fn with_devbox(state: &mut AppState) -> MachineId {
        let devbox = MachineId::new(1);
        three_profiles(state);
        let mut known = MachineState::new(DaemonLabel::ssh("devbox".to_owned()));
        known.connection = ConnectionState::Connected;
        known.profiles = vec![
            named(ProfileId::DEFAULT, "Default", "/home/dev/.claude"),
            named(work(), "Build", "/home/dev/.claude-build"),
        ];
        state.machines.insert(devbox, known);
        devbox
    }

    /// The add page on `program`, for a daemon that runs programs of the ACP.
    fn adding(program: Product) -> (AppState, Drafts) {
        let mut state = state_with(Vec::new());
        the_machine_mut(&mut state).harnesses = vec![HarnessInfo {
            kind: HarnessKind::Acp,
            capabilities: Vec::new(),
        }];
        let mut drafts = Drafts::default();
        open_profiles(&mut state, None);
        open_add_profile(&mut state, &mut drafts);
        pick_program(&mut state, &mut drafts, program);
        drafts.add_profile.name = "Local".to_owned();
        (state, drafts)
    }

    fn sent_program(requests: &[Outgoing]) -> Option<&AcpProgram> {
        match requests {
            [
                Outgoing {
                    request: Request::ProfilesAdd(params),
                    ..
                },
            ] => params.program.as_ref(),
            _ => None,
        }
    }

    #[test]
    fn a_known_program_fills_in_its_command_and_variables() {
        let (mut state, drafts) = adding(Product::QwenCode);

        let requests = add_profile(&mut state, &drafts);

        let program = sent_program(&requests).unwrap();
        assert_eq!(program.command.words(), ["qwen", "--acp"]);
        let names = program.folder_variables.iter().map(FolderVariable::as_str);
        let names: Vec<&str> = names.collect();
        assert_eq!(names, ["QWEN_HOME"]);
    }

    #[test]
    fn another_program_needs_its_command() {
        let (mut state, mut drafts) = adding(Product::OtherAcp);
        assert!(add_profile(&mut state, &drafts).is_empty());

        drafts.add_profile.command = "my-agent acp".to_owned();
        drafts.add_profile.folder_variables = "MY_HOME, MY=DATA".to_owned();
        assert!(add_profile(&mut state, &drafts).is_empty());
        let Some(ProfilesPage::Add(form)) = state.ui.pages.profiles() else {
            panic!("the add page");
        };
        assert!(form.error.as_deref().unwrap().contains("MY=DATA"));

        drafts.add_profile.folder_variables = "MY_HOME, MY_DATA".to_owned();
        let requests = add_profile(&mut state, &drafts);
        assert_eq!(sent_program(&requests).unwrap().folder_variables.len(), 2);
    }

    /// The command of the program picked before must not go with the next one.
    #[test]
    fn the_command_of_a_program_left_does_not_stay() {
        let (mut state, mut drafts) = adding(Product::Goose);

        pick_program(&mut state, &mut drafts, Product::OtherAcp);

        assert_eq!(drafts.add_profile.command, "");
        assert_eq!(drafts.add_profile.folder_variables, "");
    }

    #[test]
    fn the_list_offers_the_programs_the_daemon_runs() {
        let (mut state, _) = adding(Product::Goose);
        let offered = programs(&state, MACHINE);
        assert!(offered.contains(&Product::Opencode));
        assert_eq!(offered.last(), Some(&Product::OtherAcp));
        assert!(!offered.contains(&Product::Codex));

        the_machine_mut(&mut state).harnesses.clear();
        assert!(programs(&state, MACHINE).is_empty());
    }

    #[test]
    fn an_acp_profile_has_no_plan_whatever_the_daemon_says_of_its_sign_in() {
        let mut state = state_with(Vec::new());
        the_machine_mut(&mut state).profiles = vec![
            profile_of(HarnessKind::ClaudeCode, 0, "Personal"),
            profile_of(HarnessKind::Acp, 1, "Local"),
        ];

        assert_eq!(billing(&state, MACHINE, ProfileId::DEFAULT), Billing::Plan);
        assert_eq!(billing(&state, MACHINE, work()), Billing::OwnModels);
        let details = choices(&state, MACHINE, SystemTime::now()).into_iter();
        let last = details.last().map(|choice| choice.detail);
        assert_eq!(last, Some(ChoiceDetail::OwnModels));
    }

    #[test]
    fn a_changed_command_keeps_the_folders_variables() {
        let mut state = state_with(Vec::new());
        let mut local = profile_of(HarnessKind::Acp, 1, "Local");
        local.program = serde_json::from_value(
            serde_json::json!({"command": "qwen --acp", "folder_variables": ["QWEN_HOME"]}),
        )
        .unwrap();
        the_machine_mut(&mut state).profiles = vec![local];

        let same = change_command(&mut state, MACHINE, work(), " qwen --acp ");
        let empty = change_command(&mut state, MACHINE, work(), " ");
        let changed = change_command(&mut state, MACHINE, work(), "direnv exec . qwen --acp");

        assert!(same.is_empty() && empty.is_empty());
        let [
            Outgoing {
                request: Request::ProfilesChange(params),
                ..
            },
        ] = changed.as_slice()
        else {
            panic!("one change: {changed:?}");
        };
        let program = params.program.as_ref().unwrap();
        assert_eq!(program.command.words().len(), 5);
        assert_eq!(program.folder_variables.len(), 1);
    }

    #[test]
    fn another_known_program_takes_its_own_folder_variables() {
        let changed = |before: &str, variables: &[&str], after: &str| {
            let command = |text: &str| ClaudeCommandLine::try_from(text.to_owned()).unwrap();
            let names = variables.iter().map(|&name| name.to_owned());
            let own = AcpProgram {
                command: command(before),
                folder_variables: names
                    .map(|name| FolderVariable::try_from(name).unwrap())
                    .collect(),
            };
            let program = with_command(own, command(after));
            let names = program.folder_variables.iter();
            names
                .map(|name| name.as_str().to_owned())
                .collect::<Vec<String>>()
        };

        assert_eq!(
            changed("qwen --acp", &["QWEN_HOME"], "goose acp"),
            ["GOOSE_PATH_ROOT"]
        );
        assert_eq!(changed("agy acp", &[], "qwen --acp"), ["QWEN_HOME"]);
        assert!(changed("qwen --acp", &["QWEN_HOME"], "agy acp").is_empty());
        // The user's own.
        assert_eq!(
            changed("qwen --acp", &["MY_HOME"], "goose acp"),
            ["MY_HOME"]
        );
        assert!(changed("qwen --acp", &[], "goose acp").is_empty());
        assert_eq!(
            changed("my-agent acp", &["MY_HOME"], "goose acp"),
            ["MY_HOME"]
        );
        // The app does not know what this one takes.
        assert_eq!(
            changed("qwen --acp", &["QWEN_HOME"], "my-agent acp"),
            ["QWEN_HOME"]
        );
    }

    #[test]
    fn a_profile_id_names_another_profile_on_each_machine() {
        let mut state = state_with(Vec::new());
        let devbox = with_devbox(&mut state);

        let here = label_of(&state, MACHINE, work()).map(|label| label.name);
        let there = label_of(&state, devbox, work()).map(|label| label.name);

        assert_eq!(here.as_deref(), Some("Work"));
        assert_eq!(there.as_deref(), Some("Build"));
        assert_eq!(labels(&state, devbox).len(), 2);
        assert!(label_of(&state, devbox, lab()).is_none());
    }

    /// The sidebar's Profiles button, or "Manage profiles", while the page adds a profile.
    #[test]
    fn the_profiles_button_shows_the_page_on_the_step_it_is_on() {
        let mut state = state_with(Vec::new());
        three_profiles(&mut state);
        let mut drafts = Drafts::default();
        open_profiles(&mut state, None);
        open_add_profile(&mut state, &mut drafts);
        drafts.add_profile.name = "Client".to_owned();
        let sent = add_profile(&mut state, &drafts);
        pages::open(&mut state, Page::Settings(Default::default()));

        open_profiles(&mut state, None);

        assert_eq!(sent.len(), 1);
        assert_eq!(state.ui.pages.focused(), Some(PageKey::Profiles));
        assert!(matches!(
            state.ui.pages.profiles(),
            Some(ProfilesPage::Add(form)) if form.adding
        ));
    }

    #[test]
    fn the_profiles_page_shows_the_machine_picked_and_asks_its_sign_ins() {
        let mut state = state_with(Vec::new());
        let devbox = with_devbox(&mut state);
        the_machine_mut(&mut state).connection = ConnectionState::Connected;
        open_profiles(&mut state, Some(work()));
        toggle_machine_menu(&mut state);

        pick_profiles_machine(&mut state, devbox);
        let asked = list_request(&mut state, devbox);

        assert!(matches!(
            state.ui.pages.profiles(),
            Some(ProfilesPage::List(view))
                if view.machine == devbox && view.expanded.is_none() && !view.machine_menu
        ));
        assert_eq!(asked.map(|outgoing| outgoing.to), Some(devbox));
    }

    fn in_folder(id: u32, folder: &str, profile: ProfileId) -> AgentSummary {
        let mut summary = summary(id, AgentStatus::Idle);
        summary.folder = PathBuf::from(folder);
        summary.profile = profile;
        summary
    }

    /// The time the tests read plan windows at.
    fn now() -> SystemTime {
        SystemTime::UNIX_EPOCH + Duration::from_secs(1_800_000_000)
    }

    fn usage(five_hour: f64, seven_day: f64) -> PlanUsage {
        let window = |utilization| WindowUsage {
            utilization: Some(utilization),
            resets_at: None,
            status: RateLimitStatus::Allowed,
            updated_at: None,
        };
        let mut usage = PlanUsage::default();
        usage
            .windows
            .insert(UsageWindow::FiveHour, window(five_hour));
        usage
            .windows
            .insert(UsageWindow::SevenDay, window(seven_day));
        usage
    }

    fn signed(state: &mut AppState, id: ProfileId, sign_in: SignIn) {
        let profile = profile(state, MACHINE, id).cloned().unwrap();
        the_machine_mut(state).sign_ins.states.insert(
            id,
            ProfileState {
                profile,
                sign_in,
                sign_in_command: "claude auth login".to_owned(),
                console_sign_in_command: None,
                login: None,
                spend: None,
                route: ClaudeRoute::Anthropic,
            },
        );
    }

    #[test]
    fn labels_show_only_from_two_profiles() {
        let mut state = state_with(vec![summary(1, AgentStatus::Idle)]);
        let none = label(&state, MACHINE, ProfileId::DEFAULT);
        the_machine_mut(&mut state).profiles =
            vec![named(ProfileId::DEFAULT, "Default", "/home/sam/.claude")];
        let one = label(&state, MACHINE, ProfileId::DEFAULT);
        let named_alone = label_of(&state, MACHINE, ProfileId::DEFAULT).map(|label| label.name);
        three_profiles(&mut state);

        assert_eq!(none, None);
        assert_eq!(one, None);
        assert_eq!(named_alone.as_deref(), Some("Default"));
        assert_eq!(
            label(&state, MACHINE, ProfileId::DEFAULT),
            Some(ProfileLabel {
                id: ProfileId::DEFAULT,
                name: "Personal".to_owned(),
                color: ProfileColor::Blue,
                letters: ProfileLetters::new("PE"),
            })
        );
        assert_eq!(
            label(&state, MACHINE, work()).map(|label| label.color),
            Some(ProfileColor::Violet)
        );
        assert_eq!(label(&state, MACHINE, ProfileId::new(9)), None);
    }

    #[test]
    fn a_new_agent_takes_the_picked_profile_else_the_last_started_agents_else_the_default() {
        let mut older = in_folder(1, "/work/parser", work());
        older.started_at = Timestamp::from_unix_millis(1_000);
        let mut newer = in_folder(2, "/work/notes", lab());
        newer.started_at = Timestamp::from_unix_millis(2_000);
        let mut state = state_with(vec![older, newer]);
        three_profiles(&mut state);
        let mut no_agent = state_with(Vec::new());
        three_profiles(&mut no_agent);
        let auto = NewAgentForm::default();
        let picked = NewAgentForm {
            profile: Some(ProfileId::DEFAULT),
            ..NewAgentForm::default()
        };
        let removed = NewAgentForm {
            profile: Some(ProfileId::new(7)),
            ..NewAgentForm::default()
        };

        assert_eq!(new_agent_profile(&state, &auto), lab());
        assert_eq!(new_agent_profile(&state, &picked), ProfileId::DEFAULT);
        assert_eq!(new_agent_profile(&state, &removed), lab());
        assert_eq!(new_agent_profile(&no_agent, &auto), ProfileId::DEFAULT);
        assert_eq!(
            picker_title(&state, &auto),
            "Profile · Lab ran the last agent started"
        );
        assert_eq!(
            picker_title(&no_agent, &auto),
            "Profile · the default profile"
        );
    }

    /// Agent 2 started last. On devbox, where the selected agent does not run, the profile is the
    /// one of devbox's last agent.
    #[test]
    fn a_new_agent_takes_the_selected_agents_profile_on_its_machine() {
        let mut state = state_with(vec![
            in_folder(1, "/work/parser", lab()),
            in_folder(2, "/work/notes", work()),
        ]);
        let devbox = with_devbox(&mut state);
        let mut remote = in_folder(1, "/srv/shop", work());
        remote.id = devbox.app_agent(AgentId::new(1));
        state.agents.insert(remote.id, AgentEntry::new(remote));
        state.ui.selected = Some(AgentId::new(1));
        actions::open_new_agent(&mut state, &mut Drafts::default());
        let Some(on_this) = state.ui.pages.new_agent().cloned() else {
            panic!("no new agent page");
        };
        let on_devbox = NewAgentForm {
            machine: devbox,
            ..on_this.clone()
        };

        assert_eq!(new_agent_profile(&state, &on_this), lab());
        assert_eq!(
            picker_title(&state, &on_this),
            "Profile · Lab runs the selected agent"
        );
        assert_eq!(new_agent_profile(&state, &on_devbox), work());
        assert_eq!(
            picker_title(&state, &on_devbox),
            "Profile · Build ran the last agent started"
        );
    }

    /// A click on a notification selects another agent and leaves the page open.
    #[test]
    fn the_pages_profile_stays_the_one_of_the_agent_selected_when_it_opened() {
        let mut state = state_with(vec![
            in_folder(1, "/work/parser", lab()),
            in_folder(2, "/work/notes", work()),
        ]);
        three_profiles(&mut state);
        state.ui.selected = Some(AgentId::new(1));
        actions::open_new_agent(&mut state, &mut Drafts::default());

        actions::select_agent(&mut state, AgentId::new(2));

        let Some(form) = state.ui.pages.new_agent() else {
            panic!("no new agent page");
        };
        assert_eq!(new_agent_profile(&state, form), lab());
        assert_eq!(
            picker_title(&state, form),
            "Profile · Lab runs the selected agent"
        );
    }

    #[test]
    fn a_profiles_line_warns_of_a_window_close_to_its_limit_and_of_no_login() {
        let read = |detail: ChoiceDetail, harness: HarnessKind| {
            let parts = detail.parts(harness);
            let text: String = parts.iter().map(|part| part.text.as_str()).collect();
            let warns = parts.into_iter().find(|part| part.warns);
            (text, warns.map(|part| part.text))
        };
        let plan = |five_hour: Option<u8>| ChoiceDetail::Plan {
            five_hour,
            seven_day: Some(55),
        };
        let claude = HarnessKind::ClaudeCode;

        assert_eq!(
            read(plan(Some(81)), claude),
            (
                "Subscription · 5-hour 81% · 7-day 55%".to_owned(),
                Some("5-hour 81%".to_owned())
            )
        );
        assert_eq!(
            read(plan(None), claude),
            ("Subscription · 5-hour ? · 7-day 55%".to_owned(), None)
        );
        let missing = "Not signed in".to_owned();
        assert_eq!(
            read(ChoiceDetail::NotSignedIn, claude),
            (missing.clone(), Some(missing))
        );
        assert_eq!(
            read(ChoiceDetail::Console, HarnessKind::Codex).0,
            "API key, billed per token"
        );
    }

    #[test]
    fn the_folder_never_changes_the_pages_profile() {
        let mut state = state_with(vec![in_folder(1, "/work/parser", work())]);
        three_profiles(&mut state);
        the_machine_mut(&mut state).sessions = Loadable::Loaded(vec![PastSession {
            id: SessionId::new("past".to_owned()),
            title: "Old work".to_owned(),
            folder: PathBuf::from("/work/notes"),
            last_activity: Timestamp::from_unix_millis(500),
            turns: 3,
            first_prompt: None,
            profile: lab(),
        }]);
        let mut drafts = Drafts::default();
        actions::open_new_agent(&mut state, &mut drafts);
        let form = |state: &AppState| match state.ui.pages.new_agent() {
            Some(form) => form.clone(),
            None => panic!("no new agent page"),
        };

        let opened = new_agent_profile(&state, &form(&state));
        folder_field::set_text(
            &mut state,
            &mut drafts,
            FieldOwner::NewAgent,
            "/work/notes".to_owned(),
        );
        let typed = new_agent_profile(&state, &form(&state));
        pick_new_agent_profile(&mut state, &mut drafts, ProfileId::DEFAULT);
        folder_field::pick(
            &mut state,
            &mut drafts,
            FieldOwner::NewAgent,
            "/work/parser".to_owned(),
        );
        let picked = new_agent_profile(&state, &form(&state));
        let start = actions::start_agent(&mut state, &drafts);

        assert_eq!(opened, work());
        assert_eq!(typed, work());
        assert_eq!(picked, ProfileId::DEFAULT);
        let [
            Outgoing {
                request: Request::AgentStart(params),
                ..
            },
        ] = start.as_slice()
        else {
            panic!("one start request, not {start:?}");
        };
        assert_eq!(params.profile, ProfileId::DEFAULT);
    }

    #[test]
    fn the_menu_shows_each_profiles_plan_its_api_key_or_its_missing_sign_in() {
        let mut state = state_with(Vec::new());
        three_profiles(&mut state);
        the_machine_mut(&mut state).profiles.push(named(
            ProfileId::new(3),
            "Client",
            "/home/sam/.claude-client",
        ));
        the_machine_mut(&mut state).plan_usage = usage(0.42, 0.63);
        the_machine_mut(&mut state)
            .other_plan_usage
            .insert(work(), usage(0.81, 0.34));
        signed(&mut state, ProfileId::new(3), SignIn::NotSignedIn);

        let details: Vec<ChoiceDetail> = choices(&state, MACHINE, now())
            .into_iter()
            .map(|choice| choice.detail)
            .collect();

        assert_eq!(
            details,
            [
                ChoiceDetail::Plan {
                    five_hour: Some(42),
                    seven_day: Some(63)
                },
                ChoiceDetail::Plan {
                    five_hour: Some(81),
                    seven_day: Some(34)
                },
                ChoiceDetail::Environment,
                ChoiceDetail::NotSignedIn,
            ]
        );
    }

    #[test]
    fn a_profile_on_another_provider_needs_no_login_and_has_no_plan() {
        let mut state = state_with(Vec::new());
        three_profiles(&mut state);
        signed(&mut state, work(), SignIn::NotSignedIn);
        if let Some(profile) = the_machine_mut(&mut state).sign_ins.states.get_mut(&work()) {
            profile.route = ClaudeRoute::Bedrock;
        }

        assert_eq!(
            billing(&state, MACHINE, work()),
            Billing::Provider(ClaudeRoute::Bedrock)
        );
        assert_eq!(
            plan_chip(&state, MACHINE, work(), now()),
            PlanChip::Provider(ClaudeRoute::Bedrock)
        );
        assert!(choices(&state, MACHINE, now()).iter().any(|choice| {
            choice.label.id == work()
                && choice.detail == ChoiceDetail::Provider(ClaudeRoute::Bedrock)
        }));
    }

    /// Work signed in to a Console login, which spent `spend` on build-box.
    fn console_login(state: &mut AppState, sign_in: SignIn, spend: Option<ProfileSpend>) {
        signed(state, work(), sign_in);
        if let Some(kept) = the_machine_mut(state).sign_ins.states.get_mut(&work()) {
            kept.login = Some(LoginKind::Console);
            kept.spend = spend;
        }
    }

    #[test]
    fn a_console_login_bills_per_token_and_shows_its_spend_not_a_plan() {
        let mut state = state_with(Vec::new());
        three_profiles(&mut state);
        // Numbers from before the profile signed in to the Console.
        the_machine_mut(&mut state)
            .other_plan_usage
            .insert(work(), usage(0.81, 0.34));
        let spend = ProfileSpend {
            spent: CostUsd::new(5.468),
            since: Timestamp::from_unix_millis(1_700_000_000_000),
        };
        console_login(&mut state, SignIn::SignedIn, None);
        let older_chip = plan_chip(&state, MACHINE, work(), now());
        let older_note = card_usage(&state, MACHINE, work(), now());
        console_login(&mut state, SignIn::SignedIn, Some(spend));
        let chip = plan_chip(&state, MACHINE, work(), now());
        let note = card_usage(&state, MACHINE, work(), now());
        let detail = choices(&state, MACHINE, now())[1].detail;
        console_login(&mut state, SignIn::NotSignedIn, Some(spend));
        let signed_out = billing(&state, MACHINE, work());

        assert_eq!(older_chip, PlanChip::Console(None));
        assert_eq!(older_note, None);
        assert_eq!(chip, PlanChip::Console(Some(spend.spent)));
        assert_eq!(
            note,
            Some(CardUsage {
                text: "$5.47 on build-box".to_owned(),
                near_limit: false
            })
        );
        assert_eq!(detail, ChoiceDetail::Console);
        assert_eq!(signed_out, Billing::NotSignedIn);
    }

    #[test]
    fn a_plans_card_names_its_fullest_window_still_running() {
        let mut state = state_with(Vec::new());
        three_profiles(&mut state);
        let passed = Timestamp::from_system_time(now() - Duration::from_secs(3600));
        let mut plan = usage(0.95, 0.53);
        if let Some(window) = plan.windows.get_mut(&UsageWindow::FiveHour) {
            window.resets_at = passed;
        }
        plan.windows.insert(
            UsageWindow::Overage,
            WindowUsage {
                utilization: Some(0.99),
                resets_at: None,
                status: RateLimitStatus::Allowed,
                updated_at: None,
            },
        );
        the_machine_mut(&mut state).plan_usage = plan;
        the_machine_mut(&mut state)
            .other_plan_usage
            .insert(work(), usage(0.81, 0.34));
        let note = |state: &AppState, id| card_usage(state, MACHINE, id, now());

        assert_eq!(
            note(&state, ProfileId::DEFAULT),
            Some(CardUsage {
                text: "7-day 53%".to_owned(),
                near_limit: false
            })
        );
        assert_eq!(
            note(&state, work()),
            Some(CardUsage {
                text: "5-hour 81%".to_owned(),
                near_limit: true
            })
        );
        assert_eq!(note(&state, lab()), None);
        the_machine_mut(&mut state).other_plan_usage.clear();
        assert_eq!(note(&state, work()), None);
    }

    #[test]
    fn a_drop_and_the_keys_order_the_profiles_everywhere() {
        let mut state = state_with(Vec::new());
        three_profiles(&mut state);
        let order = |state: &AppState| ordered_ids(state, MACHINE);
        // Without the page, a drop lands nowhere.
        drop_profile(&mut state, lab(), Some(ProfileId::DEFAULT));
        let closed = order(&state);
        state
            .ui
            .pages
            .open(Page::Profiles(ProfilesPage::List(ProfilesView {
                machine: MACHINE,
                expanded: None,
                machine_menu: false,
                login: None,
                ..ProfilesView::default()
            })));

        drop_profile(&mut state, lab(), Some(ProfileId::DEFAULT));
        let dropped = order(&state);
        let names: Vec<String> = labels(&state, MACHINE)
            .into_iter()
            .map(|label| label.name)
            .collect();
        let menu: Vec<ProfileId> = choices(&state, MACHINE, now())
            .into_iter()
            .map(|choice| choice.label.id)
            .collect();
        let card = plan_card_profiles(&state, MACHINE, work());
        step_profile(&mut state, MACHINE, lab(), Direction::Up);
        let at_top = order(&state);
        step_profile(&mut state, MACHINE, ProfileId::DEFAULT, Direction::Down);
        let stepped = order(&state);
        drop_profile(&mut state, lab(), None);
        let last = order(&state);

        assert_eq!(closed, [ProfileId::DEFAULT, work(), lab()]);
        assert_eq!(dropped, [lab(), ProfileId::DEFAULT, work()]);
        assert_eq!(names, ["Lab", "Personal", "Work"]);
        assert_eq!(menu, dropped);
        assert_eq!(card, [work(), lab(), ProfileId::DEFAULT]);
        assert_eq!(at_top, dropped);
        assert_eq!(stepped, [lab(), work(), ProfileId::DEFAULT]);
        assert_eq!(last, [work(), ProfileId::DEFAULT, lab()]);
        assert_eq!(
            state
                .prefs
                .profiles
                .order
                .get(&the_machine(&state).daemon.machine),
            Some(&last)
        );
    }

    /// The Profiles page and the profile menu list the profiles under their program.
    #[test]
    fn a_profile_moves_among_those_of_its_program() {
        let mut state = state_with(Vec::new());
        the_machine_mut(&mut state).profiles = vec![
            profile_of(HarnessKind::Codex, 3, "Side"),
            named(ProfileId::DEFAULT, "Personal", "/home/sam/.claude"),
            profile_of(HarnessKind::Codex, 4, "Lab"),
            named(work(), "Work", "/home/sam/.claude-work"),
        ];
        let order = |state: &AppState| {
            let ids = ordered_ids(state, MACHINE).into_iter();
            ids.map(ProfileId::get).collect::<Vec<_>>()
        };
        open_profiles(&mut state, None);

        let first = order(&state);
        step_profile(&mut state, MACHINE, ProfileId::DEFAULT, Direction::Down);
        let stepped = order(&state);
        // Under the last profile of its program, just above the other program's first one.
        drop_profile(&mut state, work(), Some(ProfileId::new(3)));
        let dropped = order(&state);

        assert_eq!(first, [0, 1, 3, 4]);
        assert_eq!(stepped, [1, 0, 3, 4]);
        assert_eq!(dropped, [0, 1, 3, 4]);
    }

    #[test]
    fn profiles_come_under_their_program_in_their_own_order() {
        use Product::{ClaudeCode, Codex};

        let items = vec![(Codex, 3), (ClaudeCode, 1), (Codex, 2)];

        let groups = by_program(items, |(harness, _)| *harness);

        assert_eq!(
            groups,
            [
                (ClaudeCode, vec![(ClaudeCode, 1)]),
                (Codex, vec![(Codex, 3), (Codex, 2)])
            ]
        );
    }

    /// Codex says no cost: a count of its key's agents would stay at $0.00.
    #[test]
    fn an_api_key_of_codex_shows_no_spend() {
        let mut state = codex_state(Vec::new());
        the_machine_mut(&mut state).profiles = vec![profile_of(HarnessKind::Codex, 1, "Side")];
        let mut listed_state = work_with_login(&state, Some(LoginKind::Console));
        if let ResponseBody::Profiles { profiles, .. } = &mut listed_state {
            profiles[0].spend = Some(ProfileSpend {
                spent: CostUsd::new(0.0),
                since: Timestamp::from_unix_millis(0),
            });
        }

        listed(&mut state, MACHINE, Ok(listed_state));

        assert_eq!(billing(&state, MACHINE, work()), Billing::Console);
        assert_eq!(
            plan_chip(&state, MACHINE, work(), now()),
            PlanChip::Console(None)
        );
        assert_eq!(card_usage(&state, MACHINE, work(), now()), None);
    }

    #[test]
    fn the_plan_chip_shows_the_agents_profile() {
        let mut state = state_with(Vec::new());
        three_profiles(&mut state);
        the_machine_mut(&mut state).plan_usage = usage(0.42, 0.63);
        the_machine_mut(&mut state)
            .other_plan_usage
            .insert(work(), usage(0.81, 0.34));
        let personal = plan_chip(&state, MACHINE, ProfileId::DEFAULT, now());
        let job = plan_chip(&state, MACHINE, work(), now());
        let keyed = plan_chip(&state, MACHINE, lab(), now());
        signed(&mut state, work(), SignIn::NotSignedIn);
        let signed_out = plan_chip(&state, MACHINE, work(), now());
        signed(&mut state, work(), SignIn::Unknown);
        let unknown = plan_chip(&state, MACHINE, work(), now());
        the_machine_mut(&mut state).other_plan_usage.clear();
        let unreported = plan_chip(&state, MACHINE, work(), now());

        assert_eq!(personal, PlanChip::Percent(Some(42)));
        assert_eq!(job, PlanChip::Percent(Some(81)));
        assert_eq!(keyed, PlanChip::Environment);
        assert_eq!(signed_out, PlanChip::NotSignedIn);
        assert_eq!(unknown, PlanChip::Percent(Some(81)));
        assert_eq!(unreported, PlanChip::Percent(None));
        assert_eq!(
            plan_card_profiles(&state, MACHINE, lab()),
            [lab(), ProfileId::DEFAULT, work()]
        );
        assert_eq!(
            plan_card_profiles(&state, MACHINE, ProfileId::DEFAULT),
            [ProfileId::DEFAULT, work(), lab()]
        );
    }

    #[test]
    fn a_window_that_reset_since_its_reading_shows_no_percent() {
        let mut state = state_with(Vec::new());
        three_profiles(&mut state);
        let passed = Timestamp::from_system_time(now() - Duration::from_secs(3600));
        let coming = Timestamp::from_system_time(now() + Duration::from_secs(3600));
        let mut usage = usage(0.72, 0.27);
        let mut reset = |window: UsageWindow, at| {
            if let Some(window) = usage.windows.get_mut(&window) {
                window.resets_at = at;
            }
        };
        reset(UsageWindow::FiveHour, passed);
        reset(UsageWindow::SevenDay, coming);
        the_machine_mut(&mut state).plan_usage = usage.clone();
        let chip = plan_chip(&state, MACHINE, ProfileId::DEFAULT, now());
        let detail = choices(&state, MACHINE, now())[0].detail;
        if let Some(window) = usage.windows.get_mut(&UsageWindow::SevenDay) {
            window.resets_at = passed;
        }
        the_machine_mut(&mut state).plan_usage = usage;
        let both_reset = plan_chip(&state, MACHINE, ProfileId::DEFAULT, now());

        assert_eq!(chip, PlanChip::Percent(Some(27)));
        assert_eq!(
            detail,
            ChoiceDetail::Plan {
                five_hour: None,
                seven_day: Some(27)
            }
        );
        assert_eq!(both_reset, PlanChip::Percent(None));
    }

    #[test]
    fn a_profiles_plan_was_updated_with_its_latest_window() {
        let earlier = Timestamp::from_system_time(now() - Duration::from_secs(600));
        let later = Timestamp::from_system_time(now() - Duration::from_secs(60));
        let mut usage = usage(0.4, 0.2);
        for (window, at) in [
            (UsageWindow::FiveHour, earlier),
            (UsageWindow::SevenDay, later),
        ] {
            if let Some(window) = usage.windows.get_mut(&window) {
                window.updated_at = at;
            }
        }

        assert_eq!(updated_at(&usage), later);
        assert_eq!(updated_at(&PlanUsage::default()), None);
    }

    #[test]
    fn a_plan_from_an_older_daemon_has_no_update_time() {
        let reported = Timestamp::from_system_time(now() - Duration::from_secs(60));
        let older = usage(0.4, 0.2);
        let mut partly = older.clone();
        if let Some(window) = partly.windows.get_mut(&UsageWindow::SevenDay) {
            window.updated_at = reported;
        }

        assert_eq!(updated_at(&older), None);
        assert_eq!(updated_at(&partly), reported);
    }

    #[test]
    fn the_resume_list_shows_the_pages_profile_or_every_session_with_one_profile() {
        let mut state = state_with(Vec::new());
        three_profiles(&mut state);
        let mut drafts = Drafts::default();
        actions::open_new_agent(&mut state, &mut drafts);
        let past = |id: &str, profile: ProfileId| PastSession {
            id: SessionId::new(id.to_owned()),
            title: id.to_owned(),
            folder: PathBuf::from("/work/app"),
            last_activity: Timestamp::from_unix_millis(1_000),
            turns: 2,
            first_prompt: None,
            profile,
        };
        the_machine_mut(&mut state).sessions = Loadable::Loaded(vec![
            past("mine", ProfileId::DEFAULT),
            past("job", work()),
            past("bench", lab()),
        ]);
        let listed = |state: &AppState, drafts: &Drafts| -> Vec<String> {
            actions::listed_sessions(state, drafts)
                .iter()
                .map(|session| session.id.as_str().to_owned())
                .collect()
        };

        let default = listed(&state, &drafts);
        drafts.new_agent.sessions.highlighted = 2;
        pick_new_agent_profile(&mut state, &mut drafts, work());
        let work_only = listed(&state, &drafts);
        let highlight = drafts.new_agent.sessions.highlighted;
        the_machine_mut(&mut state)
            .profiles
            .retain(|profile| profile.id.is_default());
        let one_profile = listed(&state, &drafts);

        assert_eq!(default, ["mine"]);
        assert_eq!(work_only, ["job"]);
        assert_eq!(highlight, 0);
        assert_eq!(one_profile.len(), 3);
    }

    #[test]
    fn adding_a_profile_proposes_its_folder_then_shows_how_to_sign_in() {
        let mut state = state_with(Vec::new());
        three_profiles(&mut state);
        let mut drafts = Drafts::default();
        open_add_profile(&mut state, &mut drafts);
        let form = |state: &AppState| match state.ui.pages.profiles() {
            Some(ProfilesPage::Add(form)) => form.clone(),
            other => panic!("the add step, not {other:?}"),
        };

        let color = form(&state).color;
        let proposed = type_profile_name(&state, &mut drafts, "Client Work".to_owned());
        drafts.add_profile.letters = " c l".to_owned();
        let request = add_profile(&mut state, &drafts);
        let twice = add_profile(&mut state, &drafts);
        let new = named(
            ProfileId::new(3),
            "Client Work",
            "/home/sam/.claude-client-work",
        );
        added(
            &mut state,
            MACHINE,
            color,
            &ProfileLetters::new("cl"),
            Ok(ResponseBody::Profile(ProfileState {
                profile: new.clone(),
                sign_in: SignIn::NotSignedIn,
                sign_in_command:
                    "CLAUDE_CONFIG_DIR='/home/sam/.claude-client-work' claude auth login".to_owned(),
                console_sign_in_command: None,
                login: None,
                spend: None,
                route: ClaudeRoute::Anthropic,
            })),
        );

        assert_eq!(color, ProfileColor::Sand);
        assert_eq!(proposed.as_deref(), Some("/home/sam/.claude-client-work"));
        let [
            Outgoing {
                request: Request::ProfilesAdd(params),
                purpose:
                    Purpose::ProfileAdded {
                        color: sent,
                        letters,
                    },
                to: MACHINE,
            },
        ] = request.as_slice()
        else {
            panic!("one add request, not {request:?}");
        };
        assert_eq!(params.name, "Client Work");
        assert_eq!(params.folder, None);
        assert_eq!(*sent, ProfileColor::Sand);
        assert_eq!(letters.as_str(), "cl");
        assert_eq!(twice, []);
        assert_eq!(form(&state).added, Some(new.id));
        assert_eq!(color_of(&state, new.id), ProfileColor::Sand);
        let shown = label(&state, MACHINE, new.id).map(|label| label.letters);
        assert_eq!(shown, Some(ProfileLetters::new("cl")));
        assert_eq!(
            the_machine(&state).sign_ins.sign_in(new.id),
            Some(SignIn::NotSignedIn)
        );
        assert!(the_machine(&state).profiles.contains(&new));
        close_add_profile(&mut state);
        assert_eq!(
            state.ui.pages.profiles(),
            Some(&ProfilesPage::List(ProfilesView {
                machine: MACHINE,
                expanded: Some(new.id),
                machine_menu: false,
                login: None,
                ..ProfilesView::default()
            }))
        );
    }

    /// None typed takes those of the name, also over those kept for the id of an older profile.
    #[test]
    fn a_new_profile_shows_the_letters_typed_else_those_of_its_name() {
        let shown = |typed: &str| {
            let mut state = state_with(Vec::new());
            three_profiles(&mut state);
            let id = ProfileId::new(3);
            set_letters(&mut state, MACHINE, id, "old");
            let mut drafts = Drafts::default();
            open_add_profile(&mut state, &mut drafts);
            type_profile_name(&state, &mut drafts, "Client Work".to_owned());
            drafts.add_profile.letters = typed.to_owned();
            let sent = add_profile(&mut state, &drafts).pop().expect("a request");
            requests::apply_response(
                &mut state,
                &mut drafts,
                sent.request.method(),
                sent.purpose,
                Ok(ResponseBody::Profile(ProfileState {
                    profile: named(id, "Client Work", "/home/sam/.claude-client-work"),
                    sign_in: SignIn::NotSignedIn,
                    sign_in_command: "claude auth login".to_owned(),
                    console_sign_in_command: None,
                    login: None,
                    spend: None,
                    route: ClaudeRoute::Anthropic,
                })),
                sent.to,
            );
            label(&state, MACHINE, id).map(|label| label.letters)
        };

        assert_eq!(shown(" c l"), Some(ProfileLetters::new("cl")));
        assert_eq!(shown(" "), Some(ProfileLetters::new("CW")));
    }

    /// The folder follows the program picked, as it follows the name.
    #[test]
    fn a_codex_profile_is_added_with_its_program() {
        let mut state = state_with(Vec::new());
        three_profiles(&mut state);
        let mut drafts = Drafts::default();
        open_add_profile(&mut state, &mut drafts);
        type_profile_name(&state, &mut drafts, "Side".to_owned());

        let folder = pick_program(&mut state, &mut drafts, Product::Codex);
        let request = add_profile(&mut state, &drafts);

        assert_eq!(folder.as_deref(), Some("/home/sam/.codex-side"));
        assert!(matches!(
            request.as_slice(),
            [Outgoing { request: Request::ProfilesAdd(params), .. }]
                if params.harness == HarnessKind::Codex && params.folder.is_none()
        ));
    }

    /// The page then shows how to sign in to the program of the profile the daemon adds.
    #[test]
    fn the_program_stays_while_the_daemon_adds_the_profile() {
        let mut state = state_with(Vec::new());
        three_profiles(&mut state);
        let mut drafts = Drafts::default();
        open_add_profile(&mut state, &mut drafts);
        type_profile_name(&state, &mut drafts, "Side".to_owned());
        add_profile(&mut state, &drafts);

        let folder = pick_program(&mut state, &mut drafts, Product::Codex);

        assert_eq!(folder, None);
        let Some(ProfilesPage::Add(form)) = state.ui.pages.profiles() else {
            panic!("the page closed");
        };
        assert_eq!(form.program, Product::ClaudeCode);
    }

    fn color_of(state: &AppState, id: ProfileId) -> ProfileColor {
        color(state, MACHINE, id)
    }

    #[test]
    fn a_typed_folder_stays_and_goes_with_the_request_and_a_refusal_shows() {
        let mut state = state_with(Vec::new());
        three_profiles(&mut state);
        let mut drafts = Drafts::default();
        open_add_profile(&mut state, &mut drafts);

        type_profile_folder(&mut drafts, "/srv/claude/client".to_owned());
        let follows = type_profile_name(&state, &mut drafts, "Client".to_owned());
        with_add_form(&mut state, |form| form.use_environment = true);
        let request = add_profile(&mut state, &drafts);
        added(
            &mut state,
            MACHINE,
            ProfileColor::Pink,
            &ProfileLetters::new(""),
            Err("a profile is already named Client".to_owned()),
        );

        assert_eq!(follows, None);
        let [
            Outgoing {
                request: Request::ProfilesAdd(params),
                ..
            },
        ] = request.as_slice()
        else {
            panic!("one add request, not {request:?}");
        };
        assert_eq!(params.folder, Some(PathBuf::from("/srv/claude/client")));
        assert_eq!(params.credentials, CredentialSource::Environment);
        let Some(ProfilesPage::Add(form)) = state.ui.pages.profiles() else {
            panic!("the add step");
        };
        assert!(!form.adding);
        assert_eq!(form.added, None);
        assert_eq!(
            form.error.as_deref(),
            Some("The daemon did not add the profile: a profile is already named Client")
        );
    }

    #[test]
    fn add_profile_refuses_a_relative_folder() {
        let mut state = state_with(Vec::new());
        three_profiles(&mut state);
        let mut drafts = Drafts::default();
        open_add_profile(&mut state, &mut drafts);
        type_profile_name(&state, &mut drafts, "Client".to_owned());
        type_profile_folder(&mut drafts, "claude/client".to_owned());

        let request = add_profile(&mut state, &drafts);

        assert!(request.is_empty(), "{request:?}");
        let Some(ProfilesPage::Add(form)) = state.ui.pages.profiles() else {
            panic!("the add step");
        };
        assert!(!form.adding);
        assert_eq!(form.error.as_deref(), Some(folder_field::WHOLE_PATH));
        assert_eq!(drafts.add_profile.folder, "claude/client");
    }

    /// The page closed while this computer added a profile, and opened again on devbox's.
    #[test]
    fn an_answer_for_an_add_that_left_its_page_changes_no_other_add() {
        let mut state = state_with(Vec::new());
        let devbox = with_devbox(&mut state);
        let mut drafts = Drafts::default();
        open_add_profile(&mut state, &mut drafts);
        drafts.add_profile.name = "Client".to_owned();
        let sent = add_profile(&mut state, &drafts);
        pages::close(&mut state, PageKey::Profiles);
        state.ui.selected = Some(devbox.app_agent(AgentId::new(1)));
        open_add_profile(&mut state, &mut drafts);

        added(
            &mut state,
            MACHINE,
            ProfileColor::Pink,
            &ProfileLetters::new(""),
            Err("a profile is already named Client".to_owned()),
        );

        assert_eq!(sent.len(), 1);
        let Some(ProfilesPage::Add(form)) = state.ui.pages.profiles() else {
            panic!("the add step");
        };
        assert_eq!(form.machine, devbox);
        assert_eq!((form.added, form.error.as_deref()), (None, None));
    }

    #[test]
    fn no_folder_is_proposed_when_the_default_profile_is_elsewhere() {
        let mut state = state_with(Vec::new());
        the_machine_mut(&mut state).profiles =
            vec![named(ProfileId::DEFAULT, "Default", "/srv/claude-config")];
        let elsewhere = proposed_folder(&state, MACHINE, "Work", HarnessKind::ClaudeCode);
        the_machine_mut(&mut state).profiles =
            vec![named(ProfileId::DEFAULT, "Default", "home/.claude")];
        let relative = proposed_folder(&state, MACHINE, "Work", HarnessKind::ClaudeCode);

        assert_eq!(elsewhere, None);
        assert_eq!(relative, None);
    }

    #[test]
    fn the_proposed_folder_takes_a_number_as_the_daemon_does_when_another_profile_has_it() {
        let mut state = state_with(Vec::new());
        three_profiles(&mut state);
        let unix = proposed_folder(&state, MACHINE, "Work", HarnessKind::ClaudeCode);
        the_machine_mut(&mut state).profiles = vec![
            named(ProfileId::DEFAULT, "Default", r"C:\Users\sam\.claude"),
            named(work(), "Work", r"C:\Users\sam\.Claude-Work"),
            named(lab(), "Work 2", r"c:/users/sam/.claude-work-2"),
        ];
        let windows = proposed_folder(&state, MACHINE, "work", HarnessKind::ClaudeCode);

        assert_eq!(unix.as_deref(), Some("/home/sam/.claude-work-2"));
        assert_eq!(windows.as_deref(), Some(r"C:\Users\sam\.claude-work-3"));
    }

    /// The new agent page with a typed folder, message and name, a picked profile, model and
    /// mode, and its profile menu open, as "Manage profiles" finds it.
    fn new_agent_page(state: &mut AppState, drafts: &mut Drafts) -> NewAgentForm {
        three_profiles(state);
        actions::open_new_agent(state, drafts);
        drafts.folder_mut(FieldOwner::NewAgent).text = "/work/app".to_owned();
        drafts.new_agent.prompt.text = "Fix the parser".to_owned();
        drafts.new_agent.name = "Parser fix".to_owned();
        pick_new_agent_profile(state, drafts, lab());
        actions::with_new_agent_form(state, |form| {
            form.model = Some("opus".to_owned());
            form.mode = Some(PermissionMode::AcceptEdits);
            form.menu = Some(FormMenu::Profile);
        });
        let Some(form) = state.ui.pages.new_agent().cloned() else {
            panic!("expected the new agent page");
        };
        // "Manage profiles" in that menu closes it as Profiles opens.
        NewAgentForm { menu: None, ..form }
    }

    /// What the new agent page's fields hold.
    fn typed(drafts: &Drafts) -> (NewAgentDraft, String) {
        (
            drafts.new_agent.clone(),
            drafts.folder(FieldOwner::NewAgent).to_owned(),
        )
    }

    #[test]
    fn the_new_agent_page_stays_as_it_was_while_profiles_open_and_close() {
        let mut state = state_with(Vec::new());
        let mut drafts = Drafts::default();
        let form = new_agent_page(&mut state, &mut drafts);
        let typed_before = typed(&drafts);
        let kept = Some(form.clone());

        open_profiles(&mut state, None);
        let held = state.ui.pages.profiles().cloned();
        let beside = state.ui.pages.new_agent().cloned();
        pages::close(&mut state, PageKey::Profiles);
        let after_close = state.ui.pages.new_agent().cloned();
        open_profiles(&mut state, None);
        let escaped = state.ui.close_overlays();
        let after_escape = state.ui.pages.profiles().is_some();
        open_add_profile(&mut state, &mut drafts);
        close_add_profile(&mut state);
        let after_done = state.ui.pages.profiles().cloned();
        pages::close(&mut state, PageKey::Profiles);
        let after_done_and_close = state.ui.pages.new_agent().cloned();
        open_profiles(&mut state, None);
        open_add_profile(&mut state, &mut drafts);
        state.ui.close_overlays();
        let after_add_escape = state.ui.pages.profiles().cloned();

        let list = Some(ProfilesPage::List(ProfilesView {
            machine: MACHINE,
            expanded: None,
            machine_menu: false,
            login: None,
            ..ProfilesView::default()
        }));
        assert_eq!(held, list);
        assert_eq!(beside, kept);
        assert_eq!(after_close, kept);
        assert!(!escaped, "Esc never closes a page");
        assert!(after_escape);
        assert_eq!(after_done, list);
        assert_eq!(after_done_and_close, kept);
        assert!(matches!(after_add_escape, Some(ProfilesPage::Add(_))));
        assert_eq!(state.ui.pages.new_agent(), kept.as_ref());
        assert_eq!(typed(&drafts), typed_before);
    }

    #[test]
    fn profiles_opened_elsewhere_close_to_nothing() {
        let mut state = state_with(Vec::new());
        three_profiles(&mut state);
        let mut drafts = Drafts::default();

        open_profiles(&mut state, Some(work()));
        pages::close(&mut state, PageKey::Profiles);
        let after_close = state.ui.pages.is_empty();
        open_profiles(&mut state, None);
        let escaped = state.ui.close_overlays();
        let after_escape = state.ui.pages.profiles().is_some();
        open_add_profile(&mut state, &mut drafts);
        close_add_profile(&mut state);
        pages::close(&mut state, PageKey::Profiles);
        let after_add = state.ui.pages.is_empty();

        assert!(after_close);
        assert!(!escaped);
        assert!(after_escape, "Esc never closes a page");
        assert!(after_add);
        assert_eq!(state.ui.dialog, None);
    }

    #[test]
    fn the_new_agent_page_beside_profiles_follows_its_start() {
        let mut state = state_with(Vec::new());
        let mut drafts = Drafts::default();
        let form = new_agent_page(&mut state, &mut drafts);
        actions::with_new_agent_form(&mut state, |form| form.starting = true);

        open_profiles(&mut state, None);
        if let Some(form) = state.ui.pages.new_agent_mut() {
            form.starting = false;
        }
        pages::close(&mut state, PageKey::Profiles);
        let after_refusal = state.ui.pages.new_agent().cloned();
        open_profiles(&mut state, None);
        pages::close(&mut state, PageKey::NewAgent);

        assert_eq!(after_refusal, Some(form));
        assert_eq!(state.ui.pages.new_agent(), None);
        assert!(
            state.ui.pages.profiles().is_some(),
            "the start closes the new agent page alone"
        );
    }

    #[test]
    fn shortcuts_keep_the_new_agent_page_beside_profiles() {
        let mut state = state_with(vec![in_folder(1, "/work/app", work())]);
        state.ui.selected = Some(AgentId::new(1));
        let mut drafts = Drafts::default();
        let form = new_agent_page(&mut state, &mut drafts);
        let typed_before = typed(&drafts);
        let both_open = |state: &AppState| {
            state.ui.pages.profiles().is_some() && state.ui.pages.new_agent() == Some(&form)
        };

        open_profiles(&mut state, None);
        actions::toggle_switcher(&mut state, &mut drafts);
        let switcher = state.ui.dialog.clone();
        let after_switcher = both_open(&state);
        actions::toggle_switcher(&mut state, &mut drafts);
        crate::state::agent_map::toggle(&mut state);
        let map = state.ui.pages.map(AgentId::new(1)).is_some();
        let after_map = both_open(&state);
        actions::open_new_agent(&mut state, &mut drafts);

        assert_eq!(switcher, Some(Dialog::Switcher));
        assert!(after_switcher);
        assert!(map);
        assert!(after_map);
        assert_eq!(state.ui.pages.focused(), Some(PageKey::NewAgent));
        assert_eq!(state.ui.pages.new_agent(), Some(&form));
        assert_eq!(typed(&drafts), typed_before);
    }

    /// The login the open card's sign-in command makes, as the page shows it.
    fn card_login(state: &AppState) -> Option<LoginKind> {
        let Some(ProfilesPage::List(view)) = state.ui.pages.profiles() else {
            return None;
        };
        let id = view.expanded?;
        Some(shown_login(state, view.machine, id, view.login))
    }

    /// What `profiles.list` answers of the Work profile, signed in with a login of `login`.
    fn work_with_login(state: &AppState, login: Option<LoginKind>) -> ResponseBody {
        ResponseBody::Profiles {
            profiles: vec![ProfileState {
                profile: profile(state, MACHINE, work()).cloned().unwrap(),
                sign_in: SignIn::SignedIn,
                sign_in_command: "claude auth login".to_owned(),
                console_sign_in_command: Some("claude auth login --console".to_owned()),
                login,
                spend: None,
                route: ClaudeRoute::Anthropic,
            }],
            environment_credentials: EnvironmentCredentials::Unset,
        }
    }

    /// A card opens on the kind of login the daemon found for its profile, else on a
    /// subscription's, and from a link as from a click.
    #[test]
    fn a_card_opens_on_the_profiles_kind_of_login() {
        let mut state = state_with(vec![in_folder(1, "/work/app", work())]);
        three_profiles(&mut state);
        signed(&mut state, work(), SignIn::SignedIn);
        signed(&mut state, lab(), SignIn::NotSignedIn);
        if let Some(known) = the_machine_mut(&mut state).sign_ins.states.get_mut(&work()) {
            known.login = Some(LoginKind::Console);
        }

        open_profiles(&mut state, None);
        toggle_profile(&mut state, work());
        let clicked = card_login(&state);
        toggle_profile(&mut state, lab());
        let unknown = card_login(&state);
        pages::close(&mut state, PageKey::Profiles);
        open_profiles(&mut state, Some(work()));
        let linked = card_login(&state);

        assert_eq!(clicked, Some(LoginKind::Console));
        assert_eq!(unknown, Some(LoginKind::Subscription));
        assert_eq!(linked, Some(LoginKind::Console));
    }

    /// A card opened before the daemon told the profile's kind of login, as while `profiles.list`
    /// runs `claude auth status` after a connection, shows the kind once the answer arrives. A
    /// login the user picked stays picked.
    #[test]
    fn a_card_opened_before_the_daemon_answered_shows_the_kind_it_finds() {
        let mut state = state_with(vec![in_folder(1, "/work/app", work())]);
        three_profiles(&mut state);
        open_profiles(&mut state, Some(work()));
        let before = card_login(&state);
        let answer = work_with_login(&state, Some(LoginKind::Console));
        listed(&mut state, MACHINE, Ok(answer));
        let answered = card_login(&state);
        pick_card_login(&mut state, LoginKind::Subscription);
        let answer = work_with_login(&state, Some(LoginKind::Console));
        listed(&mut state, MACHINE, Ok(answer));
        let picked = card_login(&state);

        assert_eq!(before, Some(LoginKind::Subscription));
        assert_eq!(answered, Some(LoginKind::Console));
        assert_eq!(picked, Some(LoginKind::Subscription));
    }

    /// The add page closes onto the new profile's card with the login picked on the page, else
    /// with the one the daemon found, as in a folder that already holds a Console key.
    #[test]
    fn the_add_page_closes_onto_the_login_picked_else_found() {
        let closed_onto = |picked: Option<LoginKind>| {
            let mut state = state_with(Vec::new());
            three_profiles(&mut state);
            let mut drafts = Drafts::default();
            open_add_profile(&mut state, &mut drafts);
            type_profile_name(&state, &mut drafts, "Client Work".to_owned());
            add_profile(&mut state, &drafts);
            let new = named(ProfileId::new(3), "Client Work", "/home/sam/.claude-client");
            added(
                &mut state,
                MACHINE,
                ProfileColor::Sand,
                &ProfileLetters::new(""),
                Ok(ResponseBody::Profile(ProfileState {
                    profile: new,
                    sign_in: SignIn::SignedIn,
                    sign_in_command: "claude auth login".to_owned(),
                    console_sign_in_command: Some("claude auth login --console".to_owned()),
                    login: Some(LoginKind::Console),
                    spend: None,
                    route: ClaudeRoute::Anthropic,
                })),
            );
            if let Some(kind) = picked {
                with_add_form(&mut state, |form| form.login = Some(kind));
            }
            close_add_profile(&mut state);
            card_login(&state)
        };

        assert_eq!(closed_onto(None), Some(LoginKind::Console));
        assert_eq!(
            closed_onto(Some(LoginKind::Subscription)),
            Some(LoginKind::Subscription)
        );
    }

    #[test]
    fn the_profiles_page_renames_changes_and_removes_only_a_free_profile() {
        let mut state = state_with(vec![in_folder(1, "/work/app", work())]);
        three_profiles(&mut state);
        open_profiles(&mut state, None);
        toggle_profile(&mut state, work());
        let opened = state.ui.pages.profiles().cloned();
        toggle_profile(&mut state, work());
        let closed = state.ui.pages.profiles().cloned();

        let same_name = rename_profile(&state, MACHINE, work(), " Work ");
        let empty = rename_profile(&state, MACHINE, work(), "  ");
        let renamed = rename_profile(&state, MACHINE, work(), "Job");
        let key = set_environment_credentials(MACHINE, work(), true);
        set_color(&mut state, MACHINE, lab(), ProfileColor::Green);

        assert_eq!(
            opened,
            Some(ProfilesPage::List(ProfilesView {
                machine: MACHINE,
                expanded: Some(work()),
                machine_menu: false,
                login: None,
                ..ProfilesView::default()
            }))
        );
        assert_eq!(closed, Some(ProfilesPage::List(ProfilesView::default())));
        assert_eq!(same_name, []);
        assert_eq!(empty, []);
        assert!(matches!(
            renamed.as_slice(),
            [Outgoing { request: Request::ProfilesChange(ProfileChangeParams { name: Some(name), credentials: None, .. }), .. }] if name == "Job"
        ));
        assert!(matches!(
            key.as_slice(),
            [Outgoing {
                request: Request::ProfilesChange(ProfileChangeParams {
                    name: None,
                    credentials: Some(CredentialSource::Environment),
                    ..
                }),
                ..
            }]
        ));
        assert_eq!(color(&state, MACHINE, lab()), ProfileColor::Green);
        assert_eq!(
            remove_block(&state, MACHINE, ProfileId::DEFAULT),
            Some(RemoveBlock::Default)
        );
        assert_eq!(
            remove_block(&state, MACHINE, work()),
            Some(RemoveBlock::InUse(1))
        );
        assert_eq!(remove_block(&state, MACHINE, lab()), None);
        assert_eq!(remove_profile(&mut state, MACHINE, work()), []);
        assert!(matches!(
            remove_profile(&mut state, MACHINE, lab()).as_slice(),
            [Outgoing { request: Request::ProfilesRemove(ProfileParams { profile }), .. }] if *profile == lab()
        ));
    }

    #[test]
    fn the_sign_in_states_are_asked_once_then_again_on_check() {
        let mut state = state_with(Vec::new());
        let without_profiles = list_request(&mut state, MACHINE);
        three_profiles(&mut state);
        let first = list_request(&mut state, MACHINE);
        let while_asked = list_request(&mut state, MACHINE);
        listed(
            &mut state,
            MACHINE,
            Ok(ResponseBody::Profiles {
                profiles: Vec::new(),
                environment_credentials: EnvironmentCredentials::Set,
            }),
        );
        let after = list_request(&mut state, MACHINE);
        check_again(&mut state, MACHINE);
        let again = list_request(&mut state, MACHINE);

        assert_eq!(without_profiles, None);
        assert!(matches!(
            first,
            Some(Outgoing {
                request: Request::ProfilesList,
                ..
            })
        ));
        assert_eq!(while_asked, None);
        assert_eq!(
            the_machine(&state).sign_ins.environment_credentials,
            EnvironmentCredentials::Set
        );
        assert_eq!(after, None);
        assert!(again.is_some());
    }

    #[test]
    fn a_profile_change_while_the_daemon_is_asked_asks_it_again() {
        let mut state = state_with(Vec::new());
        three_profiles(&mut state);
        let asked = list_request(&mut state, MACHINE);
        let profiles = the_machine(&state).profiles.clone();
        super::super::apply::apply(
            &mut state,
            &mut Drafts::default(),
            EventRecord {
                seq: Seq::new(1),
                event: Event::ProfilesChanged { profiles },
            },
            MACHINE,
        );
        listed(
            &mut state,
            MACHINE,
            Ok(ResponseBody::Profiles {
                profiles: Vec::new(),
                environment_credentials: EnvironmentCredentials::Unset,
            }),
        );
        let again = list_request(&mut state, MACHINE);
        listed(
            &mut state,
            MACHINE,
            Ok(ResponseBody::Profiles {
                profiles: Vec::new(),
                environment_credentials: EnvironmentCredentials::Unset,
            }),
        );

        assert!(asked.is_some());
        assert!(again.is_some());
        assert_eq!(list_request(&mut state, MACHINE), None);
    }

    fn transcript_item(id: u32, body: ItemBody) -> TranscriptItem {
        TranscriptItem {
            id: ItemId::new(id),
            parent: None,
            body,
        }
    }

    fn failed_turn(outcome: TurnOutcome) -> ItemBody {
        ItemBody::TurnEnd(TurnEnd {
            duration: Duration::from_millis(900),
            cost: CostUsd::new(0.0),
            usage: TokenUsage::default(),
            outcome,
            error: Some("The profile is not signed in".to_owned()),
            ended_at: None,
        })
    }

    fn message(text: &str) -> ItemBody {
        ItemBody::UserMessage(UserMessage {
            text: text.to_owned(),
            images: Vec::new(),
            sent_at: None,
            origin: None,
        })
    }

    #[test]
    fn the_sign_in_card_keeps_a_message_from_another_session_in_view() {
        let mut state = state_with(vec![in_folder(1, "/work/app", work())]);
        let peer = ItemBody::Notice {
            text: "The cart test passes now.".to_owned(),
            detail: None,
            kind: NoticeKind::Message,
        };
        let entry = state.agents.get_mut(&AgentId::new(1)).unwrap();
        entry.transcript.merge_page(HistoryPage {
            items: vec![
                transcript_item(1, peer),
                transcript_item(2, failed_turn(TurnOutcome::NotSignedIn)),
            ],
            older_items: OlderItems::None,
            ancestors: Vec::new(),
        });

        let card = sign_in_turn(&state, state.agents.get(&AgentId::new(1)).unwrap());

        assert_eq!(card.and_then(|turn| turn.notice), None);
    }

    #[test]
    fn a_turn_without_login_shows_its_card_until_a_message_goes_after_it() {
        let mut waiting = in_folder(1, "/work/app", work());
        waiting.sign_in_wait = SignInWait::Waiting;
        waiting.status = AgentStatus::NeedsYou;
        let mut state = state_with(vec![waiting.clone()]);
        three_profiles(&mut state);
        let notice = ItemBody::Notice {
            text: "The profile Work is not signed in.".to_owned(),
            detail: None,
            kind: NoticeKind::Plain,
        };
        let entry = state.agents.get_mut(&AgentId::new(1)).unwrap();
        entry.transcript.merge_page(HistoryPage {
            items: vec![
                transcript_item(1, message("Export the invoices")),
                transcript_item(2, notice),
                transcript_item(3, failed_turn(TurnOutcome::NotSignedIn)),
            ],
            older_items: OlderItems::None,
            ancestors: Vec::new(),
        });

        let card = sign_in_turn(&state, state.agents.get(&AgentId::new(1)).unwrap());
        let line = sign_in_line(&state, state.agents.get(&AgentId::new(1)).unwrap());
        let while_waiting = send_again(&mut state, AgentId::new(1));
        let entry = state.agents.get_mut(&AgentId::new(1)).unwrap();
        entry.summary.sign_in_wait = SignInWait::NotWaiting;
        entry.summary.status = AgentStatus::Idle;
        let signed_in_line = sign_in_line(&state, state.agents.get(&AgentId::new(1)).unwrap());
        let sent = send_again(&mut state, AgentId::new(1));
        let sent_line = sign_in_line(&state, state.agents.get(&AgentId::new(1)).unwrap());
        let entry = state.agents.get_mut(&AgentId::new(1)).unwrap();
        entry
            .transcript
            .append(transcript_item(4, message("Export the invoices")));
        let after = sign_in_turn(&state, &state.agents[&AgentId::new(1)]);

        assert_eq!(
            card,
            Some(SignInTurn {
                turn_end: ItemId::new(3),
                notice: Some(ItemId::new(2)),
                message: Some(UserMessage {
                    text: "Export the invoices".to_owned(),
                    images: Vec::new(),
                    sent_at: None,
                    origin: None,
                }),
            })
        );
        assert_eq!(
            line,
            Some(SignInLine::NotSignedIn("Work is not signed in".to_owned()))
        );
        assert_eq!(signed_in_line, Some(SignInLine::SendAgain));
        assert_eq!(
            signed_in_line.as_ref().map(SignInLine::text),
            Some("Signed in: send the message again")
        );
        assert_eq!(sent_line, None, "the line goes once the message is sent");
        assert_eq!(turn_status(&waiting), AgentStatus::Idle);
        assert_eq!(while_waiting, []);
        assert!(matches!(
            sent.as_slice(),
            [Outgoing { request: Request::AgentPrompt(PromptParams { prompt, .. }), .. }] if prompt.text == "Export the invoices"
        ));
        assert_eq!(after, None);
    }

    #[test]
    fn the_message_goes_again_once_and_again_after_a_failed_send() {
        let mut state = state_with(vec![in_folder(1, "/work/app", work())]);
        three_profiles(&mut state);
        let agent = AgentId::new(1);
        let entry = state.agents.get_mut(&agent).unwrap();
        entry.transcript.merge_page(HistoryPage {
            items: vec![
                transcript_item(1, message("Export the invoices")),
                transcript_item(2, failed_turn(TurnOutcome::NotSignedIn)),
            ],
            older_items: OlderItems::None,
            ancestors: Vec::new(),
        });
        let mut drafts = Drafts::default();

        let first = send_again(&mut state, agent);
        let second = send_again(&mut state, agent);
        let [Outgoing { purpose, .. }] = first.as_slice() else {
            panic!("one prompt, not {first:?}");
        };
        super::super::requests::apply_response(
            &mut state,
            &mut drafts,
            Method::AgentPrompt,
            purpose.clone(),
            Err(RequestError::Disconnected),
            MACHINE,
        );
        let after_failure = send_again(&mut state, agent);

        assert_eq!(second, []);
        assert_eq!(after_failure, first);
    }

    #[test]
    fn the_message_goes_again_while_waiting_when_the_daemon_cannot_tell_the_sign_in() {
        let mut waiting = in_folder(1, "/work/app", work());
        waiting.sign_in_wait = SignInWait::Waiting;
        waiting.status = AgentStatus::NeedsYou;
        let mut state = state_with(vec![waiting]);
        three_profiles(&mut state);
        let agent = AgentId::new(1);
        let entry = state.agents.get_mut(&agent).unwrap();
        entry.transcript.merge_page(HistoryPage {
            items: vec![
                transcript_item(1, message("Export the invoices")),
                transcript_item(2, failed_turn(TurnOutcome::NotSignedIn)),
            ],
            older_items: OlderItems::None,
            ancestors: Vec::new(),
        });

        signed(&mut state, work(), SignIn::NotSignedIn);
        let not_signed_in = send_again(&mut state, agent);
        signed(&mut state, work(), SignIn::Unknown);
        let first = send_again(&mut state, agent);
        let second = send_again(&mut state, agent);

        assert_eq!(not_signed_in, []);
        assert!(matches!(
            first.as_slice(),
            [Outgoing { request: Request::AgentPrompt(PromptParams { prompt, .. }), .. }] if prompt.text == "Export the invoices"
        ));
        assert_eq!(second, [], "the card sends the message once");
    }

    /// A login written before the failed turn keeps the wait, even when a check finds it: Claude
    /// Code failed on it, and the message would fail again at once. A new sign-in ends the wait.
    #[test]
    fn a_login_from_before_the_failure_does_not_send_the_message_again() {
        let mut waiting = in_folder(1, "/work/app", work());
        waiting.sign_in_wait = SignInWait::Waiting;
        waiting.status = AgentStatus::NeedsYou;
        let mut state = state_with(vec![waiting]);
        three_profiles(&mut state);
        let agent = AgentId::new(1);
        let entry = state.agents.get_mut(&agent).unwrap();
        entry.transcript.merge_page(HistoryPage {
            items: vec![
                transcript_item(1, message("Export the invoices")),
                transcript_item(2, failed_turn(TurnOutcome::NotSignedIn)),
            ],
            older_items: OlderItems::None,
            ancestors: Vec::new(),
        });

        signed(&mut state, work(), SignIn::SignedIn);
        let found_before = sends_again(&state, agent);
        let entry = state.agents.get_mut(&agent).unwrap();
        entry.summary.sign_in_wait = SignInWait::NotWaiting;
        entry.summary.status = AgentStatus::Idle;
        let signed_in_again = sends_again(&state, agent);

        assert!(!found_before);
        assert!(signed_in_again);
    }

    #[test]
    fn the_message_goes_again_while_waiting_when_the_credentials_come_from_the_environment() {
        let mut waiting = in_folder(1, "/work/app", lab());
        waiting.sign_in_wait = SignInWait::Waiting;
        waiting.status = AgentStatus::NeedsYou;
        let mut state = state_with(vec![waiting]);
        three_profiles(&mut state);
        signed(&mut state, lab(), SignIn::NotSignedIn);
        let agent = AgentId::new(1);
        let entry = state.agents.get_mut(&agent).unwrap();
        entry.transcript.merge_page(HistoryPage {
            items: vec![
                transcript_item(1, message("Export the invoices")),
                transcript_item(2, failed_turn(TurnOutcome::NotSignedIn)),
            ],
            older_items: OlderItems::None,
            ancestors: Vec::new(),
        });

        let shown = sends_again(&state, agent);
        let first = send_again(&mut state, agent);
        let second = send_again(&mut state, agent);

        assert!(shown);
        assert!(matches!(
            first.as_slice(),
            [Outgoing { request: Request::AgentPrompt(PromptParams { prompt, .. }), .. }] if prompt.text == "Export the invoices"
        ));
        assert_eq!(second, [], "the card sends the message once");
    }

    #[test]
    fn only_an_environment_profile_with_a_key_or_token_set_had_them_refused() {
        let mut state = state_with(Vec::new());
        three_profiles(&mut state);

        the_machine_mut(&mut state).sign_ins.environment_credentials =
            EnvironmentCredentials::Unset;
        let without = credentials_refused(&state, MACHINE, lab());
        the_machine_mut(&mut state).sign_ins.environment_credentials = EnvironmentCredentials::Set;
        let with = credentials_refused(&state, MACHINE, lab());
        let signed_in_profile = credentials_refused(&state, MACHINE, work());

        assert!(
            !without,
            "with nothing set, Claude Code used the folder's login"
        );
        assert!(with);
        assert!(!signed_in_profile);
    }

    /// The daemon's notice names the server. A sign-in would not help.
    #[test]
    fn a_model_server_that_refuses_the_made_up_token_asks_for_no_sign_in() {
        let mut waiting = in_folder(1, "/work/app", work());
        waiting.sign_in_wait = SignInWait::Waiting;
        let mut state = state_with(vec![waiting]);
        three_profiles(&mut state);
        let entry = state.agents.get_mut(&AgentId::new(1)).unwrap();
        entry.transcript.merge_page(HistoryPage {
            items: vec![
                transcript_item(1, message("Export")),
                transcript_item(2, failed_turn(TurnOutcome::NotSignedIn)),
            ],
            older_items: OlderItems::None,
            ancestors: Vec::new(),
        });
        let shown = |state: &AppState| {
            let entry = &state.agents[&AgentId::new(1)];
            let line = sign_in_line(state, entry).map(|line| line.text().to_owned());
            (sign_in_turn(state, entry).is_some(), line.unwrap())
        };

        let without = shown(&state);
        let own = &mut the_machine_mut(&mut state).profiles[1];
        own.model_server = Some(ModelServerId::new(1));
        let placeholder = shown(&state);
        the_machine_mut(&mut state).profiles[1].model_server_login = ModelServerLogin::Own;
        let sends_the_login = shown(&state);

        let asks = (true, "Work is not signed in".to_owned());
        assert_eq!(without, asks);
        assert_eq!(placeholder, (false, model_servers::REFUSED_LINE.to_owned()));
        assert_eq!(sends_the_login, asks);
    }

    /// The login may be a Console account's, which has no plan and bills per token.
    #[test]
    fn a_profile_that_sends_its_login_does_not_claim_to_have_no_plan() {
        let mut state = state_with(Vec::new());
        three_profiles(&mut state);
        let profile = &mut the_machine_mut(&mut state).profiles[0];
        profile.model_server = Some(ModelServerId::new(1));
        let placeholder = model_server_note(&state, MACHINE, ProfileId::DEFAULT);
        the_machine_mut(&mut state).profiles[0].model_server_login = ModelServerLogin::Own;
        let own = model_server_note(&state, MACHINE, ProfileId::DEFAULT);

        assert!(placeholder.contains("no plan"));
        assert!(own.contains("still apply") && !own.contains("plan"));
    }

    /// Else the message menu offers to wait for a reset, and the chat to continue after it.
    #[test]
    fn a_profile_with_a_model_server_keeps_no_plan_of_before() {
        let mut state = state_with(Vec::new());
        three_profiles(&mut state);
        let has_plan = |state: &AppState| plan_usage(state, MACHINE, ProfileId::DEFAULT).is_some();

        let before = has_plan(&state);
        the_machine_mut(&mut state).profiles[0].model_server = Some(ModelServerId::new(1));

        assert!(before && !has_plan(&state));
    }

    #[test]
    fn a_later_turn_with_a_login_shows_no_card() {
        let mut state = state_with(vec![in_folder(1, "/work/app", work())]);
        let entry = state.agents.get_mut(&AgentId::new(1)).unwrap();
        entry.transcript.merge_page(HistoryPage {
            items: vec![
                transcript_item(1, message("Export")),
                transcript_item(2, failed_turn(TurnOutcome::NotSignedIn)),
                transcript_item(3, message("Export")),
                transcript_item(4, failed_turn(TurnOutcome::Failed)),
            ],
            older_items: OlderItems::None,
            ancestors: Vec::new(),
        });

        assert_eq!(
            sign_in_turn(&state, state.agents.get(&AgentId::new(1)).unwrap()),
            None
        );
        assert_eq!(
            sign_in_line(&state, state.agents.get(&AgentId::new(1)).unwrap()),
            None
        );
    }

    #[test]
    fn the_notification_of_an_agent_without_login_names_its_profile() {
        let mut state = state_with(vec![in_folder(1, "/work/app", work())]);
        three_profiles(&mut state);
        let mut drafts = Drafts::default();
        let mut waiting = in_folder(1, "/work/app", work());
        waiting.status = AgentStatus::NeedsYou;
        waiting.sign_in_wait = SignInWait::Waiting;

        let alert = super::super::apply::apply(
            &mut state,
            &mut drafts,
            EventRecord {
                seq: Seq::new(1),
                event: Event::AgentUpdated(waiting),
            },
            MACHINE,
        );

        assert_eq!(
            alert.map(|alert| alert.body).as_deref(),
            Some("The profile Work is not signed in.")
        );
    }
}
