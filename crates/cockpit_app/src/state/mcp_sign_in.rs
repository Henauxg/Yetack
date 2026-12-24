//! A server's OAuth sign-in, from its page in the MCP block.
//!
//! 1. The app sends `agent.mcp_sign_in`. Claude Code answers with the link of the server's sign-in
//!    page. The app names the page's site, and opens it in the browser once the user goes on.
//! 2. Once the user approves, the browser goes to `http://localhost:<port>/callback?code=…`.
//!    - For an agent on this computer, Claude Code listens there and takes the code itself.
//!    - For an agent on another machine, that address points to this computer. The app listens on
//!      the port and passes the address on with `agent.mcp_sign_in_callback`. When the port is
//!      taken here, the user pastes the address from the browser instead.
//!    - When the connection to the agent's machine is away, the app keeps the address, and sends it
//!      once the machine is back.
//! 3. Claude Code then connects to the server. The app asks for the servers' status every few
//!    seconds until the server connects. While the app itself waits for the address, it asks far
//!    less often: only a sign-in made elsewhere can connect the server meanwhile.
//!
//! The sign-in stays in the profile's folder on the agent's machine. New agents of the profile
//! use it, and running ones once they reconnect.

use std::collections::{BTreeMap, BTreeSet};
use std::time::{Duration, Instant};

use cockpit_protocol::{
    AgentId, AgentParams, McpCallbackParams, McpServer, McpServerParams, McpServerStatus,
    McpSignIn, Request,
};
use url::Url;

use super::app_state::AppState;
use super::mcp_sign_in_page::SignInPage;
use super::requests::{Outgoing, Purpose};
use crate::daemon_label::DaemonPlace;
use crate::machine::MachineId;

/// How often the app asks for the servers' status while it waits for the server to connect.
const POLL_EVERY: Duration = Duration::from_secs(2);
/// As `POLL_EVERY`, while the address comes back to the app, which ends the wait itself. The answer
/// holds every tool of every server.
const SLOW_POLL_EVERY: Duration = Duration::from_secs(30);
/// How long the app waits for the user in the browser, and then for the machine that takes the
/// address.
const BROWSER_WAIT: Duration = Duration::from_secs(10 * 60);
/// How long the app offers the sign-in page before it opens. The user then starts again.
const PAGE_WAIT: Duration = Duration::from_secs(10 * 60);
/// How long the server may take to connect once Claude Code holds the token.
const CONNECT_WAIT: Duration = Duration::from_secs(30);
/// How long "Signed in" shows: the status chip says the rest.
const SIGNED_IN_SHOWS: Duration = Duration::from_secs(5);
/// The query parameter that ties the browser's address to its sign-in.
const STATE_PARAM: &str = "state";

/// Where a sign-in stands.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SignIn {
    /// Claude Code prepares the sign-in page.
    Starting,
    /// The page's address came. Nothing opens before the user has seen the site.
    ToOpen(Waiting),
    /// The browser shows the server's sign-in page.
    InBrowser(Waiting),
    /// The app passes the browser's address to Claude Code, which asks the server for the token.
    Finishing(Finishing),
    /// Claude Code holds the token and connects to the server, since `since`.
    Connecting {
        since: Instant,
        poll: Poll,
        reconnect: ReconnectBy,
    },
    /// The server connected, at `at`.
    SignedIn { at: Instant },
    /// Claude Code holds the token, but the server did not connect: its status, and its error if
    /// it gives one. `None` when the server is not listed.
    NotConnected {
        status: Option<McpServerStatus>,
        error: Option<String>,
    },
    /// The sign-in stopped, for the reason given.
    Failed(String),
}

impl SignIn {
    /// Until the server connects or the sign-in ends otherwise.
    pub fn is_running(&self) -> bool {
        !matches!(
            self,
            Self::SignedIn { .. } | Self::NotConnected { .. } | Self::Failed(_)
        )
    }
}

/// The browser's address, on its way to Claude Code.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Finishing {
    /// Kept until Claude Code answers: the connection may break on the way.
    pub callback_url: String,
    /// When the wait for the browser started: the machine has as long to come back.
    pub since: Instant,
    pub step: FinishStep,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FinishStep {
    /// The address left, and its answer has not come.
    Sent { again: bool },
    /// The address never left: it goes once the machine is connected.
    ToSend { again: bool },
    /// The connection broke after the address left. Its code works once, so the server's status
    /// says first whether Claude Code used it. `refusal` is what Claude Code answered to an address
    /// sent again.
    ToCheck { poll: Poll, refusal: Option<String> },
}

/// What came of the browser's address.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CallbackAnswer {
    /// Claude Code holds the token, and connects.
    Taken,
    Refused(String),
    /// No connection: the address did not leave.
    NotSent,
    /// The connection closed before the answer.
    Unanswered,
}

/// Who reconnects the server once Claude Code holds the token.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReconnectBy {
    /// The daemon, which answered once Claude Code tried: the next status is the outcome.
    Daemon,
    /// Claude Code, on its own and later: the app waits for a while.
    Claude,
}

/// The sign-in page, open or to open, for which the app waits for the user.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Waiting {
    pub page: SignInPage,
    pub finish: Finish,
    /// When the link came, then when the user went on to the page. It names this attempt, so a
    /// listener of an earlier one stops.
    pub since: Instant,
    /// Whether the app opened the link in the browser.
    pub opened: bool,
    pub poll: Poll,
}

/// What gets the browser's address once the user approved.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Finish {
    /// The sign-in ends in the browser, as for a claude.ai connector: no address comes back.
    Connector,
    /// Claude Code, on this computer, listens for it.
    ClaudeListens,
    /// The app listens on this computer's `port` for an agent on another machine.
    AppListens { port: u16, listener: Listener },
    /// Nothing listens: the user pastes the address, for the reason given.
    Paste { reason: String },
}

impl Finish {
    /// The browser's address comes to the app, so that no status has to end the wait.
    fn comes_to_app(&self) -> bool {
        match self {
            Self::Connector | Self::ClaudeListens => false,
            Self::AppListens { .. } | Self::Paste { .. } => true,
        }
    }

    /// How often the app asks for the servers' status until the sign-in comes back.
    fn poll_every(&self) -> Duration {
        if self.comes_to_app() {
            SLOW_POLL_EVERY
        } else {
            POLL_EVERY
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Listener {
    ToStart,
    Started,
}

/// The status requests of a sign-in: when the last one left, and whether its answer came.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Poll {
    last: Option<Instant>,
    answered: bool,
}

impl Poll {
    /// As if the status came at `now`: the next request waits its time.
    fn answered_at(now: Instant) -> Self {
        Self {
            last: Some(now),
            answered: true,
        }
    }

    fn due(&self, now: Instant, every: Duration) -> bool {
        match self.last {
            None => true,
            Some(last) => self.answered && now.saturating_duration_since(last) >= every,
        }
    }
}

/// Each agent's sign-ins, by server name.
pub type SignIns = BTreeMap<(AgentId, String), SignIn>;

/// What the app does outside the state for the sign-ins: see [`tick`].
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Effects {
    /// The links to open in the browser.
    pub open: Vec<String>,
    pub listen: Vec<Listen>,
}

/// A listener for the browser's address to start on this computer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Listen {
    pub agent: AgentId,
    pub server: String,
    pub port: u16,
    pub since: Instant,
    /// The `state` of the sign-in link, which the browser's address must carry.
    pub state: Option<String>,
}

/// The "Sign in" button: asks Claude Code for the sign-in page, unless a sign-in runs already.
pub fn start(state: &mut AppState, agent: AgentId, server: &str) -> Vec<Outgoing> {
    let key = (agent, server.to_owned());
    if state
        .ui
        .mcp_sign_ins
        .get(&key)
        .is_some_and(SignIn::is_running)
    {
        return Vec::new();
    }
    state.ui.mcp_sign_ins.insert(key, SignIn::Starting);
    vec![Outgoing {
        request: Request::AgentMcpSignIn(McpServerParams {
            agent,
            server: server.to_owned(),
        }),
        purpose: Purpose::McpSignIn {
            agent,
            server: server.to_owned(),
        },
        to: MachineId::of(agent),
    }]
}

/// "Continue on login.example.com": the page opens, and the wait for the browser starts.
pub fn go_on(state: &mut AppState, agent: AgentId, server: &str, now: Instant) {
    let Some(sign_in) = state.ui.mcp_sign_ins.get_mut(&(agent, server.to_owned())) else {
        return;
    };
    if let SignIn::ToOpen(waiting) = sign_in {
        let poll = if waiting.finish.comes_to_app() {
            Poll::answered_at(now)
        } else {
            Poll::default()
        };
        *sign_in = SignIn::InBrowser(Waiting {
            since: now,
            poll,
            ..waiting.clone()
        });
    }
}

/// Claude Code's answer to the start, or why there is none.
pub fn started(
    state: &mut AppState,
    agent: AgentId,
    server: &str,
    answer: Result<McpSignIn, String>,
    now: Instant,
) {
    // Machine 0 may be a daemon reached over SSH, whose agents run on another computer.
    let on_this_computer = state
        .machines
        .get(MachineId::of(agent))
        .is_some_and(|machine| machine.daemon.place != DaemonPlace::Ssh);
    let Some(sign_in) = state.ui.mcp_sign_ins.get_mut(&(agent, server.to_owned())) else {
        return;
    };
    if *sign_in != SignIn::Starting {
        return;
    }
    let waiting = |url: String, finish| match SignInPage::of(&url) {
        Some(page) => SignIn::ToOpen(Waiting {
            page,
            finish,
            since: now,
            opened: false,
            poll: Poll::answered_at(now),
        }),
        None => SignIn::Failed(format!("{server} gave an address that is not a web page.")),
    };
    *sign_in = match answer {
        Err(reason) => SignIn::Failed(reason),
        Ok(McpSignIn::NotNeeded) => SignIn::Connecting {
            since: now,
            poll: Poll::default(),
            reconnect: ReconnectBy::Claude,
        },
        Ok(McpSignIn::InBrowser { url }) => waiting(url, Finish::Connector),
        Ok(McpSignIn::Callback { url, port }) => {
            let finish = match port {
                _ if on_this_computer => Finish::ClaudeListens,
                Some(port) => Finish::AppListens {
                    port,
                    listener: Listener::ToStart,
                },
                None => Finish::Paste {
                    reason: "Claude Code did not say where the browser goes back.".to_owned(),
                },
            };
            waiting(url, finish)
        }
    };
}

/// Whether [`tick`] has something to do at `now`. A loop calls it often, and `tick` only when it
/// says so, as a change of the state renders the views again.
pub fn is_due(state: &AppState, now: Instant) -> bool {
    let sign_ins = &state.ui.mcp_sign_ins;
    sign_ins.iter().any(|((agent, _), sign_in)| match sign_in {
        SignIn::ToOpen(waiting) => {
            waiting.poll.due(now, SLOW_POLL_EVERY)
                || now.saturating_duration_since(waiting.since) >= PAGE_WAIT
        }
        SignIn::InBrowser(waiting) => {
            !waiting.opened
                || matches!(
                    waiting.finish,
                    Finish::AppListens {
                        listener: Listener::ToStart,
                        ..
                    }
                )
                || waiting.poll.due(now, waiting.finish.poll_every())
                || now.saturating_duration_since(waiting.since) >= BROWSER_WAIT
        }
        SignIn::Connecting { since, poll, .. } => {
            poll.due(now, POLL_EVERY) || now.saturating_duration_since(*since) >= CONNECT_WAIT
        }
        SignIn::Finishing(finishing) => {
            let due = match &finishing.step {
                FinishStep::Sent { .. } => return false,
                FinishStep::ToSend { .. } => true,
                FinishStep::ToCheck { poll, .. } => poll.due(now, POLL_EVERY),
            };
            now.saturating_duration_since(finishing.since) >= BROWSER_WAIT
                || (due && state.reaches_agent(*agent))
        }
        SignIn::Starting
        | SignIn::SignedIn { .. }
        | SignIn::NotConnected { .. }
        | SignIn::Failed(_) => false,
    })
}

/// Whether a sign-in still runs, for the loop that calls [`tick`].
pub fn any_running(state: &AppState) -> bool {
    state.ui.mcp_sign_ins.values().any(SignIn::is_running)
}

/// Moves the sign-ins on at `now`: the status requests due, the waits that ran out, and the links
/// and listeners the app has to open.
pub fn tick(state: &mut AppState, now: Instant) -> (Vec<Outgoing>, Effects) {
    let mut requests = Vec::new();
    let mut effects = Effects::default();
    state.ui.mcp_sign_ins.retain(|_, sign_in| {
        !matches!(
            sign_in,
            SignIn::ToOpen(waiting) if now.saturating_duration_since(waiting.since) >= PAGE_WAIT
        )
    });
    // Read before the loop, which borrows the sign-ins mutably.
    let mut not_connected_outcomes: BTreeMap<(AgentId, String), SignIn> = state
        .ui
        .mcp_sign_ins
        .keys()
        .map(|(agent, server)| {
            let listed = listed_server(state, *agent, server);
            ((*agent, server.clone()), not_connected(listed))
        })
        .collect();
    let agents = state.ui.mcp_sign_ins.keys().map(|(agent, _)| *agent);
    let reached: BTreeSet<AgentId> = agents.filter(|agent| state.reaches_agent(*agent)).collect();
    for ((agent, server), sign_in) in &mut state.ui.mcp_sign_ins {
        let (poll, every) = match sign_in {
            // Only a sign-in made elsewhere can connect the server meanwhile.
            SignIn::ToOpen(waiting) => (&mut waiting.poll, SLOW_POLL_EVERY),
            SignIn::InBrowser(waiting) => {
                if now.saturating_duration_since(waiting.since) >= BROWSER_WAIT {
                    *sign_in = SignIn::Failed(
                        "No sign-in came back from the browser in 10 minutes.".to_owned(),
                    );
                    continue;
                }
                if !waiting.opened {
                    waiting.opened = true;
                    effects.open.push(waiting.page.url.clone());
                }
                if let Finish::AppListens { port, listener } = &mut waiting.finish
                    && *listener == Listener::ToStart
                {
                    *listener = Listener::Started;
                    effects.listen.push(Listen {
                        agent: *agent,
                        server: server.clone(),
                        port: *port,
                        since: waiting.since,
                        state: state_of(&waiting.page.url),
                    });
                }
                let every = waiting.finish.poll_every();
                (&mut waiting.poll, every)
            }
            SignIn::Finishing(finishing) => {
                if matches!(finishing.step, FinishStep::Sent { .. }) {
                    continue;
                }
                if now.saturating_duration_since(finishing.since) >= BROWSER_WAIT {
                    *sign_in = SignIn::Failed(
                        "The connection to the machine did not come back in time.".to_owned(),
                    );
                    continue;
                }
                if !reached.contains(agent) {
                    continue;
                }
                if let FinishStep::ToSend { again } = finishing.step {
                    finishing.step = FinishStep::Sent { again };
                    let address = finishing.callback_url.clone();
                    requests.push(callback_request(*agent, server, address));
                }
                let FinishStep::ToCheck { poll, .. } = &mut finishing.step else {
                    continue;
                };
                (poll, POLL_EVERY)
            }
            SignIn::Connecting { since, .. }
                if now.saturating_duration_since(*since) >= CONNECT_WAIT =>
            {
                *sign_in = not_connected_outcomes
                    .remove(&(*agent, server.clone()))
                    .unwrap_or_else(|| not_connected(None));
                continue;
            }
            SignIn::Connecting { poll, .. } => (poll, POLL_EVERY),
            SignIn::Starting
            | SignIn::SignedIn { .. }
            | SignIn::NotConnected { .. }
            | SignIn::Failed(_) => {
                continue;
            }
        };
        if poll.due(now, every) {
            *poll = Poll {
                last: Some(now),
                answered: false,
            };
            requests.push(Outgoing {
                request: Request::AgentMcpStatus(AgentParams { agent: *agent }),
                purpose: Purpose::McpSignInStatus {
                    agent: *agent,
                    server: server.clone(),
                    details_seq: state.agents.get(agent).and_then(|entry| entry.details_seq),
                },
                to: MachineId::of(*agent),
            });
        }
    }
    (requests, effects)
}

fn not_connected(listed: Option<&McpServer>) -> SignIn {
    SignIn::NotConnected {
        status: listed.map(|listed| listed.status),
        error: listed.and_then(|listed| listed.error.clone()),
    }
}

/// The servers' status during a sign-in, or why the daemon could not give it.
pub fn polled(
    state: &mut AppState,
    agent: AgentId,
    server: &str,
    servers: Result<&[McpServer], String>,
    now: Instant,
) {
    let Some(sign_in) = state.ui.mcp_sign_ins.get_mut(&(agent, server.to_owned())) else {
        return;
    };
    let (poll, reconnect) = match sign_in {
        SignIn::Finishing(finishing) => {
            if let Some(next) = address_checked(finishing, server, servers, now) {
                *sign_in = next;
            }
            return;
        }
        SignIn::ToOpen(waiting) | SignIn::InBrowser(waiting) => (&mut waiting.poll, None),
        SignIn::Connecting {
            poll, reconnect, ..
        } => (poll, Some(*reconnect)),
        SignIn::Starting
        | SignIn::SignedIn { .. }
        | SignIn::NotConnected { .. }
        | SignIn::Failed(_) => {
            return;
        }
    };
    poll.answered = true;
    // A failed status request leaves the wait as it is: the next one may work.
    let Ok(servers) = servers else {
        return;
    };
    let listed = servers.iter().find(|listed| listed.name == server);
    let status = listed.map(|listed| listed.status);
    if status == Some(McpServerStatus::Connected) {
        *sign_in = SignIn::SignedIn { at: now };
    } else if reconnect == Some(ReconnectBy::Daemon) && status != Some(McpServerStatus::Pending) {
        *sign_in = not_connected(listed);
    }
}

/// The status that says whether Claude Code used an address whose answer was lost. Returns how the
/// sign-in goes on, `None` when it waits as it is.
fn address_checked(
    finishing: &mut Finishing,
    server: &str,
    servers: Result<&[McpServer], String>,
    now: Instant,
) -> Option<SignIn> {
    let FinishStep::ToCheck { poll, refusal } = &mut finishing.step else {
        return None;
    };
    poll.answered = true;
    // A failed status request leaves the check as it is: the next one may work.
    let servers = servers.ok()?;
    let listed = servers.iter().find(|listed| listed.name == server);
    match listed.map(|listed| listed.status) {
        Some(McpServerStatus::Connected) => Some(SignIn::SignedIn { at: now }),
        Some(McpServerStatus::Pending) => None,
        Some(McpServerStatus::NeedsAuth) => match refusal.take() {
            Some(reason) => Some(SignIn::Failed(reason)),
            None => {
                finishing.step = FinishStep::ToSend { again: true };
                None
            }
        },
        Some(McpServerStatus::Failed | McpServerStatus::Disabled) | None => {
            Some(not_connected(listed))
        }
    }
}

/// The app's listener could not take the port: the user pastes the address instead.
pub fn listen_failed(
    state: &mut AppState,
    agent: AgentId,
    server: &str,
    since: Instant,
    reason: String,
) {
    if let Some(SignIn::InBrowser(waiting)) =
        state.ui.mcp_sign_ins.get_mut(&(agent, server.to_owned()))
        && waiting.since == since
    {
        waiting.finish = Finish::Paste { reason };
    }
}

/// Whether the listener of the attempt that started at `since` still has to wait.
pub fn still_listening(state: &AppState, agent: AgentId, server: &str, since: Instant) -> bool {
    matches!(
        state.ui.mcp_sign_ins.get(&(agent, server.to_owned())),
        Some(SignIn::InBrowser(waiting))
            if waiting.since == since && matches!(waiting.finish, Finish::AppListens { .. })
    )
}

/// The browser's address reached the app's listener of the attempt that started at `since`.
pub fn received(
    state: &mut AppState,
    agent: AgentId,
    server: &str,
    since: Instant,
    callback_url: String,
) -> Vec<Outgoing> {
    if !still_listening(state, agent, server, since) {
        return Vec::new();
    }
    finish(state, agent, server, callback_url)
}

/// The address the user pasted, once [`check_pasted`] accepted it.
pub fn pasted(
    state: &mut AppState,
    agent: AgentId,
    server: &str,
    callback_url: String,
) -> Vec<Outgoing> {
    finish(state, agent, server, callback_url)
}

/// Sends the address on. Nothing for a sign-in that waits for none.
fn finish(
    state: &mut AppState,
    agent: AgentId,
    server: &str,
    callback_url: String,
) -> Vec<Outgoing> {
    let Some(sign_in) = state.ui.mcp_sign_ins.get_mut(&(agent, server.to_owned())) else {
        return Vec::new();
    };
    let since = match sign_in {
        SignIn::InBrowser(waiting) if waiting.finish != Finish::Connector => waiting.since,
        _ => return Vec::new(),
    };
    *sign_in = SignIn::Finishing(Finishing {
        callback_url: callback_url.clone(),
        since,
        step: FinishStep::Sent { again: false },
    });
    vec![callback_request(agent, server, callback_url)]
}

fn callback_request(agent: AgentId, server: &str, callback_url: String) -> Outgoing {
    Outgoing {
        request: Request::AgentMcpSignInCallback(McpCallbackParams {
            agent,
            server: server.to_owned(),
            callback_url,
        }),
        purpose: Purpose::McpSignInCallback {
            agent,
            server: server.to_owned(),
        },
        to: MachineId::of(agent),
    }
}

/// The `state` of a sign-in link or of the address the browser goes back to, if it has one.
pub fn state_of(address: &str) -> Option<String> {
    let url = Url::parse(address).ok()?;
    url.query_pairs()
        .find(|(name, _)| name == STATE_PARAM)
        .map(|(_, value)| value.into_owned())
}

/// The pasted text, trimmed, when it is an address that carries the browser's answer: an
/// authorization code, or the server's refusal.
pub fn check_pasted(text: &str) -> Result<String, &'static str> {
    let text = text.trim();
    let url = Url::parse(text).map_err(|_| "This is not a web address.")?;
    let answers = url
        .query_pairs()
        .any(|(name, _)| name == "code" || name == "error");
    if !answers {
        return Err(
            "This address has no authorization code. Copy the whole address of the page the browser went to after you approved.",
        );
    }
    Ok(text.to_owned())
}

/// Claude Code's answer to the address, or why none came. An address that did not leave goes again
/// once the machine is connected.
pub fn callback_answered(
    state: &mut AppState,
    agent: AgentId,
    server: &str,
    answer: CallbackAnswer,
    now: Instant,
) {
    let Some(sign_in) = state.ui.mcp_sign_ins.get_mut(&(agent, server.to_owned())) else {
        return;
    };
    let SignIn::Finishing(finishing) = sign_in else {
        return;
    };
    let FinishStep::Sent { again } = finishing.step else {
        return;
    };
    let to_check = |refusal| FinishStep::ToCheck {
        poll: Poll::default(),
        refusal,
    };
    match answer {
        CallbackAnswer::Taken => {
            *sign_in = SignIn::Connecting {
                since: now,
                poll: Poll::default(),
                reconnect: ReconnectBy::Daemon,
            };
        }
        // Claude Code may have used the code the first time, and refuses it now.
        CallbackAnswer::Refused(reason) if again => finishing.step = to_check(Some(reason)),
        CallbackAnswer::Refused(reason) => *sign_in = SignIn::Failed(reason),
        CallbackAnswer::NotSent => finishing.step = FinishStep::ToSend { again },
        CallbackAnswer::Unanswered => finishing.step = to_check(None),
    }
}

/// "Cancel": the app stops waiting, and its listener stops. Claude Code drops the sign-in it
/// started when the next one starts.
pub fn cancel(state: &mut AppState, agent: AgentId, server: &str) {
    state.ui.mcp_sign_ins.remove(&(agent, server.to_owned()));
}

/// What the server's page shows of its sign-in at `now`. "Signed in" leaves after a few seconds,
/// or as soon as the server's status no longer says it is connected. "Not connected" leaves once
/// the server connects, as after a reconnect.
pub fn shown(state: &AppState, agent: AgentId, server: &str, now: Instant) -> Option<SignIn> {
    let sign_in = state.ui.mcp_sign_ins.get(&(agent, server.to_owned()))?;
    let connected = listed_server(state, agent, server)
        .map(|listed| listed.status == McpServerStatus::Connected);
    match sign_in {
        SignIn::SignedIn { at }
            if now.saturating_duration_since(*at) >= SIGNED_IN_SHOWS
                || connected == Some(false) =>
        {
            None
        }
        SignIn::NotConnected { .. } if connected == Some(true) => None,
        sign_in => Some(sign_in.clone()),
    }
}

/// Leaving a server's page forgets the outcomes shown there. A sign-in still running stays.
pub fn forget_ended(state: &mut AppState, agent: AgentId) {
    state
        .ui
        .mcp_sign_ins
        .retain(|(owner, _), sign_in| *owner != agent || sign_in.is_running());
}

fn listed_server<'state>(
    state: &'state AppState,
    agent: AgentId,
    server: &str,
) -> Option<&'state McpServer> {
    state
        .agents
        .get(&agent)
        .and_then(|entry| entry.details.loaded())
        .and_then(|details| {
            details
                .mcp_servers
                .iter()
                .find(|listed| listed.name == server)
        })
}

#[cfg(test)]
mod tests {
    use cockpit_client::RequestError;
    use cockpit_protocol::{
        AgentDetails, AgentStatus, AgentSummary, ErrorBody, ErrorCode, Method, ResponseBody,
    };

    use super::*;
    use crate::daemon_label::DaemonLabel;
    use crate::state::drafts::Drafts;
    use crate::state::fixtures::{MACHINE, here, the_machine_mut};
    use crate::state::{
        AgentEntry, ConnectionState, Loadable, MachineState, apply_response, state_with, summary,
    };

    const SERVER: &str = "wiki";
    const URL: &str = "https://wiki.example/authorize?state=s1";
    const CALLBACK: &str = "http://localhost:50123/callback?code=c1&state=s1";

    fn local() -> AgentId {
        AgentId::new(1)
    }

    /// An agent on another machine.
    fn remote() -> AgentId {
        MachineId::new(1).app_agent(AgentId::new(1))
    }

    fn listed(status: McpServerStatus) -> McpServer {
        McpServer {
            name: SERVER.to_owned(),
            status,
            error: None,
            version: None,
            transport: None,
            scope: None,
            tools: Vec::new(),
        }
    }

    fn callback_answer() -> McpSignIn {
        McpSignIn::Callback {
            url: URL.to_owned(),
            port: Some(50123),
        }
    }

    /// A state whose daemon for this computer runs here.
    fn local_state() -> AppState {
        let mut state = state_with(vec![summary(1, AgentStatus::Idle)]);
        the_machine_mut(&mut state).daemon = here();
        state
    }

    /// A state whose sign-in for `agent` offers the page since `at`.
    fn to_open(agent: AgentId, at: Instant) -> AppState {
        let mut state = local_state();
        start(&mut state, agent, SERVER);
        started(&mut state, agent, SERVER, Ok(callback_answer()), at);
        state
    }

    /// A state whose sign-in for `agent` shows the page since `at`.
    fn in_browser(agent: AgentId, at: Instant) -> AppState {
        let mut state = to_open(agent, at);
        go_on(&mut state, agent, SERVER, at);
        state
    }

    fn sign_in(state: &AppState, agent: AgentId) -> Option<&SignIn> {
        state.ui.mcp_sign_ins.get(&(agent, SERVER.to_owned()))
    }

    fn callbacks(requests: &[Outgoing]) -> Vec<&str> {
        requests
            .iter()
            .filter_map(|outgoing| match &outgoing.request {
                Request::AgentMcpSignInCallback(params) => Some(params.callback_url.as_str()),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn nothing_opens_or_listens_before_the_user_goes_on_to_the_page() {
        let at = Instant::now();
        let mut state = to_open(remote(), at);

        let due = is_due(&state, at);
        let before = tick(&mut state, at);
        let offered = sign_in(&state, remote()).cloned();
        let later = at + Duration::from_secs(20);
        go_on(&mut state, remote(), SERVER, later);
        let (_, after) = tick(&mut state, later);

        assert!(!due);
        assert_eq!(before, (Vec::new(), Effects::default()));
        assert!(matches!(
            offered,
            Some(SignIn::ToOpen(Waiting { page, .. })) if page.site == "wiki.example"
        ));
        assert_eq!(after.open, [URL.to_owned()]);
        assert_eq!(after.listen.len(), 1, "{after:?}");
        assert!(still_listening(&state, remote(), SERVER, later));
    }

    #[test]
    fn an_address_that_is_no_web_page_never_opens() {
        let at = Instant::now();
        let mut state = local_state();
        let answer = McpSignIn::InBrowser {
            url: "file:///home/dev/run.desktop".to_owned(),
        };
        start(&mut state, local(), SERVER);
        started(&mut state, local(), SERVER, Ok(answer), at);

        go_on(&mut state, local(), SERVER, at);

        assert_eq!(tick(&mut state, at), (Vec::new(), Effects::default()));
        assert_eq!(
            sign_in(&state, local()),
            Some(&SignIn::Failed(
                "wiki gave an address that is not a web page.".to_owned()
            ))
        );
    }

    #[test]
    fn a_page_left_unopened_goes_back_to_the_offer() {
        let at = Instant::now();
        let mut state = to_open(local(), at);
        let end = at + PAGE_WAIT;

        let due = is_due(&state, end);
        tick(&mut state, end);

        assert!(due);
        assert_eq!(sign_in(&state, local()), None);
    }

    #[test]
    fn a_sign_in_made_elsewhere_ends_the_one_whose_page_is_not_open() {
        let at = Instant::now();
        let mut state = to_open(local(), at);
        let later = at + SLOW_POLL_EVERY;

        let (requests, _) = tick(&mut state, later);
        let connected = listed(McpServerStatus::Connected);
        polled(&mut state, local(), SERVER, Ok(&[connected]), later);

        assert!(asks_status(&requests), "{requests:?}");
        assert_eq!(
            sign_in(&state, local()),
            Some(&SignIn::SignedIn { at: later })
        );
    }

    #[test]
    fn a_remote_agents_sign_in_opens_the_page_and_listens_on_this_computer() {
        let at = Instant::now();
        let mut state = in_browser(remote(), at);

        let (requests, effects) = tick(&mut state, at);

        assert_eq!(effects.open, [URL.to_owned()]);
        assert_eq!(
            effects.listen,
            [Listen {
                agent: remote(),
                server: SERVER.to_owned(),
                port: 50123,
                since: at,
                state: Some("s1".to_owned()),
            }]
        );
        assert_eq!(requests, [], "the address ends the wait");
        assert_eq!(tick(&mut state, at), (Vec::new(), Effects::default()));
    }

    #[test]
    fn a_local_agents_sign_in_leaves_the_browsers_answer_to_claude_code() {
        let at = Instant::now();
        let mut state = in_browser(local(), at);

        let (_, effects) = tick(&mut state, at);

        assert_eq!(effects.open, [URL.to_owned()]);
        assert_eq!(effects.listen, []);
        assert!(matches!(
            sign_in(&state, local()),
            Some(SignIn::InBrowser(Waiting {
                finish: Finish::ClaudeListens,
                ..
            }))
        ));
    }

    #[test]
    fn an_agent_of_a_daemon_reached_over_ssh_gets_the_apps_listener() {
        let at = Instant::now();
        let mut state = state_with(vec![summary(1, AgentStatus::Idle)]);
        the_machine_mut(&mut state).daemon = DaemonLabel::ssh("build-box".to_owned());
        start(&mut state, local(), SERVER);
        started(&mut state, local(), SERVER, Ok(callback_answer()), at);
        go_on(&mut state, local(), SERVER, at);

        let (_, effects) = tick(&mut state, at);

        assert_eq!(effects.listen.len(), 1, "{effects:?}");
    }

    #[test]
    fn the_status_is_asked_every_few_seconds_until_the_server_connects() {
        let at = Instant::now();
        let mut state = in_browser(local(), at);
        tick(&mut state, at);
        polled(
            &mut state,
            local(),
            SERVER,
            Ok(&[listed(McpServerStatus::NeedsAuth)]),
            at,
        );

        assert!(!is_due(&state, at + Duration::from_secs(1)));
        let (requests, _) = tick(&mut state, at + POLL_EVERY);
        assert_eq!(requests.len(), 1);

        let done = at + POLL_EVERY;
        polled(
            &mut state,
            local(),
            SERVER,
            Ok(&[listed(McpServerStatus::Connected)]),
            done,
        );
        assert_eq!(
            sign_in(&state, local()),
            Some(&SignIn::SignedIn { at: done })
        );
        assert!(!any_running(&state));
    }

    /// Its answer holds every tool of every server.
    #[test]
    fn the_status_is_asked_seldom_while_the_app_waits_for_the_address() {
        let at = Instant::now();
        let asked_in_a_minute = |state: &mut AppState, agent: AgentId| {
            let mut asked = 0;
            for second in 0..60 {
                let now = at + Duration::from_secs(second);
                asked += tick(state, now).0.len();
                polled(
                    state,
                    agent,
                    SERVER,
                    Ok(&[listed(McpServerStatus::NeedsAuth)]),
                    now,
                );
            }
            asked
        };
        let mut listening = in_browser(remote(), at);
        let mut pasting = in_browser(remote(), at);
        listen_failed(&mut pasting, remote(), SERVER, at, "Port taken.".to_owned());
        let mut connector = local_state();
        let page = McpSignIn::InBrowser {
            url: URL.to_owned(),
        };
        start(&mut connector, remote(), SERVER);
        started(&mut connector, remote(), SERVER, Ok(page), at);
        go_on(&mut connector, remote(), SERVER, at);

        assert_eq!(asked_in_a_minute(&mut listening, remote()), 1);
        assert_eq!(asked_in_a_minute(&mut pasting, remote()), 1);
        assert_eq!(asked_in_a_minute(&mut connector, remote()), 30);
        let mut local_claude = in_browser(local(), at);
        assert_eq!(
            asked_in_a_minute(&mut local_claude, local()),
            30,
            "Claude Code takes the address, and says nothing of it"
        );
    }

    #[test]
    fn the_listener_passes_the_browsers_address_to_claude_code() {
        let at = Instant::now();
        let mut state = in_browser(remote(), at);
        tick(&mut state, at);

        let requests = received(&mut state, remote(), SERVER, at, CALLBACK.to_owned());

        assert_eq!(callbacks(&requests), [CALLBACK]);
        assert!(matches!(
            sign_in(&state, remote()),
            Some(SignIn::Finishing(_))
        ));
        callback_answered(&mut state, remote(), SERVER, CallbackAnswer::Taken, at);
        assert!(matches!(
            sign_in(&state, remote()),
            Some(SignIn::Connecting { .. })
        ));
    }

    #[test]
    fn the_listener_of_an_earlier_attempt_passes_nothing() {
        let earlier = Instant::now();
        let later = earlier + Duration::from_secs(3);
        let mut state = in_browser(remote(), earlier);
        cancel(&mut state, remote(), SERVER);
        start(&mut state, remote(), SERVER);
        started(&mut state, remote(), SERVER, Ok(callback_answer()), later);
        go_on(&mut state, remote(), SERVER, later);

        let requests = received(&mut state, remote(), SERVER, earlier, CALLBACK.to_owned());

        assert_eq!(callbacks(&requests), Vec::<&str>::new());
        assert!(!still_listening(&state, remote(), SERVER, earlier));
        assert!(still_listening(&state, remote(), SERVER, later));
    }

    #[test]
    fn a_taken_port_asks_for_the_address_instead() {
        let at = Instant::now();
        let mut state = in_browser(remote(), at);
        tick(&mut state, at);

        listen_failed(&mut state, remote(), SERVER, at, "Port taken.".to_owned());

        assert!(!still_listening(&state, remote(), SERVER, at));
        assert!(matches!(
            sign_in(&state, remote()),
            Some(SignIn::InBrowser(Waiting {
                finish: Finish::Paste { reason },
                ..
            })) if reason == "Port taken."
        ));
        let requests = pasted(&mut state, remote(), SERVER, CALLBACK.to_owned());
        assert_eq!(callbacks(&requests), [CALLBACK]);
    }

    #[test]
    fn the_state_reads_from_a_link_or_an_address() {
        assert_eq!(
            state_of("https://wiki.example/authorize?scope=a&state=s%2F1"),
            Some("s/1".to_owned())
        );
        assert_eq!(state_of("http://localhost:50123/callback?code=c1"), None);
    }

    #[test]
    fn only_an_address_with_the_browsers_answer_can_be_pasted() {
        assert_eq!(
            check_pasted(&format!("  {CALLBACK}\n")),
            Ok(CALLBACK.to_owned())
        );
        assert!(check_pasted("http://localhost:50123/callback?error=access_denied").is_ok());
        assert!(check_pasted("http://localhost:50123/callback?state=s1").is_err());
        assert!(check_pasted("code=c1").is_err());
    }

    #[test]
    fn claude_codes_refusal_of_the_address_ends_the_sign_in() {
        let at = Instant::now();
        let mut state = in_browser(local(), at);
        pasted(&mut state, local(), SERVER, CALLBACK.to_owned());

        callback_answered(
            &mut state,
            local(),
            SERVER,
            CallbackAnswer::Refused("OAuth state mismatch.".to_owned()),
            at,
        );

        assert_eq!(
            sign_in(&state, local()),
            Some(&SignIn::Failed("OAuth state mismatch.".to_owned()))
        );
    }

    /// The browser came back while the link to the agent's machine may be down.
    fn finishing(at: Instant) -> AppState {
        let mut state = local_state();
        let server = MachineState::new(DaemonLabel::ssh("devbox".to_owned()));
        state.machines.insert(MachineId::of(remote()), server);
        let entry = AgentEntry::new(AgentSummary {
            id: remote(),
            ..summary(1, AgentStatus::Idle)
        });
        state.agents.insert(remote(), entry);
        start(&mut state, remote(), SERVER);
        started(&mut state, remote(), SERVER, Ok(callback_answer()), at);
        go_on(&mut state, remote(), SERVER, at);
        tick(&mut state, at);
        received(&mut state, remote(), SERVER, at, CALLBACK.to_owned());
        state
    }

    fn connect(state: &mut AppState, connection: ConnectionState) {
        let known = state.machines.get_mut(MachineId::of(remote())).unwrap();
        known.connection = connection;
    }

    fn answer_callback(state: &mut AppState, result: Result<ResponseBody, RequestError>) {
        apply_response(
            state,
            &mut Drafts::default(),
            Method::AgentMcpSignInCallback,
            Purpose::McpSignInCallback {
                agent: remote(),
                server: SERVER.to_owned(),
            },
            result,
            MachineId::of(remote()),
        );
    }

    fn asks_status(requests: &[Outgoing]) -> bool {
        matches!(
            requests,
            [Outgoing {
                request: Request::AgentMcpStatus(_),
                ..
            }]
        )
    }

    #[test]
    fn an_address_that_did_not_leave_goes_once_the_machine_is_back() {
        let at = Instant::now();
        let mut state = finishing(at);

        answer_callback(&mut state, Err(RequestError::NotConnected));
        let away = (is_due(&state, at), tick(&mut state, at));
        connect(&mut state, ConnectionState::Connected);
        let due = is_due(&state, at);
        let (back, _) = tick(&mut state, at);

        assert_eq!(away, (false, (Vec::new(), Effects::default())));
        assert!(due);
        assert_eq!(callbacks(&back), [CALLBACK]);
        assert_eq!(tick(&mut state, at).0, [], "it goes once");
        answer_callback(&mut state, Ok(ResponseBody::Done));
        assert!(matches!(
            sign_in(&state, remote()),
            Some(SignIn::Connecting { .. })
        ));
    }

    #[test]
    fn an_address_whose_answer_is_lost_goes_again_only_if_claude_code_did_not_use_it() {
        let at = Instant::now();
        let status_after = |status| {
            let mut state = finishing(at);
            answer_callback(&mut state, Err(RequestError::Disconnected));
            connect(&mut state, ConnectionState::Connected);
            let (first, _) = tick(&mut state, at);
            assert!(asks_status(&first), "the code works once: {first:?}");
            polled(&mut state, remote(), SERVER, Ok(&[listed(status)]), at);
            let (next, _) = tick(&mut state, at + POLL_EVERY);
            (state, next)
        };

        let (used, _) = status_after(McpServerStatus::Connected);
        let (_, reconnecting) = status_after(McpServerStatus::Pending);
        let (failed, _) = status_after(McpServerStatus::Failed);
        let (mut unused, again) = status_after(McpServerStatus::NeedsAuth);

        assert_eq!(sign_in(&used, remote()), Some(&SignIn::SignedIn { at }));
        assert!(asks_status(&reconnecting));
        assert!(matches!(
            sign_in(&failed, remote()),
            Some(SignIn::NotConnected { .. })
        ));
        assert_eq!(callbacks(&again), [CALLBACK]);
        // The first one was on its way after all.
        let refusal = ErrorBody::new(ErrorCode::Internal, "No sign-in runs.".to_owned());
        answer_callback(&mut unused, Err(RequestError::Failed(refusal)));
        let (check, _) = tick(&mut unused, at + 2 * POLL_EVERY);
        assert!(asks_status(&check));
        let mut refused = unused.clone();
        let (connected, needs_auth) = (
            listed(McpServerStatus::Connected),
            listed(McpServerStatus::NeedsAuth),
        );
        polled(&mut unused, remote(), SERVER, Ok(&[connected]), at);
        polled(&mut refused, remote(), SERVER, Ok(&[needs_auth]), at);
        assert_eq!(sign_in(&unused, remote()), Some(&SignIn::SignedIn { at }));
        assert_eq!(
            sign_in(&refused, remote()),
            Some(&SignIn::Failed("No sign-in runs.".to_owned()))
        );
    }

    #[test]
    fn a_machine_that_stays_away_ends_the_sign_in_after_the_browsers_wait() {
        let at = Instant::now();
        let mut state = finishing(at);
        answer_callback(&mut state, Err(RequestError::NotConnected));

        let before = is_due(&state, at + BROWSER_WAIT / 2);
        assert!(is_due(&state, at + BROWSER_WAIT));
        tick(&mut state, at + BROWSER_WAIT);

        assert!(!before);
        assert!(matches!(sign_in(&state, remote()), Some(SignIn::Failed(_))));
    }

    #[test]
    fn the_wait_for_the_browser_runs_out() {
        let at = Instant::now();
        let mut state = in_browser(local(), at);
        tick(&mut state, at);

        assert!(is_due(&state, at + BROWSER_WAIT));
        tick(&mut state, at + BROWSER_WAIT);

        assert!(matches!(sign_in(&state, local()), Some(SignIn::Failed(_))));
    }

    #[test]
    fn a_server_that_does_not_connect_after_the_sign_in_says_its_status() {
        let at = Instant::now();
        let mut state = state_with(vec![summary(1, AgentStatus::Idle)]);
        start(&mut state, local(), SERVER);
        started(&mut state, local(), SERVER, Ok(McpSignIn::NotNeeded), at);
        tick(&mut state, at);
        polled(
            &mut state,
            local(),
            SERVER,
            Ok(&[listed(McpServerStatus::Pending)]),
            at,
        );

        tick(&mut state, at + CONNECT_WAIT);

        assert_eq!(
            sign_in(&state, local()),
            Some(&SignIn::NotConnected {
                status: None,
                error: None,
            })
        );
    }

    #[test]
    fn the_status_after_the_daemons_reconnect_is_the_outcome() {
        let at = Instant::now();
        let mut state = in_browser(remote(), at);
        received(&mut state, remote(), SERVER, at, CALLBACK.to_owned());
        callback_answered(&mut state, remote(), SERVER, CallbackAnswer::Taken, at);
        tick(&mut state, at);

        polled(
            &mut state,
            remote(),
            SERVER,
            Ok(&[listed(McpServerStatus::NeedsAuth)]),
            at,
        );

        assert_eq!(
            sign_in(&state, remote()),
            Some(&SignIn::NotConnected {
                status: Some(McpServerStatus::NeedsAuth),
                error: None,
            })
        );
        assert!(!any_running(&state));
    }

    #[test]
    fn claude_codes_own_reconnect_gets_time_to_finish() {
        let at = Instant::now();
        let mut state = local_state();
        start(&mut state, local(), SERVER);
        started(&mut state, local(), SERVER, Ok(McpSignIn::NotNeeded), at);
        tick(&mut state, at);

        polled(
            &mut state,
            local(),
            SERVER,
            Ok(&[listed(McpServerStatus::NeedsAuth)]),
            at,
        );

        assert!(matches!(
            sign_in(&state, local()),
            Some(SignIn::Connecting { .. })
        ));
    }

    #[test]
    fn not_connected_leaves_once_the_server_connects() {
        let mut state = local_state();
        state.ui.mcp_sign_ins.insert(
            (local(), SERVER.to_owned()),
            SignIn::NotConnected {
                status: Some(McpServerStatus::NeedsAuth),
                error: None,
            },
        );
        let set = |state: &mut AppState, status| {
            let details = AgentDetails {
                mcp_servers: vec![listed(status)],
                ..AgentDetails::default()
            };
            if let Some(entry) = state.agents.get_mut(&local()) {
                entry.details = Loadable::Loaded(details);
            }
        };

        set(&mut state, McpServerStatus::NeedsAuth);
        assert!(shown(&state, local(), SERVER, Instant::now()).is_some());
        set(&mut state, McpServerStatus::Connected);
        assert_eq!(shown(&state, local(), SERVER, Instant::now()), None);
    }

    #[test]
    fn an_older_daemon_asks_for_an_update() {
        let mut state = state_with(vec![summary(1, AgentStatus::Idle)]);
        start(&mut state, local(), SERVER);
        let message = Method::unknown_message(Method::AgentMcpSignIn.as_str());

        apply_response(
            &mut state,
            &mut Drafts::default(),
            Method::AgentMcpSignIn,
            Purpose::McpSignIn {
                agent: local(),
                server: SERVER.to_owned(),
            },
            Err(RequestError::Failed(ErrorBody::new(
                ErrorCode::InvalidRequest,
                message,
            ))),
            MACHINE,
        );

        assert!(matches!(
            sign_in(&state, local()),
            Some(SignIn::Failed(reason)) if reason.contains("update it")
        ));
        let answered = Ok(ResponseBody::McpSignIn(McpSignIn::NotNeeded));
        apply_response(
            &mut state,
            &mut Drafts::default(),
            Method::AgentMcpSignIn,
            Purpose::McpSignIn {
                agent: local(),
                server: SERVER.to_owned(),
            },
            answered,
            MACHINE,
        );
        assert!(matches!(sign_in(&state, local()), Some(SignIn::Failed(_))));
    }
}
