use std::time::Duration;

use cockpit_protocol::{
    Answer, BackgroundTaskId, ContextUsage, CostUsd, McpServer, McpSignIn, PendingId, Prompt,
    SlashCommand, Timestamp,
};
use serde_json::Value;

use crate::harness::{
    Answered, HarnessKind, Message, PluginsReloaded, SkillsReloaded, SubagentCall, acp, claude,
    codex,
};
use crate::transcript::{AgentView, AnswerError, FollowUp};

/// The daemon refuses these requests for Codex and ACP agents before they leave.
const NO_SUCH_ANSWER: &str = "the agent answers no such request";

/// An agent's harness, with what it needs to read its process's lines into the agent's view.
#[derive(Debug)]
pub(crate) enum Harness {
    Claude(Box<claude::Reader>),
    Codex(Box<codex::Reader>),
    Acp(Box<acp::Reader>),
}

/// Whether a process starts a new session or resumes one, and what the agent knows of its cost.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ProcessSession {
    New,
    /// Claude Code restores the session's cost, and counts its total from there.
    Resumed,
    /// The session began outside the agent, which does not know what it cost by then.
    TakenUp,
}

impl Harness {
    /// The harness of a new agent. A Claude Code agent's summary says when the prompt cache of its
    /// last call expires, after `prompt_cache_ttl`.
    pub(crate) fn new(kind: HarnessKind, prompt_cache_ttl: Duration) -> Self {
        match kind {
            HarnessKind::Claude => Self::Claude(Box::new(claude::Reader::new(prompt_cache_ttl))),
            HarnessKind::Codex => Self::Codex(Box::default()),
            HarnessKind::Acp => Self::Acp(Box::default()),
        }
    }

    /// The harness of an agent read back from its event log, whose cost so far is `cost`.
    pub(crate) fn restored(
        kind: HarnessKind,
        prompt_cache_ttl: Duration,
        cost: CostUsd,
        subagent_calls: &[SubagentCall],
    ) -> Self {
        match kind {
            HarnessKind::Claude => Self::Claude(Box::new(claude::Reader::restored(
                prompt_cache_ttl,
                cost,
                subagent_calls,
            ))),
            HarnessKind::Codex => Self::Codex(Box::default()),
            HarnessKind::Acp => Self::Acp(Box::default()),
        }
    }

    /// Gives the tool calls of `view` that have no kind yet theirs, such as calls read back from
    /// the log or from a past session.
    pub(crate) fn classify_tool_calls(&self, view: &mut AgentView) {
        match self {
            Self::Claude(_) => view.classify_tool_calls(|call, servers| {
                claude::tools::tool_kind(&call.tool, &call.input, servers)
            }),
            // Every call it logged has its kind.
            Self::Codex(_) | Self::Acp(_) => {}
        }
    }

    pub(crate) fn kind(&self) -> HarnessKind {
        match self {
            Self::Claude(_) => HarnessKind::Claude,
            Self::Codex(_) => HarnessKind::Codex,
            Self::Acp(_) => HarnessKind::Acp,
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
            (Self::Codex(reader), Message::Codex(message)) => reader.apply(view, *message, now),
            (Self::Acp(reader), Message::Acp(message)) => reader.apply(view, *message, now),
            (Self::Claude(_) | Self::Codex(_) | Self::Acp(_), _) => Vec::new(),
        }
    }

    /// A new process runs for the agent.
    pub(crate) fn process_started(&mut self, view: &mut AgentView, session: ProcessSession) {
        match self {
            Self::Claude(reader) => reader.process_started(view, session),
            Self::Codex(reader) => reader.process_started(view),
            Self::Acp(reader) => reader.process_started(view, session),
        }
    }

    /// The process ended, before the view tells it.
    pub(crate) fn process_ended(&mut self, view: &mut AgentView, now: Timestamp) {
        match self {
            // They tell a message as a whole.
            Self::Claude(_) | Self::Codex(_) => {}
            Self::Acp(reader) => reader.process_ended(view, now),
        }
    }

    /// The process answered [`HarnessRequest::Open`]. True when the session's name is not the
    /// agent's, as after a rename made while the agent was stopped: the session needs a rename.
    #[must_use]
    pub(crate) fn opened(&mut self, view: &AgentView) -> bool {
        match self {
            Self::Claude(reader) => reader.initialized(view),
            Self::Codex(_) | Self::Acp(_) => false,
        }
    }

    /// Whether an agent of this harness can do nothing once [`HarnessRequest::Open`] fails.
    pub(crate) fn must_open(&self) -> bool {
        match self {
            Self::Claude(_) => false,
            Self::Codex(_) | Self::Acp(_) => true,
        }
    }

    /// Why the agent cannot take `prompt`, such as one with images.
    pub(crate) fn refusal_of(&self, prompt: &Prompt) -> Option<&'static str> {
        match self {
            Self::Claude(_) | Self::Codex(_) => None,
            Self::Acp(reader) => reader.refusal_of(prompt),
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
            Self::Codex(_) | Self::Acp(_) => None,
        }
    }

    /// A prompt that shows in the transcript went to the process.
    pub(crate) fn prompt_sent(&mut self, view: &mut AgentView, prompt: &Prompt) {
        match self {
            Self::Claude(reader) => reader.prompt_sent(prompt.text.clone()),
            Self::Codex(reader) => reader.prompt_sent(prompt),
            Self::Acp(reader) => reader.prompt_sent(view, prompt),
        }
    }

    /// A prompt that shows no item went to the process between turns, such as `/effort high`.
    pub(crate) fn hidden_prompt_sent(&mut self, text: String) {
        match self {
            Self::Claude(reader) => reader.hidden_prompt_sent(text),
            Self::Codex(_) | Self::Acp(_) => {}
        }
    }

    /// A hidden prompt whose output shows no notice either went to the process.
    pub(crate) fn quiet_prompt_sent(&mut self, text: String) {
        match self {
            Self::Claude(reader) => reader.quiet_prompt_sent(text),
            Self::Codex(_) | Self::Acp(_) => {}
        }
    }

    /// Answers a pending approval, question or plan, and marks its item answered.
    pub(crate) fn answer(
        &mut self,
        view: &mut AgentView,
        pending: &PendingId,
        answer: Answer,
        now: Timestamp,
    ) -> Result<Answered, AnswerError> {
        match self {
            Self::Claude(reader) => reader.answer(view, pending, answer),
            Self::Codex(reader) => reader.answer(view, pending, answer),
            Self::Acp(reader) => reader.answer(view, pending, answer, now),
        }
    }

    /// Reads the answer to [`HarnessRequest::Open`] into the view: the commands, or the session.
    pub(crate) fn read_opened(&mut self, view: &mut AgentView, body: &Value) -> Result<(), String> {
        match self {
            Self::Claude(reader) => claude::read_opened(reader, view, body),
            Self::Codex(reader) => reader.read_opened(view, body),
            Self::Acp(reader) => reader.read_opened(view, body),
        }
    }

    /// Reads the answer to [`HarnessRequest::SetModel`] and [`HarnessRequest::SetOption`] into the
    /// view: one setting can change another.
    pub(crate) fn read_options(&self, view: &mut AgentView, body: Value) {
        match self {
            Self::Acp(reader) => reader.read_options(view, body),
            Self::Claude(_) | Self::Codex(_) => {}
        }
    }

    /// Whether the answer to [`HarnessRequest::Interrupt`] says that the process holds no prompt.
    pub(crate) fn read_holds_no_prompt(&self, body: &Value) -> bool {
        match self {
            Self::Claude(_) => claude::read_holds_no_prompt(body),
            // The daemon keeps the prompts the agent cannot take yet.
            Self::Codex(_) | Self::Acp(_) => true,
        }
    }

    /// Reads the answer to [`HarnessRequest::Interrupt`] into the view. True when it ended work
    /// that no turn's end tells of: a queued prompt can go then.
    pub(crate) fn read_interrupted(
        &mut self,
        view: &mut AgentView,
        body: &Value,
        now: Timestamp,
    ) -> bool {
        match self {
            Self::Acp(reader) => reader.read_interrupted(view, body, now),
            Self::Claude(_) | Self::Codex(_) => false,
        }
    }

    /// The process took a [`HarnessRequest::StopTask`]. True when that ended what the user had to
    /// answer: a queued prompt can go then.
    pub(crate) fn task_stopped(&mut self, view: &mut AgentView, task: &BackgroundTaskId) -> bool {
        match self {
            Self::Acp(reader) => reader.subagent_stopped(view, task),
            // They take back what the task asked by themselves.
            Self::Claude(_) | Self::Codex(_) => false,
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
            Self::Codex(_) | Self::Acp(_) => Err(NO_SUCH_ANSWER.to_owned()),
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
            Self::Codex(_) => codex::read_mcp_status(view, body),
            Self::Acp(_) => Err(NO_SUCH_ANSWER.to_owned()),
        }
    }

    pub(crate) fn read_mcp_sign_in(&self, body: &Value) -> Result<McpSignIn, String> {
        match self {
            Self::Claude(_) => claude::read_mcp_sign_in(body),
            Self::Codex(_) | Self::Acp(_) => Err(NO_SUCH_ANSWER.to_owned()),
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
            Self::Codex(_) => codex::read_skills_reload(view, body, before),
            Self::Acp(_) => Err(NO_SUCH_ANSWER.to_owned()),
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
            Self::Codex(_) | Self::Acp(_) => Err(NO_SUCH_ANSWER.to_owned()),
        }
    }
}
