//! What a harness reports of a profile's plan usage and of the answers to the daemon's requests.

use claude_protocol::{RateLimitInfo, UsageLimits};
use cockpit_protocol::{CommandChanges, Effort, PlanUsage, Timestamp};
use codex_protocol::RateLimits;

use crate::harness::{claude, codex};

/// What a harness said of the plan usage of an agent's profile.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum PlanUsageReport {
    Claude(RateLimitInfo),
    Codex(RateLimits),
}

impl PlanUsageReport {
    /// Applies the report to the profile's `usage`. True when the usage changed.
    pub(crate) fn apply(&self, usage: &mut PlanUsage, now: Timestamp) -> bool {
        match self {
            Self::Claude(info) => claude::plan_usage::apply(usage, info, now),
            Self::Codex(limits) => codex::plan_usage::apply(usage, limits, now),
        }
    }
}

/// What a harness read of a profile's plan usage when asked for it.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum PlanUsageRead {
    Claude(UsageLimits),
    Codex(RateLimits),
}

impl PlanUsageRead {
    /// Applies the read to the profile's `usage`: each window it gives was updated at `now`.
    pub(crate) fn apply(&self, usage: &mut PlanUsage, now: Timestamp) {
        match self {
            Self::Claude(limits) => claude::plan_usage::apply_read(usage, limits, now),
            Self::Codex(limits) => codex::plan_usage::apply_read(usage, limits, now),
        }
    }
}

/// What the answer to a skills reload says, applied to the agent's view.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct SkillsReloaded {
    pub(crate) skills: u32,
    pub(crate) changes: CommandChanges,
}

/// What the answer to a plugins reload says, applied to the agent's view.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct PluginsReloaded {
    pub(crate) plugins: u32,
    pub(crate) errors: u32,
    pub(crate) changes: CommandChanges,
}

/// The model and the effort a harness applies to an agent.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct AppliedSettings {
    pub(crate) model: Option<String>,
    pub(crate) effort: Option<Effort>,
}

#[cfg(test)]
impl PlanUsageReport {
    /// The report of a `rate_limit_event` line of Claude Code's.
    pub(crate) fn claude(line: &str) -> Self {
        use claude_protocol::OutputLine;

        let Ok(OutputLine::RateLimitEvent(event)) = line.parse() else {
            panic!("not a rate limit event: {line}");
        };
        Self::Claude(event.rate_limit_info)
    }
}
