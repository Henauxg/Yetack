//! A profile as both apps show it to change it: its card in the list, its sign-in, its usage, and
//! the words of "Add a profile".

use std::time::SystemTime;

use cockpit_protocol::{
    CredentialSource, EnvironmentCredentials, HarnessKind, LoginKind, ModelServerLogin, ProfileId,
    SignIn, UsageWindow, WindowUsage,
};
use strum::VariantArray;

use super::app_state::AppState;
use super::model_servers::{self, Tone};
use super::product::Product;
use super::profile_usage::{self, UsageRefresh};
use super::profiles::{self, Billing, CardUsage, ProfileLabel, RemoveBlock, SignIns};
use super::sign_in_card::{self, Emphasis, TextPart, part};
use super::usage_words;
use crate::machine::MachineId;
use crate::path_style::PathStyle;
use crate::{format, path_style};

pub const ADD_LABEL: &str = "Add a profile";
/// Under the title of the list.
pub const LIST_INTRO: &str = "Each profile has its own program, sign-in, settings and plan limits. An agent keeps the profile it started with.";
/// Under the command of a program of the ACP.
pub const COMMAND_NOTE: &str = "Its agents run it from their next start on.";
pub const COMMAND_EXAMPLE: &str = "my-agent acp";
pub const VARIABLES_LABEL: &str = "Variables that give it its folder";
pub const VARIABLES_EXAMPLE: &str = "MY_AGENT_HOME";
pub const SIGN_IN_AGAIN: &str = "Sign in again, or to another login";
pub const LETTERS_HELP: &str = "Up to three letters for the badge of its agents, when Settings show letters. Empty takes them from the name.";
pub const SPEND_HELP: &str = "At API prices, from each turn's cost. Use outside Yetack, such as direct API calls, is not counted.";
pub const OLDER_DAEMON: &str =
    "This daemon is older than profiles: it runs every agent with its own login.";
pub const NO_SERVER_YET: &str = "None yet. Add one to run a model of your own with a profile: Yetack starts it for the first message.";
/// Under a profile that is not signed in.
pub const CANNOT_RUN: &str = "Its agents cannot run until you sign in.";
/// Under the command that signs in, while the profile waits for its first sign-in.
pub const SIGN_IN_STAYS: &str =
    "The sign-in stays in the profile's folder: the app never sees or stores a key.";
pub const KEY_NOT_READ: &str = "The app only checks whether the variables are set in the daemon's environment. It never reads, shows or stores the key or token.";

/// The variables that hold Claude Code's key and token, and the one that gives it its folder. The
/// desktop's tests check them against the daemon's.
pub const API_KEY_ENV: &str = "ANTHROPIC_API_KEY";
pub const AUTH_TOKEN_ENV: &str = "ANTHROPIC_AUTH_TOKEN";
pub const CLAUDE_CONFIG_DIR_ENV: &str = "CLAUDE_CONFIG_DIR";
const CODEX_HOME_ENV: &str = "CODEX_HOME";
const OPENAI_API_KEY_ENV: &str = "OPENAI_API_KEY";

/// The variables the daemon removes from the environment of a Codex agent that signs in.
const CODEX_CREDENTIALS_ENV: [&str; 3] =
    [OPENAI_API_KEY_ENV, "CODEX_API_KEY", "CODEX_ACCESS_TOKEN"];

/// The most common of the variables the daemon removes for an ACP program that signs in.
const ACP_CREDENTIALS_ENV: [&str; 3] = [OPENAI_API_KEY_ENV, "GEMINI_API_KEY", API_KEY_ENV];

/// The variables that hold a key or a token for the program.
pub fn credential_names(harness: HarnessKind) -> &'static [&'static str] {
    match harness {
        HarnessKind::ClaudeCode => &[API_KEY_ENV, AUTH_TOKEN_ENV],
        HarnessKind::Codex => &CODEX_CREDENTIALS_ENV,
        HarnessKind::Acp => &ACP_CREDENTIALS_ENV,
    }
}

/// "A or B", "A, B or C".
pub fn any_credential(harness: HarnessKind) -> String {
    match credential_names(harness) {
        [others @ .., last] if !others.is_empty() => format!("{} or {last}", others.join(", ")),
        names => names.concat(),
    }
}

/// What a profile's card and its page show.
#[derive(Debug, Clone, PartialEq)]
pub struct ProfileCard {
    pub label: ProfileLabel,
    pub program: Product,
    /// The command of a program of the ACP.
    pub command: Option<String>,
    pub folder: String,
    pub uses_environment: bool,
    pub billing: Billing,
    pub sign_in: Option<SignIn>,
    pub agents: usize,
    pub blocked: Option<RemoveBlock>,
    /// The name of the machine it is on.
    pub machine: String,
    /// The short note of its usage.
    pub usage: Option<CardUsage>,
    pub has_spend: bool,
    /// The model server it picks. The machine may not have listed it yet.
    pub server: Option<CardServer>,
    /// Its daemon knows model servers.
    pub servers_offered: bool,
    pub server_login: ModelServerLogin,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CardServer {
    pub tone: Tone,
    pub name: String,
}

/// How a card's state reads.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CardTone {
    Plain,
    Good,
    Bad,
    /// A key or a provider, which needs no sign-in.
    Key,
}

/// "Signed in", "API key", or the name of its model server.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CardState {
    pub tone: CardTone,
    pub words: String,
}

pub fn card(
    state: &AppState,
    machine: MachineId,
    id: ProfileId,
    now: SystemTime,
) -> Option<ProfileCard> {
    let known = state.machines.get(machine)?;
    let profile = profiles::profile(state, machine, id)?;
    Some(ProfileCard {
        label: profiles::label_of(state, machine, id)?,
        program: Product::of_profile(profile),
        command: profile
            .program
            .as_ref()
            .map(|program| program.command.text().to_owned()),
        folder: path_style::shown(&profile.folder),
        uses_environment: profile.credentials == CredentialSource::Environment,
        billing: profiles::billing(state, machine, id),
        sign_in: known.sign_ins.sign_in(id),
        agents: profiles::agent_count(state, machine, id),
        blocked: profiles::remove_block(state, machine, id),
        machine: known.daemon.machine.clone(),
        usage: profiles::card_usage(state, machine, id, now),
        has_spend: profiles::spend(state, machine, id).is_some(),
        server: model_servers::of_profile(state, machine, id).map(|status| {
            let users = model_servers::users(state, machine, status.server.id);
            CardServer {
                tone: model_servers::state_words(status, users, now).tone,
                name: status.server.settings.name.clone(),
            }
        }),
        servers_offered: model_servers::offered(state, machine),
        server_login: profile.model_server_login,
    })
}

impl ProfileCard {
    pub fn harness(&self) -> HarnessKind {
        self.program.harness()
    }

    pub fn has_server(&self) -> bool {
        self.billing == Billing::ModelServer
    }

    /// Without a spend, its part would show empty.
    pub fn shows_spend(&self) -> bool {
        self.billing == Billing::Console && self.has_spend
    }

    pub fn shows_login_choice(&self) -> bool {
        self.has_server() && model_servers::asks_about_login(self.harness())
    }

    pub fn shows_server_part(&self) -> bool {
        self.servers_offered || self.shows_login_choice()
    }

    pub fn state(&self) -> CardState {
        let (tone, words) = match (self.billing, self.sign_in) {
            (Billing::Environment, _) => (CardTone::Key, "API key"),
            (Billing::Provider(route), _) => (CardTone::Key, format::route_short_label(route)),
            (Billing::ModelServer, _) => match &self.server {
                Some(server) => {
                    let tone = match server.tone {
                        Tone::Good => CardTone::Good,
                        Tone::Bad => CardTone::Bad,
                        Tone::Quiet | Tone::Working => CardTone::Plain,
                    };
                    (tone, server.name.as_str())
                }
                None => (CardTone::Plain, "Model server"),
            },
            (Billing::OwnModels, _) => (CardTone::Plain, "Its own sign-in"),
            (_, Some(SignIn::NotSignedIn)) => (CardTone::Bad, sign_in_card::NOT_SIGNED_IN),
            (_, Some(SignIn::SignedIn)) => (CardTone::Good, sign_in_card::SIGNED_IN),
            (_, Some(SignIn::Unknown)) => (CardTone::Plain, sign_in_card::CANNOT_TELL),
            (_, None) => (CardTone::Plain, sign_in_card::CHECKING),
        };
        CardState {
            tone,
            words: words.to_owned(),
        }
    }

    /// What a removal leaves, or why there is none now.
    pub fn remove_note(&self) -> String {
        let Self {
            folder, machine, ..
        } = self;
        match self.blocked {
            Some(RemoveBlock::Default) => {
                "The default profile is your existing login: it stays.".to_owned()
            }
            Some(RemoveBlock::InUse(count)) => {
                let agents = format::count(count, "agent uses", "agents use");
                let them = if count == 1 { "it" } else { "them" };
                format!(
                    "{agents} {}: close {them} first. Removing leaves {folder} on {machine}.",
                    self.label.name
                )
            }
            None => format!("Removing leaves {folder} on {machine}."),
        }
    }

    /// What to ask before the removal.
    pub fn remove_question(&self) -> String {
        format!(
            "Remove {} from {}? No agent uses it. {} stays, with its sign-in.",
            self.label.name, self.machine, self.folder
        )
    }

    /// What the choice of the environment's key does, as it stands.
    pub fn environment_note(&self) -> String {
        if self.uses_environment {
            "On: its agents bill the API key or token per token. A change applies to the agents it starts from now on.".to_owned()
        } else {
            format!(
                "Off: its agents use its sign-in, without {}. A change applies to the agents it starts from now on.",
                any_credential(self.harness())
            )
        }
    }
}

/// The same for a profile to add.
pub fn new_environment_note(harness: HarnessKind, uses: bool) -> String {
    let keys = any_credential(harness);
    if uses {
        format!(
            "On: this profile's agents get {keys} from the daemon's environment, and the key or token is billed per token. No sign-in is needed."
        )
    } else {
        format!(
            "Off: this profile's agents use its sign-in. Their environment has no {keys}, so a subscription is never billed to an API key or token by accident."
        )
    }
}

/// Whether the daemon's environment holds a key or a token.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeyStatus {
    pub is_set: bool,
    pub words: String,
    /// The daemon is asked again.
    pub checking: bool,
}

/// `None` for a program whose variables the daemon tells nothing of.
pub fn key_status(state: &AppState, machine: MachineId, harness: HarnessKind) -> Option<KeyStatus> {
    if harness != HarnessKind::ClaudeCode {
        return None;
    }
    let known = state.machines.get(machine)?;
    let name = &known.daemon.machine;
    let is_set = known.sign_ins.environment_credentials == EnvironmentCredentials::Set;
    Some(KeyStatus {
        is_set,
        words: if is_set {
            format!("{API_KEY_ENV} or {AUTH_TOKEN_ENV} is set on {name}")
        } else {
            format!("Neither {API_KEY_ENV} nor {AUTH_TOKEN_ENV} is set on {name}")
        },
        checking: known.sign_ins.checking,
    })
}

/// What to do for a program whose variables the daemon tells nothing of.
pub fn set_the_key(harness: HarnessKind) -> String {
    format!(
        "Set {} in the daemon's environment. The app never reads, shows or stores the key or token.",
        any_credential(harness)
    )
}

/// What a sign-in shows of its commands, as the daemon last told them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SignInCommands {
    /// The daemon has not told them yet.
    Unknown,
    /// An older daemon's, which gives the subscription's alone.
    Subscription(String),
    /// The one command of another program, whatever the login.
    OtherProgram(String),
    /// A command for each kind of login, in the order of the choice.
    Each(Vec<(LoginKind, String)>),
}

pub fn sign_in_commands(sign_ins: Option<&SignIns>, profile: ProfileId) -> SignInCommands {
    let Some(sign_ins) = sign_ins else {
        return SignInCommands::Unknown;
    };
    if let Some(state) = sign_ins.states.get(&profile)
        && state.profile.harness != HarnessKind::ClaudeCode
    {
        return SignInCommands::OtherProgram(state.sign_in_command.clone());
    }
    let each: Option<Vec<(LoginKind, String)>> = LoginKind::VARIANTS
        .iter()
        .map(|&kind| Some((kind, sign_ins.command(profile, kind)?.to_owned())))
        .collect();
    match (each, sign_ins.command(profile, LoginKind::Subscription)) {
        (Some(each), _) => SignInCommands::Each(each),
        (None, Some(command)) => SignInCommands::Subscription(command.to_owned()),
        (None, None) => SignInCommands::Unknown,
    }
}

/// "to a Claude subscription": what the profile is signed in to, where the daemon can tell.
pub fn signed_in_to(
    state: &AppState,
    machine: MachineId,
    profile: ProfileId,
) -> Option<&'static str> {
    if profiles::harness(state, machine, profile) != HarnessKind::ClaudeCode {
        return None;
    }
    Some(
        match state.machines.get(machine)?.sign_ins.login(profile)? {
            LoginKind::Subscription => "to a Claude subscription",
            LoginKind::Console => "to API billing (Console)",
        },
    )
}

/// What the user types the command of a sign-in in.
pub fn shell_words(style: PathStyle) -> &'static str {
    match style {
        PathStyle::Windows => "PowerShell",
        PathStyle::Unix => "a terminal",
    }
}

/// The profile's plan windows, as its program last reported them.
pub fn plan_windows(
    state: &AppState,
    machine: MachineId,
    profile: ProfileId,
) -> Vec<(UsageWindow, WindowUsage)> {
    let Some(usage) = profiles::plan_usage(state, machine, profile) else {
        return Vec::new();
    };
    let windows = usage.windows.iter();
    windows.map(|(window, usage)| (*window, *usage)).collect()
}

/// How full a plan's window is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WindowFill {
    /// `None` once it has reset, until the program reports it again.
    pub percent: Option<u8>,
    pub near_limit: bool,
    /// "42% · 2 h 10 min": how full it is and what is left of it, on one line.
    pub short: String,
}

pub fn window_fill(usage: &WindowUsage, now: SystemTime) -> WindowFill {
    let percent = profiles::current_utilization(usage, now).map(format::percent);
    let left = usage
        .resets_at
        .filter(|_| percent.is_some())
        .and_then(|moment| format::reset_short(moment, now));
    let full = usage_words::percent_text(percent);
    WindowFill {
        percent,
        short: match left {
            Some(left) => format!("{full} · {left}"),
            None => full,
        },
        near_limit: percent.is_some_and(|percent| percent >= format::CLOSE_TO_LIMIT_PERCENT),
    }
}

/// What a plan says before its program reported its usage.
pub fn unreported_plan(harness: HarnessKind) -> String {
    format!(
        "{} has not reported this plan's usage yet.",
        Product::from(harness).name()
    )
}

/// The refresh of a plan's usage: whether it runs, and when the program last reported it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlanRefresh {
    pub running: bool,
    /// "Updated 34 min ago".
    pub updated: String,
    /// Why the last refresh failed. The plan keeps its last numbers.
    pub failure: Option<String>,
}

pub fn plan_refresh(
    state: &AppState,
    machine: MachineId,
    profile: ProfileId,
    now: SystemTime,
) -> PlanRefresh {
    let refresh = profile_usage::refresh_state(state, machine, profile);
    let moment = profiles::plan_usage(state, machine, profile).and_then(profiles::updated_at);
    PlanRefresh {
        running: refresh == Some(&UsageRefresh::Running),
        updated: moment.map_or_else(
            || "Not updated yet".to_owned(),
            |moment| format!("Updated {}", format::ago_in_sentence(moment, now)),
        ),
        failure: match refresh {
            Some(UsageRefresh::Failed(message)) => Some(profile_usage::failure_line(message)),
            Some(UsageRefresh::Running) | None => None,
        },
    }
}

/// What a Console login's agents spent on the machine since the count started.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SpendWords {
    /// "Spent on atlas since 20 Dec".
    pub place: String,
    /// "$5.47".
    pub sum: String,
    /// "$5.47 since 20 Dec", for a card.
    pub short: String,
}

/// `None` from an older daemon, which does not count it.
pub fn spend_words(
    state: &AppState,
    machine: MachineId,
    profile: ProfileId,
    now: SystemTime,
) -> Option<SpendWords> {
    let spend = profiles::spend(state, machine, profile)?;
    let name = &state.machines.get(machine)?.daemon.machine;
    let sum = format::cost(spend.spent);
    let (place, short) = match format::count_start(spend.since, format::local_day(now)) {
        Some(since) => (
            format!("Spent on {name} since {since}"),
            format!("{sum} since {since}"),
        ),
        None => (format!("Spent on {name}"), sum.clone()),
    };
    Some(SpendWords { place, sum, short })
}

/// How the list of programs of "Add a profile" names one.
pub fn program_choice_name(program: Product) -> &'static str {
    match program {
        Product::OtherAcp => "Another program",
        known => known.name(),
    }
}

/// What the list says of a program. A command, for one the app knows how to start.
pub fn program_detail(program: Product) -> TextPart {
    match (program, program.acp_setup()) {
        (_, Some(setup)) => part(setup.command, Emphasis::Code),
        (Product::ClaudeCode, None) => part(
            "Claude subscription, API key, Bedrock or Vertex",
            Emphasis::Plain,
        ),
        (Product::Codex, None) => part("ChatGPT plan or API key", Emphasis::Plain),
        (_, None) => part(
            "Any program that speaks the Agent Client Protocol",
            Emphasis::Plain,
        ),
    }
}

/// What the field of a new profile's command says under it.
pub fn command_hint(program: Product) -> Vec<TextPart> {
    match program.acp_setup() {
        Some(setup) => vec![
            part(
                format!(
                    "{} must be installed. Change the command to run it in another environment, such as ",
                    program.name()
                ),
                Emphasis::Plain,
            ),
            part(format!("direnv exec . {}", setup.command), Emphasis::Code),
            part(".", Emphasis::Plain),
        ],
        None => vec![part(
            "What starts the program for a client of the Agent Client Protocol. It runs without a shell.",
            Emphasis::Plain,
        )],
    }
}

/// What the field of a new profile's folder says while it is empty.
pub fn folder_placeholder(state: &AppState, machine: MachineId, harness: HarnessKind) -> String {
    if profiles::proposed_folder(state, machine, "", harness).is_some() {
        return "The profile's folder".to_owned();
    }
    let prefix = match harness {
        HarnessKind::ClaudeCode => ".claude",
        HarnessKind::Codex => ".codex",
        HarnessKind::Acp => ".acp",
    };
    format!("Leave empty for {prefix}-<name> in the home folder")
}

/// What the field of a new profile's folder says under it.
pub fn folder_hint(program: Product) -> Vec<TextPart> {
    let name = program.name();
    let variables = match (program, program.acp_setup()) {
        (_, Some(setup)) if setup.folder_variables.is_empty() => {
            let text = format!(
                "{name} takes no folder: every profile of it shares its sign-in and settings."
            );
            return vec![part(text, Emphasis::Plain)];
        }
        (Product::OtherAcp, _) => {
            let text = "The program gets this folder in the variables above. Without one, it uses a folder of its own.";
            return vec![part(text, Emphasis::Plain)];
        }
        (_, Some(setup)) => setup.folder_variables.join(", "),
        (Product::Codex, None) => CODEX_HOME_ENV.to_owned(),
        (_, None) => CLAUDE_CONFIG_DIR_ENV.to_owned(),
    };
    let mut parts = vec![
        part(
            format!("{name} keeps this profile's sign-in, settings and sessions here ("),
            Emphasis::Plain,
        ),
        part(variables, Emphasis::Code),
    ];
    if program == Product::Codex {
        parts.push(part(
            "). A folder you already use, such as ",
            Emphasis::Plain,
        ));
        parts.push(part("~/.codex", Emphasis::Code));
        parts.push(part(", keeps its sign-in.", Emphasis::Plain));
    } else {
        parts.push(part(
            "). A folder you already use keeps its sign-in.",
            Emphasis::Plain,
        ));
    }
    parts
}

/// The warning about a program that asks for little, `None` for the others.
pub fn asks_little(program: Product) -> Option<Vec<TextPart>> {
    program.acp_setup().filter(|setup| setup.asks_little)?;
    let name = program.name();
    Some(vec![
        part(
            format!("{name} runs nearly every command without asking. "),
            Emphasis::Strong,
        ),
        part(
            "Its own settings decide what it asks, and Yetack shows what it asks.",
            Emphasis::Plain,
        ),
    ])
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use cockpit_protocol::{
        ClaudeRoute, ModelServerId, Profile, ProfileState, RateLimitStatus, Timestamp,
    };

    use super::*;
    use crate::state::fixtures::{MACHINE, the_machine_mut};
    use crate::state::state_with;

    const SUBSCRIPTION_COMMAND: &str =
        "CLAUDE_CONFIG_DIR='/home/sam/.claude-work' claude auth login";
    const CONSOLE_COMMAND: &str =
        "CLAUDE_CONFIG_DIR='/home/sam/.claude-work' claude auth login --console";

    fn work() -> ProfileId {
        ProfileId::new(1)
    }

    /// What a daemon says of the Work profile: `console` is `None` from one that predates the
    /// Console command.
    fn work_state(console: Option<&str>) -> ProfileState {
        ProfileState {
            profile: Profile {
                id: work(),
                name: "Work".to_owned(),
                folder: PathBuf::from("/home/sam/.claude-work"),
                credentials: CredentialSource::SignIn,
                harness: HarnessKind::ClaudeCode,
                program: None,
                model_server: None,
                model_server_login: ModelServerLogin::Placeholder,
            },
            sign_in: SignIn::NotSignedIn,
            sign_in_command: SUBSCRIPTION_COMMAND.to_owned(),
            console_sign_in_command: console.map(str::to_owned),
            login: None,
            spend: None,
            route: ClaudeRoute::Anthropic,
        }
    }

    fn state_of(profile: ProfileState) -> AppState {
        let mut state = state_with(Vec::new());
        let known = the_machine_mut(&mut state);
        known.profiles.push(profile.profile.clone());
        known.sign_ins.states.insert(profile.profile.id, profile);
        state
    }

    fn text(parts: &[TextPart]) -> String {
        parts.iter().map(|part| part.text.as_str()).collect()
    }

    #[test]
    fn a_plan_without_numbers_names_the_program_that_reports_them() {
        assert_eq!(
            unreported_plan(HarnessKind::Codex),
            "Codex has not reported this plan's usage yet."
        );
    }

    #[test]
    fn the_variables_of_a_key_read_as_a_sentence() {
        let claude = any_credential(HarnessKind::ClaudeCode);
        let codex = any_credential(HarnessKind::Codex);

        assert_eq!(claude, "ANTHROPIC_API_KEY or ANTHROPIC_AUTH_TOKEN");
        assert_eq!(codex, "OPENAI_API_KEY, CODEX_API_KEY or CODEX_ACCESS_TOKEN");
    }

    /// `codex login` has no `--console`: the step gives no hint about adding it.
    #[test]
    fn a_codex_profiles_command_shows_without_the_console_hint() {
        let mut codex = work_state(None);
        codex.profile.harness = HarnessKind::Codex;
        codex.sign_in_command = "CODEX_HOME='/home/sam/.codex-work' codex login".to_owned();
        let mut sign_ins = SignIns::default();
        sign_ins.states.insert(work(), codex.clone());

        let commands = sign_in_commands(Some(&sign_ins), work());

        assert_eq!(
            commands,
            SignInCommands::OtherProgram(codex.sign_in_command)
        );
    }

    /// Before the daemon tells a profile's commands, as after a connection, the step shows no
    /// hint about adding `--console` to a command it does not show. An older daemon's command
    /// comes alone, with that hint.
    #[test]
    fn the_commands_show_as_the_daemon_tells_them() {
        let mut sign_ins = SignIns::default();
        let unknown = sign_in_commands(Some(&sign_ins), work());
        sign_ins.states.insert(work(), work_state(None));
        let older = sign_in_commands(Some(&sign_ins), work());
        sign_ins
            .states
            .insert(work(), work_state(Some(CONSOLE_COMMAND)));
        let both = sign_in_commands(Some(&sign_ins), work());

        assert_eq!(unknown, SignInCommands::Unknown);
        assert_eq!(sign_in_commands(None, work()), SignInCommands::Unknown);
        assert_eq!(
            older,
            SignInCommands::Subscription(SUBSCRIPTION_COMMAND.to_owned())
        );
        assert_eq!(
            both,
            SignInCommands::Each(vec![
                (LoginKind::Subscription, SUBSCRIPTION_COMMAND.to_owned()),
                (LoginKind::Console, CONSOLE_COMMAND.to_owned()),
            ])
        );
    }

    #[test]
    fn only_a_claude_profile_that_told_its_login_says_what_it_is_signed_in_to() {
        let signed_in = |login: Option<LoginKind>, harness: HarnessKind| {
            let mut profile = work_state(None);
            profile.login = login;
            profile.profile.harness = harness;
            signed_in_to(&state_of(profile), MACHINE, work())
        };
        let claude = HarnessKind::ClaudeCode;

        let subscription = signed_in(Some(LoginKind::Subscription), claude);
        let console = signed_in(Some(LoginKind::Console), claude);

        assert_eq!(subscription, Some("to a Claude subscription"));
        assert_eq!(console, Some("to API billing (Console)"));
        assert_eq!(signed_in(None, claude), None);
        let codex = signed_in(Some(LoginKind::Subscription), HarnessKind::Codex);
        assert_eq!(codex, None);
    }

    /// The machine has not listed its servers, and only Claude Code has a login to ask about.
    #[test]
    fn a_card_shows_no_empty_part() {
        let mut claude = work_state(None);
        claude.sign_in = SignIn::SignedIn;
        claude.login = Some(LoginKind::Console);
        let mut codex = claude.profile.clone();
        codex.id = ProfileId::new(2);
        codex.harness = HarnessKind::Codex;
        codex.model_server = Some(ModelServerId::new(1));
        let mut state = state_of(claude);
        the_machine_mut(&mut state).profiles.push(codex.clone());
        let card = |id| card(&state, MACHINE, id, SystemTime::UNIX_EPOCH).unwrap();

        let (claude, codex) = (card(work()), card(codex.id));

        assert_eq!(claude.billing, Billing::Console);
        assert!(!claude.shows_spend(), "the daemon gave no spend");
        assert!(codex.has_server());
        assert!(!codex.shows_server_part());
        assert_eq!(codex.state().words, "Model server");
    }

    #[test]
    fn a_card_says_how_the_profile_stands_and_what_a_removal_leaves() {
        let mut state = state_of(work_state(None));
        let card_of =
            |state: &AppState| card(state, MACHINE, work(), SystemTime::UNIX_EPOCH).unwrap();
        let missing = card_of(&state);
        the_machine_mut(&mut state)
            .profiles
            .last_mut()
            .unwrap()
            .credentials = CredentialSource::Environment;
        let mut keyed = card_of(&state);

        assert_eq!(
            missing.state(),
            CardState {
                tone: CardTone::Bad,
                words: "Not signed in".to_owned()
            }
        );
        assert_eq!(
            keyed.state(),
            CardState {
                tone: CardTone::Key,
                words: "API key".to_owned()
            }
        );
        assert_ne!(missing.environment_note(), keyed.environment_note());
        let machine = keyed.machine.clone();
        let leaves = format!("Removing leaves {} on {machine}.", keyed.folder);
        assert_eq!(keyed.remove_note(), leaves);
        keyed.blocked = Some(RemoveBlock::InUse(1));
        assert_eq!(
            keyed.remove_note(),
            format!("1 agent uses Work: close it first. {leaves}")
        );
        keyed.blocked = Some(RemoveBlock::InUse(4));
        assert_eq!(
            keyed.remove_note(),
            format!("4 agents use Work: close them first. {leaves}")
        );
    }

    #[test]
    fn a_window_that_reset_shows_no_number() {
        let usage = WindowUsage {
            utilization: Some(0.9),
            resets_at: Some(Timestamp::from_unix_millis(60_000)),
            status: RateLimitStatus::Allowed,
            updated_at: None,
        };
        let at = |seconds| SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(seconds);

        let (before, after) = (window_fill(&usage, at(10)), window_fill(&usage, at(70)));

        assert_eq!((before.percent, before.near_limit), (Some(90), true));
        assert_eq!(before.short, "90% · 50 s");
        assert_eq!((after.percent, after.near_limit), (None, false));
        assert_eq!(after.short, "?");
    }

    #[test]
    fn the_folders_hint_names_what_the_program_reads() {
        let hint = |program| text(&folder_hint(program));

        assert!(hint(Product::ClaudeCode).contains("CLAUDE_CONFIG_DIR"));
        assert!(
            hint(Product::Codex)
                .contains("(CODEX_HOME). A folder you already use, such as ~/.codex,")
        );
        assert!(hint(Product::GeminiCli).contains("GEMINI_CLI_HOME"));
        assert!(hint(Product::Antigravity).contains("takes no folder"));
        assert!(hint(Product::OtherAcp).contains("in the variables above"));
    }
}
