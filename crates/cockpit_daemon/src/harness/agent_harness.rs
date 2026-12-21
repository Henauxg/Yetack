use std::time::Duration;

use cockpit_protocol::{
    Answer, ContextUsage, CostUsd, McpServer, McpSignIn, PendingId, SlashCommand, Timestamp,
};
use serde_json::Value;

use crate::harness::{Answered, HarnessKind, Message, PluginsReloaded, SkillsReloaded, claude};
use crate::transcript::{AgentView, AnswerError, FollowUp};

/// An agent's harness, with what it needs to read its process's lines into the agent's view.
#[derive(Debug)]
pub(crate) enum Harness {
    Claude(claude::Reader),
}

/// Whether a process starts a new session or resumes one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ProcessSession {
    New,
    /// Claude Code restores the session's cost, and counts its total from there.
    Resumed,
}

impl Harness {
    /// The harness of a new agent. A Claude Code agent's summary says when the prompt cache of its
    /// last call expires, after `prompt_cache_ttl`.
    pub(crate) fn new(kind: HarnessKind, prompt_cache_ttl: Duration) -> Self {
        match kind {
            HarnessKind::Claude => Self::Claude(claude::Reader::new(prompt_cache_ttl)),
        }
    }

    /// The harness of an agent read back from its event log, whose cost so far is `cost`.
    pub(crate) fn restored(kind: HarnessKind, prompt_cache_ttl: Duration, cost: CostUsd) -> Self {
        match kind {
            HarnessKind::Claude => Self::Claude(claude::Reader::restored(prompt_cache_ttl, cost)),
        }
    }

    /// Gives the tool calls of `view` that have no kind yet theirs, such as calls read back from
    /// the log or from a past session.
    pub(crate) fn classify_tool_calls(&self, view: &mut AgentView) {
        match self {
            Self::Claude(_) => view.classify_tool_calls(|call, servers| {
                claude::tools::tool_kind(&call.tool, &call.input, servers)
            }),
        }
    }

    pub(crate) fn kind(&self) -> HarnessKind {
        match self {
            Self::Claude(_) => HarnessKind::Claude,
        }
    }

    /// Applies a line of the agent's process to its view.
    pub(crate) fn apply(
        &mut self,
        view: &mut AgentView,
        message: Message,
        now: Timestamp,
    ) -> Vec<FollowUp> {
        match (self, message) {
            (Self::Claude(reader), Message::Claude(line)) => reader.apply(view, *line, now),
        }
    }

    /// A new process runs for the agent.
    pub(crate) fn process_started(&mut self, view: &mut AgentView, session: ProcessSession) {
        match self {
            Self::Claude(reader) => reader.process_started(view, session),
        }
    }

    /// The process answered [`HarnessRequest::Open`]. True when the session's name is not the
    /// agent's, as after a rename made while the agent was stopped: the session needs a rename.
    #[must_use]
    pub(crate) fn opened(&mut self, view: &AgentView) -> bool {
        match self {
            Self::Claude(reader) => reader.initialized(view),
        }
    }

    /// The cost the harness restored with a resumed session, read from its session file. Returns
    /// what the process spent before that cost came, for the profile's spend.
    pub(crate) fn set_restored_cost(
        &mut self,
        view: &mut AgentView,
        cost: CostUsd,
    ) -> Option<CostUsd> {
        match self {
            Self::Claude(reader) => reader.set_restored_cost(view, cost),
        }
    }

    /// A prompt that shows in the transcript went to the process.
    pub(crate) fn prompt_sent(&mut self, text: String) {
        match self {
            Self::Claude(reader) => reader.prompt_sent(text),
        }
    }

    /// A prompt that shows no item went to the process between turns, such as `/effort high`.
    pub(crate) fn hidden_prompt_sent(&mut self, text: String) {
        match self {
            Self::Claude(reader) => reader.hidden_prompt_sent(text),
        }
    }

    /// A hidden prompt whose output shows no notice either went to the process.
    pub(crate) fn quiet_prompt_sent(&mut self, text: String) {
        match self {
            Self::Claude(reader) => reader.quiet_prompt_sent(text),
        }
    }

    /// Answers a pending approval, question or plan, and marks its item answered.
    pub(crate) fn answer(
        &mut self,
        view: &mut AgentView,
        pending: &PendingId,
        answer: Answer,
    ) -> Result<Answered, AnswerError> {
        match self {
            Self::Claude(reader) => reader.answer(view, pending, answer),
        }
    }

    /// Reads the answer to [`HarnessRequest::Open`] into the view's commands.
    pub(crate) fn read_opened(&self, view: &mut AgentView, body: &Value) -> Result<(), String> {
        match self {
            Self::Claude(reader) => claude::read_opened(reader, view, body),
        }
    }

    /// Whether the answer to [`HarnessRequest::Interrupt`] says that the process holds no prompt.
    pub(crate) fn read_holds_no_prompt(&self, body: &Value) -> bool {
        match self {
            Self::Claude(_) => claude::read_holds_no_prompt(body),
        }
    }

    /// Reads the answer to [`HarnessRequest::ContextUsage`] into the view.
    pub(crate) fn read_context(
        &self,
        view: &mut AgentView,
        body: &Value,
    ) -> Result<ContextUsage, String> {
        match self {
            Self::Claude(_) => claude::read_context(view, body),
        }
    }

    /// Reads the answer to [`HarnessRequest::McpStatus`] into the view.
    pub(crate) fn read_mcp_status(
        &self,
        view: &mut AgentView,
        body: &Value,
    ) -> Result<Vec<McpServer>, String> {
        match self {
            Self::Claude(_) => claude::read_mcp_status(view, body),
        }
    }

    pub(crate) fn read_mcp_sign_in(&self, body: &Value) -> Result<McpSignIn, String> {
        match self {
            Self::Claude(_) => claude::read_mcp_sign_in(body),
        }
    }

    /// Reads the answer to [`HarnessRequest::ReloadSkills`] into the view. The changes are against
    /// `before`, the commands when the request left.
    pub(crate) fn read_skills_reload(
        &mut self,
        view: &mut AgentView,
        body: &Value,
        before: &[SlashCommand],
    ) -> Result<SkillsReloaded, String> {
        match self {
            Self::Claude(reader) => claude::read_skills_reload(reader, view, body, before),
        }
    }

    /// Reads the answer to [`HarnessRequest::ReloadPlugins`] into the view, as for a skills
    /// reload.
    pub(crate) fn read_plugins_reload(
        &self,
        view: &mut AgentView,
        body: &Value,
        before: &[SlashCommand],
    ) -> Result<PluginsReloaded, String> {
        match self {
            Self::Claude(reader) => claude::read_plugins_reload(reader, view, body, before),
        }
    }
}
