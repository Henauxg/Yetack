//! The error answers the hub gives.

use cockpit_protocol::{AgentId, Effort, ErrorBody, ErrorCode, PermissionMode};

use crate::harness::HarnessKind;
use crate::process::ControlFailure;

pub(super) fn agent_not_found(agent: AgentId) -> ErrorBody {
    ErrorBody::new(ErrorCode::NotFound, format!("no agent {}", agent.get()))
}

pub(super) fn agent_exited(agent: AgentId) -> ErrorBody {
    ErrorBody::new(
        ErrorCode::AgentExited,
        format!("agent {} is not running", agent.get()),
    )
}

pub(super) fn agent_running(agent: AgentId) -> ErrorBody {
    ErrorBody::new(
        ErrorCode::AgentRunning,
        format!("agent {} is running: stop it first", agent.get()),
    )
}

/// The agent works, which a change of working folder would cut short.
pub(super) fn agent_working(agent: AgentId) -> ErrorBody {
    ErrorBody::new(
        ErrorCode::AgentRunning,
        format!(
            "agent {} is working: wait for the turn to end, or stop it",
            agent.get()
        ),
    )
}

/// The agent's process ends before it moves, and takes no more input.
pub(super) fn agent_moving(agent: AgentId) -> ErrorBody {
    ErrorBody::new(
        ErrorCode::AgentRunning,
        format!("agent {} moves: wait for the move to end", agent.get()),
    )
}

/// The agent's `claude` ends, and starts again in a moment.
pub(super) fn agent_restarting(agent: AgentId) -> ErrorBody {
    ErrorBody::new(
        ErrorCode::AgentRunning,
        format!("agent {} restarts: try again in a moment", agent.get()),
    )
}

/// The agent has no session yet: its program makes one with the first prompt.
pub(super) fn no_session(agent: AgentId) -> ErrorBody {
    invalid(format!("agent {} has no session yet", agent.get()))
}

/// Codex has every level of the protocol. Claude Code lacks one, and an ACP agent has none.
pub(super) fn no_effort(harness: HarnessKind, effort: Effort) -> ErrorBody {
    let name = harness.name();
    invalid(format!("{name} has no effort level {effort:?}"))
}

pub(super) fn no_mode(harness: HarnessKind, mode: PermissionMode) -> ErrorBody {
    let name = harness.name();
    invalid(format!("{name} has no permission mode {mode:?}"))
}

pub(super) fn invalid(message: String) -> ErrorBody {
    ErrorBody::new(ErrorCode::InvalidRequest, message)
}

pub(super) fn unsupported(message: String) -> ErrorBody {
    ErrorBody::new(ErrorCode::Unsupported, message)
}

pub(super) fn internal(message: String) -> ErrorBody {
    ErrorBody::new(ErrorCode::Internal, message)
}

/// The answer of a request whose task finished after the hub stopped.
pub(super) fn stopping() -> ErrorBody {
    internal("the daemon is stopping".to_owned())
}

pub(super) fn control_failed(
    agent: AgentId,
    harness: HarnessKind,
    failure: ControlFailure,
) -> ErrorBody {
    match failure {
        ControlFailure::Refused(message) => ErrorBody::new(ErrorCode::HarnessFailed, message),
        ControlFailure::TimedOut => ErrorBody::new(
            ErrorCode::Timeout,
            format!(
                "agent {}'s {} did not answer in time",
                agent.get(),
                harness.program()
            ),
        ),
        ControlFailure::Exited => agent_exited(agent),
    }
}

pub(super) use crate::error_chain::chain;
