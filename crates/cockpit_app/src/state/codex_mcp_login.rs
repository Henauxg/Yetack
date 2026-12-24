//! The command that signs in to an MCP server of a Codex agent. Only `codex mcp login` in a
//! terminal can: the app shows the line, written for the shell of the agent's machine.

use cockpit_protocol::{AgentId, LoginKind};

use super::app_state::AppState;
use super::profiles;
use crate::machine::MachineId;
use crate::path_style::PathStyle;

/// The word of the profile's sign-in command that asks Codex to sign in.
const LOGIN: &str = " login";
const MCP_LOGIN: &str = " mcp login ";
/// What ends a command in PowerShell. The daemon removes the profile's folder from the environment
/// after it.
const NEXT_COMMAND: char = ';';
/// The characters besides ASCII letters and digits that no shell gives a meaning inside a word.
const PLAIN_PUNCTUATION: [char; 5] = ['-', '_', '.', '/', ':'];

/// How a server's page says to sign in.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TerminalSignIn {
    Command(String),
    /// The server's name is unsafe to paste in a terminal, even quoted.
    UnsafeName,
}

/// How to sign in to `server`. `None` until the daemon told how the agent's profile signs in.
pub(super) fn of(state: &AppState, agent: AgentId, server: &str) -> Option<TerminalSignIn> {
    let summary = &state.agents.get(&agent)?.summary;
    let machine = MachineId::of(agent);
    let profile = profiles::profile(state, machine, summary.profile)?;
    let known = state.machines.get(machine)?;
    // It names the program and the profile's folder as that machine's shell reads them.
    let sign_in = known
        .sign_ins
        .command(profile.id, LoginKind::Subscription)?;
    let (codex, flags) = sign_in.rsplit_once(LOGIN)?;
    let after = flags.find(NEXT_COMMAND).and_then(|at| flags.get(at..));
    let Some(server) = word(server, PathStyle::of(&profile.folder)) else {
        return Some(TerminalSignIn::UnsafeName);
    };
    let after = after.unwrap_or_default();
    Some(TerminalSignIn::Command(format!(
        "{codex}{MCP_LOGIN}{server}{after}"
    )))
}

/// `name`, which a config file gives, as one word of a command. `None` for a name that quotes do
/// not make safe.
fn word(name: &str, machine: PathStyle) -> Option<String> {
    let plain = |character: char| {
        character.is_ascii_alphanumeric() || PLAIN_PUNCTUATION.contains(&character)
    };
    // Codex would read an option, and a terminal acts on a control character as it is pasted.
    if name.is_empty() || name.starts_with('-') || name.contains(char::is_control) {
        return None;
    }
    if name.chars().all(plain) {
        return Some(name.to_owned());
    }
    match machine {
        PathStyle::Unix => Some(format!("'{}'", name.replace('\'', r"'\''"))),
        // npm's `codex.cmd` hands its arguments to `cmd.exe`, which reads them again without
        // PowerShell's quotes.
        PathStyle::Windows => name
            .chars()
            .all(|character| {
                plain(character) || character.is_alphanumeric() || matches!(character, ' ' | '@')
            })
            .then(|| format!("'{name}'")),
    }
}

#[cfg(test)]
mod tests {
    use std::time::Instant;

    use cockpit_protocol::{
        AgentStatus, ClaudeRoute, HarnessKind, McpServer, McpServerStatus, ProfileId, ProfileState,
        SignIn,
    };

    use super::*;
    use crate::state::fixtures::{codex_state, profile_of, the_machine_mut};
    use crate::state::mcp_sign_in_box::SignInStage;
    use crate::state::summary;

    const UNIX: (&str, &str) = (
        "/home/sam/.codex-work",
        "CODEX_HOME='/home/sam/.codex-work' codex login --device-auth",
    );
    const WINDOWS: (&str, &str) = (
        r"C:\Users\sam\.codex",
        r"$env:CODEX_HOME = 'C:\Users\sam\.codex'; & 'C:\npm\codex.cmd' login --device-auth; Remove-Item Env:CODEX_HOME",
    );

    /// What the page of `server`, which needs a sign-in, says for an agent of `profile`.
    fn sign_in(profile: (&str, &str), server: &str) -> Option<TerminalSignIn> {
        let mut agent = summary(1, AgentStatus::Idle);
        agent.profile = ProfileId::new(3);
        let mut state = codex_state(vec![agent]);
        let mut codex = profile_of(HarnessKind::Codex, 3, "Work");
        codex.folder = profile.0.into();
        let known = the_machine_mut(&mut state);
        known.profiles.push(codex.clone());
        known.sign_ins.states.insert(
            codex.id,
            ProfileState {
                profile: codex,
                sign_in: SignIn::SignedIn,
                sign_in_command: profile.1.to_owned(),
                console_sign_in_command: None,
                login: None,
                spend: None,
                route: ClaudeRoute::default(),
            },
        );
        let server = McpServer {
            name: server.to_owned(),
            status: McpServerStatus::NeedsAuth,
            error: None,
            version: None,
            transport: None,
            scope: None,
            tools: Vec::new(),
        };
        match SignInStage::of(&state, AgentId::new(1), &server, Instant::now())? {
            SignInStage::InTerminal(sign_in) => Some(sign_in),
            stage => panic!("{stage:?}"),
        }
    }

    #[test]
    fn the_command_reaches_the_profiles_folder_on_each_system() {
        let command = |profile| sign_in(profile, "tickets");

        assert_eq!(
            command(UNIX),
            Some(TerminalSignIn::Command(
                "CODEX_HOME='/home/sam/.codex-work' codex mcp login tickets".to_owned()
            ))
        );
        assert_eq!(
            command(WINDOWS),
            Some(TerminalSignIn::Command(
                r"$env:CODEX_HOME = 'C:\Users\sam\.codex'; & 'C:\npm\codex.cmd' mcp login tickets; Remove-Item Env:CODEX_HOME"
                    .to_owned()
            ))
        );
    }

    #[test]
    fn a_servers_name_stays_one_word_or_gives_no_command() {
        let named = |machine, name| word(name, machine);
        let (unix, windows) = (PathStyle::Unix, PathStyle::Windows);

        assert_eq!(
            named(unix, "it's; $(x) `y`").as_deref(),
            Some(r"'it'\''s; $(x) `y`'")
        );
        assert_eq!(named(windows, "my notes").as_deref(), Some("'my notes'"));
        for name in ["", "--help", "a\nb", "a\u{1b}[201~b"] {
            assert_eq!(named(unix, name), None, "{name:?}");
            assert_eq!(named(windows, name), None, "{name:?}");
        }
        for name in ["a&b", "a\"b", "it's", "\u{2019}; x", "%PATH%", "$(x)"] {
            assert_eq!(named(windows, name), None, "{name:?}");
        }
        assert_eq!(sign_in(UNIX, "--help"), Some(TerminalSignIn::UnsafeName));
    }
}
