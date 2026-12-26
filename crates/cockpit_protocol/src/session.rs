//! The messages of a connection.
//!
//! 1. The client sends `Hello`.
//! 2. The daemon answers `Welcome`, or `Refused` when the protocol versions differ.
//! 3. The client sends `Request`s; the daemon sends `Response`s and `Event`s, in any order.
//! 4. When the hello says `heartbeat`, the daemon pings the client, which answers each `Ping`
//!    with a `Pong`. The daemon drops such a client once it has sent nothing for a while.
//! 5. When the hello says `attached_output_only`, the client gets the output of the terminals it
//!    attached to, and of no other.

use std::fmt;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::agent::AgentSummary;
use crate::event::EventRecord;
use crate::harness::{HarnessInfo, MachineHarness};
use crate::ids::{AgentId, RequestId, Seq};
use crate::model_server::ModelServerStatus;
use crate::move_progress::MoveProgress;
use crate::profile::Profile;
use crate::request::Request;
use crate::response::ResponseResult;
use crate::session_search::SessionSearchProgress;
use crate::settings::Settings;
use crate::task::Task;
use crate::terminal::{DaemonId, TerminalUpdate};
use crate::usage::{PlanUsage, ProfilePlanUsage};

/// Changes whenever a message changes shape. Client and daemon speak only the same version.
pub const PROTOCOL_VERSION: u16 = 26;

/// How many characters of a commit id git shows in its short form.
const SHORT_COMMIT_CHARS: usize = 7;

/// A program's release, its Cargo version: "0.1.0". Every build between two releases carries the
/// earlier one.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct ReleaseVersion(String);

impl ReleaseVersion {
    #[must_use]
    pub fn new(raw: String) -> Self {
        Self(raw)
    }

    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for ReleaseVersion {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.0)
    }
}

/// The git commit a program was built from: its full id, as `git rev-parse HEAD` writes it. Two
/// builds of one release can come from different commits.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct BuildCommit(String);

impl BuildCommit {
    #[must_use]
    pub fn new(raw: String) -> Self {
        Self(raw)
    }

    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// The first 7 characters, as git shows a commit.
    #[must_use]
    pub fn short(&self) -> &str {
        self.0.get(..SHORT_COMMIT_CHARS).unwrap_or(&self.0)
    }
}

impl fmt::Display for BuildCommit {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.0)
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ClientMessage {
    Hello {
        protocol_version: u16,
        /// The last sequence number this client saw, from an earlier connection.
        last_seq: Option<Seq>,
        /// Whether the client answers each `Ping` with a `Pong`. The daemon pings only such a
        /// client, and drops it once it goes silent. An older client of this protocol leaves it
        /// out, which reads as no.
        #[serde(default)]
        heartbeat: bool,
        /// Whether the client gets a terminal's output only from its `terminal.attach` to its
        /// `terminal.detach`. An older client of this protocol leaves it out, which reads as no:
        /// it gets every terminal's. An older daemon ignores it, and sends every terminal's.
        #[serde(default)]
        attached_output_only: bool,
    },
    Request {
        id: RequestId,
        /// Boxed: a request is ten times the size of the other messages.
        request: Box<Request>,
    },
    /// The answer to a `Ping`.
    Pong,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ServerMessage {
    Welcome {
        protocol_version: u16,
        daemon_version: ReleaseVersion,
        /// The commit of the program that runs the daemon. `None` when its build did not know it.
        daemon_commit: Option<BuildCommit>,
        catchup: Catchup,
        /// With `Catchup::Replay`, the daemon's last event when the client joined: the replay
        /// covers the events up to it, and each live event comes after it. It equals the client's
        /// `last_seq` when nothing happened meanwhile. Absent with a snapshot, and from an older
        /// daemon of this protocol.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        replayed_through: Option<Seq>,
        /// Whether each agent's `claude` gets the daemon's MCP server, which reads the terminals
        /// the user shares with the agent. An older daemon of this protocol leaves it out, which
        /// reads as no.
        #[serde(default)]
        agent_tools: bool,
        /// Set in an agent's session, which a process under the daemon gets: the agent whose
        /// shared terminals it may read, and nothing else. An older daemon of this protocol
        /// leaves it out.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        agent_session: Option<AgentId>,
        /// The Claude command the daemon runs `claude` with, as its user wrote it. Absent when
        /// unset, and from an older daemon of this protocol, which runs `claude` alone.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        claude_command: Option<String>,
        /// The daemon user's home folder (`HOME`, `USERPROFILE` on Windows), from which the app
        /// expands a typed `~`. Absent when it is unset or relative, from an agent's session, and
        /// from an older daemon of this protocol.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        home: Option<PathBuf>,
        /// The daemon's id. The owner of a terminal on another machine names its daemon by it.
        daemon_id: DaemonId,
        /// The harnesses the daemon runs agents in, with what the app may offer for each.
        harnesses: Vec<HarnessInfo>,
    },
    /// The daemon closes the connection after it. Its shape stays the same in every protocol, so
    /// that a client of another protocol reads it.
    Refused {
        reason: String,
        /// The daemon's release and commit, so that a client can say which daemon refused it.
        /// Absent from a daemon of protocol 8 or older.
        #[serde(default)]
        daemon_version: Option<ReleaseVersion>,
        #[serde(default)]
        daemon_commit: Option<BuildCommit>,
    },
    Response {
        id: RequestId,
        result: ResponseResult,
    },
    Event(EventRecord),
    /// A terminal's output and its changes: not numbered, not logged, see [`TerminalUpdate`].
    Terminal(TerminalUpdate),
    /// How far a fork or a move on the daemon's machine is: not numbered, not logged, see
    /// [`MoveProgress`].
    MoveProgress(MoveProgress),
    /// Every scheduled task, after one was saved, removed, paused or resumed, or ran: not
    /// numbered, not logged, since a client asks `tasks.list` at each connection.
    TasksChanged {
        tasks: Vec<Task>,
    },
    /// The harnesses on the machine, as an update of one starts or ends: not numbered, not
    /// logged, since a client asks `machine.harnesses` at each connection. An app of this protocol
    /// that predates it skips it, as any message that does not decode.
    HarnessesChanged {
        harnesses: Vec<MachineHarness>,
    },
    /// Every model server, after one was saved or removed, or does something else: not numbered,
    /// not logged, since a client asks `model_servers.list` at each connection.
    ModelServersChanged {
        servers: Vec<ModelServerStatus>,
    },
    /// How far this client's search of the sessions is: not numbered, not logged, sent to that
    /// client alone. See [`SessionSearchProgress`].
    SessionSearch(SessionSearchProgress),
    /// Sent only to a client whose hello says `heartbeat`, which answers with a `Pong`.
    Ping,
}

/// How a client catches up after `Welcome`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Catchup {
    /// The daemon sends every event after the client's `last_seq`, through the welcome's
    /// `replayed_through`, then live events. The client keeps its state and applies them.
    Replay,
    /// The client replaces its state with the snapshot. Live events after `snapshot.last_seq`
    /// follow.
    Snapshot(Snapshot),
}

/// The daemon's state, without the transcripts: a client asks for those with `agent.history`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Snapshot {
    pub agents: Vec<AgentSummary>,
    /// The default profile's plan usage.
    pub plan_usage: PlanUsage,
    pub settings: Settings,
    /// `None` before the daemon's first event.
    pub last_seq: Option<Seq>,
    /// Every profile, the default one first. Empty from a daemon that predates profiles, which
    /// has the default profile alone.
    #[serde(default)]
    pub profiles: Vec<Profile>,
    /// The plan usage of each profile other than the default one, once one of its agents
    /// reported it.
    #[serde(default)]
    pub other_plan_usage: Vec<ProfilePlanUsage>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_commit_shows_short_as_git_does() {
        let full = BuildCommit::new("3f9c2e1a7b4d5c6e8f9a0b1c2d3e4f5a6b7c8d9e".to_owned());
        let shorter = BuildCommit::new("3f9c2".to_owned());

        assert_eq!(full.short(), "3f9c2e1");
        assert_eq!(shorter.short(), "3f9c2");
    }
}
