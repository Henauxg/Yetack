//! An agent's MCP servers as the apps show them: the list, a server's page and their words.

use std::collections::BTreeSet;
use std::time::Instant;

use cockpit_protocol::{
    AgentId, Capability, HarnessKind, MCP_SERVER_NAME, McpScope, McpServer, McpServerStatus,
    McpToggleAction, McpTool, McpTransport,
};

use super::app_state::AppState;
use super::mcp_reconnect::{self, Reconnect};
use super::ui_state::ToolFilter;
use super::{harnesses, mcp_auth_check, mcp_sign_in};
use crate::format;

/// Where the daemon's own server comes from, in place of a scope.
const YETACK: &str = "Yetack";
const YETACK_SOURCE_LINE: &str =
    "From Yetack, with every agent. It reads the terminals you let the agent read.";

/// The most tools a server's page lists without the chips that filter them.
const TOOLS_WITHOUT_FILTERS: usize = 6;

pub const NOT_RUNNING: &str = "The agent is not running.";
pub const NO_SERVER: &str = "The agent reports no MCP server.";
/// What the Details tab says without a fact.
pub const NO_DETAILS: &str = "The agent says nothing more of this server.";
pub const NOT_LISTED: &str = "The agent no longer lists this server.";

/// The tooltip of a hidden server's chip.
pub const HIDDEN_NOTE: &str = "Hidden in every agent. It still runs, but the list and the red dot ignore it, even when it fails.";

/// The servers in one line, and whether one of them failed. A hidden server counts for neither.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServersSummary {
    pub failed: bool,
    pub text: String,
}

impl ServersSummary {
    pub fn of(alive: bool, servers: &[McpServer], hidden: &BTreeSet<String>) -> Self {
        if !alive {
            return Self {
                failed: false,
                text: "not running".to_owned(),
            };
        }
        let count = |status: McpServerStatus| {
            servers
                .iter()
                .filter(|server| server.status == status && !hidden.contains(&server.name))
                .count()
        };
        let failed = count(McpServerStatus::Failed);
        if failed > 0 {
            return Self {
                failed: true,
                text: format!("{failed} failed"),
            };
        }
        let connected = count(McpServerStatus::Connected);
        Self {
            failed: false,
            text: format!("{connected} connected"),
        }
    }
}

/// Shows `server`'s page, on all its tools.
pub fn open_page(state: &mut AppState, server: String) {
    state.ui.mcp.detail = Some(server);
    state.ui.mcp.filter = ToolFilter::All;
}

/// Leaves the page of a server of `agent`'s, and forgets the outcomes it showed.
pub fn close_page(state: &mut AppState, agent: AgentId) {
    state.ui.mcp.detail = None;
    mcp_reconnect::forget_ended(state, agent);
    mcp_sign_in::forget_ended(state, agent);
}

/// What the list says of a server: how many tools it offers, or why it offers none.
pub fn row_detail(server: &McpServer) -> String {
    if server.status == McpServerStatus::Connected {
        format::count(server.tools.len(), "tool", "tools")
    } else {
        format::mcp_status_label(server.status).to_owned()
    }
}

/// The list's last line: how many servers it leaves out.
pub fn hidden_text(hidden: usize) -> String {
    if hidden > 0 {
        format!("{hidden} hidden from this view")
    } else {
        "No server hidden".to_owned()
    }
}

/// The button that shows or leaves out the hidden servers.
pub fn show_hidden_label(shown: bool) -> &'static str {
    if shown { "Hide them" } else { "Show them" }
}

/// A server's status on its page, with what the app does about it now.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ShownStatus {
    pub class: &'static str,
    pub label: &'static str,
    /// The agent reconnects it: the page's button waits.
    pub reconnecting: bool,
    /// Whether the page has that button.
    pub can_reconnect: bool,
}

impl ShownStatus {
    pub fn of(state: &AppState, agent: AgentId, server: &McpServer, now: Instant) -> Self {
        let (name, status) = (&server.name, server.status);
        let busy =
            mcp_reconnect::shown(state, agent, name, now).is_some_and(|shown| shown.is_busy());
        let signing_in =
            mcp_sign_in::shown(state, agent, name, now).is_some_and(|shown| shown.is_running());
        let checking =
            status == McpServerStatus::NeedsAuth && mcp_auth_check::is_to_check(state, agent, name);
        // The automatic check reconnects too, unless a sign-in that runs holds it off.
        let reconnecting = busy || (checking && !signing_in);
        let pending = format::mcp_status_class(McpServerStatus::Pending);
        let (class, label) = if reconnecting {
            (pending, "Reconnecting…")
        } else if signing_in {
            (pending, "Signing in…")
        } else {
            (
                format::mcp_status_class(status),
                format::mcp_status_label(status),
            )
        };
        Self {
            class,
            label,
            reconnecting,
            can_reconnect: reconnecting || reconnects(state, agent, status),
        }
    }
}

/// Whether a reconnect does something for a server in `status`. Codex starts again only the servers
/// that are down, and leaves the others as they are.
fn reconnects(state: &AppState, agent: AgentId, status: McpServerStatus) -> bool {
    let entry = state.agents.get(&agent);
    if entry.is_none_or(|entry| entry.summary.harness != HarnessKind::Codex) {
        return true;
    }
    match status {
        McpServerStatus::Failed | McpServerStatus::NeedsAuth | McpServerStatus::Pending => true,
        McpServerStatus::Connected | McpServerStatus::Disabled => false,
    }
}

/// The line under a server's name that says how its last reconnect went.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReconnectNote {
    pub outcome: NoteOutcome,
    pub text: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NoteOutcome {
    Done,
    Failed,
}

impl ReconnectNote {
    /// The note of an ended reconnect. A running one shows its spinner instead.
    pub fn of(reconnect: &Reconnect) -> Option<Self> {
        let failed = |text| {
            Some(Self {
                outcome: NoteOutcome::Failed,
                text,
            })
        };
        match reconnect {
            Reconnect::Running | Reconnect::Checking { .. } => None,
            Reconnect::Reconnected { .. } => Some(Self {
                outcome: NoteOutcome::Done,
                text: "Reconnected.".to_owned(),
            }),
            Reconnect::Refused(reason) => failed(format!("Reconnect failed: {reason}")),
            Reconnect::CheckFailed(reason) => {
                failed(format!("Could not read the server's status: {reason}"))
            }
            Reconnect::Unlisted => failed(NOT_LISTED.to_owned()),
            Reconnect::NotConnected { status, error } => {
                let state = format::mcp_status_label(*status);
                failed(match error {
                    Some(error) => format!("Not connected: {state}. {error}"),
                    None => format!("Not connected: {state}."),
                })
            }
        }
    }
}

/// Whether the program `agent` runs in can turn a server off for it alone.
pub fn can_toggle(state: &AppState, agent: AgentId) -> bool {
    !harnesses::agent_lacks(state, agent, Capability::McpToggle)
}

/// What turns a server off for the agent, or on again, and its name.
pub fn toggle(status: McpServerStatus) -> (McpToggleAction, &'static str) {
    if status == McpServerStatus::Disabled {
        (McpToggleAction::Enable, "Enable for this agent")
    } else {
        (McpToggleAction::Disable, "Disable for this agent")
    }
}

/// The name of what hides a server from the lists of every agent, or shows it again.
pub fn hide_label(hidden: bool) -> &'static str {
    if hidden {
        "Show in my view"
    } else {
        "Hide from my view"
    }
}

/// Whether the server is the daemon's own, which it gives each agent's `claude` on the command
/// line.
fn from_yetack(server: &McpServer) -> bool {
    server.scope.is_none() && server.name == MCP_SERVER_NAME
}

/// Where a server comes from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Source {
    /// In a word, after its status: "user", "claude.ai", "Yetack".
    pub word: &'static str,
    /// The full sentence.
    pub line: String,
}

pub fn source(server: &McpServer) -> Option<Source> {
    let (word, line) = match server.scope {
        Some(scope) => {
            let word = format::scope_word(scope);
            let line = if scope == McpScope::ClaudeAi {
                "Comes from your claude.ai account.".to_owned()
            } else {
                format!("Configured in the {word} scope.")
            };
            (word, line)
        }
        None if from_yetack(server) => (YETACK, YETACK_SOURCE_LINE.to_owned()),
        None => return None,
    };
    Some(Source { word, line })
}

fn keeps(filter: ToolFilter, tool: &McpTool) -> bool {
    match filter {
        ToolFilter::All => true,
        ToolFilter::ReadOnly => tool.read_only,
        ToolFilter::Destructive => tool.destructive,
        ToolFilter::Used => tool.calls > 0,
    }
}

const FILTERS: [(ToolFilter, &str); 4] = [
    (ToolFilter::All, "All"),
    (ToolFilter::ReadOnly, "Read-only"),
    (ToolFilter::Destructive, "Destructive"),
    (ToolFilter::Used, "Used here"),
];

/// A server's tools as its page lists them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShownTools {
    /// The chips that filter them, each with how many tools it keeps: "Read-only 3". Empty for a
    /// short list, which needs none.
    pub filters: Vec<(ToolFilter, String)>,
    /// The filter applied: the chosen one while its chip shows, else none.
    pub filter: ToolFilter,
    pub tools: Vec<ShownTool>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShownTool {
    /// Names its row on the page. A server can list two tools under one name.
    pub key: String,
    pub tool: McpTool,
}

impl ShownTools {
    pub fn of(tools: &[McpTool], chosen: ToolFilter) -> Self {
        let filtered = tools.len() > TOOLS_WITHOUT_FILTERS;
        let filter = if filtered { chosen } else { ToolFilter::All };
        let filters = FILTERS.iter().filter(|_| filtered).map(|(kind, label)| {
            let count = tools.iter().filter(|tool| keeps(*kind, tool)).count();
            (*kind, format!("{label} {count}"))
        });
        Self {
            filters: filters.collect(),
            filter,
            tools: tools
                .iter()
                .enumerate()
                .filter(|(_, tool)| keeps(filter, tool))
                .map(|(index, tool)| ShownTool {
                    key: format!("{index}-{}", tool.name),
                    tool: tool.clone(),
                })
                .collect(),
        }
    }
}

/// What a page without a tool says.
pub fn no_tools_note(connected: bool) -> &'static str {
    if connected {
        "This server offers no tools."
    } else {
        "The tools show once the server connects."
    }
}

/// What a tool does to what it reaches, as the server says.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ToolChip {
    pub class: &'static str,
    pub label: &'static str,
}

impl ToolChip {
    pub fn of(tool: &McpTool) -> Option<Self> {
        if tool.destructive {
            Some(Self {
                class: "tool-chip destructive",
                label: "destructive",
            })
        } else if tool.read_only {
            Some(Self {
                class: "tool-chip read-only",
                label: "read-only",
            })
        } else {
            None
        }
    }
}

/// How often the agent called a tool: "used 2×", and the sentence that says it. `None` for a tool
/// it never called.
pub fn tool_use(tool: &McpTool) -> Option<(String, String)> {
    (tool.calls > 0).then(|| {
        let calls = usize::try_from(tool.calls).unwrap_or(usize::MAX);
        (
            format!("used {calls}×"),
            format!(
                "This agent called it {}",
                format::count(calls, "time", "times")
            ),
        )
    })
}

/// A labelled fact of a server's Details tab.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Fact {
    pub label: &'static str,
    pub value: String,
    pub mono: bool,
}

/// Whether the program `agent` runs in can remove a server. One that cannot does not say either
/// which settings name the server.
fn can_remove(state: &AppState, agent: AgentId) -> bool {
    !harnesses::agent_lacks(state, agent, Capability::McpRemove)
}

/// The Details tab's facts, in order: the version while connected, the command or the URL, and
/// the scope.
pub fn detail_facts(state: &AppState, agent: AgentId, server: &McpServer) -> Vec<Fact> {
    let fact = |label, value, mono| Fact { label, value, mono };
    let version = server
        .version
        .clone()
        .filter(|_| server.status == McpServerStatus::Connected)
        .map(|version| fact("Version", version, false));
    let transport = server.transport.as_ref().map(|transport| match transport {
        McpTransport::Stdio { command } => fact("Runs", command.clone(), true),
        McpTransport::Http { url } | McpTransport::Sse { url } => fact("URL", url.clone(), true),
    });
    let scope = match server.scope {
        Some(scope) => scope_label(scope),
        None if from_yetack(server) => YETACK,
        None => "Unknown",
    };
    version
        .into_iter()
        .chain(transport)
        .chain(can_remove(state, agent).then(|| fact("Scope", scope.to_owned(), false)))
        .collect()
}

fn scope_label(scope: McpScope) -> &'static str {
    match scope {
        McpScope::User => "User",
        McpScope::Project => "Project",
        McpScope::Local => "Local",
        McpScope::Dynamic => "Dynamic",
        McpScope::Enterprise => "Enterprise",
        McpScope::Managed => "Managed",
        McpScope::ClaudeAi => "claude.ai account",
    }
}

/// What the Details tab offers to remove the server.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Removal {
    /// `claude mcp remove` removes it from this scope's config.
    Command(McpScope),
    /// Why it cannot be removed here.
    Refused(String),
}

/// `None` for a program that cannot remove a server: the tab does not speak of it.
pub fn removal(state: &AppState, agent: AgentId, server: &McpServer) -> Option<Removal> {
    can_remove(state, agent).then(|| removal_from(server))
}

fn removal_from(server: &McpServer) -> Removal {
    match server.scope {
        Some(scope) if format::removable_scope(scope) => Removal::Command(scope),
        Some(McpScope::ClaudeAi) => Removal::Refused(
            "It comes from your claude.ai account, so it cannot be removed here.".to_owned(),
        ),
        Some(scope) => Removal::Refused(format!(
            "It comes from the {} configuration, so it cannot be removed here.",
            format::scope_word(scope)
        )),
        None if from_yetack(server) => Removal::Refused(
            "Yetack starts it with every agent. It cannot be removed here.".to_owned(),
        ),
        None => Removal::Refused("Its scope is unknown, so it cannot be removed here.".to_owned()),
    }
}

/// What the page asks before it removes the server from `scope`.
pub fn removal_question(name: &str, scope: McpScope) -> String {
    format!(
        "Remove {name} from the {} config? Every agent that reads this config loses the server.",
        format::scope_word(scope)
    )
}

#[cfg(test)]
mod tests {
    use cockpit_protocol::AgentStatus;

    use super::*;
    use crate::state::fixtures::codex_state;
    use crate::state::mcp_auth_check::AuthCheck;
    use crate::state::mcp_sign_in::SignIn;
    use crate::state::{state_with, summary};

    fn server(name: &str, status: McpServerStatus) -> McpServer {
        McpServer {
            name: name.to_owned(),
            status,
            error: None,
            version: None,
            transport: None,
            scope: None,
            tools: Vec::new(),
        }
    }

    /// What a tool says it does with what it reaches.
    #[derive(Clone, Copy, PartialEq, Eq)]
    enum ToolEffect {
        Reads,
        Changes,
        Destroys,
    }

    fn tool(name: &str, effect: ToolEffect, calls: u32) -> McpTool {
        McpTool {
            name: name.to_owned(),
            description: None,
            read_only: effect == ToolEffect::Reads,
            destructive: effect == ToolEffect::Destroys,
            open_world: false,
            calls,
        }
    }

    #[test]
    fn a_hidden_failing_server_raises_no_alert() {
        let servers = [
            server("search", McpServerStatus::Connected),
            server("tickets", McpServerStatus::Failed),
        ];
        let mut hidden = BTreeSet::new();
        let summary = |alive, hidden: &BTreeSet<String>| {
            let summary = ServersSummary::of(alive, &servers, hidden);
            (summary.failed, summary.text)
        };

        assert_eq!(summary(true, &hidden), (true, "1 failed".to_owned()));
        hidden.insert("tickets".to_owned());
        assert_eq!(summary(true, &hidden), (false, "1 connected".to_owned()));
        assert_eq!(summary(false, &hidden), (false, "not running".to_owned()));
    }

    #[test]
    fn a_program_that_neither_switches_servers_nor_signs_in_shows_their_status_as_it_is() {
        let state = codex_state(vec![summary(1, AgentStatus::Idle)]);
        let claude = state_with(vec![summary(1, AgentStatus::Idle)]);
        let agent = AgentId::new(1);
        let builds = server("builds", McpServerStatus::NeedsAuth);

        let shown = ShownStatus::of(&state, agent, &builds, Instant::now());

        assert!(!shown.reconnecting);
        assert_eq!(
            shown.label,
            format::mcp_status_label(McpServerStatus::NeedsAuth)
        );
        assert!(!can_toggle(&state, agent));
        assert!(can_toggle(&claude, agent));
    }

    /// On a Codex server that runs or is off, Reconnect would do nothing and say "Reconnected."
    #[test]
    fn a_codex_server_reconnects_only_while_it_is_down() {
        let mut codex = codex_state(vec![summary(1, AgentStatus::Idle)]);
        let claude = state_with(vec![summary(1, AgentStatus::Idle)]);
        let agent = AgentId::new(1);
        let offers = |state: &AppState, status| {
            let server = server("builds", status);
            ShownStatus::of(state, agent, &server, Instant::now()).can_reconnect
        };

        for (status, on_codex) in [
            (McpServerStatus::Connected, false),
            (McpServerStatus::Disabled, false),
            (McpServerStatus::Failed, true),
            (McpServerStatus::NeedsAuth, true),
            (McpServerStatus::Pending, true),
        ] {
            assert_eq!(offers(&codex, status), on_codex, "{status:?}");
            assert!(offers(&claude, status), "{status:?}");
        }
        mcp_reconnect::start(&mut codex, agent, "builds");
        assert!(
            offers(&codex, McpServerStatus::Connected),
            "the button spins until the reconnect ends"
        );
    }

    #[test]
    fn a_program_that_removes_no_server_shows_neither_scope_nor_removal() {
        let codex = codex_state(vec![summary(1, AgentStatus::Idle)]);
        let agent = AgentId::new(1);
        let own = server(MCP_SERVER_NAME, McpServerStatus::Connected);
        let tickets = McpServer {
            transport: Some(McpTransport::Http {
                url: "https://tickets.example.com/mcp".to_owned(),
            }),
            ..server("tickets", McpServerStatus::Connected)
        };

        let labels: Vec<&str> = detail_facts(&codex, agent, &tickets)
            .iter()
            .map(|fact| fact.label)
            .collect();

        assert_eq!(labels, ["URL"]);
        assert_eq!(removal(&codex, agent, &tickets), None);
        assert_eq!(removal(&codex, agent, &own), None);
        assert!(source(&own).is_some(), "the page still says what it is for");
    }

    #[test]
    fn a_servers_status_says_what_the_app_does_about_it() {
        let mut state = state_with(vec![summary(1, AgentStatus::Idle)]);
        let (agent, now) = (AgentId::new(1), Instant::now());
        let builds = server("builds", McpServerStatus::NeedsAuth);
        let key = (agent, builds.name.clone());
        let shown = |state: &AppState| {
            let shown = ShownStatus::of(state, agent, &builds, now);
            (shown.label, shown.reconnecting)
        };

        let to_check = shown(&state);
        state
            .ui
            .mcp_auth_checks
            .insert(key.clone(), AuthCheck::Done);
        let checked = shown(&state);
        state.ui.mcp_sign_ins.insert(key.clone(), SignIn::Starting);
        let signing_in = shown(&state);
        state.ui.mcp_reconnects.insert(key, Reconnect::Running);
        let reconnecting = shown(&state);

        assert_eq!(to_check, ("Reconnecting…", true));
        assert_eq!(checked, ("Needs sign-in", false));
        assert_eq!(signing_in, ("Signing in…", false));
        assert_eq!(reconnecting, ("Reconnecting…", true));
    }

    #[test]
    fn tool_filters_pick_by_annotation_and_use() {
        let tools = [
            tool("read_page", ToolEffect::Reads, 2),
            tool("delete_page", ToolEffect::Destroys, 0),
            tool("ping", ToolEffect::Changes, 0),
        ];
        let names = |filter| -> Vec<&str> {
            let kept = tools.iter().filter(|tool| keeps(filter, tool));
            kept.map(|tool| tool.name.as_str()).collect()
        };

        assert_eq!(names(ToolFilter::All).len(), 3);
        assert_eq!(names(ToolFilter::ReadOnly), ["read_page"]);
        assert_eq!(names(ToolFilter::Destructive), ["delete_page"]);
        assert_eq!(names(ToolFilter::Used), ["read_page"]);
    }

    #[test]
    fn two_tools_of_one_name_have_rows_of_their_own() {
        let tools = [
            tool("search", ToolEffect::Reads, 0),
            tool("search", ToolEffect::Changes, 0),
        ];

        let shown = ShownTools::of(&tools, ToolFilter::All).tools;

        let keys: BTreeSet<&str> = shown.iter().map(|row| row.key.as_str()).collect();
        assert_eq!(keys.len(), 2);
    }

    #[test]
    fn the_filter_chips_show_past_six_tools() {
        let mut tools: Vec<McpTool> = (0..6)
            .map(|index| {
                let effect = if index == 0 {
                    ToolEffect::Reads
                } else {
                    ToolEffect::Changes
                };
                tool(&format!("tool_{index}"), effect, 0)
            })
            .collect();

        let short = ShownTools::of(&tools, ToolFilter::ReadOnly);
        tools.push(tool("tool_6", ToolEffect::Changes, 0));
        let long = ShownTools::of(&tools, ToolFilter::ReadOnly);

        assert!(short.filters.is_empty());
        assert_eq!(
            (short.filter, short.tools.len()),
            (ToolFilter::All, 6),
            "without its chip, a filter chosen on another server hides no tool"
        );
        let chips: Vec<&str> = long
            .filters
            .iter()
            .map(|(_, label)| label.as_str())
            .collect();
        assert_eq!(
            chips,
            ["All 7", "Read-only 1", "Destructive 0", "Used here 0"]
        );
        assert_eq!((long.filter, long.tools.len()), (ToolFilter::ReadOnly, 1));
    }

    #[test]
    fn the_details_tab_holds_version_command_scope_and_removal() {
        let state = state_with(vec![summary(1, AgentStatus::Idle)]);
        let agent = AgentId::new(1);
        let removal = |server: &McpServer| removal(&state, agent, server).unwrap();
        let search = McpServer {
            version: Some("1.4.0".to_owned()),
            transport: Some(McpTransport::Stdio {
                command: "search-server --index ./docs".to_owned(),
            }),
            scope: Some(McpScope::User),
            ..server("search", McpServerStatus::Connected)
        };
        let facts = |server: &McpServer| -> Vec<(&'static str, String)> {
            detail_facts(&state, agent, server)
                .into_iter()
                .map(|fact| (fact.label, fact.value))
                .collect()
        };

        assert_eq!(
            facts(&search),
            [
                ("Version", "1.4.0".to_owned()),
                ("Runs", "search-server --index ./docs".to_owned()),
                ("Scope", "User".to_owned()),
            ]
        );
        assert_eq!(removal(&search), Removal::Command(McpScope::User));

        let failed = McpServer {
            status: McpServerStatus::Failed,
            ..search
        };
        assert_eq!(
            facts(&failed)[0],
            ("Runs", "search-server --index ./docs".to_owned()),
            "a version shows only while the server is connected"
        );

        let tickets = McpServer {
            transport: Some(McpTransport::Http {
                url: "https://tickets.example.com/mcp".to_owned(),
            }),
            scope: Some(McpScope::ClaudeAi),
            ..server("tickets", McpServerStatus::NeedsAuth)
        };
        assert_eq!(
            facts(&tickets),
            [
                ("URL", "https://tickets.example.com/mcp".to_owned()),
                ("Scope", "claude.ai account".to_owned()),
            ]
        );
        assert!(matches!(removal(&tickets), Removal::Refused(_)));
    }

    #[test]
    fn yetack_s_own_server_says_where_it_comes_from() {
        let state = state_with(vec![summary(1, AgentStatus::Idle)]);
        let agent = AgentId::new(1);
        let own = server(MCP_SERVER_NAME, McpServerStatus::Connected);
        let unknown = server("notes", McpServerStatus::Connected);

        assert_eq!(
            source(&own),
            Some(Source {
                word: "Yetack",
                line: YETACK_SOURCE_LINE.to_owned()
            })
        );
        assert_eq!(
            removal(&state, agent, &own),
            Some(Removal::Refused(
                "Yetack starts it with every agent. It cannot be removed here.".to_owned()
            ))
        );
        assert_eq!(source(&unknown), None);
        assert_eq!(
            detail_facts(&state, agent, &unknown),
            [Fact {
                label: "Scope",
                value: "Unknown".to_owned(),
                mono: false
            }]
        );
    }
}
