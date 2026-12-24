use std::time::SystemTime;

use serde::Deserialize;
use strum::{Display, EnumString, IntoStaticStr, VariantArray};

use crate::account::LoginCompleted;
use crate::ids::{RequestId, ThreadId, TurnId};
use crate::mcp_server::McpStartup;
use crate::open_word::OpenWord;
use crate::rate_limits::RateLimits;
use crate::thread::Thread;
use crate::thread_item::ThreadItem;
use crate::turn::{Turn, TurnError};
use crate::wire;

/// What Codex tells without waiting for an answer.
#[derive(Debug, Clone, PartialEq)]
pub enum Notification {
    ThreadStarted(Thread),
    ThreadNamed(ThreadNamed),
    TokenUsage(TokenUsage),
    TurnStarted {
        thread: ThreadId,
        turn: Turn,
    },
    TurnCompleted {
        thread: ThreadId,
        turn: Turn,
    },
    /// The agent's task list changed.
    PlanUpdated(PlanUpdate),
    ItemStarted(ItemEvent),
    ItemCompleted(ItemEvent),
    /// Codex no longer waits for the answer to one of its requests: it got it, or the turn ended.
    RequestResolved(RequestResolved),
    Error(ErrorNotice),
    Warning(Warning),
    LoginCompleted(LoginCompleted),
    /// The login changed, on this process or another. `account/read` gives the new one.
    AccountUpdated,
    RateLimitsUpdated(RateLimits),
    /// A skill's file changed. `skills/list` gives the new list.
    SkillsChanged,
    McpStartup(McpStartup),
}

/// The notifications the daemon reads, by their method.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Display, EnumString, IntoStaticStr, VariantArray)]
pub(crate) enum NotificationMethod {
    #[strum(serialize = "thread/started")]
    ThreadStarted,
    #[strum(serialize = "thread/name/updated")]
    ThreadNamed,
    #[strum(serialize = "thread/tokenUsage/updated")]
    TokenUsage,
    #[strum(serialize = "turn/started")]
    TurnStarted,
    #[strum(serialize = "turn/completed")]
    TurnCompleted,
    #[strum(serialize = "turn/plan/updated")]
    PlanUpdated,
    #[strum(serialize = "item/started")]
    ItemStarted,
    #[strum(serialize = "item/completed")]
    ItemCompleted,
    #[strum(serialize = "serverRequest/resolved")]
    RequestResolved,
    #[strum(serialize = "error")]
    Error,
    #[strum(serialize = "warning")]
    Warning,
    #[strum(serialize = "account/login/completed")]
    LoginCompleted,
    #[strum(serialize = "account/updated")]
    AccountUpdated,
    #[strum(serialize = "account/rateLimits/updated")]
    RateLimitsUpdated,
    #[strum(serialize = "skills/changed")]
    SkillsChanged,
    #[strum(serialize = "mcpServer/startupStatus/updated")]
    McpStartup,
}

impl Notification {
    /// The thread it is about, `None` for one about the whole process.
    #[must_use]
    pub fn thread(&self) -> Option<&ThreadId> {
        match self {
            Self::ThreadStarted(thread) => Some(&thread.id),
            Self::ThreadNamed(named) => Some(&named.thread_id),
            Self::TokenUsage(usage) => Some(&usage.thread_id),
            Self::TurnStarted { thread, .. } | Self::TurnCompleted { thread, .. } => Some(thread),
            Self::PlanUpdated(plan) => Some(&plan.thread_id),
            Self::ItemStarted(event) | Self::ItemCompleted(event) => Some(&event.thread_id),
            Self::RequestResolved(resolved) => Some(&resolved.thread_id),
            Self::Error(error) => Some(&error.thread_id),
            Self::Warning(warning) => warning.thread_id.as_ref(),
            Self::McpStartup(startup) => startup.thread_id.as_ref(),
            Self::LoginCompleted(_)
            | Self::AccountUpdated
            | Self::RateLimitsUpdated(_)
            | Self::SkillsChanged => None,
        }
    }

    pub(crate) fn read(
        method: NotificationMethod,
        params: serde_json::Value,
    ) -> Result<Self, serde_json::Error> {
        #[derive(Deserialize)]
        struct StartedThread {
            thread: Thread,
        }
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct TurnEvent {
            thread_id: ThreadId,
            turn: Turn,
        }
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct UpdatedLimits {
            rate_limits: RateLimits,
        }

        match method {
            NotificationMethod::ThreadStarted => StartedThread::deserialize(params)
                .map(|started| Self::ThreadStarted(started.thread)),
            NotificationMethod::ThreadNamed => {
                ThreadNamed::deserialize(params).map(Self::ThreadNamed)
            }
            NotificationMethod::TokenUsage => TokenUsage::deserialize(params).map(Self::TokenUsage),
            NotificationMethod::TurnStarted => {
                TurnEvent::deserialize(params).map(|event| Self::TurnStarted {
                    thread: event.thread_id,
                    turn: event.turn,
                })
            }
            NotificationMethod::TurnCompleted => {
                TurnEvent::deserialize(params).map(|event| Self::TurnCompleted {
                    thread: event.thread_id,
                    turn: event.turn,
                })
            }
            NotificationMethod::PlanUpdated => {
                PlanUpdate::deserialize(params).map(Self::PlanUpdated)
            }
            NotificationMethod::ItemStarted => {
                ItemEvent::deserialize(params).map(Self::ItemStarted)
            }
            NotificationMethod::ItemCompleted => {
                ItemEvent::deserialize(params).map(Self::ItemCompleted)
            }
            NotificationMethod::RequestResolved => {
                RequestResolved::deserialize(params).map(Self::RequestResolved)
            }
            NotificationMethod::Error => ErrorNotice::deserialize(params).map(Self::Error),
            NotificationMethod::Warning => Warning::deserialize(params).map(Self::Warning),
            NotificationMethod::LoginCompleted => {
                LoginCompleted::deserialize(params).map(Self::LoginCompleted)
            }
            NotificationMethod::AccountUpdated => Ok(Self::AccountUpdated),
            NotificationMethod::RateLimitsUpdated => UpdatedLimits::deserialize(params)
                .map(|updated| Self::RateLimitsUpdated(updated.rate_limits)),
            NotificationMethod::SkillsChanged => Ok(Self::SkillsChanged),
            NotificationMethod::McpStartup => McpStartup::deserialize(params).map(Self::McpStartup),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ThreadNamed {
    pub thread_id: ThreadId,
    pub thread_name: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TokenUsage {
    pub thread_id: ThreadId,
    pub turn_id: TurnId,
    #[serde(rename = "tokenUsage")]
    pub usage: TokenCounts,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TokenCounts {
    /// Of the last request to the model: what the context holds.
    pub last: TokenBreakdown,
    /// Of the whole thread.
    pub total: TokenBreakdown,
    pub model_context_window: Option<u64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TokenBreakdown {
    /// The cached ones included.
    pub input_tokens: u64,
    pub cached_input_tokens: u64,
    #[serde(default)]
    pub cache_write_input_tokens: u64,
    pub output_tokens: u64,
    pub total_tokens: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PlanUpdate {
    pub thread_id: ThreadId,
    #[serde(rename = "plan")]
    pub steps: Vec<PlanStep>,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct PlanStep {
    pub step: String,
    pub status: OpenWord<PlanStepStatus>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Display, EnumString, IntoStaticStr, VariantArray)]
#[strum(serialize_all = "camelCase")]
pub enum PlanStepStatus {
    Pending,
    InProgress,
    Completed,
}

/// An item starts or ends.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ItemEvent {
    pub thread_id: ThreadId,
    pub turn_id: TurnId,
    #[serde(
        alias = "startedAtMs",
        alias = "completedAtMs",
        deserialize_with = "wire::unix_milliseconds"
    )]
    pub at: SystemTime,
    pub item: ThreadItem,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RequestResolved {
    pub thread_id: ThreadId,
    pub request_id: RequestId,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ErrorNotice {
    pub thread_id: ThreadId,
    pub turn_id: TurnId,
    pub error: TurnError,
    /// Codex tries again by itself, so the turn goes on.
    pub will_retry: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Warning {
    /// `None` for a warning about the whole process.
    pub thread_id: Option<ThreadId>,
    pub message: String,
}
