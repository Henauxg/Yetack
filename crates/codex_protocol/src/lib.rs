//! Codex's app-server protocol: the messages `codex app-server` reads and writes on its standard
//! input and output, one JSON object per line.
//!
//! Types and parsing only: the caller owns the process and its pipes.
//!
//! - [`ServerMessage`] is a line Codex writes. Read it with [`str::parse`].
//! - [`ClientMessage`] is a line for its stdin. [`ClientMessage::to_line`] gives the text to write.
//! - An [`Answer`] to one of the caller's requests holds raw JSON, which the caller reads as the
//!   type its request gets, such as [`ThreadAnswer`] for `thread/start`.
//!
//! ```
//! use codex_protocol::{ApprovalDecision, ClientMessage, ServerMessage, ServerRequest};
//!
//! let line = r#"{"id":7,"method":"item/fileChange/requestApproval","params":{"threadId":"t1","turnId":"u1","itemId":"i1","startedAtMs":0}}"#;
//! let ServerMessage::Request { id, request } = line.parse()? else { return Ok(()) };
//! if let ServerRequest::FileChangeApproval(_) = request {
//!     let text = ClientMessage::approval(id, ApprovalDecision::Accept).to_line()?;
//!     assert_eq!(text, "{\"id\":7,\"result\":{\"decision\":\"accept\"}}\n");
//! }
//! # Ok::<(), Box<dyn std::error::Error>>(())
//! ```
//!
//! The types cover the stable methods the daemon uses, in the version of Codex the fixtures were
//! checked against (0.171.0), and only the fields it reads. Reading is lenient:
//!
//! - unknown fields are ignored;
//! - an unknown method or kind of item gives a variant holding the raw JSON;
//! - a word from a set Codex may extend, such as a status, gives an [`OpenWord`];
//! - a missing optional field reads as `None` or empty.
//!
//! A field that is present must read as its type, or the line is a [`ParseError`]. In
//! `turn/completed`, only the ids and the status are strict: that message ends a turn, so losing
//! one would leave the agent shown as working.

mod account;
mod answer;
mod approval;
mod client_message;
mod client_request;
mod config;
mod elicitation;
mod ids;
mod mcp_server;
mod model;
mod notification;
mod open_word;
mod parse_error;
mod question;
mod rate_limits;
mod server_message;
mod server_request;
mod skill;
mod thread;
mod thread_item;
mod turn;
mod wire;

pub use account::{Account, AccountAnswer, ChatgptAccount, DeviceCodeLogin, LoginCompleted};
pub use answer::{Answer, RpcError};
pub use approval::{ApprovalDecision, CommandApproval, FileChangeApproval};
pub use client_message::ClientMessage;
pub use client_request::{
    ApprovalPolicy, ApprovalsReviewer, ClientInfo, ClientRequest, InitializeParams, LoginCancel,
    LoginStart, McpServerListParams, ModelListParams, SandboxMode, SandboxPolicy, SkillListParams,
    ThreadFork, ThreadListParams, ThreadName, ThreadOptions, ThreadRef, ThreadResume, ThreadStart,
    TurnInterrupt, TurnListParams, TurnStart, TurnSteer, UserInput,
};
pub use config::{Config, ConfigAnswer};
pub use elicitation::{Elicitation, McpToolApproval};
pub use ids::{ItemId, LoginId, PromptTag, RequestId, ThreadId, TurnId};
pub use mcp_server::{
    McpAuthStatus, McpRuntimeStatus, McpServerInfo, McpServerList, McpServerStatus, McpStartup,
    McpStartupStatus, McpTool, McpToolHints,
};
pub use model::{EffortOption, Model, ModelList, ReasoningEffort};
pub use notification::{
    ErrorNotice, ItemEvent, Notification, PlanStep, PlanStepStatus, PlanUpdate, RequestResolved,
    ThreadNamed, TokenBreakdown, TokenCounts, TokenUsage, Warning,
};
pub use open_word::OpenWord;
pub use parse_error::ParseError;
pub use question::{Question, QuestionAnswer, QuestionOption, QuestionRequest};
pub use rate_limits::{RateLimitWindow, RateLimits, RateLimitsAnswer};
pub use server_message::ServerMessage;
pub use server_request::ServerRequest;
pub use skill::{FolderSkills, Skill, SkillList};
pub use thread::{InitializeAnswer, ListedThread, Thread, ThreadAnswer, ThreadList};
pub use thread_item::{
    AgentMessage, ChangeKind, CollabCall, CollabTool, CommandAction, CommandRun, FileChange,
    FileChanges, ItemStatus, McpCall, McpCallError, McpCallResult, Reasoning, SubagentActivity,
    SubagentActivityKind, ThreadItem, UserContent, UserMessage, WebSearch, WebSearchAction,
};
pub use turn::{
    ErrorKind, PastItem, PastTurn, SteerAnswer, Turn, TurnAnswer, TurnError, TurnList, TurnStatus,
};
