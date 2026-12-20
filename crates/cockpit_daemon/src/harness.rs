//! The harnesses the daemon runs agents in, one process per running agent. The hub asks for what
//! it needs through this module, so that no harness's wire format reaches it.

mod agent_harness;
pub(crate) mod claude;
mod harness_kind;
mod lines;
mod reports;

pub(crate) use agent_harness::{Harness, ProcessSession};
pub(crate) use harness_kind::HarnessKind;
pub(crate) use lines::{Answered, HarnessRequest, Line, Message, Received, RequestId, RequestLine};
pub(crate) use reports::{
    AppliedSettings, PlanUsageRead, PlanUsageReport, PluginsReloaded, SkillsReloaded,
};
