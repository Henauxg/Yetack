//! Claude Code, run in its JSON mode: its command line, its control requests, and the conversion
//! between its lines and the cockpit's model.

pub(crate) mod answers;
mod control;
pub(crate) mod details;
pub(crate) mod install;
mod launch;
pub(crate) mod notices;
mod past_transcript;
pub(crate) mod plan_usage;
pub(crate) mod prompts;
mod reader;
pub(crate) mod tools;
pub(crate) mod wire;
pub(crate) mod words;

pub(crate) use control::{
    control_request, read_applied_settings, read_context, read_holds_no_prompt, read_mcp_sign_in,
    read_mcp_status, read_opened, read_plan_usage, read_plugins_reload, read_skills_reload,
};
pub(crate) use launch::{ClaudeCommand, InterruptedTurn, UserSetup, spawn};
pub(crate) use past_transcript::PastTranscript;
pub(crate) use reader::Reader;
