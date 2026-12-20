//! The Claude accounts in the window: their colors and labels, the new agent page's account,
//! the plan chip and card, the resume list's filter, an agent that waits for a sign-in, and the
//! "Add an account" and "Accounts" pages.

use std::collections::BTreeMap;
use std::time::SystemTime;

use cockpit_protocol::{
    Account, AccountAddParams, AccountChangeParams, AccountId, AccountParams, AccountSpend,
    AccountState, AgentId, AgentStatus, AgentSummary, CLAUDE_HOME_FOLDER, ClaudeRoute, CostUsd,
    CredentialSource, EnvironmentCredentials, FOLDER_SEPARATOR, ItemBody, ItemId, LoginKind,
    NoticeKind, PlanUsage, Prompt, PromptDelivery, PromptParams, Request, ResponseBody, SignIn,
    SignInWait, Timestamp, TranscriptItem, TurnOutcome, UsageWindow, UserMessage, WindowUsage,
    account_folder_name,
};

use super::account_copy::CopyAccountsForm;
use super::actions::Direction;
use super::app_state::{AgentEntry, AppState, MachineState};
use super::drafts::Drafts;
use super::pages::{self, Page, PageKey};
use super::requests::{Outgoing, Purpose};
use super::ui_state::NewAgentForm;
use super::{claude_defaults, folder_field, sign_in_card};
use crate::format;
use crate::machine::MachineId;
use crate::path_style::PathStyle;
use crate::prefs::AccountColor;

/// What `accounts.list` last answered.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct SignIns {
    pub states: BTreeMap<AccountId, AccountState>,
    /// Whether the daemon's environment has `ANTHROPIC_API_KEY` or `ANTHROPIC_AUTH_TOKEN`.
    pub environment_credentials: EnvironmentCredentials,
    /// When the daemon last answered. `None` asks it again.
    pub checked_at: Option<SystemTime>,
    /// An `accounts.list` is on its way.
    pub checking: bool,
    /// Something changed while the daemon was asked: its answer may predate it.
    pub ask_again: bool,
}

impl SignIns {
    pub fn sign_in(&self, account: AccountId) -> Option<SignIn> {
        self.states.get(&account).map(|state| state.sign_in)
    }

    /// Where the account's agents send their requests, as the daemon last answered.
    pub fn route(&self, account: AccountId) -> Option<ClaudeRoute> {
        self.states.get(&account).map(|state| state.route)
    }

    /// The command that signs in to the account with a login of `kind`. `None` for a Console
    /// login when the daemon predates it.
    pub fn command(&self, account: AccountId, kind: LoginKind) -> Option<&str> {
        let state = self.states.get(&account)?;
        match kind {
            LoginKind::Subscription => Some(state.sign_in_command.as_str()),
            LoginKind::Console => state.console_sign_in_command.as_deref(),
        }
    }

    /// The kind of login the daemon last found for the account. `None` without a login, when the
    /// daemon cannot tell, and with an older daemon.
    pub fn login(&self, account: AccountId) -> Option<LoginKind> {
        self.states.get(&account)?.login
    }

    /// What the account's agents spent on this machine since the count started. `None` until
    /// the daemon answered, and from an older daemon.
    pub fn spend(&self, account: AccountId) -> Option<AccountSpend> {
        self.states.get(&account)?.spend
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

/// An account's name in its color, as the sidebar, the header and the lists show it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AccountLabel {
    pub id: AccountId,
    pub name: String,
    pub color: AccountColor,
}

/// What the app knows of `machine`, whose daemon has the accounts, else of the first machine.
/// Each machine numbers its own accounts, so an account id means something only with its machine.
/// `None` while the app knows no machine.
pub(super) fn known(state: &AppState, machine: MachineId) -> Option<&MachineState> {
    state.machines.get_or_first(machine)
}

/// Labels show once there is a choice: two accounts or more on the machine.
pub fn shows_labels(state: &AppState, machine: MachineId) -> bool {
    known(state, machine).is_some_and(|known| known.accounts.len() >= 2)
}

pub fn account(state: &AppState, machine: MachineId, id: AccountId) -> Option<&Account> {
    known(state, machine)?
        .accounts
        .iter()
        .find(|account| account.id == id)
}

pub fn color(state: &AppState, machine: MachineId, id: AccountId) -> AccountColor {
    match known(state, machine) {
        Some(known) => state.prefs.accounts.color(&known.daemon.machine, id),
        None => AccountColor::for_id(id),
    }
}

/// The account's label, whatever the number of accounts.
pub fn label_of(state: &AppState, machine: MachineId, id: AccountId) -> Option<AccountLabel> {
    let account = account(state, machine, id)?;
    Some(AccountLabel {
        id,
        name: account.name.clone(),
        color: color(state, machine, id),
    })
}

/// The label an agent, a folder or a session shows: `None` with fewer than two accounts.
pub fn label(state: &AppState, machine: MachineId, id: AccountId) -> Option<AccountLabel> {
    shows_labels(state, machine)
        .then(|| label_of(state, machine, id))
        .flatten()
}

/// Every account's label, in the order chosen in the Accounts page.
pub fn labels(state: &AppState, machine: MachineId) -> Vec<AccountLabel> {
    ordered_ids(state, machine)
        .into_iter()
        .filter_map(|id| label_of(state, machine, id))
        .collect()
}

/// The machine's accounts in the order chosen in the Accounts page, else the daemon's.
pub fn ordered_ids(state: &AppState, machine: MachineId) -> Vec<AccountId> {
    let Some(known) = known(state, machine) else {
        return Vec::new();
    };
    let ids: Vec<AccountId> = known.accounts.iter().map(|account| account.id).collect();
    state.prefs.accounts.ordered(&known.daemon.machine, &ids)
}

/// Puts `account` just above `before`, or last, in the order of the machine the Accounts page
/// shows, as a drop there does.
pub fn drop_account(state: &mut AppState, account: AccountId, before: Option<AccountId>) {
    let Some(AccountsPage::List(view)) = state.ui.pages.accounts() else {
        return;
    };
    let machine = view.machine;
    let mut order = ordered_ids(state, machine);
    if !order.contains(&account) {
        return;
    }
    order.retain(|other| *other != account);
    let at = before
        .and_then(|before| order.iter().position(|other| *other == before))
        .unwrap_or(order.len());
    order.insert(at, account);
    save_order(state, machine, order);
}

/// Moves `account` past the next account up or down, as Alt+Up and Alt+Down on its card do.
pub fn step_account(
    state: &mut AppState,
    machine: MachineId,
    account: AccountId,
    direction: Direction,
) {
    let mut order = ordered_ids(state, machine);
    let Some(at) = order.iter().position(|other| *other == account) else {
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

pub(super) fn save_order(state: &mut AppState, machine: MachineId, order: Vec<AccountId>) {
    let Some(name) = known(state, machine).map(|known| known.daemon.machine.clone()) else {
        return;
    };
    state.prefs.accounts.set_order(&name, order);
}

/// How an account's agents pay for Claude.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Billing {
    /// A Claude subscription's plan, with its windows. Also an account whose sign-in the daemon
    /// cannot tell, or has not told yet.
    Plan,
    /// An Anthropic Console login: billed per token at API prices, with no plan limits.
    Console,
    /// The daemon's `ANTHROPIC_API_KEY` or `ANTHROPIC_AUTH_TOKEN`: no plan limits.
    Environment,
    NotSignedIn,
    /// Another provider, such as Amazon Bedrock, which the account's settings choose: it needs no
    /// Claude login, and has no plan limits.
    Provider(ClaudeRoute),
}

pub fn billing(state: &AppState, machine: MachineId, id: AccountId) -> Billing {
    let sign_ins = known(state, machine).map(|known| &known.sign_ins);
    if let Some(route) = sign_ins
        .and_then(|sign_ins| sign_ins.route(id))
        .filter(|route| *route != ClaudeRoute::Anthropic)
    {
        return Billing::Provider(route);
    }
    if account(state, machine, id)
        .is_some_and(|account| account.credentials == CredentialSource::Environment)
    {
        return Billing::Environment;
    }
    match sign_ins.and_then(|sign_ins| sign_ins.sign_in(id)) {
        Some(SignIn::NotSignedIn) => Billing::NotSignedIn,
        _ if sign_ins.and_then(|sign_ins| sign_ins.login(id)) == Some(LoginKind::Console) => {
            Billing::Console
        }
        Some(SignIn::SignedIn | SignIn::Unknown) | None => Billing::Plan,
    }
}

/// What the account's agents spent on `machine`, at API prices, since the count started.
pub fn spend(state: &AppState, machine: MachineId, id: AccountId) -> Option<AccountSpend> {
    known(state, machine)?.sign_ins.spend(id)
}

/// The account's plan usage: the default account's comes apart from the others'.
pub fn plan_usage(state: &AppState, machine: MachineId, id: AccountId) -> Option<&PlanUsage> {
    let known = known(state, machine)?;
    if id.is_default() {
        return Some(&known.plan_usage);
    }
    known.other_plan_usage.get(&id)
}

/// Whether the window reset after Claude Code last reported it: its numbers are from a window
/// that ended, and no turn of the account has reported the new one yet.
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

/// When Claude Code last reported the account's plan: its latest window's update. `None` from a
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

/// What the header's Plan chip shows for the selected agent's account.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum PlanChip {
    /// The plan's percent, `None` while Claude Code has reported none.
    Percent(Option<u8>),
    /// What a Console login's agents spent on the machine, `None` from an older daemon.
    Console(Option<CostUsd>),
    Environment,
    NotSignedIn,
    Provider(ClaudeRoute),
}

pub fn plan_chip(state: &AppState, machine: MachineId, id: AccountId, now: SystemTime) -> PlanChip {
    match billing(state, machine, id) {
        Billing::Console => PlanChip::Console(spend(state, machine, id).map(|spend| spend.spent)),
        Billing::Environment => PlanChip::Environment,
        Billing::NotSignedIn => PlanChip::NotSignedIn,
        Billing::Provider(route) => PlanChip::Provider(route),
        Billing::Plan => PlanChip::Percent(
            plan_usage(state, machine, id).and_then(|usage| plan_percent(usage, now)),
        ),
    }
}

/// The short note of usage on a closed card of the Accounts page, before the account's state.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CardUsage {
    /// "$5.47 on devbox" for a Console login, the fullest window for a plan: "7-day 53%".
    pub text: String,
    /// The fullest window is close to its limit.
    pub near_limit: bool,
}

/// `None` for an account that is neither a plan with a window reported nor a Console login
/// with a spend.
pub fn card_usage(
    state: &AppState,
    machine: MachineId,
    id: AccountId,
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
        Billing::Environment | Billing::NotSignedIn | Billing::Provider(_) => None,
    }
}

/// The plan card's accounts: the agent's first, then the others in the chosen order.
pub fn plan_card_accounts(
    state: &AppState,
    machine: MachineId,
    agent_account: AccountId,
) -> Vec<AccountId> {
    let ordered = ordered_ids(state, machine);
    let mut ids: Vec<AccountId> = Vec::with_capacity(ordered.len());
    if ordered.contains(&agent_account) {
        ids.push(agent_account);
    }
    ids.extend(ordered.into_iter().filter(|&id| id != agent_account));
    ids
}

/// The agent whose account the new agent copies: the agent selected when the page opened, when
/// it runs on the page's machine, else the last one started there.
fn copied_account_agent<'state>(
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

/// The account a new agent runs with: the one picked, else the copied agent's, else the default
/// one. An account the daemon no longer has counts as none. The folder plays no part.
pub fn new_agent_account(state: &AppState, form: &NewAgentForm) -> AccountId {
    let machine = form.machine;
    let has = |id: &AccountId| account(state, machine, *id).is_some();
    form.account
        .filter(has)
        .or_else(|| {
            copied_account_agent(state, form)
                .map(|agent| agent.account)
                .filter(has)
        })
        .unwrap_or(AccountId::DEFAULT)
}

/// The account menu's title: why the button shows the account it shows.
pub fn picker_title(state: &AppState, form: &NewAgentForm) -> String {
    let copied = copied_account_agent(state, form).and_then(|agent| {
        let account = account(state, form.machine, agent.account)?;
        Some((agent.id, account))
    });
    match copied {
        Some((agent, account)) if form.selected == Some(agent) => {
            format!("Account · {} runs the selected agent", account.name)
        }
        Some((_, account)) => format!("Account · {} ran the last agent started", account.name),
        None => "Account · the default account".to_owned(),
    }
}

/// What the account menu says under an account's name.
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
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AccountChoice {
    pub label: AccountLabel,
    pub detail: ChoiceDetail,
}

pub fn choices(state: &AppState, machine: MachineId, now: SystemTime) -> Vec<AccountChoice> {
    let all = labels(state, machine).into_iter();
    let choices = all.map(|label| {
        let detail = match billing(state, machine, label.id) {
            Billing::Console => ChoiceDetail::Console,
            Billing::Environment => ChoiceDetail::Environment,
            Billing::NotSignedIn => ChoiceDetail::NotSignedIn,
            Billing::Provider(route) => ChoiceDetail::Provider(route),
            Billing::Plan => {
                let usage = plan_usage(state, machine, label.id);
                ChoiceDetail::Plan {
                    five_hour: window_percent(usage, UsageWindow::FiveHour, now),
                    seven_day: window_percent(usage, UsageWindow::SevenDay, now),
                }
            }
        };
        AccountChoice { label, detail }
    });
    choices.collect()
}

/// The new agent page's account menu picks an account for as long as the page stays on its
/// machine. The resume list then shows that account's sessions, with the first one highlighted.
pub fn pick_new_agent_account(state: &mut AppState, drafts: &mut Drafts, id: AccountId) {
    if let Some(form) = state.ui.pages.new_agent_mut() {
        form.account = Some(id);
        form.menu = None;
        form.defaults_folder = claude_defaults::field_folder(drafts);
        drafts.new_agent.sessions.highlighted = 0;
    }
}

/// The account whose sessions the "Resume a session" tab lists: the page's account. `None` when
/// the machine has one account, and the tab then lists every session.
pub fn resume_account(state: &AppState) -> Option<AccountId> {
    let form = state.ui.pages.new_agent()?;
    shows_labels(state, form.machine).then(|| new_agent_account(state, form))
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

pub fn sign_in_turn(entry: &AgentEntry) -> Option<SignInTurn> {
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

/// Whether Claude Code refused the API key or token the account takes from the daemon's
/// environment. With neither variable set, Claude Code used the folder's login instead.
pub fn credentials_refused(state: &AppState, machine: MachineId, id: AccountId) -> bool {
    known(state, machine)
        .is_some_and(|known| known.sign_ins.environment_credentials == EnvironmentCredentials::Set)
        && account(state, machine, id)
            .is_some_and(|account| account.credentials == CredentialSource::Environment)
}

/// Whether "Send the message again" sends: the account signed in since the turn failed, or no
/// check can end the wait; the app holds the message, and the card has not sent it yet. No check
/// ends the wait when the daemon cannot see the sign-in (a login in the macOS Keychain, or a
/// Console key, which it cannot date), or when the account's credentials come from the
/// environment. A login from before the failure keeps the wait: Claude Code failed on it, as on
/// an OAuth session it could not refresh, and the same message would fail again at once.
pub fn can_send_again(state: &AppState, entry: &AgentEntry, turn: &SignInTurn) -> bool {
    let id = entry.summary.account;
    let machine = MachineId::of(entry.id());
    let checked = known(state, machine).and_then(|known| known.sign_ins.sign_in(id));
    let cannot_tell = checked == Some(SignIn::Unknown)
        || account(state, machine, id)
            .is_some_and(|account| account.credentials == CredentialSource::Environment);
    let signed_in = entry.summary.sign_in_wait == SignInWait::NotWaiting || cannot_tell;
    signed_in && turn.message.is_some() && entry.sent_again != Some(turn.turn_end)
}

/// Whether the agent's sign-in card shows, and its "Send the message again" sends.
pub fn sends_again(state: &AppState, agent: AgentId) -> bool {
    let Some(entry) = state.agents.get(&agent) else {
        return false;
    };
    sign_in_turn(entry).is_some_and(|turn| can_send_again(state, entry, &turn))
}

/// Sends the message of the turn that found no login again, once.
pub fn send_again(state: &mut AppState, agent: AgentId) -> Vec<Outgoing> {
    let Some(entry) = state.agents.get(&agent) else {
        return Vec::new();
    };
    let Some(turn) = sign_in_turn(entry).filter(|turn| can_send_again(state, entry, turn)) else {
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

/// The agent's status as its turn sees it: an agent that waits only for its account's sign-in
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
    /// The agent waits for its account's sign-in: "Work is not signed in".
    NotSignedIn(String),
    /// The account signed in, and the message waits to go again.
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
    let line = match account(state, MachineId::of(entry.id()), entry.summary.account) {
        Some(account) => format!("{} is not signed in", account.name),
        None => sign_in_card::NOT_SIGNED_IN.to_owned(),
    };
    Some(SignInLine::NotSignedIn(line))
}

/// How many agents besides `agent`, on its machine, wait for the same account's sign-in.
pub fn others_waiting(state: &AppState, agent: AgentId, id: AccountId) -> usize {
    let machine = MachineId::of(agent);
    let others = state.agents.values().filter(|entry| {
        entry.id() != agent
            && MachineId::of(entry.id()) == machine
            && entry.summary.account == id
            && entry.summary.sign_in_wait == SignInWait::Waiting
    });
    others.count()
}

/// The agents of an account of `machine`, running or not.
pub fn agent_count(state: &AppState, machine: MachineId, id: AccountId) -> usize {
    let agents = state.agents.values();
    agents
        .filter(|entry| MachineId::of(entry.id()) == machine && entry.summary.account == id)
        .count()
}

/// `accounts.list` to `machine`, when the window needs its sign-in states and they are not on
/// their way.
pub fn list_request(state: &mut AppState, machine: MachineId) -> Option<Outgoing> {
    let known = state.machines.get_mut(machine)?;
    let sign_ins = &mut known.sign_ins;
    if known.accounts.is_empty() || sign_ins.checked_at.is_some() || sign_ins.checking {
        return None;
    }
    sign_ins.checking = true;
    Some(Outgoing {
        request: Request::AccountsList,
        purpose: Purpose::Accounts,
        to: machine,
    })
}

/// "Check again": the daemon looks at the accounts' folders, and ends the waits of the agents
/// whose account signed in since.
pub fn check_again(state: &mut AppState, machine: MachineId) {
    if let Some(known) = state.machines.get_mut(machine) {
        known.sign_ins.refresh();
    }
}

/// The Accounts page: a machine's accounts, or one of the page's steps.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AccountsPage {
    List(AccountsView),
    /// "Add an account".
    Add(AddAccountForm),
    /// "Copy to another machine".
    Copy(CopyAccountsForm),
}

impl AccountsPage {
    /// The machine whose accounts the page is about.
    pub fn machine(&self) -> MachineId {
        match self {
            Self::List(view) => view.machine,
            Self::Add(form) => form.machine,
            Self::Copy(form) => form.back.machine,
        }
    }

    /// Closes the open machine dropdown. Returns whether one was open.
    pub fn close_menu(&mut self) -> bool {
        match self {
            Self::List(view) => std::mem::take(&mut view.machine_menu),
            Self::Copy(form) => std::mem::take(&mut form.menu),
            Self::Add(_) => false,
        }
    }
}

/// The Accounts page's list: which machine's accounts it shows, and which card is open.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct AccountsView {
    pub machine: MachineId,
    pub expanded: Option<AccountId>,
    /// The machine dropdown is open.
    pub machine_menu: bool,
    /// The login the user picked for the open card's sign-in command. `None` shows the one the
    /// daemon finds for the account, which may arrive after the card opened.
    pub login: Option<LoginKind>,
}

/// Shows the Accounts page's list, with the card of `expanded` open. An Accounts page already
/// open is shown as it is, on its list or one of its steps, unless a card is to open.
///
/// It shows the accounts of the machine the page is about, else the new agent page's when it has
/// the focus, else the selected agent's.
pub fn open_accounts(state: &mut AppState, expanded: Option<AccountId>) {
    if let Some(form) = state.ui.pages.new_agent_mut() {
        form.menu = None;
    }
    state.ui.popover = None;
    let machine = match state.ui.pages.accounts() {
        Some(_) if expanded.is_none() => {
            pages::show(state, PageKey::Accounts);
            return;
        }
        Some(page) => page.machine(),
        None => match (state.ui.pages.focused(), state.ui.pages.new_agent()) {
            (Some(PageKey::NewAgent), Some(form)) => form.machine,
            _ => match state.selected_machine() {
                Some(machine) => machine,
                // No machine has accounts to list.
                None => return,
            },
        },
    };
    pages::replace(
        state,
        Page::Accounts(AccountsPage::List(AccountsView {
            machine,
            expanded,
            machine_menu: false,
            login: None,
        })),
    );
    check_again(state, machine);
}

/// Shows another machine's accounts in the "Accounts" page.
pub fn pick_accounts_machine(state: &mut AppState, machine: MachineId) {
    let Some(AccountsPage::List(view)) = state.ui.pages.accounts_mut() else {
        return;
    };
    view.machine_menu = false;
    if view.machine != machine {
        view.machine = machine;
        view.expanded = None;
        check_again(state, machine);
    }
}

/// Opens or closes the page's machine dropdown.
pub fn toggle_machine_menu(state: &mut AppState) {
    if let Some(AccountsPage::List(view)) = state.ui.pages.accounts_mut() {
        view.machine_menu = !view.machine_menu;
    }
}

/// A click elsewhere in the page closes its machine dropdown.
pub fn close_machine_menu(state: &mut AppState) {
    if let Some(AccountsPage::List(view)) = state.ui.pages.accounts_mut() {
        view.machine_menu = false;
    }
}

pub fn toggle_account(state: &mut AppState, id: AccountId) {
    if let Some(AccountsPage::List(view)) = state.ui.pages.accounts_mut() {
        view.expanded = (view.expanded != Some(id)).then_some(id);
        view.login = None;
    }
}

/// The login an account's sign-in command makes: the one the user `picked`, else the one the
/// daemon last found, else a subscription's.
pub fn shown_login(
    state: &AppState,
    machine: MachineId,
    id: AccountId,
    picked: Option<LoginKind>,
) -> LoginKind {
    picked
        .or_else(|| state.machines.get(machine)?.sign_ins.login(id))
        .unwrap_or_default()
}

/// Picks the login the open card's sign-in command makes.
pub fn pick_card_login(state: &mut AppState, kind: LoginKind) {
    if let Some(AccountsPage::List(view)) = state.ui.pages.accounts_mut() {
        view.login = Some(kind);
    }
}

pub fn set_color(state: &mut AppState, machine: MachineId, id: AccountId, color: AccountColor) {
    let Some(name) = known(state, machine).map(|known| known.daemon.machine.clone()) else {
        return;
    };
    state.prefs.accounts.set_color(&name, id, color);
}

/// Renames the account, when the name changed and is not empty.
pub fn rename_account(
    state: &AppState,
    machine: MachineId,
    id: AccountId,
    name: &str,
) -> Vec<Outgoing> {
    let name = name.trim();
    let unchanged = account(state, machine, id).is_none_or(|account| account.name == name);
    if name.is_empty() || unchanged {
        return Vec::new();
    }
    change_request(
        machine,
        AccountChangeParams {
            account: id,
            name: Some(name.to_owned()),
            credentials: None,
        },
    )
}

pub fn set_environment_credentials(machine: MachineId, id: AccountId, uses: bool) -> Vec<Outgoing> {
    change_request(
        machine,
        AccountChangeParams {
            account: id,
            name: None,
            credentials: Some(credentials(uses)),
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

fn change_request(machine: MachineId, params: AccountChangeParams) -> Vec<Outgoing> {
    vec![Outgoing {
        request: Request::AccountsChange(params),
        purpose: Purpose::AccountChanged,
        to: machine,
    }]
}

/// Why an account cannot be removed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RemoveBlock {
    /// The default account is the login `claude` has without the cockpit.
    Default,
    /// Agents use it, running or not: an agent keeps its account.
    InUse(usize),
}

pub fn remove_block(state: &AppState, machine: MachineId, id: AccountId) -> Option<RemoveBlock> {
    if id.is_default() {
        return Some(RemoveBlock::Default);
    }
    let count = agent_count(state, machine, id);
    (count > 0).then_some(RemoveBlock::InUse(count))
}

pub fn remove_account(state: &mut AppState, machine: MachineId, id: AccountId) -> Vec<Outgoing> {
    if remove_block(state, machine, id).is_some() {
        return Vec::new();
    }
    if let Some(AccountsPage::List(view)) = state.ui.pages.accounts_mut() {
        view.expanded.take_if(|expanded| *expanded == id);
    }
    vec![Outgoing {
        request: Request::AccountsRemove(AccountParams { account: id }),
        purpose: Purpose::Action,
        to: machine,
    }]
}

/// The "Add an account" page. Its text fields are in the drafts.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AddAccountForm {
    /// The machine whose daemon adds the account.
    pub machine: MachineId,
    pub color: AccountColor,
    pub use_environment: bool,
    /// The login the user picked for the sign-in command. `None` shows the one the daemon finds.
    pub login: Option<LoginKind>,
    /// The `accounts.add` request is on its way.
    pub adding: bool,
    /// The account, once the daemon added it: the page then shows how to sign in to it.
    pub added: Option<AccountId>,
    /// Why the daemon refused the account.
    pub error: Option<String>,
}

pub fn open_add_account(state: &mut AppState, drafts: &mut Drafts) {
    let Some(machine) = state
        .ui
        .pages
        .accounts()
        .map(AccountsPage::machine)
        .or_else(|| state.selected_machine())
    else {
        return;
    };
    state.ui.popover = None;
    state
        .ui
        .pages
        .replace(Page::Accounts(AccountsPage::Add(AddAccountForm {
            machine,
            color: free_color(state, machine),
            use_environment: false,
            login: None,
            adding: false,
            added: None,
            error: None,
        })));
    drafts.add_account = Default::default();
}

/// The first color no account has, else the one the next id would take.
pub fn free_color(state: &AppState, machine: MachineId) -> AccountColor {
    use strum::VariantArray;

    let accounts = known(state, machine).map_or(&[][..], |known| known.accounts.as_slice());
    let taken: Vec<AccountColor> = accounts
        .iter()
        .map(|account| color(state, machine, account.id))
        .collect();
    let free = AccountColor::VARIANTS
        .iter()
        .copied()
        .find(|color| !taken.contains(color));
    let next = accounts.iter().map(|account| account.id).max();
    let next_id = next.and_then(AccountId::next).unwrap_or(AccountId::DEFAULT);
    free.unwrap_or_else(|| AccountColor::for_id(next_id))
}

/// The folder the daemon proposes for a new account named `name`: `.claude-<name>` in the home
/// folder, which the default account's `.claude` shows, with a number added when another account
/// has it. `None` when the default account's folder is elsewhere, as with `CLAUDE_CONFIG_DIR`,
/// or relative, as from a home folder that is: the daemon then proposes none.
pub fn proposed_folder(state: &AppState, machine: MachineId, name: &str) -> Option<String> {
    proposed_folder_after(state, machine, name, &[])
}

/// The folder the daemon proposes, as [`proposed_folder`] says, once it has added accounts in the
/// folders `added`.
pub(super) fn proposed_folder_after(
    state: &AppState,
    machine: MachineId,
    name: &str,
    added: &[String],
) -> Option<String> {
    let default = account(state, machine, AccountId::DEFAULT)?;
    let text = default.folder.to_string_lossy();
    let style = PathStyle::of_text(&text);
    if style.file_name(&text) != Some(CLAUDE_HOME_FOLDER) || !style.is_absolute(&text) {
        return None;
    }
    let home = style.parent(&text)?;
    let folder_name = account_folder_name(name);
    let taken = |folder: &str| {
        let mut folders = known(state, machine)
            .into_iter()
            .flat_map(|known| &known.accounts);
        folders.any(|account| style.same_path(&account.folder.to_string_lossy(), folder))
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
pub fn type_account_name(state: &AppState, drafts: &mut Drafts, name: String) -> Option<String> {
    let draft = &mut drafts.add_account;
    draft.name = name;
    if draft.folder_typed {
        return None;
    }
    let machine = match state.ui.pages.accounts() {
        Some(AccountsPage::Add(form)) => form.machine,
        _ => state.selected_machine()?,
    };
    let folder = proposed_folder(state, machine, &draft.name).unwrap_or_default();
    draft.folder.clone_from(&folder);
    Some(folder)
}

pub fn type_account_folder(drafts: &mut Drafts, folder: String) {
    let draft = &mut drafts.add_account;
    draft.folder = folder;
    draft.folder_typed = true;
}

pub fn with_add_form(state: &mut AppState, change: impl FnOnce(&mut AddAccountForm)) {
    if let Some(AccountsPage::Add(form)) = state.ui.pages.accounts_mut() {
        change(form);
    }
}

/// Asks the daemon to add the account. A folder left as proposed goes as none, so the daemon
/// picks a free one.
pub fn add_account(state: &mut AppState, drafts: &Drafts) -> Vec<Outgoing> {
    let (style, home) = match state.ui.pages.accounts() {
        Some(AccountsPage::Add(form)) => {
            let known = state.machines.get(form.machine);
            let style = known.map_or(PathStyle::Unix, |known| known.daemon.path_style());
            let home = known
                .and_then(|known| known.home.as_ref())
                .map(|home| home.to_string_lossy().into_owned());
            (style, home)
        }
        _ => return Vec::new(),
    };
    let Some(AccountsPage::Add(form)) = state.ui.pages.accounts_mut() else {
        return Vec::new();
    };
    let draft = &drafts.add_account;
    let name = draft.name.trim();
    if name.is_empty() || form.adding || form.added.is_some() {
        return Vec::new();
    }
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
        request: Request::AccountsAdd(AccountAddParams {
            name: name.to_owned(),
            folder,
            credentials: credentials(form.use_environment),
        }),
        purpose: Purpose::AccountAdded { color: form.color },
        to: form.machine,
    }]
}

/// Leaves "Add an account" for the list of the Accounts page, on the account just added.
pub fn close_add_account(state: &mut AppState) {
    let Some(AccountsPage::Add(form)) = state.ui.pages.accounts() else {
        return;
    };
    let view = AccountsView {
        machine: form.machine,
        expanded: form.added,
        machine_menu: false,
        login: form.login,
    };
    state
        .ui
        .pages
        .replace(Page::Accounts(AccountsPage::List(view)));
}

/// Keeps what the daemon says of an account, and the account itself, which the
/// `AccountsChanged` event also brings.
pub(super) fn keep_state(state: &mut AppState, machine: MachineId, account_state: AccountState) {
    let Some(known) = state.machines.get_mut(machine) else {
        return;
    };
    let account = account_state.account.clone();
    match known.accounts.iter_mut().find(|kept| kept.id == account.id) {
        Some(kept) => *kept = account,
        None => known.accounts.push(account),
    }
    let states = &mut known.sign_ins.states;
    known
        .claude_defaults
        .account_seen(states.get(&account_state.account.id), &account_state);
    states.insert(account_state.account.id, account_state);
}

/// An answer to `accounts.list` from `machine`.
pub fn listed(state: &mut AppState, machine: MachineId, result: Result<ResponseBody, String>) {
    let Some(known) = state.machines.get_mut(machine) else {
        return;
    };
    let sign_ins = &mut known.sign_ins;
    sign_ins.checking = false;
    sign_ins.checked_at = (!sign_ins.ask_again).then(SystemTime::now);
    sign_ins.ask_again = false;
    match result {
        Ok(ResponseBody::Accounts {
            accounts,
            environment_credentials,
        }) => {
            sign_ins.environment_credentials = environment_credentials;
            for now in &accounts {
                let before = sign_ins.states.get(&now.account.id);
                known.claude_defaults.account_seen(before, now);
            }
            sign_ins.states = accounts
                .into_iter()
                .map(|account| (account.account.id, account))
                .collect();
        }
        Ok(other) => state
            .ui
            .report(format!("The accounts did not load: unexpected {other:?}")),
        Err(error) => state
            .ui
            .report(format!("The accounts did not load: {error}")),
    }
}

/// An answer to `accounts.add`: the page shows how to sign in to the account, which keeps the
/// color picked. A form that did not send this request, on another machine or opened since, stays
/// as it is.
pub fn added(
    state: &mut AppState,
    machine: MachineId,
    color: AccountColor,
    result: Result<ResponseBody, String>,
) {
    let outcome = match result {
        Ok(ResponseBody::Account(account_state)) => {
            let id = account_state.account.id;
            set_color(state, machine, id, color);
            keep_state(state, machine, account_state);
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
            Err(error) => form.error = Some(format!("The daemon did not add the account: {error}")),
        }
    });
}

/// An answer to `accounts.change`.
pub fn changed(state: &mut AppState, machine: MachineId, result: Result<ResponseBody, String>) {
    match result {
        Ok(ResponseBody::Account(account_state)) => keep_state(state, machine, account_state),
        Ok(other) => state
            .ui
            .report(format!("The account did not change: unexpected {other:?}")),
        Err(error) => state
            .ui
            .report(format!("The account did not change: {error}")),
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;
    use std::time::Duration;

    use cockpit_client::RequestError;
    use cockpit_protocol::{
        ClaudeSessionId, CostUsd, Event, EventRecord, HistoryPage, Method, NoticeKind, OlderItems,
        PastSession, PermissionMode, RateLimitStatus, Seq, Timestamp, TokenUsage, TurnEnd,
        WindowUsage,
    };

    use super::*;
    use crate::daemon_label::DaemonLabel;
    use crate::machine::MachineId;
    use crate::state::app_state::Loadable;
    use crate::state::drafts::NewAgentDraft;
    use crate::state::fixtures::{MACHINE, the_machine, the_machine_mut};
    use crate::state::folder_field::FieldOwner;
    use crate::state::ui_state::{Dialog, FormMenu};
    use crate::state::{ConnectionState, actions, folder_field, state_with, summary};

    fn work() -> AccountId {
        AccountId::new(1)
    }

    fn lab() -> AccountId {
        AccountId::new(2)
    }

    fn named(id: AccountId, name: &str, folder: &str) -> Account {
        Account {
            id,
            name: name.to_owned(),
            folder: PathBuf::from(folder),
            credentials: CredentialSource::SignIn,
        }
    }

    /// Three accounts: the default "Personal", "Work", and "Lab", which uses the environment's
    /// API key or token.
    fn three_accounts(state: &mut AppState) {
        the_machine_mut(state).accounts = vec![
            named(AccountId::DEFAULT, "Personal", "/home/sam/.claude"),
            named(work(), "Work", "/home/sam/.claude-work"),
            Account {
                credentials: CredentialSource::Environment,
                ..named(lab(), "Lab", "/home/sam/.claude-lab")
            },
        ];
    }

    /// This computer with three accounts, and devbox, whose account 1 is "Build", connected.
    fn with_devbox(state: &mut AppState) -> MachineId {
        let devbox = MachineId::new(1);
        three_accounts(state);
        let mut known = MachineState::new(DaemonLabel::ssh("devbox".to_owned()));
        known.connection = ConnectionState::Connected;
        known.accounts = vec![
            named(AccountId::DEFAULT, "Default", "/home/dev/.claude"),
            named(work(), "Build", "/home/dev/.claude-build"),
        ];
        state.machines.insert(devbox, known);
        devbox
    }

    #[test]
    fn an_account_id_names_another_account_on_each_machine() {
        let mut state = state_with(Vec::new());
        let devbox = with_devbox(&mut state);

        let here = label_of(&state, MACHINE, work()).map(|label| label.name);
        let there = label_of(&state, devbox, work()).map(|label| label.name);

        assert_eq!(here.as_deref(), Some("Work"));
        assert_eq!(there.as_deref(), Some("Build"));
        assert_eq!(labels(&state, devbox).len(), 2);
        assert!(label_of(&state, devbox, lab()).is_none());
    }

    /// The sidebar's Accounts button, or "Manage accounts", while the page adds an account.
    #[test]
    fn the_accounts_button_shows_the_page_on_the_step_it_is_on() {
        let mut state = state_with(Vec::new());
        three_accounts(&mut state);
        let mut drafts = Drafts::default();
        open_accounts(&mut state, None);
        open_add_account(&mut state, &mut drafts);
        drafts.add_account.name = "Client".to_owned();
        let sent = add_account(&mut state, &drafts);
        pages::open(&mut state, Page::Settings(Default::default()));

        open_accounts(&mut state, None);

        assert_eq!(sent.len(), 1);
        assert_eq!(state.ui.pages.focused(), Some(PageKey::Accounts));
        assert!(matches!(
            state.ui.pages.accounts(),
            Some(AccountsPage::Add(form)) if form.adding
        ));
    }

    #[test]
    fn the_accounts_page_shows_the_machine_picked_and_asks_its_sign_ins() {
        let mut state = state_with(Vec::new());
        let devbox = with_devbox(&mut state);
        the_machine_mut(&mut state).connection = ConnectionState::Connected;
        open_accounts(&mut state, Some(work()));
        toggle_machine_menu(&mut state);

        pick_accounts_machine(&mut state, devbox);
        let asked = list_request(&mut state, devbox);

        assert!(matches!(
            state.ui.pages.accounts(),
            Some(AccountsPage::List(view))
                if view.machine == devbox && view.expanded.is_none() && !view.machine_menu
        ));
        assert_eq!(asked.map(|outgoing| outgoing.to), Some(devbox));
    }

    fn in_folder(id: u32, folder: &str, account: AccountId) -> AgentSummary {
        let mut summary = summary(id, AgentStatus::Idle);
        summary.folder = PathBuf::from(folder);
        summary.account = account;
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

    fn signed(state: &mut AppState, id: AccountId, sign_in: SignIn) {
        let account = account(state, MACHINE, id).cloned().unwrap();
        the_machine_mut(state).sign_ins.states.insert(
            id,
            AccountState {
                account,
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
    fn labels_show_only_from_two_accounts() {
        let mut state = state_with(vec![summary(1, AgentStatus::Idle)]);
        let none = label(&state, MACHINE, AccountId::DEFAULT);
        the_machine_mut(&mut state).accounts =
            vec![named(AccountId::DEFAULT, "Default", "/home/sam/.claude")];
        let one = label(&state, MACHINE, AccountId::DEFAULT);
        let named_alone = label_of(&state, MACHINE, AccountId::DEFAULT).map(|label| label.name);
        three_accounts(&mut state);

        assert_eq!(none, None);
        assert_eq!(one, None);
        assert_eq!(named_alone.as_deref(), Some("Default"));
        assert_eq!(
            label(&state, MACHINE, AccountId::DEFAULT),
            Some(AccountLabel {
                id: AccountId::DEFAULT,
                name: "Personal".to_owned(),
                color: AccountColor::Blue,
            })
        );
        assert_eq!(
            label(&state, MACHINE, work()).map(|label| label.color),
            Some(AccountColor::Violet)
        );
        assert_eq!(label(&state, MACHINE, AccountId::new(9)), None);
    }

    #[test]
    fn a_new_agent_takes_the_picked_account_else_the_last_started_agents_else_the_default() {
        let mut older = in_folder(1, "/work/parser", work());
        older.started_at = Timestamp::from_unix_millis(1_000);
        let mut newer = in_folder(2, "/work/notes", lab());
        newer.started_at = Timestamp::from_unix_millis(2_000);
        let mut state = state_with(vec![older, newer]);
        three_accounts(&mut state);
        let mut no_agent = state_with(Vec::new());
        three_accounts(&mut no_agent);
        let auto = NewAgentForm::default();
        let picked = NewAgentForm {
            account: Some(AccountId::DEFAULT),
            ..NewAgentForm::default()
        };
        let removed = NewAgentForm {
            account: Some(AccountId::new(7)),
            ..NewAgentForm::default()
        };

        assert_eq!(new_agent_account(&state, &auto), lab());
        assert_eq!(new_agent_account(&state, &picked), AccountId::DEFAULT);
        assert_eq!(new_agent_account(&state, &removed), lab());
        assert_eq!(new_agent_account(&no_agent, &auto), AccountId::DEFAULT);
        assert_eq!(
            picker_title(&state, &auto),
            "Account · Lab ran the last agent started"
        );
        assert_eq!(
            picker_title(&no_agent, &auto),
            "Account · the default account"
        );
    }

    /// Agent 2 started last. On devbox, where the selected agent does not run, the account is the
    /// one of devbox's last agent.
    #[test]
    fn a_new_agent_takes_the_selected_agents_account_on_its_machine() {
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

        assert_eq!(new_agent_account(&state, &on_this), lab());
        assert_eq!(
            picker_title(&state, &on_this),
            "Account · Lab runs the selected agent"
        );
        assert_eq!(new_agent_account(&state, &on_devbox), work());
        assert_eq!(
            picker_title(&state, &on_devbox),
            "Account · Build ran the last agent started"
        );
    }

    /// A click on a notification selects another agent and leaves the page open.
    #[test]
    fn the_pages_account_stays_the_one_of_the_agent_selected_when_it_opened() {
        let mut state = state_with(vec![
            in_folder(1, "/work/parser", lab()),
            in_folder(2, "/work/notes", work()),
        ]);
        three_accounts(&mut state);
        state.ui.selected = Some(AgentId::new(1));
        actions::open_new_agent(&mut state, &mut Drafts::default());

        actions::select_agent(&mut state, AgentId::new(2));

        let Some(form) = state.ui.pages.new_agent() else {
            panic!("no new agent page");
        };
        assert_eq!(new_agent_account(&state, form), lab());
        assert_eq!(
            picker_title(&state, form),
            "Account · Lab runs the selected agent"
        );
    }

    #[test]
    fn the_folder_never_changes_the_pages_account() {
        let mut state = state_with(vec![in_folder(1, "/work/parser", work())]);
        three_accounts(&mut state);
        the_machine_mut(&mut state).sessions = Loadable::Loaded(vec![PastSession {
            id: ClaudeSessionId::new("past".to_owned()),
            title: "Old work".to_owned(),
            folder: PathBuf::from("/work/notes"),
            last_activity: Timestamp::from_unix_millis(500),
            turns: 3,
            first_prompt: None,
            account: lab(),
        }]);
        let mut drafts = Drafts::default();
        actions::open_new_agent(&mut state, &mut drafts);
        let form = |state: &AppState| match state.ui.pages.new_agent() {
            Some(form) => form.clone(),
            None => panic!("no new agent page"),
        };

        let opened = new_agent_account(&state, &form(&state));
        folder_field::set_text(
            &mut state,
            &mut drafts,
            FieldOwner::NewAgent,
            "/work/notes".to_owned(),
        );
        let typed = new_agent_account(&state, &form(&state));
        pick_new_agent_account(&mut state, &mut drafts, AccountId::DEFAULT);
        folder_field::pick(
            &mut state,
            &mut drafts,
            FieldOwner::NewAgent,
            "/work/parser".to_owned(),
        );
        let picked = new_agent_account(&state, &form(&state));
        let start = actions::start_agent(&mut state, &drafts);

        assert_eq!(opened, work());
        assert_eq!(typed, work());
        assert_eq!(picked, AccountId::DEFAULT);
        let [
            Outgoing {
                request: Request::AgentStart(params),
                ..
            },
        ] = start.as_slice()
        else {
            panic!("one start request, not {start:?}");
        };
        assert_eq!(params.account, AccountId::DEFAULT);
    }

    #[test]
    fn the_menu_shows_each_accounts_plan_its_api_key_or_its_missing_sign_in() {
        let mut state = state_with(Vec::new());
        three_accounts(&mut state);
        the_machine_mut(&mut state).accounts.push(named(
            AccountId::new(3),
            "Client",
            "/home/sam/.claude-client",
        ));
        the_machine_mut(&mut state).plan_usage = usage(0.42, 0.63);
        the_machine_mut(&mut state)
            .other_plan_usage
            .insert(work(), usage(0.81, 0.34));
        signed(&mut state, AccountId::new(3), SignIn::NotSignedIn);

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
    fn an_account_on_another_provider_needs_no_login_and_has_no_plan() {
        let mut state = state_with(Vec::new());
        three_accounts(&mut state);
        signed(&mut state, work(), SignIn::NotSignedIn);
        if let Some(account) = the_machine_mut(&mut state).sign_ins.states.get_mut(&work()) {
            account.route = ClaudeRoute::Bedrock;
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
    fn console_login(state: &mut AppState, sign_in: SignIn, spend: Option<AccountSpend>) {
        signed(state, work(), sign_in);
        if let Some(kept) = the_machine_mut(state).sign_ins.states.get_mut(&work()) {
            kept.login = Some(LoginKind::Console);
            kept.spend = spend;
        }
    }

    #[test]
    fn a_console_login_bills_per_token_and_shows_its_spend_not_a_plan() {
        let mut state = state_with(Vec::new());
        three_accounts(&mut state);
        // Numbers from before the account signed in to the Console.
        the_machine_mut(&mut state)
            .other_plan_usage
            .insert(work(), usage(0.81, 0.34));
        let spend = AccountSpend {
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
        three_accounts(&mut state);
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
            note(&state, AccountId::DEFAULT),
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
    fn a_drop_and_the_keys_order_the_accounts_everywhere() {
        let mut state = state_with(Vec::new());
        three_accounts(&mut state);
        let order = |state: &AppState| ordered_ids(state, MACHINE);
        // Without the page, a drop lands nowhere.
        drop_account(&mut state, lab(), Some(AccountId::DEFAULT));
        let closed = order(&state);
        state
            .ui
            .pages
            .open(Page::Accounts(AccountsPage::List(AccountsView {
                machine: MACHINE,
                expanded: None,
                machine_menu: false,
                login: None,
            })));

        drop_account(&mut state, lab(), Some(AccountId::DEFAULT));
        let dropped = order(&state);
        let names: Vec<String> = labels(&state, MACHINE)
            .into_iter()
            .map(|label| label.name)
            .collect();
        let menu: Vec<AccountId> = choices(&state, MACHINE, now())
            .into_iter()
            .map(|choice| choice.label.id)
            .collect();
        let card = plan_card_accounts(&state, MACHINE, work());
        step_account(&mut state, MACHINE, lab(), Direction::Up);
        let at_top = order(&state);
        step_account(&mut state, MACHINE, AccountId::DEFAULT, Direction::Down);
        let stepped = order(&state);
        drop_account(&mut state, lab(), None);
        let last = order(&state);

        assert_eq!(closed, [AccountId::DEFAULT, work(), lab()]);
        assert_eq!(dropped, [lab(), AccountId::DEFAULT, work()]);
        assert_eq!(names, ["Lab", "Personal", "Work"]);
        assert_eq!(menu, dropped);
        assert_eq!(card, [work(), lab(), AccountId::DEFAULT]);
        assert_eq!(at_top, dropped);
        assert_eq!(stepped, [lab(), work(), AccountId::DEFAULT]);
        assert_eq!(last, [work(), AccountId::DEFAULT, lab()]);
        assert_eq!(
            state
                .prefs
                .accounts
                .order
                .get(&the_machine(&state).daemon.machine),
            Some(&last)
        );
    }

    #[test]
    fn the_plan_chip_shows_the_agents_account() {
        let mut state = state_with(Vec::new());
        three_accounts(&mut state);
        the_machine_mut(&mut state).plan_usage = usage(0.42, 0.63);
        the_machine_mut(&mut state)
            .other_plan_usage
            .insert(work(), usage(0.81, 0.34));
        let personal = plan_chip(&state, MACHINE, AccountId::DEFAULT, now());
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
            plan_card_accounts(&state, MACHINE, lab()),
            [lab(), AccountId::DEFAULT, work()]
        );
        assert_eq!(
            plan_card_accounts(&state, MACHINE, AccountId::DEFAULT),
            [AccountId::DEFAULT, work(), lab()]
        );
    }

    #[test]
    fn a_window_that_reset_since_its_reading_shows_no_percent() {
        let mut state = state_with(Vec::new());
        three_accounts(&mut state);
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
        let chip = plan_chip(&state, MACHINE, AccountId::DEFAULT, now());
        let detail = choices(&state, MACHINE, now())[0].detail;
        if let Some(window) = usage.windows.get_mut(&UsageWindow::SevenDay) {
            window.resets_at = passed;
        }
        the_machine_mut(&mut state).plan_usage = usage;
        let both_reset = plan_chip(&state, MACHINE, AccountId::DEFAULT, now());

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
    fn an_accounts_plan_was_updated_with_its_latest_window() {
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
    fn the_resume_list_shows_the_pages_account_or_every_session_with_one_account() {
        let mut state = state_with(Vec::new());
        three_accounts(&mut state);
        let mut drafts = Drafts::default();
        actions::open_new_agent(&mut state, &mut drafts);
        let past = |id: &str, account: AccountId| PastSession {
            id: ClaudeSessionId::new(id.to_owned()),
            title: id.to_owned(),
            folder: PathBuf::from("/work/app"),
            last_activity: Timestamp::from_unix_millis(1_000),
            turns: 2,
            first_prompt: None,
            account,
        };
        the_machine_mut(&mut state).sessions = Loadable::Loaded(vec![
            past("mine", AccountId::DEFAULT),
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
        pick_new_agent_account(&mut state, &mut drafts, work());
        let work_only = listed(&state, &drafts);
        let highlight = drafts.new_agent.sessions.highlighted;
        the_machine_mut(&mut state)
            .accounts
            .retain(|account| account.id.is_default());
        let one_account = listed(&state, &drafts);

        assert_eq!(default, ["mine"]);
        assert_eq!(work_only, ["job"]);
        assert_eq!(highlight, 0);
        assert_eq!(one_account.len(), 3);
    }

    #[test]
    fn adding_an_account_proposes_its_folder_then_shows_how_to_sign_in() {
        let mut state = state_with(Vec::new());
        three_accounts(&mut state);
        let mut drafts = Drafts::default();
        open_add_account(&mut state, &mut drafts);
        let form = |state: &AppState| match state.ui.pages.accounts() {
            Some(AccountsPage::Add(form)) => form.clone(),
            other => panic!("the add step, not {other:?}"),
        };

        let color = form(&state).color;
        let proposed = type_account_name(&state, &mut drafts, "Client Work".to_owned());
        let request = add_account(&mut state, &drafts);
        let twice = add_account(&mut state, &drafts);
        let new = named(
            AccountId::new(3),
            "Client Work",
            "/home/sam/.claude-client-work",
        );
        added(
            &mut state,
            MACHINE,
            color,
            Ok(ResponseBody::Account(AccountState {
                account: new.clone(),
                sign_in: SignIn::NotSignedIn,
                sign_in_command:
                    "CLAUDE_CONFIG_DIR='/home/sam/.claude-client-work' claude auth login".to_owned(),
                console_sign_in_command: None,
                login: None,
                spend: None,
                route: ClaudeRoute::Anthropic,
            })),
        );

        assert_eq!(color, AccountColor::Sand);
        assert_eq!(proposed.as_deref(), Some("/home/sam/.claude-client-work"));
        let [
            Outgoing {
                request: Request::AccountsAdd(params),
                purpose: Purpose::AccountAdded { color: sent },
                to: MACHINE,
            },
        ] = request.as_slice()
        else {
            panic!("one add request, not {request:?}");
        };
        assert_eq!(params.name, "Client Work");
        assert_eq!(params.folder, None);
        assert_eq!(*sent, AccountColor::Sand);
        assert_eq!(twice, []);
        assert_eq!(form(&state).added, Some(new.id));
        assert_eq!(color_of(&state, new.id), AccountColor::Sand);
        assert_eq!(
            the_machine(&state).sign_ins.sign_in(new.id),
            Some(SignIn::NotSignedIn)
        );
        assert!(the_machine(&state).accounts.contains(&new));
        close_add_account(&mut state);
        assert_eq!(
            state.ui.pages.accounts(),
            Some(&AccountsPage::List(AccountsView {
                machine: MACHINE,
                expanded: Some(new.id),
                machine_menu: false,
                login: None,
            }))
        );
    }

    fn color_of(state: &AppState, id: AccountId) -> AccountColor {
        color(state, MACHINE, id)
    }

    #[test]
    fn a_typed_folder_stays_and_goes_with_the_request_and_a_refusal_shows() {
        let mut state = state_with(Vec::new());
        three_accounts(&mut state);
        let mut drafts = Drafts::default();
        open_add_account(&mut state, &mut drafts);

        type_account_folder(&mut drafts, "/srv/claude/client".to_owned());
        let follows = type_account_name(&state, &mut drafts, "Client".to_owned());
        with_add_form(&mut state, |form| form.use_environment = true);
        let request = add_account(&mut state, &drafts);
        added(
            &mut state,
            MACHINE,
            AccountColor::Pink,
            Err("an account is already named Client".to_owned()),
        );

        assert_eq!(follows, None);
        let [
            Outgoing {
                request: Request::AccountsAdd(params),
                ..
            },
        ] = request.as_slice()
        else {
            panic!("one add request, not {request:?}");
        };
        assert_eq!(params.folder, Some(PathBuf::from("/srv/claude/client")));
        assert_eq!(params.credentials, CredentialSource::Environment);
        let Some(AccountsPage::Add(form)) = state.ui.pages.accounts() else {
            panic!("the add step");
        };
        assert!(!form.adding);
        assert_eq!(form.added, None);
        assert_eq!(
            form.error.as_deref(),
            Some("The daemon did not add the account: an account is already named Client")
        );
    }

    #[test]
    fn add_account_refuses_a_relative_folder() {
        let mut state = state_with(Vec::new());
        three_accounts(&mut state);
        let mut drafts = Drafts::default();
        open_add_account(&mut state, &mut drafts);
        type_account_name(&state, &mut drafts, "Client".to_owned());
        type_account_folder(&mut drafts, "claude/client".to_owned());

        let request = add_account(&mut state, &drafts);

        assert!(request.is_empty(), "{request:?}");
        let Some(AccountsPage::Add(form)) = state.ui.pages.accounts() else {
            panic!("the add step");
        };
        assert!(!form.adding);
        assert_eq!(form.error.as_deref(), Some(folder_field::WHOLE_PATH));
        assert_eq!(drafts.add_account.folder, "claude/client");
    }

    /// The page closed while this computer added an account, and opened again on devbox's.
    #[test]
    fn an_answer_for_an_add_that_left_its_page_changes_no_other_add() {
        let mut state = state_with(Vec::new());
        let devbox = with_devbox(&mut state);
        let mut drafts = Drafts::default();
        open_add_account(&mut state, &mut drafts);
        drafts.add_account.name = "Client".to_owned();
        let sent = add_account(&mut state, &drafts);
        pages::close(&mut state, PageKey::Accounts);
        state.ui.selected = Some(devbox.app_agent(AgentId::new(1)));
        open_add_account(&mut state, &mut drafts);

        added(
            &mut state,
            MACHINE,
            AccountColor::Pink,
            Err("an account is already named Client".to_owned()),
        );

        assert_eq!(sent.len(), 1);
        let Some(AccountsPage::Add(form)) = state.ui.pages.accounts() else {
            panic!("the add step");
        };
        assert_eq!(form.machine, devbox);
        assert_eq!((form.added, form.error.as_deref()), (None, None));
    }

    #[test]
    fn no_folder_is_proposed_when_the_default_account_is_elsewhere() {
        let mut state = state_with(Vec::new());
        the_machine_mut(&mut state).accounts =
            vec![named(AccountId::DEFAULT, "Default", "/srv/claude-config")];
        let elsewhere = proposed_folder(&state, MACHINE, "Work");
        the_machine_mut(&mut state).accounts =
            vec![named(AccountId::DEFAULT, "Default", "home/.claude")];
        let relative = proposed_folder(&state, MACHINE, "Work");

        assert_eq!(elsewhere, None);
        assert_eq!(relative, None);
    }

    #[test]
    fn the_proposed_folder_takes_a_number_as_the_daemon_does_when_another_account_has_it() {
        let mut state = state_with(Vec::new());
        three_accounts(&mut state);
        let unix = proposed_folder(&state, MACHINE, "Work");
        the_machine_mut(&mut state).accounts = vec![
            named(AccountId::DEFAULT, "Default", r"C:\Users\sam\.claude"),
            named(work(), "Work", r"C:\Users\sam\.Claude-Work"),
            named(lab(), "Work 2", r"c:/users/sam/.claude-work-2"),
        ];
        let windows = proposed_folder(&state, MACHINE, "work");

        assert_eq!(unix.as_deref(), Some("/home/sam/.claude-work-2"));
        assert_eq!(windows.as_deref(), Some(r"C:\Users\sam\.claude-work-3"));
    }

    /// The new agent page with a typed folder, message and name, a picked account, model and
    /// mode, and its account menu open, as "Manage accounts" finds it.
    fn new_agent_page(state: &mut AppState, drafts: &mut Drafts) -> NewAgentForm {
        three_accounts(state);
        actions::open_new_agent(state, drafts);
        drafts.folder_mut(FieldOwner::NewAgent).text = "/work/app".to_owned();
        drafts.new_agent.prompt.text = "Fix the parser".to_owned();
        drafts.new_agent.name = "Parser fix".to_owned();
        pick_new_agent_account(state, drafts, lab());
        actions::with_new_agent_form(state, |form| {
            form.model = Some("opus".to_owned());
            form.mode = Some(PermissionMode::AcceptEdits);
            form.menu = Some(FormMenu::Account);
        });
        let Some(form) = state.ui.pages.new_agent().cloned() else {
            panic!("expected the new agent page");
        };
        // "Manage accounts" in that menu closes it as Accounts opens.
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
    fn the_new_agent_page_stays_as_it_was_while_accounts_open_and_close() {
        let mut state = state_with(Vec::new());
        let mut drafts = Drafts::default();
        let form = new_agent_page(&mut state, &mut drafts);
        let typed_before = typed(&drafts);
        let kept = Some(form.clone());

        open_accounts(&mut state, None);
        let held = state.ui.pages.accounts().cloned();
        let beside = state.ui.pages.new_agent().cloned();
        pages::close(&mut state, PageKey::Accounts);
        let after_close = state.ui.pages.new_agent().cloned();
        open_accounts(&mut state, None);
        let escaped = state.ui.close_overlays();
        let after_escape = state.ui.pages.accounts().is_some();
        open_add_account(&mut state, &mut drafts);
        close_add_account(&mut state);
        let after_done = state.ui.pages.accounts().cloned();
        pages::close(&mut state, PageKey::Accounts);
        let after_done_and_close = state.ui.pages.new_agent().cloned();
        open_accounts(&mut state, None);
        open_add_account(&mut state, &mut drafts);
        state.ui.close_overlays();
        let after_add_escape = state.ui.pages.accounts().cloned();

        let list = Some(AccountsPage::List(AccountsView {
            machine: MACHINE,
            expanded: None,
            machine_menu: false,
            login: None,
        }));
        assert_eq!(held, list);
        assert_eq!(beside, kept);
        assert_eq!(after_close, kept);
        assert!(!escaped, "Esc never closes a page");
        assert!(after_escape);
        assert_eq!(after_done, list);
        assert_eq!(after_done_and_close, kept);
        assert!(matches!(after_add_escape, Some(AccountsPage::Add(_))));
        assert_eq!(state.ui.pages.new_agent(), kept.as_ref());
        assert_eq!(typed(&drafts), typed_before);
    }

    #[test]
    fn accounts_opened_elsewhere_close_to_nothing() {
        let mut state = state_with(Vec::new());
        three_accounts(&mut state);
        let mut drafts = Drafts::default();

        open_accounts(&mut state, Some(work()));
        pages::close(&mut state, PageKey::Accounts);
        let after_close = state.ui.pages.is_empty();
        open_accounts(&mut state, None);
        let escaped = state.ui.close_overlays();
        let after_escape = state.ui.pages.accounts().is_some();
        open_add_account(&mut state, &mut drafts);
        close_add_account(&mut state);
        pages::close(&mut state, PageKey::Accounts);
        let after_add = state.ui.pages.is_empty();

        assert!(after_close);
        assert!(!escaped);
        assert!(after_escape, "Esc never closes a page");
        assert!(after_add);
        assert_eq!(state.ui.dialog, None);
    }

    #[test]
    fn the_new_agent_page_beside_accounts_follows_its_start() {
        let mut state = state_with(Vec::new());
        let mut drafts = Drafts::default();
        let form = new_agent_page(&mut state, &mut drafts);
        actions::with_new_agent_form(&mut state, |form| form.starting = true);

        open_accounts(&mut state, None);
        if let Some(form) = state.ui.pages.new_agent_mut() {
            form.starting = false;
        }
        pages::close(&mut state, PageKey::Accounts);
        let after_refusal = state.ui.pages.new_agent().cloned();
        open_accounts(&mut state, None);
        pages::close(&mut state, PageKey::NewAgent);

        assert_eq!(after_refusal, Some(form));
        assert_eq!(state.ui.pages.new_agent(), None);
        assert!(
            state.ui.pages.accounts().is_some(),
            "the start closes the new agent page alone"
        );
    }

    #[test]
    fn shortcuts_keep_the_new_agent_page_beside_accounts() {
        let mut state = state_with(vec![in_folder(1, "/work/app", work())]);
        state.ui.selected = Some(AgentId::new(1));
        let mut drafts = Drafts::default();
        let form = new_agent_page(&mut state, &mut drafts);
        let typed_before = typed(&drafts);
        let both_open = |state: &AppState| {
            state.ui.pages.accounts().is_some() && state.ui.pages.new_agent() == Some(&form)
        };

        open_accounts(&mut state, None);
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
        let Some(AccountsPage::List(view)) = state.ui.pages.accounts() else {
            return None;
        };
        let id = view.expanded?;
        Some(shown_login(state, view.machine, id, view.login))
    }

    /// What `accounts.list` answers of the Work account, signed in with a login of `login`.
    fn work_with_login(state: &AppState, login: Option<LoginKind>) -> ResponseBody {
        ResponseBody::Accounts {
            accounts: vec![AccountState {
                account: account(state, MACHINE, work()).cloned().unwrap(),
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

    /// A card opens on the kind of login the daemon found for its account, else on a
    /// subscription's, and from a link as from a click.
    #[test]
    fn a_card_opens_on_the_accounts_kind_of_login() {
        let mut state = state_with(vec![in_folder(1, "/work/app", work())]);
        three_accounts(&mut state);
        signed(&mut state, work(), SignIn::SignedIn);
        signed(&mut state, lab(), SignIn::NotSignedIn);
        if let Some(known) = the_machine_mut(&mut state).sign_ins.states.get_mut(&work()) {
            known.login = Some(LoginKind::Console);
        }

        open_accounts(&mut state, None);
        toggle_account(&mut state, work());
        let clicked = card_login(&state);
        toggle_account(&mut state, lab());
        let unknown = card_login(&state);
        pages::close(&mut state, PageKey::Accounts);
        open_accounts(&mut state, Some(work()));
        let linked = card_login(&state);

        assert_eq!(clicked, Some(LoginKind::Console));
        assert_eq!(unknown, Some(LoginKind::Subscription));
        assert_eq!(linked, Some(LoginKind::Console));
    }

    /// A card opened before the daemon told the account's kind of login, as while `accounts.list`
    /// runs `claude auth status` after a connection, shows the kind once the answer arrives. A
    /// login the user picked stays picked.
    #[test]
    fn a_card_opened_before_the_daemon_answered_shows_the_kind_it_finds() {
        let mut state = state_with(vec![in_folder(1, "/work/app", work())]);
        three_accounts(&mut state);
        open_accounts(&mut state, Some(work()));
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

    /// The add page closes onto the new account's card with the login picked on the page, else
    /// with the one the daemon found, as in a folder that already holds a Console key.
    #[test]
    fn the_add_page_closes_onto_the_login_picked_else_found() {
        let closed_onto = |picked: Option<LoginKind>| {
            let mut state = state_with(Vec::new());
            three_accounts(&mut state);
            let mut drafts = Drafts::default();
            open_add_account(&mut state, &mut drafts);
            type_account_name(&state, &mut drafts, "Client Work".to_owned());
            add_account(&mut state, &drafts);
            let new = named(AccountId::new(3), "Client Work", "/home/sam/.claude-client");
            added(
                &mut state,
                MACHINE,
                AccountColor::Sand,
                Ok(ResponseBody::Account(AccountState {
                    account: new,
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
            close_add_account(&mut state);
            card_login(&state)
        };

        assert_eq!(closed_onto(None), Some(LoginKind::Console));
        assert_eq!(
            closed_onto(Some(LoginKind::Subscription)),
            Some(LoginKind::Subscription)
        );
    }

    #[test]
    fn the_accounts_page_renames_changes_and_removes_only_a_free_account() {
        let mut state = state_with(vec![in_folder(1, "/work/app", work())]);
        three_accounts(&mut state);
        open_accounts(&mut state, None);
        toggle_account(&mut state, work());
        let opened = state.ui.pages.accounts().cloned();
        toggle_account(&mut state, work());
        let closed = state.ui.pages.accounts().cloned();

        let same_name = rename_account(&state, MACHINE, work(), " Work ");
        let empty = rename_account(&state, MACHINE, work(), "  ");
        let renamed = rename_account(&state, MACHINE, work(), "Job");
        let key = set_environment_credentials(MACHINE, work(), true);
        set_color(&mut state, MACHINE, lab(), AccountColor::Green);

        assert_eq!(
            opened,
            Some(AccountsPage::List(AccountsView {
                machine: MACHINE,
                expanded: Some(work()),
                machine_menu: false,
                login: None,
            }))
        );
        assert_eq!(closed, Some(AccountsPage::List(AccountsView::default())));
        assert_eq!(same_name, []);
        assert_eq!(empty, []);
        assert!(matches!(
            renamed.as_slice(),
            [Outgoing { request: Request::AccountsChange(AccountChangeParams { name: Some(name), credentials: None, .. }), .. }] if name == "Job"
        ));
        assert!(matches!(
            key.as_slice(),
            [Outgoing {
                request: Request::AccountsChange(AccountChangeParams {
                    name: None,
                    credentials: Some(CredentialSource::Environment),
                    ..
                }),
                ..
            }]
        ));
        assert_eq!(color(&state, MACHINE, lab()), AccountColor::Green);
        assert_eq!(
            remove_block(&state, MACHINE, AccountId::DEFAULT),
            Some(RemoveBlock::Default)
        );
        assert_eq!(
            remove_block(&state, MACHINE, work()),
            Some(RemoveBlock::InUse(1))
        );
        assert_eq!(remove_block(&state, MACHINE, lab()), None);
        assert_eq!(remove_account(&mut state, MACHINE, work()), []);
        assert!(matches!(
            remove_account(&mut state, MACHINE, lab()).as_slice(),
            [Outgoing { request: Request::AccountsRemove(AccountParams { account }), .. }] if *account == lab()
        ));
    }

    #[test]
    fn the_sign_in_states_are_asked_once_then_again_on_check() {
        let mut state = state_with(Vec::new());
        let without_accounts = list_request(&mut state, MACHINE);
        three_accounts(&mut state);
        let first = list_request(&mut state, MACHINE);
        let while_asked = list_request(&mut state, MACHINE);
        listed(
            &mut state,
            MACHINE,
            Ok(ResponseBody::Accounts {
                accounts: Vec::new(),
                environment_credentials: EnvironmentCredentials::Set,
            }),
        );
        let after = list_request(&mut state, MACHINE);
        check_again(&mut state, MACHINE);
        let again = list_request(&mut state, MACHINE);

        assert_eq!(without_accounts, None);
        assert!(matches!(
            first,
            Some(Outgoing {
                request: Request::AccountsList,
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
    fn an_account_change_while_the_daemon_is_asked_asks_it_again() {
        let mut state = state_with(Vec::new());
        three_accounts(&mut state);
        let asked = list_request(&mut state, MACHINE);
        let accounts = the_machine(&state).accounts.clone();
        super::super::apply::apply(
            &mut state,
            &mut Drafts::default(),
            EventRecord {
                seq: Seq::new(1),
                event: Event::AccountsChanged { accounts },
            },
            MACHINE,
        );
        listed(
            &mut state,
            MACHINE,
            Ok(ResponseBody::Accounts {
                accounts: Vec::new(),
                environment_credentials: EnvironmentCredentials::Unset,
            }),
        );
        let again = list_request(&mut state, MACHINE);
        listed(
            &mut state,
            MACHINE,
            Ok(ResponseBody::Accounts {
                accounts: Vec::new(),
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
            error: Some("The account is not signed in".to_owned()),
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

        let card = sign_in_turn(state.agents.get(&AgentId::new(1)).unwrap());

        assert_eq!(card.and_then(|turn| turn.notice), None);
    }

    #[test]
    fn a_turn_without_login_shows_its_card_until_a_message_goes_after_it() {
        let mut waiting = in_folder(1, "/work/app", work());
        waiting.sign_in_wait = SignInWait::Waiting;
        waiting.status = AgentStatus::NeedsYou;
        let mut state = state_with(vec![waiting.clone()]);
        three_accounts(&mut state);
        let notice = ItemBody::Notice {
            text: "The account Work is not signed in.".to_owned(),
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

        let card = sign_in_turn(state.agents.get(&AgentId::new(1)).unwrap());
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
        let after = sign_in_turn(entry);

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
        three_accounts(&mut state);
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
        three_accounts(&mut state);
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
        three_accounts(&mut state);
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
        three_accounts(&mut state);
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
    fn only_an_environment_account_with_a_key_or_token_set_had_them_refused() {
        let mut state = state_with(Vec::new());
        three_accounts(&mut state);

        the_machine_mut(&mut state).sign_ins.environment_credentials =
            EnvironmentCredentials::Unset;
        let without = credentials_refused(&state, MACHINE, lab());
        the_machine_mut(&mut state).sign_ins.environment_credentials = EnvironmentCredentials::Set;
        let with = credentials_refused(&state, MACHINE, lab());
        let signed_in_account = credentials_refused(&state, MACHINE, work());

        assert!(
            !without,
            "with nothing set, Claude Code used the folder's login"
        );
        assert!(with);
        assert!(!signed_in_account);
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
            sign_in_turn(state.agents.get(&AgentId::new(1)).unwrap()),
            None
        );
        assert_eq!(
            sign_in_line(&state, state.agents.get(&AgentId::new(1)).unwrap()),
            None
        );
    }

    #[test]
    fn the_notification_of_an_agent_without_login_names_its_account() {
        let mut state = state_with(vec![in_folder(1, "/work/app", work())]);
        three_accounts(&mut state);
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
            Some("The account Work is not signed in.")
        );
    }
}
