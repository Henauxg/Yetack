//! The sign-in box on an MCP server's page: "Sign in" while the server needs it, then how the
//! sign-in goes (see `mcp_sign_in`).

use std::time::Instant;

use cockpit_protocol::{AgentId, Capability, HarnessKind, McpServer, McpServerStatus};

use super::app_state::AppState;
use super::codex_mcp_login::{self, TerminalSignIn};
use super::mcp_sign_in::{self, Finish, FinishStep, SignIn};
use super::{harnesses, mcp_auth_check};
use crate::format;

pub const SIGN_IN: &str = "Sign in";
pub const SIGNED_IN: &str = "Signed in.";
pub const TRY_AGAIN: &str = "Try again";
pub const RECONNECT: &str = "Reconnect";
pub const OPEN_AGAIN: &str = "Open the page again";
pub const IN_THE_CLEAR: &str =
    "This page is not encrypted: others on the network can read what you type there.";
/// What follows the site's name in the line of a page that is open.
pub const IN_BROWSER_END: &str = ", in your browser.";
pub const PASTE_PLACEHOLDER: &str = "http://localhost:…/callback?code=…";

/// What the box shows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SignInStage {
    /// The server says it needs a sign-in, and the app reconnects it first to see whether it does
    /// (see `mcp_auth_check`).
    Checking,
    /// The server needs a sign-in, and none runs.
    Offer,
    /// The server needs a sign-in, which the agent's program makes in a terminal alone.
    InTerminal(TerminalSignIn),
    Step(SignIn),
}

/// The color of the box.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BoxTone {
    Waiting,
    Done,
    Failed,
}

impl SignInStage {
    /// The box of `server`'s page. `None` for a server that needs no sign-in, and while the app
    /// does not know how the agent's program makes one.
    pub fn of(state: &AppState, agent: AgentId, server: &McpServer, now: Instant) -> Option<Self> {
        if let Some(sign_in) = mcp_sign_in::shown(state, agent, &server.name, now) {
            return Some(Self::Step(sign_in));
        }
        if server.status != McpServerStatus::NeedsAuth {
            return None;
        }
        if harnesses::agent_lacks(state, agent, Capability::McpSignIn) {
            let harness = state.agents.get(&agent)?.summary.harness;
            return match harness {
                HarnessKind::Codex => {
                    codex_mcp_login::of(state, agent, &server.name).map(Self::InTerminal)
                }
                HarnessKind::ClaudeCode | HarnessKind::Acp => None,
            };
        }
        Some(
            if mcp_auth_check::checked_already(state, agent, &server.name) {
                Self::Offer
            } else {
                Self::Checking
            },
        )
    }

    pub fn tone(&self) -> BoxTone {
        match self {
            Self::Step(SignIn::SignedIn { .. }) => BoxTone::Done,
            Self::Step(SignIn::Failed(_)) => BoxTone::Failed,
            Self::Checking | Self::Offer | Self::InTerminal(_) | Self::Step(_) => BoxTone::Waiting,
        }
    }

    /// The line beside the spinner, while the app or Claude Code works and the user waits.
    pub fn busy_words(&self) -> Option<&'static str> {
        match self {
            Self::Checking => Some("Reconnecting to see whether it needs a sign-in…"),
            Self::Step(SignIn::Starting) => Some("Asking for the sign-in page…"),
            Self::Step(SignIn::Finishing(finishing)) => Some(match finishing.step {
                FinishStep::Sent { .. } => "Finishing the sign-in…",
                FinishStep::ToSend { .. } | FinishStep::ToCheck { .. } => {
                    "Waiting for the machine to finish the sign-in…"
                }
            }),
            Self::Step(SignIn::Connecting { .. }) => {
                Some("Signed in. Waiting for the server to connect…")
            }
            Self::Offer
            | Self::InTerminal(_)
            | Self::Step(
                SignIn::ToOpen(_)
                | SignIn::InBrowser(_)
                | SignIn::SignedIn { .. }
                | SignIn::NotConnected { .. }
                | SignIn::Failed(_),
            ) => None,
        }
    }
}

pub fn offer_text(server: &str) -> String {
    format!("{server} needs you to sign in.")
}

/// How to sign in where only a terminal can. The command, if there is one, shows below.
pub fn in_terminal_text(server: &str, machine: &str, sign_in: &TerminalSignIn) -> String {
    let needs = offer_text(server);
    match sign_in {
        TerminalSignIn::Command(_) => {
            format!("{needs} Run this in a terminal on {machine}, then reconnect the server.")
        }
        TerminalSignIn::UnsafeName => format!(
            "{needs} Its name is not safe to paste in a terminal: rename it in Codex’s configuration, then sign in with codex mcp login on {machine}."
        ),
    }
}

/// Where the sign-in is kept, for the button that starts it.
pub fn sign_in_title(machine: &str) -> String {
    format!(
        "The sign-in is saved for this agent's profile on {machine}. New agents of the profile use it, and running ones once they reconnect."
    )
}

/// What comes before the site's name while nothing is open. A full stop ends it.
pub fn page_start(server: &str) -> String {
    format!("The sign-in page of {server} is on ")
}

pub fn go_on_label(site: &str) -> String {
    format!("Continue on {site}")
}

/// What comes before the site's name once the page is open, and before [`IN_BROWSER_END`].
pub fn in_browser_start(server: &str) -> String {
    format!("Sign in to {server} on ")
}

pub fn failed_text(reason: &str) -> String {
    format!("Sign-in failed: {reason}")
}

/// The other way to sign in, after one that failed.
pub fn terminal_note(machine: &str) -> String {
    format!("You can also sign in with /mcp in a terminal on {machine}, with this agent's profile.")
}

pub fn not_connected_text(status: Option<McpServerStatus>, error: Option<&str>) -> String {
    let start = "Signed in, but the server did not connect";
    match (status.map(format::mcp_status_label), error) {
        (None, _) => format!("{start}."),
        (Some(status), None) => format!("{start}: {status}."),
        (Some(status), Some(error)) => format!("{start}: {status}. {error}"),
    }
}

/// What the user must know of how the sign-in comes back from the browser.
pub fn finish_note(finish: &Finish) -> Option<String> {
    match finish {
        Finish::Connector => Some("The server connects once the sign-in ends there.".to_owned()),
        Finish::ClaudeListens | Finish::AppListens { .. } => None,
        Finish::Paste { reason } => Some(format!(
            "{reason} After you approve, the browser opens a page that does not load. Copy that page's address and paste it here."
        )),
    }
}

/// The name of the field that takes the browser's address. `None` when no address comes back.
pub fn paste_label(finish: &Finish) -> Option<&'static str> {
    match finish {
        Finish::Paste { .. } => Some("Address of the page"),
        Finish::ClaudeListens | Finish::AppListens { .. } => {
            Some("Page did not load? Paste its address")
        }
        Finish::Connector => None,
    }
}

#[cfg(test)]
mod tests {
    use cockpit_protocol::AgentStatus;

    use super::*;
    use crate::state::fixtures::codex_state;
    use crate::state::mcp_auth_check::AuthCheck;
    use crate::state::{state_with, summary};

    #[test]
    fn a_sign_in_is_offered_only_once_a_reconnect_did_not_help() {
        let mut state = state_with(vec![summary(1, AgentStatus::Idle)]);
        let (agent, now) = (AgentId::new(1), Instant::now());
        let mut builds = McpServer {
            name: "builds".to_owned(),
            status: McpServerStatus::NeedsAuth,
            error: None,
            version: None,
            transport: None,
            scope: None,
            tools: Vec::new(),
        };
        let key = (agent, builds.name.clone());

        let codex = codex_state(vec![summary(1, AgentStatus::Idle)]);

        let not_for_codex = SignInStage::of(&codex, agent, &builds, now);
        let before = SignInStage::of(&state, agent, &builds, now);
        state
            .ui
            .mcp_auth_checks
            .insert(key.clone(), AuthCheck::Done);
        let checked = SignInStage::of(&state, agent, &builds, now);
        state.ui.mcp_sign_ins.insert(key, SignIn::Starting);
        let started = SignInStage::of(&state, agent, &builds, now);
        state.ui.mcp_sign_ins.clear();
        builds.status = McpServerStatus::Connected;

        assert_eq!(not_for_codex, None);
        assert_eq!(before, Some(SignInStage::Checking));
        assert_eq!(checked, Some(SignInStage::Offer));
        assert_eq!(started, Some(SignInStage::Step(SignIn::Starting)));
        assert_eq!(SignInStage::of(&state, agent, &builds, now), None);
    }

    #[test]
    fn a_server_that_did_not_connect_says_its_status_and_its_error() {
        let failed = Some(McpServerStatus::Failed);

        assert_eq!(
            not_connected_text(failed, Some("Connection refused.")),
            "Signed in, but the server did not connect: Failed. Connection refused."
        );
        assert_eq!(
            not_connected_text(None, None),
            "Signed in, but the server did not connect."
        );
    }
}
