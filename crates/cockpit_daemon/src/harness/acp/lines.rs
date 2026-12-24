//! What the hub, the reader and the protocol's state pass each other about one process.

use std::path::PathBuf;

use acp_protocol::{
    FormAnswer, FormRequest, McpServer, OpenWord, OptionId, PermissionRequest, PromptAnswer,
    RequestId, SessionId, SessionUpdated, StopReason,
};
use cockpit_protocol::{AgentOption, ForkSupport};
use serde::{Deserialize, Serialize};

use crate::harness::ChosenOption;
use crate::harness::acp::prompts::AcpPrompt;
use crate::harness::acp::subagents::ToldSubagent;

/// A line for the agent, before the protocol's state gives it its session.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum AcpLine {
    Prompt(AcpPrompt),
    Rename(String),
    /// The answer to a permission request: an option, or none.
    Permission {
        id: RequestId,
        option: Option<OptionId>,
    },
    /// The answer to a form.
    Form {
        id: RequestId,
        answer: FormAnswer,
    },
}

/// What the reader gets from the agent.
#[derive(Debug, PartialEq)]
pub(crate) enum AcpMessage {
    Updated(SessionUpdated),
    Subagent(ToldSubagent),
    /// A part of the conversation the agent had before it took the session up.
    Repeated(SessionUpdated),
    /// The program's settings, all of them, after a change.
    Options(Vec<AgentOption>),
    Permission {
        id: RequestId,
        asked: PermissionRequest,
    },
    Form {
        id: RequestId,
        asked: FormRequest,
    },
    /// The agent took a permission request or a form back.
    Withdrawn(RequestId),
    /// The agent goes on in a new session, after a `/clear`.
    Cleared {
        session: SessionId,
        options: Vec<AgentOption>,
        /// What the user should know of the new session.
        notices: Vec<String>,
        /// The prompt that waited and starts the next turn.
        next: Option<String>,
    },
    TurnEnded {
        end: TurnEnd,
        /// The prompt that waited and starts the next turn.
        next: Option<String>,
        /// The prompts a stop dropped.
        dropped: Vec<String>,
    },
}

#[derive(Debug, PartialEq)]
pub(crate) enum TurnEnd {
    Answered(PromptAnswer),
    Stopped,
    SignedOut(String),
    Failed(String),
}

impl TurnEnd {
    /// Whether the agent ended the turn by itself, with nothing wrong. What it still asks then is
    /// for work it left running.
    pub(crate) fn is_complete(&self) -> bool {
        let Self::Answered(answer) = self else {
            return false;
        };
        matches!(
            answer.stop_reason,
            Some(OpenWord::Known(StopReason::EndTurn) | OpenWord::Unknown(_)) | None
        )
    }
}

/// The session a process opens.
#[derive(Debug, Clone, PartialEq, Default)]
pub(crate) struct Opening {
    /// The session to take up, `None` for a new one.
    pub(crate) session: Option<SessionId>,
    /// The transcript lacks the session's conversation, which the program is to repeat.
    pub(crate) shows_past: bool,
    pub(crate) folder: PathBuf,
    pub(crate) mcp_servers: Vec<McpServer>,
    /// `None` leaves it to the agent.
    pub(crate) model: Option<String>,
    /// What the user chose of the program's other settings, in that order.
    pub(crate) options: Vec<ChosenOption>,
    /// The title the user gave the agent, for a program that takes one.
    pub(crate) title: Option<String>,
    /// How to sign in, for an agent that asks for it.
    pub(crate) sign_in: String,
}

/// The body of the answer to [`HarnessRequest::Interrupt`](crate::harness::HarnessRequest::Interrupt).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Interrupted {
    /// The agent worked by itself, with no prompt whose answer would tell the end.
    pub(crate) between_turns: bool,
}

/// The body of the answer to [`HarnessRequest::Open`](crate::harness::HarnessRequest::Open).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Opened {
    pub(crate) session: SessionId,
    pub(crate) options: Vec<AgentOption>,
    pub(crate) version: Option<String>,
    pub(crate) takes_images: bool,
    pub(crate) fork_support: ForkSupport,
    /// What the user should know of the opening.
    pub(crate) notices: Vec<String>,
}
