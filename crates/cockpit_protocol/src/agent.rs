//! What the sidebar and the center header show about an agent.

use std::fmt;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};
use strum::VariantArray;

use crate::harness::HarnessKind;
use crate::ids::{AgentId, ProfileId, SessionId, TaskId};
use crate::model_server::ModelWait;
use crate::position::Position;
use crate::repository::Repository;
use crate::stored_bool::{FromStoredBool, enum_or_stored_bool};
use crate::time::Timestamp;
use crate::usage::CostUsd;

/// Derived by the daemon, never by the app.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, VariantArray)]
#[serde(rename_all = "snake_case")]
pub enum AgentStatus {
    /// From a prompt until the turn ends.
    Working,
    /// An approval, a question or a plan waits for an answer, or the agent's profile needs a
    /// sign-in.
    NeedsYou,
    /// The turn ended and nothing waits.
    Idle,
    /// The `claude` process ended.
    Exited,
}

/// Claude Code's permission modes, under Claude Code's own names.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize, VariantArray,
)]
#[serde(rename_all = "camelCase")]
pub enum PermissionMode {
    #[default]
    Default,
    AcceptEdits,
    Plan,
    Auto,
    DontAsk,
    BypassPermissions,
}

#[derive(
    Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize, VariantArray,
)]
#[serde(rename_all = "snake_case")]
pub enum Effort {
    Low,
    Medium,
    High,
    Xhigh,
    Max,
    /// Codex only.
    Ultra,
    /// Codex only.
    Persistent,
}

/// The task list's progress, shown as "3/5".
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct TaskProgress {
    pub done: u16,
    pub total: u16,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AgentSummary {
    pub id: AgentId,
    pub title: String,
    /// The agent's working folder, on the daemon's machine.
    pub folder: PathBuf,
    pub status: AgentStatus,
    /// What the agent does now, in one line, such as "Running cargo test".
    pub activity: Option<String>,
    /// Approvals, questions and plans waiting for an answer.
    pub pending_count: u16,
    /// `None` until Claude Code reports the model it uses.
    pub model: Option<String>,
    /// The effort the agent runs at: the one it was given, or else the one Claude Code applies by
    /// itself, from its settings or the model's default. `None` while unknown.
    pub effort: Option<Effort>,
    /// Where `effort` comes from. `Chosen` when missing, so a summary saved without it still
    /// loads. Event logs of older daemons hold `effort_is_default`, a `bool`, in its place.
    #[serde(
        default,
        alias = "effort_is_default",
        deserialize_with = "enum_or_stored_bool"
    )]
    pub effort_source: EffortSource,
    pub mode: PermissionMode,
    /// `None` when the agent has no task list.
    pub task_progress: Option<TaskProgress>,
    /// The share of the context window in use, from 0 to 100.
    pub context_percent: Option<u8>,
    /// When the prompt cache expires if the agent stays idle.
    pub cache_expires_at: Option<Timestamp>,
    pub turns: u32,
    /// The total cost so far at API prices, which a subscription does not pay.
    pub cost: CostUsd,
    pub started_at: Timestamp,
    /// When the agent last did something: it started, a prompt went to it, it began to wait for
    /// you, a turn ended, or its process ended. `None` from a daemon that predates it.
    #[serde(default)]
    pub last_activity_at: Option<Timestamp>,
    /// Set once the working agent wrote nothing for a few seconds: when `claude` last wrote a
    /// line, its progress while Claude thinks included, or the turn started, or an answer went to
    /// it. The next line clears it. The chat says how long the agent has been quiet. `None` while
    /// it writes, between turns, and from a daemon that predates it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub quiet_since: Option<Timestamp>,
    /// When the running turn started. `None` between turns, and from a daemon that predates it.
    #[serde(default)]
    pub turn_started_at: Option<Timestamp>,
    /// `None` until Claude Code reports its session.
    pub session: Option<SessionId>,
    /// Whether `session` is the agent's own, or the one a fork copies until its `claude` reports
    /// its own. `Own` when missing, as from a daemon that predates forks being told apart.
    #[serde(default)]
    pub session_use: SessionUse,
    /// Where the agent shows in the list. An event logged before positions existed reads 0.
    #[serde(default)]
    pub position: Position,
    /// The profile the agent's `claude` runs with. The default profile when missing, as for an
    /// agent from a daemon that predates profiles.
    #[serde(default, alias = "account")]
    pub profile: ProfileId,
    /// The program the agent runs in, its profile's. Claude Code when missing, as in the event
    /// logs of a daemon that predates harnesses.
    #[serde(default)]
    pub harness: HarnessKind,
    /// `NotWaiting` when missing, so a summary saved without it still loads. Event logs of older
    /// daemons hold `waits_for_sign_in`, a `bool`, in its place.
    #[serde(
        default,
        alias = "waits_for_sign_in",
        deserialize_with = "enum_or_stored_bool"
    )]
    pub sign_in_wait: SignInWait,
    /// The background tasks that still run, subagents and commands, which can outlive the turn
    /// that started them. 0 when missing, as from a daemon that predates it.
    #[serde(default)]
    pub background_running: u16,
    /// `Unmarked` when missing, as from a daemon that predates marks.
    #[serde(default)]
    pub mark: Mark,
    /// The git repository the agent's folder belongs to, by its `origin` remote, as
    /// [`Repository::from_remote`] writes it. `None` outside git, for
    /// a repository without a remote, and from a daemon that predates it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub repository: Option<Repository>,
    /// The version of its harness that the agent's process last reported. `None` until it reports
    /// one, and from a daemon that predates it. `claude_code_version` in an older daemon's logs.
    #[serde(
        default,
        alias = "claude_code_version",
        skip_serializing_if = "Option::is_none"
    )]
    pub harness_version: Option<HarnessVersion>,
    /// Whether the agent's program can fork a conversation, as it said when it last opened one.
    /// Kept while the agent is stopped. `None` while the program has not said, from a daemon that
    /// predates it, and for a Claude Code or a Codex agent, whose harness always can: a client
    /// then offers the fork, and the daemon refuses one that cannot be made.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fork_support: Option<ForkSupport>,
    /// When the agent's program started, until it answers. It can take minutes, and what the user
    /// sends waits meanwhile. `None` once it answered, while none runs, for a Claude Code agent,
    /// and from a daemon that predates it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub starting_since: Option<Timestamp>,
    /// What the messages wait for, in a profile with a model server.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model_wait: Option<ModelWait>,
    /// When the soonest of the agent's scheduled prompts goes, for the sidebar, which has no
    /// details of the agents it does not show. `None` without one, and from a daemon that predates
    /// them.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next_scheduled_at: Option<Timestamp>,
    /// The scheduled task whose run started the agent. `None` for another agent, and from a
    /// daemon that predates tasks.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub task: Option<TaskId>,
}

impl AgentSummary {
    /// Whether a restart of the agent's process would cut nothing short: it is idle, with no
    /// background task. The daemon also refuses an agent that starts or moves, or that may hold a
    /// scheduled job.
    #[must_use]
    pub fn can_restart(&self) -> bool {
        self.status == AgentStatus::Idle && self.background_running == 0
    }
}

/// A harness's version as its program reports it, such as "2.1.319" for Claude Code.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct HarnessVersion(String);

impl HarnessVersion {
    #[must_use]
    pub fn new(raw: String) -> Self {
        Self(raw)
    }

    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for HarnessVersion {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.0)
    }
}

/// Whether an agent's program can fork a conversation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, VariantArray)]
#[serde(rename_all = "snake_case")]
pub enum ForkSupport {
    Supported,
    /// The daemon refuses `agent.fork`.
    Unsupported,
}

/// Where an agent's effort comes from.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize, VariantArray,
)]
#[serde(rename_all = "snake_case")]
pub enum EffortSource {
    /// A client gave it, at the start or with `agent.set_effort`.
    #[default]
    Chosen,
    /// The harness applies it by itself, from its settings or the model's default. An agent in
    /// another folder or on another model may not get it: a client that starts a new agent like
    /// this one leaves its effort out.
    /// `claude_code_default` in an older daemon's logs.
    #[serde(alias = "claude_code_default")]
    HarnessDefault,
}

impl FromStoredBool for EffortSource {
    fn from_stored_bool(is_default: bool) -> Self {
        if is_default {
            Self::HarnessDefault
        } else {
            Self::Chosen
        }
    }
}

/// Whether an agent waits for its profile to sign in.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize, VariantArray,
)]
#[serde(rename_all = "snake_case")]
pub enum SignInWait {
    #[default]
    NotWaiting,
    /// The last turn found no valid login for the profile, and the agent waits for you until you
    /// send a message or the profile signs in.
    Waiting,
}

impl FromStoredBool for SignInWait {
    fn from_stored_bool(waits: bool) -> Self {
        if waits {
            Self::Waiting
        } else {
            Self::NotWaiting
        }
    }
}

/// What an agent does with the session its summary names.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize, VariantArray,
)]
#[serde(rename_all = "snake_case")]
pub enum SessionUse {
    /// The session is the agent's: it carries on with it.
    #[default]
    Own,
    /// The agent is a fork that has not started its own session yet: its `claude` starts a new
    /// session from a copy of this one. Another agent may hold this session.
    Fork,
}

/// A reminder you put on an agent.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize, VariantArray,
)]
#[serde(rename_all = "snake_case")]
pub enum Mark {
    #[default]
    Unmarked,
    /// Stays until you clear it or send the agent a prompt.
    ToHandle,
    /// Stays until you clear it.
    ToHandleKept,
}

impl Mark {
    /// Whether the agent is marked to handle, of either kind.
    #[must_use]
    pub fn is_to_handle(self) -> bool {
        self != Self::Unmarked
    }

    /// The mark once the agent gets a prompt.
    #[must_use]
    pub fn after_prompt(self) -> Self {
        match self {
            Self::ToHandle => Self::Unmarked,
            Self::Unmarked | Self::ToHandleKept => self,
        }
    }
}
