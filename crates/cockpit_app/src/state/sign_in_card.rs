//! The card in the chat of an agent whose turn found no login: its words, and whether the
//! profile is signed in now, as both apps draw them.

use std::time::{Duration, SystemTime};

use cockpit_protocol::{
    AgentId, CONSOLE_LOGIN_FLAG, ClaudeRoute, HarnessKind, LoginKind, ProfileId, SignIn, SignInWait,
};

use super::app_state::AppState;
use super::product::Product;
use super::{code_sign_in, profiles};
use crate::machine::MachineId;
use crate::{format, path_style};

pub const SEND_AGAIN: &str = "Send the message again";
pub const CHECK_AGAIN: &str = "Check again";
pub const SIGNED_IN: &str = "Signed in";
pub const NOT_SIGNED_IN: &str = "Not signed in";
/// The daemon cannot see the login, as one in the macOS Keychain, or date a Console key.
pub const CANNOT_TELL: &str = "Cannot tell";
/// The daemon has not answered yet.
pub const CHECKING: &str = "Checking";
/// What to do when Claude Code refused the key or token of the daemon's environment. The
/// desktop's tests check the names against the daemon's.
pub const REFUSED_HELP: &str = "Check the daemon's ANTHROPIC_API_KEY and ANTHROPIC_AUTH_TOKEN, or turn them off for this profile in Profiles and sign in.";

/// How a part of a sentence shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Emphasis {
    Plain,
    /// A name to find at a glance: the profile, the machine.
    Strong,
    /// A path.
    Code,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TextPart {
    pub text: String,
    pub emphasis: Emphasis,
}

pub(super) fn part(text: impl Into<String>, emphasis: Emphasis) -> TextPart {
    TextPart {
        text: text.into(),
        emphasis,
    }
}

/// What the card shows of the agent's profile.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SignInCard {
    pub machine: MachineId,
    pub profile: ProfileId,
    /// The profile's name, or "its profile" before the app knows it.
    pub name: String,
    pub folder: Option<String>,
    /// The daemon's machine, where the command runs.
    pub machine_name: String,
    /// The command that signs in, once the daemon said it: for the kind of login the daemon last
    /// found, else for a subscription.
    pub command: Option<String>,
    /// The daemon found no kind of login, and has a Console command: the card says how to sign in
    /// to a Console account.
    pub console_hint: bool,
    /// The profile's program.
    pub program: Product,
    /// The profile signs in by a code, which the card offers before the command.
    pub by_code: bool,
    /// Claude Code refused the key or token of the daemon's environment: no login helps.
    pub refused: bool,
    /// The agent waits for the sign-in.
    pub waits: bool,
    /// "Send the message again" sends.
    pub sends: bool,
    /// The other agents of the machine that wait for the same sign-in.
    pub others: usize,
}

/// The card of `agent`, whose last turn found no login, else `None`.
pub fn card(state: &AppState, agent: AgentId) -> Option<SignInCard> {
    let entry = state.agents.get(&agent)?;
    profiles::sign_in_turn(state, entry)?;
    let id = entry.summary.profile;
    let machine = MachineId::of(agent);
    let known = state.machines.get(machine);
    // `profiles::profile` falls back to the first machine, whose profile of this id is another.
    let profile = known.and_then(|_| profiles::profile(state, machine, id));
    let sign_ins = known.map(|known| &known.sign_ins);
    Some(SignInCard {
        machine,
        profile: id,
        name: profile.map_or_else(|| "its profile".to_owned(), |profile| profile.name.clone()),
        folder: profile.map(|profile| path_style::shown(&profile.folder)),
        machine_name: known.map_or_else(
            || "the daemon's machine".to_owned(),
            |known| known.daemon.machine.clone(),
        ),
        command: sign_ins.and_then(|sign_ins| {
            let kind = sign_ins.login(id).unwrap_or_default();
            sign_ins.command(id, kind).map(str::to_owned)
        }),
        console_hint: sign_ins.is_some_and(|sign_ins| {
            sign_ins.login(id).is_none() && sign_ins.command(id, LoginKind::Console).is_some()
        }),
        program: Product::of_summary(state, &entry.summary),
        by_code: code_sign_in::offered(state, machine, id),
        refused: profiles::credentials_refused(state, machine, id),
        waits: entry.summary.sign_in_wait == SignInWait::Waiting,
        sends: profiles::sends_again(state, agent),
        others: profiles::others_waiting(state, agent, id),
    })
}

impl SignInCard {
    pub fn heading(&self) -> String {
        if self.refused {
            format!("Claude Code refused the API key or token of {}", self.name)
        } else {
            format!("The profile {} is not signed in", self.name)
        }
    }

    /// "This agent runs with Work (~/.claude-work). Claude Code did not send your message."
    pub fn intro(&self) -> Vec<TextPart> {
        let mut parts = vec![
            part("This agent runs with ", Emphasis::Plain),
            part(self.name.clone(), Emphasis::Strong),
        ];
        if let Some(folder) = &self.folder {
            parts.push(part(" (", Emphasis::Plain));
            parts.push(part(folder.clone(), Emphasis::Code));
            parts.push(part(")", Emphasis::Plain));
        }
        parts.push(part(
            format!(". {} did not send your message.", self.program.name()),
            Emphasis::Plain,
        ));
        parts
    }

    /// Where and how to sign in, above the command.
    pub fn how_to(&self) -> Vec<TextPart> {
        if self.refused {
            return vec![part(REFUSED_HELP, Emphasis::Plain)];
        }
        if self.by_code {
            return vec![part(
                "Sign in from any browser, on this computer or on another device.",
                Emphasis::Plain,
            )];
        }
        let mut parts = vec![
            part(
                format!("Sign in to {} in a terminal on ", self.name),
                Emphasis::Plain,
            ),
            part(self.machine_name.clone(), Emphasis::Strong),
            part(
                " with this command. It exits once you are signed in.",
                Emphasis::Plain,
            ),
        ];
        if self.console_hint {
            parts.push(part(
                " For an Anthropic Console account, add ",
                Emphasis::Plain,
            ));
            parts.push(part(CONSOLE_LOGIN_FLAG, Emphasis::Code));
            parts.push(part(" to it.", Emphasis::Plain));
        }
        parts
    }

    /// The command the card shows by itself: none where no login helps, nor beside a sign-in by a
    /// code.
    pub fn command_alone(&self) -> Option<&str> {
        let command = self.command.as_deref();
        command.filter(|_| !self.refused && !self.by_code)
    }

    /// What the card says once the agent no longer waits.
    pub fn signed_in_detail(&self) -> String {
        format!("{} can run agents again.", self.name)
    }

    pub fn others_note(&self) -> Option<String> {
        let name = &self.name;
        match self.others {
            0 => None,
            1 => Some(format!(
                "One other agent of {name} waits for the same sign-in."
            )),
            count => Some(format!(
                "{count} other agents of {name} wait for the same sign-in."
            )),
        }
    }
}

/// How the sign-in state reads.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StatusTone {
    /// The app cannot tell, or the daemon has not answered yet.
    Plain,
    Signed,
    Missing,
}

/// Whether a profile is signed in, as the daemon last saw it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SignInStatus {
    pub tone: StatusTone,
    /// "Signed in", "Not signed in".
    pub word: &'static str,
    /// When the daemon looked, or why the app cannot tell.
    pub detail: String,
    /// The daemon is asked again: "Check again" waits.
    pub checking: bool,
}

/// The sign-in of `profile` on `machine` at `now`. A profile on another provider needs no
/// Claude login: the status names the provider instead.
pub fn status(
    state: &AppState,
    machine: MachineId,
    profile: ProfileId,
    now: SystemTime,
) -> Option<SignInStatus> {
    let sign_ins = &state.machines.get(machine)?.sign_ins;
    let provider = sign_ins
        .route(profile)
        .filter(|route| *route != ClaudeRoute::Anthropic);
    let (tone, word, detail) = match (provider, sign_ins.sign_in(profile)) {
        (Some(route), _) => (
            StatusTone::Signed,
            format::route_short_label(route),
            "Its settings.json chooses it: no Claude login needed".to_owned(),
        ),
        (None, Some(SignIn::SignedIn)) => (StatusTone::Signed, SIGNED_IN, String::new()),
        (None, Some(SignIn::NotSignedIn)) => (
            StatusTone::Missing,
            NOT_SIGNED_IN,
            checked_text(sign_ins.checked_at, now),
        ),
        (None, Some(SignIn::Unknown)) => (
            StatusTone::Plain,
            CANNOT_TELL,
            match profiles::harness(state, machine, profile) {
                HarnessKind::ClaudeCode => {
                    "The daemon cannot check a Console key, or a login in the macOS Keychain"
                }
                HarnessKind::Codex => "Codex did not tell the daemon whether it is signed in",
                HarnessKind::Acp => "Only its program knows. It says so when an agent starts",
            }
            .to_owned(),
        ),
        (None, None) => (StatusTone::Plain, CHECKING, String::new()),
    };
    Some(SignInStatus {
        tone,
        word,
        detail,
        checking: sign_ins.checking,
    })
}

/// "Checked 20 s ago", from the daemon's last answer.
pub fn checked_text(checked_at: Option<SystemTime>, now: SystemTime) -> String {
    match checked_at.and_then(|checked| now.duration_since(checked).ok()) {
        Some(age) if age < Duration::from_secs(5) => "Checked just now".to_owned(),
        Some(age) => format!("Checked {} ago", format::elapsed(age)),
        None => CHECKING.to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use cockpit_protocol::{
        AgentStatus, CostUsd, CredentialSource, EnvironmentCredentials, ItemBody, ItemId,
        ModelServerLogin, Profile, ProfileState, TokenUsage, TranscriptItem, TurnEnd, TurnOutcome,
        UserMessage,
    };

    use super::*;
    use crate::state::fixtures::{
        MACHINE, acp_state, codex_state, state_with, summary, the_machine, the_machine_mut,
    };

    fn work() -> ProfileId {
        ProfileId::new(1)
    }

    fn item(id: u32, body: ItemBody) -> TranscriptItem {
        TranscriptItem {
            id: ItemId::new(id),
            parent: None,
            body,
        }
    }

    /// Agents 1 and 2 of the Work profile wait for its sign-in, and agent 1's turn found no login.
    fn waiting() -> AppState {
        let waits = |id| {
            let mut waits = summary(id, AgentStatus::NeedsYou);
            waits.profile = work();
            waits.sign_in_wait = SignInWait::Waiting;
            waits
        };
        let mut state = state_with(vec![waits(1), waits(2)]);
        the_machine_mut(&mut state).profiles = vec![Profile {
            id: work(),
            name: "Work".to_owned(),
            folder: PathBuf::from("/home/sam/.claude-work"),
            credentials: CredentialSource::SignIn,
            harness: HarnessKind::ClaudeCode,
            program: None,
            model_server: None,
            model_server_login: ModelServerLogin::Placeholder,
        }];
        let entry = state.agents.get_mut(&AgentId::new(1)).unwrap();
        entry.transcript.append(item(
            1,
            ItemBody::UserMessage(UserMessage {
                text: "Export the invoices".to_owned(),
                images: Vec::new(),
                sent_at: None,
                origin: None,
            }),
        ));
        entry.transcript.append(item(
            2,
            ItemBody::TurnEnd(TurnEnd {
                duration: Duration::from_millis(900),
                cost: CostUsd::new(0.0),
                usage: TokenUsage::default(),
                outcome: TurnOutcome::NotSignedIn,
                error: None,
                ended_at: None,
            }),
        ));
        state
    }

    fn signed(state: &mut AppState, sign_in: SignIn) {
        let profile = profiles::profile(state, MACHINE, work()).cloned().unwrap();
        the_machine_mut(state).sign_ins.states.insert(
            work(),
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

    fn words(parts: &[TextPart]) -> String {
        parts.iter().map(|part| part.text.as_str()).collect()
    }

    #[test]
    fn the_card_names_the_profile_its_folder_and_where_to_sign_in() {
        let mut state = waiting();
        signed(&mut state, SignIn::NotSignedIn);

        let card = card(&state, AgentId::new(1)).unwrap();

        assert_eq!(card.heading(), "The profile Work is not signed in");
        assert_eq!(
            words(&card.intro()),
            "This agent runs with Work (/home/sam/.claude-work). Claude Code did not send your message."
        );
        assert_eq!(
            words(&card.how_to()),
            "Sign in to Work in a terminal on build-box with this command. It exits once you are signed in."
        );
        assert_eq!(card.command.as_deref(), Some("claude auth login"));
        assert!(card.waits);
        assert!(!card.sends, "the profile is not signed in yet");
        assert_eq!(
            card.others_note().as_deref(),
            Some("One other agent of Work waits for the same sign-in.")
        );
    }

    /// The card gives the command for the kind of login the daemon found, and without one, the
    /// subscription's with a word on the Console's.
    #[test]
    fn the_card_gives_the_command_of_the_profiles_login() {
        let card_with = |login| {
            let mut state = waiting();
            signed(&mut state, SignIn::Unknown);
            let known = the_machine_mut(&mut state)
                .sign_ins
                .states
                .get_mut(&work())
                .unwrap();
            known.console_sign_in_command = Some("claude auth login --console".to_owned());
            known.login = login;
            card(&state, AgentId::new(1)).unwrap()
        };

        let console = card_with(Some(LoginKind::Console));
        let subscription = card_with(Some(LoginKind::Subscription));
        let unknown = card_with(None);

        assert_eq!(
            console.command.as_deref(),
            Some("claude auth login --console")
        );
        assert!(!words(&console.how_to()).contains("--console"));
        assert_eq!(subscription.command.as_deref(), Some("claude auth login"));
        assert!(!words(&subscription.how_to()).contains("--console"));
        assert_eq!(unknown.command.as_deref(), Some("claude auth login"));
        assert!(
            words(&unknown.how_to())
                .ends_with(" For an Anthropic Console account, add --console to it."),
            "{:?}",
            unknown.how_to()
        );
    }

    #[test]
    fn the_message_goes_again_once_the_wait_ends() {
        let mut state = waiting();
        let entry = state.agents.get_mut(&AgentId::new(1)).unwrap();
        entry.summary.sign_in_wait = SignInWait::NotWaiting;

        let card = card(&state, AgentId::new(1)).unwrap();

        assert!(!card.waits);
        assert!(card.sends);
        assert_eq!(card.signed_in_detail(), "Work can run agents again.");
    }

    #[test]
    fn a_refused_key_says_to_check_the_environment_instead() {
        let mut state = waiting();
        the_machine_mut(&mut state).profiles[0].credentials = CredentialSource::Environment;
        the_machine_mut(&mut state).sign_ins.environment_credentials = EnvironmentCredentials::Set;

        let card = card(&state, AgentId::new(1)).unwrap();

        assert_eq!(
            card.heading(),
            "Claude Code refused the API key or token of Work"
        );
        assert_eq!(words(&card.how_to()), REFUSED_HELP);
    }

    /// The browser's page signs in: a command under the card's text would be another way, unsaid.
    #[test]
    fn a_card_that_signs_in_by_a_code_shows_no_command_alone() {
        let mut state = waiting();
        signed(&mut state, SignIn::SignedIn);
        let command = card(&state, AgentId::new(1)).unwrap();
        let codex = codex_state(Vec::new());
        let known = the_machine_mut(&mut state);
        known.harnesses = the_machine(&codex).harnesses.clone();
        known.profiles[0].harness = HarnessKind::Codex;

        let code = card(&state, AgentId::new(1)).unwrap();

        assert_eq!(command.command_alone(), Some("claude auth login"));
        assert_eq!((code.by_code, code.command_alone()), (true, None));
    }

    /// The daemon's Anthropic key says nothing of a Codex profile, which it does not run on.
    #[test]
    fn a_codex_profile_is_not_told_to_check_anthropics_key() {
        let mut state = waiting();
        signed(&mut state, SignIn::NotSignedIn);
        let known = the_machine_mut(&mut state);
        known.profiles[0].credentials = CredentialSource::Environment;
        known.profiles[0].harness = HarnessKind::Codex;
        known.sign_ins.environment_credentials = EnvironmentCredentials::Set;

        let card = card(&state, AgentId::new(1)).unwrap();

        assert!(!card.refused);
        assert_eq!(card.heading(), "The profile Work is not signed in");
    }

    #[test]
    fn an_agent_of_a_machine_the_app_does_not_know_names_no_profile() {
        let mut state = waiting();
        let mut entry = state.agents.remove(&AgentId::new(1)).unwrap();
        let elsewhere = MachineId::new(5).app_agent(AgentId::new(1));
        entry.summary.id = elsewhere;
        state.agents.insert(elsewhere, entry);

        let card = card(&state, elsewhere).unwrap();

        assert_eq!(card.name, "its profile");
        assert_eq!(card.folder, None);
        assert_eq!(card.machine_name, "the daemon's machine");
    }

    #[test]
    fn an_agent_whose_turn_ran_has_no_card() {
        let state = waiting();

        assert_eq!(card(&state, AgentId::new(2)), None);
    }

    #[test]
    fn the_status_says_when_the_daemon_looked() {
        let mut state = waiting();
        let now = SystemTime::UNIX_EPOCH + Duration::from_secs(1_000);
        let before = status(&state, MACHINE, work(), now).unwrap();
        signed(&mut state, SignIn::NotSignedIn);
        the_machine_mut(&mut state).sign_ins.checked_at = Some(now - Duration::from_secs(20));

        let missing = status(&state, MACHINE, work(), now).unwrap();
        signed(&mut state, SignIn::SignedIn);
        let after = status(&state, MACHINE, work(), now).unwrap();

        assert_eq!((before.tone, before.word), (StatusTone::Plain, "Checking"));
        assert_eq!(missing.tone, StatusTone::Missing);
        assert_eq!(missing.detail, "Checked 20 s ago");
        assert_eq!((after.tone, after.word), (StatusTone::Signed, SIGNED_IN));
    }

    /// A daemon on any system cannot tell once a turn failed on a Console key, which it cannot
    /// date: the status names the key as well as the macOS Keychain.
    #[test]
    fn a_status_the_daemon_cannot_tell_names_a_console_key() {
        let mut state = waiting();
        signed(&mut state, SignIn::Unknown);

        let unknown = status(&state, MACHINE, work(), SystemTime::UNIX_EPOCH).unwrap();

        assert_eq!(unknown.word, CANNOT_TELL);
        assert!(unknown.detail.contains("Console key"), "{}", unknown.detail);
        assert!(
            unknown.detail.contains("macOS Keychain"),
            "{}",
            unknown.detail
        );
    }

    #[test]
    fn a_codex_login_the_daemon_cannot_tell_names_no_console_key() {
        let mut state = waiting();
        the_machine_mut(&mut state).profiles[0].harness = HarnessKind::Codex;
        signed(&mut state, SignIn::Unknown);

        let unknown = status(&state, MACHINE, work(), SystemTime::UNIX_EPOCH).unwrap();

        assert_eq!(unknown.word, CANNOT_TELL);
        assert_eq!(
            unknown.detail,
            "Codex did not tell the daemon whether it is signed in"
        );
    }

    #[test]
    fn the_check_says_how_long_ago_it_ran() {
        let now = SystemTime::UNIX_EPOCH + Duration::from_secs(1_000);

        assert_eq!(checked_text(Some(now), now), "Checked just now");
        assert_eq!(
            checked_text(Some(now - Duration::from_secs(20)), now),
            "Checked 20 s ago"
        );
        assert_eq!(checked_text(None, now), "Checking");
    }

    #[test]
    fn the_card_names_the_program_of_an_acp_profile() {
        let mut state = waiting();
        let known = acp_state("opencode acp", Vec::new());
        the_machine_mut(&mut state).profiles[0].harness = HarnessKind::Acp;
        the_machine_mut(&mut state).profiles[0].program =
            the_machine(&known).profiles[0].program.clone();
        state
            .agents
            .get_mut(&AgentId::new(1))
            .unwrap()
            .summary
            .harness = HarnessKind::Acp;

        let intro = words(&card(&state, AgentId::new(1)).unwrap().intro());

        assert!(
            intro.ends_with(" opencode did not send your message."),
            "{intro}"
        );
    }
}
