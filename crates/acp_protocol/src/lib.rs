//! The Agent Client Protocol (ACP), version 1: the messages a coding agent such as
//! `opencode acp` or `gemini --acp` reads and writes on its standard input and output, one JSON
//! object per line. This crate is on the client's side.
//!
//! Types and parsing only: the caller owns the process and its pipes.
//!
//! - [`AgentMessage`] is a line the agent writes. Read it with [`str::parse`].
//! - [`ClientMessage`] is a line for its stdin. [`ClientMessage::to_line`] gives the text to write.
//! - An [`Answer`] to one of the caller's requests holds raw JSON, which the caller reads as the
//!   type its request gets, such as [`SessionAnswer`] for `session/new`.
//!
//! ```
//! use acp_protocol::{AgentMessage, AgentRequest, ClientMessage, OpenWord, OptionKind};
//!
//! let line = r#"{"jsonrpc":"2.0","id":7,"method":"session/request_permission","params":{"sessionId":"s1","toolCall":{"toolCallId":"c1"},"options":[{"optionId":"yes","name":"Allow","kind":"allow_once"}]}}"#;
//! let AgentMessage::Request { id, request } = line.parse()? else { return Ok(()) };
//! if let AgentRequest::Permission(asked) = request {
//!     let once = asked.option(OptionKind::AllowOnce).map(|option| option.id.clone());
//!     let text = ClientMessage::permission(id, once).to_line()?;
//!     assert!(text.contains(r#"{"outcome":"selected","optionId":"yes"}"#));
//! }
//! # Ok::<(), Box<dyn std::error::Error>>(())
//! ```
//!
//! The types cover the methods the daemon uses, and only the fields it reads. Many programs speak
//! the protocol, each at a version of its own, so reading is lenient:
//!
//! - unknown fields are ignored;
//! - an unknown method, update or kind of content gives a variant of its own;
//! - a word from a set the protocol may extend, such as a status, gives an [`OpenWord`];
//! - an optional field that is missing, `null` or of another shape reads as `None` or empty, and
//!   one that an update may leave as it was reads as a [`Patch`];
//! - an entry of a list that does not read is left out.
//!
//! opencode tells of its subagents in a form of its own, which is here beside the protocol's.
//!
//! What stays strict is what nothing can be done without: the ids, the options of a permission
//! request as a list, the fields of a form, and a plain text's text. Such a line is a
//! [`ParseError`].

mod agent_message;
mod agent_request;
mod answer;
mod client_message;
mod client_request;
mod compaction;
mod config_option;
mod content;
mod form;
mod ids;
mod initialize;
mod open_word;
mod opencode;
mod parse_error;
mod patch;
mod prompt_answer;
mod session_answer;
mod session_list;
mod session_update;
mod subagent;
mod tool_call;
mod wire;

pub use agent_message::{AgentMessage, AgentNotification};
pub use agent_request::{AgentRequest, OptionKind, PermissionOption, PermissionRequest};
pub use answer::{Answer, RpcError};
pub use client_message::ClientMessage;
pub use client_request::{
    ChosenValue, ClientInfo, ClientRequest, EnvVariable, InitializeParams, McpServer, ModeChoice,
    ModelChoice, OptionChoice, PromptParams, PromptPart, SessionClose, SessionListParams,
    SessionNew, SessionRef, SessionTitle, SwitchType,
};
pub use compaction::{Compaction, CompactionStatus, SummaryChunk};
pub use config_option::{
    ConfigOption, ConfigOptions, ConfigValue, ModeState, ModelState, OptionCategory, OptionValue,
    ToldMode, ToldModel,
};
pub use content::Content;
pub use form::{FieldKind, FieldOption, FieldValue, FormAnswer, FormField, FormRequest, Limits};
pub use ids::{
    CompactionId, ConfigId, FieldId, MessageId, OptionId, RequestId, SessionId, ToolCallId,
};
pub use initialize::{
    AgentCapabilities, AgentInfo, AuthMethod, InitializeAnswer, PROTOCOL_VERSION,
    PromptCapabilities, SessionCapabilities,
};
pub use open_word::OpenWord;
pub use opencode::{ChildEvent, ChildSession, ChildStatus, ChildUpdate};
pub use parse_error::ParseError;
pub use patch::Patch;
pub use prompt_answer::{PromptAnswer, StopReason, TokenCounts};
pub use session_answer::SessionAnswer;
pub use session_list::{ListedSession, SessionList};
pub use session_update::{
    Chunk, Command, Cost, PlanEntry, PlanStatus, SessionUpdate, SessionUpdated, UsageUpdate,
};
pub use subagent::{
    SessionMessage, SessionMessageChunk, SubagentActivity, SubagentCapabilities, SubagentError,
    SubagentState, SubagentStop, SubagentUpdate,
};
pub use tool_call::{Location, ToolCall, ToolCallContent, ToolCallStatus, ToolKind};
