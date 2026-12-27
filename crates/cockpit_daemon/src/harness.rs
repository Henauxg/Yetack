//! The harnesses the daemon runs agents in, one process per running agent. The hub asks for what
//! it needs through this module, so that no harness's wire format reaches it.

pub(crate) mod acp;
mod agent_harness;
pub(crate) mod claude;
pub(crate) mod codex;
mod command;
mod harness_kind;
mod helper_process;
mod kept_session;
mod lines;
mod reports;
mod window_reading;
mod wire;

pub(crate) use agent_harness::{Harness, ProcessSession};
pub(crate) use command::AgentCommand;
pub(crate) use harness_kind::HarnessKind;
pub(crate) use lines::{
    Answered, CLEAR_COMMAND, ChosenOption, HarnessRequest, HiddenPrompt, Line, Message, Outgoing,
    Received, RequestId, Requested, SubagentCall, UNHANDLED_REQUEST,
};
pub(crate) use reports::{
    AppliedSettings, PlanUsageRead, PlanUsageReport, PluginsReloaded, SkillsReloaded,
};
pub(crate) use wire::Wire;
