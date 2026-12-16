//! An agent as clients see it, built from the lines its `claude` writes.

use std::collections::{BTreeSet, HashMap, VecDeque};
use std::path::PathBuf;
use std::time::Duration;

use claude_protocol::{
    AssistantMessage, CanUseTool, ContentBlock, ContextUsage as ClaudeContextUsage,
    ControlRequestId, ConversationReset, ImageBlock, ImageSource, IncomingControlRequest,
    IncomingRequest, InitializeResponse, InputLine, InterruptNotice, McpStatus, OpenWord,
    OriginKind, OutputLine, RateLimitInfo, ReloadPluginsResponse, ReloadSkillsResponse,
    ResetTrigger, ResultMessage, SessionState, SlashCommand as ClaudeSlashCommand, SystemEvent,
    SystemInit, TaskNotification, TaskNotificationText, TaskProgress, TaskStarted, TaskUsage,
    TerminalReason, ToolInput, ToolName, ToolResultBlock, ToolUseBlock, ToolUseId, TypedCommand,
    Usage, UserMessage as ClaudeUserMessage,
};
use cockpit_protocol::{
    AccountId, AgentDetails, AgentId, AgentStatus, AgentSummary, Answer, AnswerState, Approval,
    BackgroundTask, BackgroundTaskId, BackgroundTaskStatus, Base64, ClaudeCodeVersion,
    ClaudeSessionId, CommandChanges, ContextUsage, CostUsd, Effort, EffortSource, Event, Image,
    ItemBody, ItemId, Mark, McpServer, MessageOrigin, NoticeKind, PendingId, PermissionMode, Plan,
    Position, Prompt, PromptId, Question, Repository, ScheduledPrompt, SessionUse, SignInWait,
    SlashCommand, SubagentRun, SubagentStatus, SubagentToolCall, Timestamp, TokenUsage, ToolCall,
    ToolCallStatus, TranscriptItem, TurnEnd, TurnOutcome, UserMessage, WaitingPrompt, WaitingState,
};
use serde_json::{Map, Value};
use strum::{EnumString, IntoStaticStr, VariantArray};

use crate::sessions;
use crate::transcript::past_transcript::LAST_PAST_ID;
use crate::transcript::subagents::{Ended, Started};
use crate::transcript::{answers, details, notices, subagents, tools, words};

/// What the hub does after a line, beyond publishing the view's events.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum FollowUp {
    /// The turn ended: ask for the context usage, and send the next queued prompt.
    TurnEnded,
    /// The account's plan usage may have changed.
    RateLimit(RateLimitInfo),
    /// Claude Code could not sign in to the agent's account: the transcript needs to say how to
    /// sign in. Once per turn.
    SignInNeeded,
}

/// Whether a process starts a new Claude session or resumes one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ProcessSession {
    New,
    /// Claude Code restores the session's cost, and counts its total from there.
    Resumed,
}

/// The answer to a pending item, ready to send.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Answered {
    pub(crate) line: InputLine,
    /// The mode to switch to once Claude Code has the answer, after an approved plan.
    pub(crate) then_mode: Option<PermissionMode>,
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub(crate) enum AnswerError {
    #[error("nothing waits for an answer under `{0}`")]
    NotFound(String),
    /// The item already holds this very answer: the app sent it twice.
    #[error("the answer under `{0}` was already given")]
    AlreadyGiven(String),
    /// The item holds another answer, which Claude Code already has.
    #[error("this card was already answered with another choice, which Claude Code has")]
    AlreadyAnswered(String),
    #[error("{0}")]
    Mismatch(String),
}

/// `system` subtypes the view reads that `claude_protocol` leaves untyped.
#[derive(Debug, Clone, Copy, PartialEq, Eq, EnumString, IntoStaticStr, VariantArray)]
#[strum(serialize_all = "snake_case")]
enum UntypedSystemSubtype {
    CompactBoundary,
    /// A local command's output, in a session file. On stdout it comes as a synthetic assistant
    /// message.
    LocalCommand,
    /// Claude Code named the session, after `/rename`.
    SessionTitleChanged,
    /// The session's commands changed: a skill file Claude Code watches, or a reload. The line
    /// lists every command.
    CommandsChanged,
}

const SUBTYPE_KEY: &str = "subtype";
/// The text of a `local_command` line.
const CONTENT_KEY: &str = "content";
/// The new name in a `session_title_changed` line.
const TITLE_KEY: &str = "title";
/// The commands of a `commands_changed` line.
const COMMANDS_KEY: &str = "commands";
/// The model of an assistant message Claude Code writes itself, such as a slash command's output
/// or an API error.
const SYNTHETIC_MODEL: &str = "<synthetic>";
/// The `error` of an assistant message whose API call found no valid login.
const AUTHENTICATION_FAILED: &str = "authentication_failed";
/// The error of a turn that found no valid login, in place of Claude Code's advice to run
/// `/login`, which a cockpit agent cannot.
const NOT_SIGNED_IN_ERROR: &str = "The account is not signed in";
/// What Claude Code writes in an `authentication_failed` message when the API, or Cloudflare in
/// front of it, refused the request with a 403. No sign-in fixes that: the login is fine.
const REFUSED_STATUS: &str = "API Error: 403";
/// The notice of a refused request, with Claude Code's text as its detail.
const REFUSED_NOTICE: &str =
    "The API refused the request (HTTP 403). No sign-in fixes it: send the message again.";
/// How long `claude` writes nothing during a turn before the summary says the agent is quiet.
const QUIET_AFTER: Duration = Duration::from_secs(5);
const COMPACTED_NOTICE: &str = "Conversation compacted";
const SUMMARY_TITLE: &str = "Conversation summary";
/// Titles context Claude Code adds that no line before it explains.
const CONTEXT_TITLE: &str = "Context added by Claude Code";
const CLEARED_NOTICE: &str = "Conversation cleared";
/// A new conversation for a reason this daemon does not know.
const RESET_NOTICE: &str = "New conversation";
/// A prompt Claude never read, because its process ended. The notice unfolds to its text.
const UNREAD_PROMPT_NOTICE: &str = "Message not sent";
/// Where a session file shows that the user stopped a turn: it holds no turn end to say it.
const PAST_STOP_NOTICE: &str = "Stopped";
/// Prompts sent and not yet echoed back. Older ones are forgotten: Claude Code does not echo
/// every prompt, such as some slash commands.
const MAX_AWAITED_ECHOES: usize = 32;

/// What the next synthetic `user` line holds, as the line before it says.
#[derive(Debug, Clone, PartialEq, Eq)]
enum ExpectedContext {
    /// The instructions of the skill a `Skill` call just loaded, such as `review`.
    Skill(String),
    /// The summary that follows a compaction.
    Summary,
}

/// Whether a hidden prompt's output shows as a notice.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum HiddenOutput {
    Shown,
    Quiet,
}

/// Where a line comes from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum LineSource {
    /// `claude`'s stdout, which marks a prompt it echoes with `isReplay`.
    Process,
    /// A session file, which writes a prompt the user typed without it.
    SessionFile,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ItemChange {
    Appended(ItemId),
    Changed(ItemId),
}

/// A `can_use_tool` request that waits for a client's answer.
#[derive(Debug, Clone, PartialEq)]
struct Pending {
    item: ItemId,
    /// The request's input, which an answer that allows the call sends back.
    input: Map<String, Value>,
}

/// The first of the sent prompts an echo shows.
struct UnreadPrompt {
    sent_at: Option<Timestamp>,
    /// What sent it in the user's place.
    origin: Option<MessageOrigin>,
}

/// The transcript, the details and the summary of one agent.
///
/// Each method changes the view and records what changed; [`AgentView::take_events`] turns those
/// changes into the events to publish.
#[derive(Debug)]
pub(crate) struct AgentView {
    summary: AgentSummary,
    /// The summary of the last `AgentAdded` or `AgentUpdated`.
    published: Option<AgentSummary>,
    details: AgentDetails,
    details_changed: bool,
    /// The slash commands and skills, which go out apart from the details.
    commands: Vec<SlashCommand>,
    commands_changed: bool,
    items: Vec<TranscriptItem>,
    next_item: ItemId,
    changes: Vec<ItemChange>,
    tool_calls: HashMap<ToolUseId, ItemId>,
    pending: HashMap<PendingId, Pending>,
    /// From a prompt, or the start of a turn, until the turn's `result`.
    working: bool,
    exited: bool,
    /// The `total_cost_usd` of the current process so far: Claude Code counts from its start, or
    /// from the cost it restores with a resumed session.
    process_cost: f64,
    /// The part of the agent's cost that the process's `total_cost_usd` does not count: the
    /// earlier processes' cost after a new session, what Claude Code did not restore after a
    /// resumed one, and what came before a `/clear`.
    cost_before_process: f64,
    /// Until the process's first `result`, the cost a resumed session restores can still become
    /// the first turn's base.
    awaits_restored_cost: bool,
    /// Claude Code restates the session's saved name as it starts, before it answers
    /// `initialize`: that name must not replace one the agent got while it was stopped.
    takes_session_titles: bool,
    /// When `claude` last wrote a line in the running turn, or the turn started, or an answer
    /// went to it: `quiet_since` takes it once the agent stays quiet.
    last_line_at: Option<Timestamp>,
    /// Set by a `Skill` call's result or a compaction, for the synthetic `user` line after it.
    expected_context: Option<ExpectedContext>,
    /// The current turn found no valid login.
    sign_in_failed: bool,
    /// When the last turn ended without a valid login. `None` in a view restored from the log.
    sign_in_failed_at: Option<Timestamp>,
    /// The name Claude Code restated as the process started, until it answers `initialize`.
    restated_title: Option<String>,
    awaited_echoes: VecDeque<String>,
    /// What sent each waiting prompt in the user's place, for its item once Claude reads it.
    origins: HashMap<PromptId, MessageOrigin>,
    /// The prompts the hub sent without an item, such as `/rename`, whose `result` has not come,
    /// oldest first.
    hidden_prompts: VecDeque<HiddenOutput>,
    next_prompt: PromptId,
    /// Calls per tool name, for the MCP servers' tool counts.
    tool_counts: HashMap<String, u32>,
    /// The skills' names, from the latest `system/init` or `reload_skills`.
    skills: BTreeSet<String>,
    prompt_cache_ttl: Duration,
}

impl AgentView {
    /// A new agent, whose process is starting.
    pub(crate) fn new(summary: AgentSummary, prompt_cache_ttl: Duration) -> Self {
        Self {
            summary,
            published: None,
            details: AgentDetails::default(),
            details_changed: false,
            commands: Vec::new(),
            commands_changed: false,
            items: Vec::new(),
            next_item: ItemId::new(1),
            changes: Vec::new(),
            tool_calls: HashMap::new(),
            pending: HashMap::new(),
            working: false,
            exited: false,
            last_line_at: None,
            process_cost: 0.0,
            cost_before_process: 0.0,
            awaits_restored_cost: false,
            takes_session_titles: false,
            restated_title: None,
            expected_context: None,
            sign_in_failed: false,
            sign_in_failed_at: None,
            awaited_echoes: VecDeque::new(),
            origins: HashMap::new(),
            hidden_prompts: VecDeque::new(),
            next_prompt: PromptId::new(1),
            tool_counts: HashMap::new(),
            skills: BTreeSet::new(),
            prompt_cache_ttl,
        }
    }

    /// An agent read back from its event log, as the last events left it. Its process ended with
    /// the previous daemon: what waited is cancelled and what ran failed.
    pub(crate) fn restore(
        summary: AgentSummary,
        details: AgentDetails,
        commands: Vec<SlashCommand>,
        items: Vec<TranscriptItem>,
        prompt_cache_ttl: Duration,
    ) -> Self {
        let next_item = items
            .last()
            .and_then(|item| item.id.next())
            .unwrap_or(ItemId::new(1));
        let mut view = Self::new(summary.clone(), prompt_cache_ttl);
        view.published = Some(summary);
        view.details = details;
        view.commands = commands;
        view.items = items;
        view.next_item = next_item;
        view.exited = true;
        view.cost_before_process = view.summary.cost.get();
        let leftovers: Vec<ItemId> = view
            .items
            .iter()
            .filter(|item| is_unfinished(&item.body))
            .map(|item| item.id)
            .collect();
        for id in leftovers {
            if let Some(item) = view.item_mut(id) {
                finish_leftover(&mut item.body);
            }
        }
        view.stop_background_tasks(None);
        view.stop_subagents(None);
        view.drop_waiting_prompts();
        view.summary.activity = None;
        // The log does not say when a turn the previous daemon cut off last did something: the
        // later of its start and the last activity logged stands for it.
        let turn_started = view.summary.turn_started_at.take();
        view.summary.last_activity_at = view.summary.last_activity_at.max(turn_started);
        view.summary.quiet_since = None;
        view.refresh_status();
        view
    }

    /// A view that reads a session file's lines, for their items alone. `folder` is the
    /// session's, which tool summaries show paths relative to.
    pub(super) fn new_for_session_file(folder: PathBuf) -> Self {
        let summary = AgentSummary {
            id: AgentId::new(0),
            title: String::new(),
            folder,
            status: AgentStatus::Idle,
            activity: None,
            pending_count: 0,
            model: None,
            effort: None,
            effort_source: EffortSource::Chosen,
            mode: PermissionMode::Default,
            task_progress: None,
            context_percent: None,
            cache_expires_at: None,
            turns: 0,
            cost: CostUsd::new(0.0),
            started_at: Timestamp::from_unix_millis(0),
            last_activity_at: None,
            quiet_since: None,
            turn_started_at: None,
            session: None,
            session_use: SessionUse::Own,
            position: Position::default(),
            account: AccountId::DEFAULT,
            sign_in_wait: SignInWait::NotWaiting,
            background_running: 0,
            mark: Mark::Unmarked,
            repository: None,
            claude_code_version: None,
            next_scheduled_at: None,
            task: None,
        };
        Self::new(summary, Duration::ZERO)
    }

    /// Reads one line of a session file. Its lines read as on stdout, except a prompt the user
    /// typed, which has no `isReplay` there. A line without a `timestamp` gives its text no time.
    pub(super) fn apply_session_line(&mut self, line: OutputLine) {
        match line {
            OutputLine::System(SystemEvent::Other(value))
                if untyped_subtype(&value) == Some(UntypedSystemSubtype::LocalCommand) =>
            {
                let output = value
                    .get(CONTENT_KEY)
                    .and_then(Value::as_str)
                    .and_then(claude_protocol::local_command_output);
                if let Some(output) = output.filter(|output| !output.is_empty()) {
                    self.push_item(
                        None,
                        ItemBody::Notice {
                            text: output.to_owned(),
                            detail: None,
                            kind: NoticeKind::Plain,
                        },
                    );
                }
            }
            line => {
                // A session file holds no `result` line, so nothing follows up.
                self.apply_from(
                    line,
                    LineSource::SessionFile,
                    Timestamp::from_unix_millis(0),
                );
            }
        }
    }

    /// Forgets all but the newest `keep` items, and the changes no event will publish.
    pub(super) fn keep_newest(&mut self, keep: usize) {
        let older = self.items.len().saturating_sub(keep);
        self.items.drain(..older);
        self.changes.clear();
    }

    /// The items, as an ended process leaves them: what ran failed, what waited is cancelled.
    pub(super) fn into_finished_items(self) -> Vec<TranscriptItem> {
        let mut items = self.items;
        for item in &mut items {
            if is_unfinished(&item.body) {
                finish_leftover(&mut item.body);
            }
        }
        items
    }

    /// Shows a past session's items above the agent's own, which the agent numbers after
    /// [`LAST_PAST_ID`]. A past item whose id an own item already has is left out.
    pub(crate) fn show_past(&mut self, mut past: Vec<TranscriptItem>) {
        let own = std::mem::take(&mut self.items);
        if let Some(first) = own.first() {
            past.retain(|item| item.id < first.id);
        }
        past.extend(own);
        self.items = past;
        let first_own = ItemId::new(LAST_PAST_ID.saturating_add(1));
        self.next_item = self.next_item.max(first_own);
    }

    pub(crate) fn summary(&self) -> &AgentSummary {
        &self.summary
    }

    pub(crate) fn details(&self) -> &AgentDetails {
        &self.details
    }

    pub(crate) fn commands(&self) -> &[SlashCommand] {
        &self.commands
    }

    pub(crate) fn items(&self) -> &[TranscriptItem] {
        &self.items
    }

    /// Whether a prompt sent now would wait for the current turn.
    pub(crate) fn is_busy(&self) -> bool {
        self.working || !self.pending.is_empty()
    }

    /// Whether `claude` holds a prompt that Claude has not read yet. It starts a turn with it
    /// once the current one ends.
    pub(crate) fn has_unread_prompts(&self) -> bool {
        self.details
            .waiting_prompts
            .iter()
            .any(|prompt| prompt.state == WaitingState::Sent)
    }

    /// Records that the summary as it is went out in an `AgentAdded`.
    pub(crate) fn mark_published(&mut self) {
        self.refresh_status();
        self.published = Some(self.summary.clone());
    }

    /// The events for everything that changed since the last call, in order.
    pub(crate) fn take_events(&mut self) -> Vec<Event> {
        self.refresh_status();
        self.refresh_waiting_subagents();
        let agent = self.summary.id;
        let mut order: Vec<ItemChange> = Vec::new();
        for change in self.changes.drain(..) {
            let id = change_item(change);
            if !order.iter().any(|seen| change_item(*seen) == id) {
                order.push(change);
            }
        }
        let mut events = Vec::with_capacity(order.len() + 2);
        for change in order {
            let Some(item) = find_item(&self.items, change_item(change)) else {
                continue;
            };
            let item = item.clone();
            events.push(match change {
                ItemChange::Appended(_) => Event::TranscriptAppended { agent, item },
                ItemChange::Changed(_) => Event::TranscriptChanged { agent, item },
            });
        }
        if self.details_changed {
            self.details_changed = false;
            events.push(Event::DetailsChanged {
                agent,
                details: self.details.clone(),
            });
        }
        if self.commands_changed {
            self.commands_changed = false;
            events.push(Event::CommandsChanged {
                agent,
                commands: self.commands.clone(),
            });
        }
        if self.published.as_ref() != Some(&self.summary) {
            self.published = Some(self.summary.clone());
            events.push(Event::AgentUpdated(self.summary.clone()));
        }
        events
    }

    /// Reads one line from `claude`.
    pub(crate) fn apply(&mut self, line: OutputLine, now: Timestamp) -> Vec<FollowUp> {
        self.apply_from(line, LineSource::Process, now)
    }

    fn apply_from(
        &mut self,
        line: OutputLine,
        source: LineSource,
        now: Timestamp,
    ) -> Vec<FollowUp> {
        let mut follow_ups = Vec::new();
        match line {
            OutputLine::System(event) => self.apply_system(event, now),
            OutputLine::Assistant(message) => {
                let sign_in_failed = auth_failure(&message) == Some(AuthFailure::NotSignedIn);
                if sign_in_failed && !self.sign_in_failed {
                    follow_ups.push(FollowUp::SignInNeeded);
                }
                self.sign_in_failed |= sign_in_failed;
                self.apply_assistant(message, source, now);
            }
            OutputLine::User(message) => self.apply_user(message, source, now),
            OutputLine::Result(result) => {
                if self.apply_result(&result, now) {
                    follow_ups.push(FollowUp::TurnEnded);
                }
            }
            OutputLine::RateLimitEvent(event) => {
                follow_ups.push(FollowUp::RateLimit(event.rate_limit_info));
            }
            OutputLine::ControlRequest(request) => self.apply_control_request(request, now),
            OutputLine::ControlCancelRequest(cancel) => {
                self.cancel_pending(&PendingId::new(cancel.request_id.as_str().to_owned()));
            }
            OutputLine::ConversationReset(reset) => self.reset_conversation(&reset),
            OutputLine::StreamEvent(_)
            | OutputLine::ControlResponse(_)
            | OutputLine::Unknown(_) => {}
        }
        // A line between turns, such as a background task's progress, says nothing of a turn.
        if self.working {
            self.note_output(now);
        }
        follow_ups
    }

    /// A prompt the hub sent to an idle agent: it starts a turn, so it shows at once.
    #[cfg(test)]
    pub(crate) fn add_prompt(&mut self, prompt: &Prompt, now: Timestamp) -> ItemId {
        self.add_prompt_from(prompt, None, now)
    }

    /// A prompt the hub sent to an idle agent, which `origin` may have sent in the user's place: it
    /// starts a turn, so it shows at once.
    pub(crate) fn add_prompt_from(
        &mut self,
        prompt: &Prompt,
        origin: Option<MessageOrigin>,
        now: Timestamp,
    ) -> ItemId {
        self.start_prompt(prompt, origin, now, now)
    }

    /// A prompt the user sent at `sent_at` that starts a turn at `now`.
    fn start_prompt(
        &mut self,
        prompt: &Prompt,
        origin: Option<MessageOrigin>,
        sent_at: Timestamp,
        now: Timestamp,
    ) -> ItemId {
        let body = user_message(
            prompt.text.clone(),
            prompt.images.clone(),
            Some(sent_at),
            origin,
        );
        let item = self.push_item(None, body);
        self.expect_echo(prompt.text.clone());
        self.start_turn(now);
        item
    }

    /// A prompt for a working agent. It joins the transcript where Claude reads it: when `claude`
    /// echoes a sent one, or when the hub sends a queued one at the end of a turn.
    #[cfg(test)]
    pub(crate) fn add_waiting_prompt(
        &mut self,
        prompt: &Prompt,
        state: WaitingState,
        now: Timestamp,
    ) -> PromptId {
        self.add_waiting_prompt_from(prompt, state, None, now)
    }

    /// A prompt for a working agent, which `origin` may have sent in the user's place. It joins the
    /// transcript where Claude reads it: when `claude` echoes a sent one, or when the hub sends a
    /// queued one at the end of a turn.
    pub(crate) fn add_waiting_prompt_from(
        &mut self,
        prompt: &Prompt,
        state: WaitingState,
        origin: Option<MessageOrigin>,
        now: Timestamp,
    ) -> PromptId {
        let id = self.next_prompt;
        self.next_prompt = id.next();
        if let Some(origin) = origin {
            self.origins.insert(id, origin);
        }
        self.details.waiting_prompts.push(WaitingPrompt {
            id,
            text: prompt.text.clone(),
            image_count: u32::try_from(prompt.images.len()).unwrap_or(u32::MAX),
            state,
            sent_at: Some(now),
        });
        self.details_changed = true;
        id
    }

    /// The hub sent a queued prompt as a turn ended: it starts the next turn.
    pub(crate) fn queued_prompt_started(&mut self, id: PromptId, prompt: &Prompt, now: Timestamp) {
        let sent_at = self
            .details
            .waiting_prompts
            .iter()
            .find(|waiting| waiting.id == id)
            .and_then(|waiting| waiting.sent_at);
        let origin = self.origins.remove(&id);
        self.remove_waiting_prompt(id);
        self.start_prompt(prompt, origin, sent_at.unwrap_or(now), now);
    }

    /// The hub sent a queued prompt during the turn, for Claude to read at its next step.
    pub(crate) fn queued_prompt_steered(&mut self, id: PromptId) {
        if let Some(waiting) = self
            .details
            .waiting_prompts
            .iter_mut()
            .find(|waiting| waiting.id == id)
        {
            waiting.state = WaitingState::Sent;
            self.details_changed = true;
        }
    }

    /// A queued prompt that will not be sent.
    pub(crate) fn remove_waiting_prompt(&mut self, id: PromptId) {
        self.origins.remove(&id);
        let before = self.details.waiting_prompts.len();
        self.details
            .waiting_prompts
            .retain(|waiting| waiting.id != id);
        if self.details.waiting_prompts.len() != before {
            self.details_changed = true;
        }
    }

    /// A prompt the hub sent between turns that shows no item, such as `/effort high`. Claude
    /// Code runs it without Claude: its lines start no turn, and its `result` ends none.
    pub(crate) fn hidden_prompt_sent(&mut self, text: String) {
        self.expect_echo(text);
        self.hidden_prompts.push_back(HiddenOutput::Shown);
    }

    /// A hidden prompt whose output shows no notice either, such as the `/rename` that gives a
    /// new agent's session the name it started with: the user renamed nothing.
    pub(crate) fn quiet_prompt_sent(&mut self, text: String) {
        self.expect_echo(text);
        self.hidden_prompts.push_back(HiddenOutput::Quiet);
    }

    /// Whether the output that comes now is a quiet hidden prompt's: Claude Code runs hidden
    /// prompts in order, so the oldest one not answered yet wrote it.
    fn in_quiet_prompt(&self) -> bool {
        self.hidden_prompts.front() == Some(&HiddenOutput::Quiet)
    }

    /// A prompt whose echo must not show.
    fn expect_echo(&mut self, text: String) {
        if self.awaited_echoes.len() == MAX_AWAITED_ECHOES {
            self.awaited_echoes.pop_front();
        }
        self.awaited_echoes.push_back(text);
    }

    /// Answers a pending approval, question or plan, and marks its item answered.
    pub(crate) fn answer(
        &mut self,
        pending: &PendingId,
        answer: Answer,
    ) -> Result<Answered, AnswerError> {
        let not_found = || AnswerError::NotFound(pending.as_str().to_owned());
        let Some(waiting) = self.pending.get(pending) else {
            return Err(self.not_waiting(pending, &answer));
        };
        let item_id = waiting.item;
        let input = waiting.input.clone();
        let body = find_item(&self.items, item_id)
            .map(|item| item.body.clone())
            .ok_or_else(not_found)?;
        let (decision, then_mode, body) = match (body, answer) {
            (ItemBody::Approval(approval), Answer::Approval(answer)) => {
                let decision = answers::approval(input, &answer);
                let body = ItemBody::Approval(Approval {
                    answer: AnswerState::Answered(answer),
                    ..approval
                });
                (decision, None, body)
            }
            (ItemBody::Question(question), Answer::Question { answers }) => {
                if answers.len() != question.questions.len() {
                    return Err(AnswerError::Mismatch(format!(
                        "{} questions wait for an answer, the request answers {}",
                        question.questions.len(),
                        answers.len()
                    )));
                }
                let decision = answers::questions(input, &question.questions, &answers);
                let body = ItemBody::Question(Question {
                    answer: AnswerState::Answered(answers),
                    ..question
                });
                (decision, None, body)
            }
            (ItemBody::Plan(plan), Answer::Plan(answer)) => {
                let (decision, then_mode) = answers::plan(input, &answer);
                let body = ItemBody::Plan(Plan {
                    answer: AnswerState::Answered(answer),
                    ..plan
                });
                (decision, then_mode, body)
            }
            (_, _) => {
                return Err(AnswerError::Mismatch(
                    "the answer's kind does not match what waits".to_owned(),
                ));
            }
        };
        self.pending.remove(pending);
        if let Some(item) = self.item_mut(item_id) {
            item.body = body;
        }
        if self.pending.is_empty() {
            self.summary.activity = None;
        }
        Ok(Answered {
            line: InputLine::permission(
                ControlRequestId::new(pending.as_str().to_owned()),
                decision,
            ),
            then_mode,
        })
    }

    /// Why nothing waits under `pending`, from the newest item under it: whether it holds `answer`,
    /// another answer, or none. An id is unique within one process only, so an item of an earlier
    /// process can have the same.
    fn not_waiting(&self, pending: &PendingId, answer: &Answer) -> AnswerError {
        /// The error for an item in `state` that the request answers with `given`, `None` for an
        /// answer of another kind.
        fn error<A: PartialEq>(
            state: &AnswerState<A>,
            given: Option<&A>,
            id: String,
        ) -> AnswerError {
            match state {
                AnswerState::Answered(held) if given == Some(held) => AnswerError::AlreadyGiven(id),
                AnswerState::Answered(_) => AnswerError::AlreadyAnswered(id),
                AnswerState::Waiting | AnswerState::Cancelled => AnswerError::NotFound(id),
            }
        }

        let newest = self.items.iter().rev().find(|item| match &item.body {
            ItemBody::Approval(Approval { pending: id, .. })
            | ItemBody::Question(Question { pending: id, .. })
            | ItemBody::Plan(Plan { pending: id, .. }) => id == pending,
            _ => false,
        });
        let id = pending.as_str().to_owned();
        match newest.map(|item| &item.body) {
            Some(ItemBody::Approval(approval)) => error(
                &approval.answer,
                match answer {
                    Answer::Approval(given) => Some(given),
                    Answer::Question { .. } | Answer::Plan(_) => None,
                },
                id,
            ),
            Some(ItemBody::Question(question)) => error(
                &question.answer,
                match answer {
                    Answer::Question { answers } => Some(answers),
                    Answer::Approval(_) | Answer::Plan(_) => None,
                },
                id,
            ),
            Some(ItemBody::Plan(plan)) => error(
                &plan.answer,
                match answer {
                    Answer::Plan(given) => Some(given),
                    Answer::Approval(_) | Answer::Question { .. } => None,
                },
                id,
            ),
            _ => AnswerError::NotFound(id),
        }
    }

    /// A new `claude` process runs for the agent.
    pub(crate) fn process_started(&mut self, session: ProcessSession) {
        self.exited = false;
        self.end_work();
        self.cost_before_process = match session {
            ProcessSession::New => self.summary.cost.get(),
            ProcessSession::Resumed => 0.0,
        };
        self.process_cost = 0.0;
        self.awaits_restored_cost = session == ProcessSession::Resumed;
        self.takes_session_titles = false;
        self.restated_title = None;
        self.hidden_prompts.clear();
        self.expected_context = None;
        self.sign_in_failed = false;
        self.pending.clear();
        self.tool_calls.clear();
    }

    /// The account's credentials file was written at `modified`. An agent whose turn found no
    /// login before that stops waiting for you. Returns whether it did.
    pub(crate) fn account_signed_in(&mut self, modified: Timestamp) -> bool {
        let failed_before = self
            .sign_in_failed_at
            .or(self.summary.last_activity_at)
            .is_none_or(|failed| failed < modified);
        if self.summary.sign_in_wait != SignInWait::Waiting || !failed_before {
            return false;
        }
        self.summary.sign_in_wait = SignInWait::NotWaiting;
        true
    }

    /// The process answered `initialize`: from now on, a name Claude Code gives the session, as
    /// after a `/rename`, renames the agent. True when the name Claude Code restated for the
    /// session as it started is not the agent's, as after a rename made while the agent was
    /// stopped: the session needs a `/rename`.
    #[must_use]
    pub(crate) fn initialized(&mut self) -> bool {
        self.takes_session_titles = true;
        self.restated_title
            .take()
            .is_some_and(|restated| restated != self.summary.title)
    }

    /// The cost Claude Code restored with a resumed session, read from the session file. It is
    /// the base of the first turn's cost, unless a `result` came first: the first turn's cost then
    /// counts from 0.
    ///
    /// The agent's cost keeps what the agent counted, which can be more than Claude Code restores:
    /// a process killed with the daemon writes no `cost-state`, and a `/clear` starts a session
    /// whose cost leaves out the one before. The agent's total can then read higher than Claude
    /// Code's own `/cost`.
    pub(crate) fn set_restored_cost(&mut self, cost: CostUsd) {
        if !self.awaits_restored_cost {
            return;
        }
        self.awaits_restored_cost = false;
        self.process_cost = cost.get();
        self.cost_before_process = (self.summary.cost.get() - cost.get()).max(0.0);
        self.summary.cost = CostUsd::new(self.cost_before_process + cost.get());
    }

    /// The user resumed the exited agent. A daemon restart that resumes it is no activity.
    pub(crate) fn resumed_by_user(&mut self, now: Timestamp) {
        self.summary.last_activity_at = Some(now);
    }

    /// The `claude` process ended: what waited is cancelled, what ran failed.
    pub(crate) fn process_exited(&mut self, notice: String, now: Timestamp) {
        self.exited = true;
        self.end_work();
        self.summary.last_activity_at = Some(now);
        self.cancel_all_pending();
        self.fail_running_calls();
        self.stop_background_tasks(Some(now));
        self.stop_subagents(Some(now));
        self.summary.activity = None;
        self.push_item(
            None,
            ItemBody::Notice {
                text: notice,
                detail: None,
                kind: NoticeKind::Plain,
            },
        );
        self.drop_waiting_prompts();
    }

    /// The prompts Claude will not read, since no process runs: each becomes a notice that keeps
    /// its text.
    pub(crate) fn drop_waiting_prompts(&mut self) {
        let waiting = std::mem::take(&mut self.details.waiting_prompts);
        self.origins.clear();
        if waiting.is_empty() {
            return;
        }
        self.details_changed = true;
        for prompt in waiting {
            self.push_item(
                None,
                ItemBody::Notice {
                    text: UNREAD_PROMPT_NOTICE.to_owned(),
                    detail: Some(prompt.text),
                    kind: NoticeKind::Plain,
                },
            );
        }
    }

    /// The prompts the daemon sends at a set time, soonest first, and the summary's soonest time.
    pub(crate) fn set_scheduled_prompts(&mut self, prompts: Vec<ScheduledPrompt>) {
        self.summary.next_scheduled_at = prompts
            .iter()
            .find(|prompt| prompt.failed.is_none())
            .map(|prompt| prompt.at);
        if self.details.scheduled_prompts != prompts {
            self.details.scheduled_prompts = prompts;
            self.details_changed = true;
        }
    }

    /// A line from the daemon in the transcript.
    pub(crate) fn add_notice(&mut self, text: String) {
        self.push_item(
            None,
            ItemBody::Notice {
                text,
                detail: None,
                kind: NoticeKind::Plain,
            },
        );
    }

    pub(crate) fn set_commands(&mut self, response: &InitializeResponse) {
        self.commands = details::commands(&response.commands, &self.skills);
        self.commands_changed = true;
    }

    /// The answer's skills become the agent's skills, in place of the skills among its commands.
    /// Its other commands stay. A skill keeps its place in the list, and a new one comes last.
    /// The changes are against `before`, the commands when the request left.
    pub(crate) fn reload_skills(
        &mut self,
        response: &ReloadSkillsResponse,
        before: &[SlashCommand],
    ) -> CommandChanges {
        let skills: BTreeSet<String> = response
            .skills
            .iter()
            .map(|skill| skill.name.clone())
            .collect();
        let fresh = details::commands(&response.skills, &skills);
        let mut commands = Vec::with_capacity(self.commands.len() + fresh.len());
        for command in &self.commands {
            match fresh.iter().find(|skill| skill.name == command.name) {
                Some(skill) => commands.push(skill.clone()),
                None if self.skills.contains(&command.name) => {}
                None => commands.push(command.clone()),
            }
        }
        let new_skills: Vec<SlashCommand> = fresh
            .into_iter()
            .filter(|skill| !commands.iter().any(|command| command.name == skill.name))
            .collect();
        commands.extend(new_skills);
        self.skills = skills;
        self.replace_commands(commands);
        details::command_changes(before, &self.commands)
    }

    /// The answer lists every command, the plugins' included. The skills stay those of the latest
    /// `system/init` or `reload_skills`. The changes are against `before`, as for a skills reload.
    pub(crate) fn reload_plugins(
        &mut self,
        response: &ReloadPluginsResponse,
        before: &[SlashCommand],
    ) -> CommandChanges {
        let commands = details::commands(&response.commands, &self.skills);
        self.replace_commands(commands);
        details::command_changes(before, &self.commands)
    }

    pub(crate) fn skill_count(&self) -> usize {
        self.skills.len()
    }

    fn replace_commands(&mut self, commands: Vec<SlashCommand>) {
        if commands != self.commands {
            self.commands = commands;
            self.commands_changed = true;
        }
    }

    pub(crate) fn set_context(&mut self, usage: &ClaudeContextUsage) -> ContextUsage {
        let usage = details::context_usage(usage);
        self.summary.context_percent = Some(usage.percent);
        self.details.context = Some(usage.clone());
        self.details_changed = true;
        usage
    }

    pub(crate) fn set_mcp_status(&mut self, status: &McpStatus) -> Vec<McpServer> {
        let servers: Vec<McpServer> = status
            .mcp_servers
            .iter()
            .map(|server| details::mcp_server(server, &self.tool_counts))
            .collect();
        self.details.mcp_servers = servers.clone();
        self.details_changed = true;
        servers
    }

    pub(crate) fn set_model(&mut self, model: String) {
        self.summary.model = Some(model);
    }

    pub(crate) fn set_mode(&mut self, mode: PermissionMode) {
        self.summary.mode = mode;
    }

    pub(crate) fn set_effort(&mut self, effort: Effort) {
        self.summary.effort = Some(effort);
        self.summary.effort_source = EffortSource::Chosen;
    }

    /// The effort Claude Code applies by itself to an agent that was given none, from its
    /// settings or the model's default; `None` when it applies none, or does not say.
    pub(crate) fn set_default_effort(&mut self, effort: Option<Effort>) {
        self.summary.effort = effort;
        self.summary.effort_source = if effort.is_some() {
            EffortSource::ClaudeCodeDefault
        } else {
            EffortSource::Chosen
        };
    }

    pub(crate) fn set_title(&mut self, title: String) {
        self.summary.title = title;
    }

    /// Moves the agent to `folder`. Its repository stays until the hub reads the new one.
    pub(crate) fn set_folder(&mut self, folder: PathBuf) {
        self.summary.folder = folder;
    }

    pub(crate) fn set_account(&mut self, account: AccountId) {
        self.summary.account = account;
    }

    pub(crate) fn set_repository(&mut self, repository: Option<Repository>) {
        self.summary.repository = repository;
    }

    pub(crate) fn set_session_use(&mut self, session_use: SessionUse) {
        self.summary.session_use = session_use;
    }

    pub(crate) fn set_position(&mut self, position: Position) {
        self.summary.position = position;
    }

    pub(crate) fn set_mark(&mut self, mark: Mark) {
        self.summary.mark = mark;
    }

    fn apply_system(&mut self, event: SystemEvent, now: Timestamp) {
        match event {
            SystemEvent::Init(init) => self.apply_init(init, now),
            SystemEvent::TaskStarted(task) => self.task_started(task, now),
            SystemEvent::TaskProgress(progress) => self.task_progressed(progress),
            SystemEvent::TaskNotification(notification) => self.task_notified(notification, now),
            SystemEvent::TaskUpdated(updated) => {
                if let Some(OpenWord::Known(status)) = updated.patch.status
                    && let Some(status) = words::ended_task_status(status)
                {
                    let id = BackgroundTaskId::new(updated.task_id.as_str().to_owned());
                    self.end_background_task(&id, status, None, now);
                    self.end_task_subagent(&id, status, None, None, now);
                }
            }
            SystemEvent::SessionStateChanged(changed) => match changed.state {
                OpenWord::Known(SessionState::Running) => self.begin_work_unless_hidden(now),
                OpenWord::Known(SessionState::Idle) => {
                    self.end_work();
                    // As at a turn's end: Claude Code starts the next turn with a prompt Claude has
                    // not read.
                    if self.has_unread_prompts() {
                        self.working = true;
                    }
                }
                OpenWord::Known(SessionState::RequiresAction) | OpenWord::Unknown(_) => {}
            },
            SystemEvent::ApiRetry(retry) => {
                let status = retry
                    .error_status
                    .map_or_else(String::new, |status| format!(" {status}"));
                self.summary.activity = Some(format!("Retrying after API error{status}"));
            }
            SystemEvent::Other(value) => match untyped_subtype(&value) {
                Some(UntypedSystemSubtype::CompactBoundary) => {
                    self.push_item(
                        None,
                        ItemBody::Notice {
                            text: COMPACTED_NOTICE.to_owned(),
                            detail: None,
                            kind: NoticeKind::Plain,
                        },
                    );
                    self.expected_context = Some(ExpectedContext::Summary);
                }
                Some(UntypedSystemSubtype::SessionTitleChanged) => {
                    let title = value.get(TITLE_KEY).and_then(Value::as_str).map(str::trim);
                    if let Some(title) = title.filter(|title| !title.is_empty()) {
                        let title = sessions::shorten(title);
                        if self.takes_session_titles {
                            self.summary.title = title;
                        } else {
                            self.restated_title = Some(title);
                        }
                    }
                }
                Some(UntypedSystemSubtype::CommandsChanged) => {
                    use serde::Deserialize;

                    let commands: Option<Vec<ClaudeSlashCommand>> = value
                        .get(COMMANDS_KEY)
                        .and_then(|list| Vec::deserialize(list).ok());
                    if let Some(commands) = commands {
                        let commands = details::commands(&commands, &self.skills);
                        self.replace_commands(commands);
                    }
                }
                Some(UntypedSystemSubtype::LocalCommand) | None => {}
            },
            SystemEvent::ThinkingTokens(_)
            | SystemEvent::HookStarted(_)
            | SystemEvent::HookProgress(_)
            | SystemEvent::HookResponse(_) => {}
        }
    }

    /// Claude Code starts a new conversation, as `/clear` does. Its total cost counts from 0
    /// again, so the agent's cost so far becomes the base, even when a resumed session's restored
    /// cost was not read yet.
    fn reset_conversation(&mut self, reset: &ConversationReset) {
        self.cost_before_process = self.summary.cost.get();
        self.process_cost = 0.0;
        self.awaits_restored_cost = false;
        let text = match reset.trigger {
            Some(OpenWord::Known(ResetTrigger::Clear)) => CLEARED_NOTICE,
            Some(OpenWord::Unknown(_)) | None => RESET_NOTICE,
        };
        self.push_item(
            None,
            ItemBody::Notice {
                text: text.to_owned(),
                detail: None,
                kind: NoticeKind::Plain,
            },
        );
    }

    /// `system/init` starts each turn and says what the session uses.
    fn apply_init(&mut self, init: SystemInit, now: Timestamp) {
        self.begin_work_unless_hidden(now);
        self.summary.session = Some(ClaudeSessionId::new(init.session_id.as_str().to_owned()));
        if let Some(model) = init.model {
            self.summary.model = Some(model);
        }
        if let Some(OpenWord::Known(mode)) = init.permission_mode {
            self.summary.mode = words::mode_to_cockpit(mode);
        }
        if let Some(version) = init.claude_code_version {
            self.summary.claude_code_version = Some(ClaudeCodeVersion::new(version));
        }
        let commands_before = self.commands.clone();
        let servers_before = self.details.mcp_servers.clone();
        self.skills = init.skills.into_iter().collect();
        if self.commands.is_empty() {
            self.commands = details::commands_from_names(&init.slash_commands, &self.skills);
        } else {
            details::mark_skills(&mut self.commands, &self.skills);
        }
        details::merge_init_servers(&mut self.details.mcp_servers, &init.mcp_servers);
        if commands_before != self.commands {
            self.commands_changed = true;
        }
        if servers_before != self.details.mcp_servers {
            self.details_changed = true;
        }
    }

    fn apply_assistant(&mut self, message: AssistantMessage, source: LineSource, now: Timestamp) {
        self.expected_context = None;
        let sent_at = written_at(message.timestamp.as_deref(), source, now);
        let parent = self.parent_item(message.parent_tool_use_id.as_ref());
        let synthetic = message.message.model.as_deref() == Some(SYNTHETIC_MODEL);
        if message.parent_tool_use_id.is_none() {
            if synthetic {
                self.begin_work_unless_hidden(now);
            } else {
                self.begin_work(now);
                self.summary.cache_expires_at = Some(add(now, self.prompt_cache_ttl));
            }
        }
        // The notice the hub adds for a failed login takes the place of Claude Code's text, and a
        // refused request's notice says what happened, Claude Code's text below it.
        let failure = auth_failure(&message);
        for block in message.message.content {
            match block {
                ContentBlock::Text(_) if failure == Some(AuthFailure::NotSignedIn) => {}
                ContentBlock::Text(text) if failure == Some(AuthFailure::Refused) => {
                    self.push_item(
                        parent,
                        ItemBody::Notice {
                            text: REFUSED_NOTICE.to_owned(),
                            detail: Some(text.text),
                            kind: NoticeKind::Plain,
                        },
                    );
                }
                ContentBlock::Text(_) if synthetic && self.in_quiet_prompt() => {}
                ContentBlock::Text(text) if synthetic && !text.text.trim().is_empty() => {
                    self.push_item(
                        parent,
                        ItemBody::Notice {
                            text: text.text,
                            detail: None,
                            kind: NoticeKind::Plain,
                        },
                    );
                }
                ContentBlock::Text(text) if !text.text.trim().is_empty() => {
                    self.push_item(
                        parent,
                        ItemBody::AssistantText {
                            markdown: text.text,
                            sent_at,
                        },
                    );
                }
                ContentBlock::Thinking(thinking) if !thinking.thinking.trim().is_empty() => {
                    self.push_item(
                        parent,
                        ItemBody::Thinking {
                            text: thinking.thinking,
                        },
                    );
                }
                ContentBlock::ToolUse(tool_use) => self.start_tool_call(tool_use, parent, now),
                ContentBlock::Text(_)
                | ContentBlock::Thinking(_)
                | ContentBlock::ToolResult(_)
                | ContentBlock::Image(_)
                | ContentBlock::Unknown(_) => {}
            }
        }
    }

    fn start_tool_call(&mut self, tool_use: ToolUseBlock, parent: Option<ItemId>, now: Timestamp) {
        let ToolUseBlock { id, name, input } = tool_use;
        // A malformed input still shows, as an unknown tool's would.
        let parsed = ToolInput::parse(&name, &input).unwrap_or(ToolInput::Unknown);
        let summary = tools::summary(&input, &self.summary.folder);
        let call = ToolCall {
            tool: name.clone(),
            summary: summary.clone(),
            input: Value::Object(input),
            status: ToolCallStatus::Running,
            output: None,
            exit_code: None,
            edit: tools::file_edit(&parsed).map(tools::without_large_texts),
        };
        let body = if tools::is_subagent(&name) {
            ItemBody::Subagent(call)
        } else {
            ItemBody::ToolCall(call)
        };
        let item = self.push_item(parent, body);
        self.tool_calls.insert(id, item);
        if let Some(owner) = parent {
            let call = SubagentToolCall {
                item: Some(item),
                tool: name.clone(),
                summary: summary.clone(),
            };
            if subagents::note_call(&mut self.details.subagents, owner, call) {
                self.details_changed = true;
            }
        }
        if let ToolInput::Agent(input) = &parsed {
            let started = Started {
                item,
                parent,
                summary: summary.clone(),
                input: input.clone(),
                turn: self.summary.turns.saturating_add(1),
                now,
            };
            subagents::start(&mut self.details.subagents, started);
            self.details_changed = true;
        }
        let count = self.tool_counts.entry(name.clone()).or_default();
        *count = count.saturating_add(1);
        if details::is_mcp_tool(&name) {
            details::count_mcp_calls(&mut self.details.mcp_servers, &self.tool_counts);
            self.details_changed = true;
        }
        if let ToolInput::TodoWrite(todo_write) = &parsed {
            self.details.tasks = details::task_list(&todo_write.todos);
            self.summary.task_progress = details::task_progress(&self.details.tasks);
            self.summary.activity = details::task_in_progress(&self.details.tasks);
            self.details_changed = true;
        } else if summary.is_empty() {
            self.summary.activity = Some(name);
        } else {
            self.summary.activity = Some(format!("{name}: {summary}"));
        }
    }

    fn apply_user(&mut self, message: ClaudeUserMessage, source: LineSource, now: Timestamp) {
        let parent = self.parent_item(message.parent_tool_use_id.as_ref());
        let ClaudeUserMessage {
            message: body,
            is_replay,
            origin,
            is_synthetic,
            tool_use_result,
            timestamp,
            ..
        } = message;
        let line_time = line_time(timestamp.as_deref());
        let mut texts: Vec<String> = Vec::new();
        let mut images: Vec<Image> = Vec::new();
        for block in body.content {
            match block {
                ContentBlock::ToolResult(result) => {
                    self.finish_tool_call(&result, tool_use_result.as_ref(), now);
                }
                ContentBlock::Text(text) => texts.push(text.text),
                ContentBlock::Image(image) => images.extend(cockpit_image(&image)),
                ContentBlock::Thinking(_) | ContentBlock::ToolUse(_) | ContentBlock::Unknown(_) => {
                }
            }
        }
        if texts.is_empty() && images.is_empty() {
            return;
        }
        let text = texts.join("\n");
        let task_notification = origin
            .as_ref()
            .is_some_and(|origin| origin.kind == OpenWord::Known(OriginKind::TaskNotification));
        if task_notification {
            self.subagent_tasks_notified(&text, now);
        }
        if let Some(notices) = notices::notices(origin.as_ref(), &text) {
            // A message another source wrote whole, such as a subagent's report, unfolds to it.
            let detail = match notices.as_slice() {
                [(_, NoticeKind::Message)] => notices::message_body(&text),
                _ => (is_synthetic && notices.len() == 1).then(|| text.clone()),
            };
            for (notice, kind) in notices {
                self.push_item(
                    parent,
                    ItemBody::Notice {
                        text: notice,
                        detail: detail.clone(),
                        kind,
                    },
                );
            }
            return;
        }
        if is_synthetic {
            let expected = self.expected_context.take();
            // A session file marks other context the same way, such as reminders: it stays hidden.
            if expected.is_some() || source == LineSource::Process {
                let body = ItemBody::Notice {
                    text: context_title(expected),
                    detail: Some(text),
                    kind: NoticeKind::Plain,
                };
                self.push_item(parent, body);
            }
            return;
        }
        if let Some(output) = claude_protocol::local_command_output(&text) {
            // Shown as `/effort`'s output is, which comes as a synthetic assistant message.
            if !output.is_empty() && !self.in_quiet_prompt() {
                self.push_item(
                    parent,
                    ItemBody::Notice {
                        text: output.to_owned(),
                        detail: None,
                        kind: NoticeKind::Plain,
                    },
                );
            }
            return;
        }
        // A slash command reads as the user typed it, which is also the prompt its echo matches.
        let text = match TypedCommand::parse(&text) {
            Some(command) => command.to_string(),
            None => text,
        };
        let interrupt = text.trim().parse::<InterruptNotice>().is_ok();
        if source == LineSource::SessionFile {
            let body = if interrupt {
                ItemBody::Notice {
                    text: PAST_STOP_NOTICE.to_owned(),
                    detail: None,
                    kind: NoticeKind::Plain,
                }
            } else {
                user_message(text, images, line_time, None)
            };
            self.push_item(parent, body);
            return;
        }
        // The turn end says the user stopped the turn.
        if !is_replay && interrupt {
            return;
        }
        if is_replay {
            if self.take_echo(&text) {
                return;
            }
            // A sent prompt, which Claude reads now, or one typed elsewhere. A line Claude Code
            // wrote without a time is one it just wrote.
            let unread = self.take_unread_prompt(&text);
            let unread_at = unread.as_ref().and_then(|unread| unread.sent_at);
            let sent_at = unread_at.or(line_time).or(Some(now));
            let origin = unread.and_then(|unread| unread.origin);
            self.begin_work(now);
            self.push_item(parent, user_message(text, images, sent_at, origin));
        } else if parent.is_some() {
            // A subagent's prompt, which the agent just wrote.
            self.push_item(
                parent,
                user_message(text, images, line_time.or(Some(now)), None),
            );
        } else {
            // Claude Code's own lines.
            self.push_item(
                None,
                ItemBody::Notice {
                    text,
                    detail: None,
                    kind: NoticeKind::Plain,
                },
            );
        }
    }

    fn finish_tool_call(
        &mut self,
        result: &ToolResultBlock,
        tool_use_result: Option<&Value>,
        now: Timestamp,
    ) {
        let Some(&item_id) = self.tool_calls.get(&result.tool_use_id) else {
            return;
        };
        let skill = find_item(&self.items, item_id).and_then(|item| match &item.body {
            ItemBody::ToolCall(call) => tools::loaded_skill(&call.tool, &call.input),
            ItemBody::UserMessage(_)
            | ItemBody::AssistantText { .. }
            | ItemBody::Thinking { .. }
            | ItemBody::Subagent(_)
            | ItemBody::Approval(_)
            | ItemBody::Question(_)
            | ItemBody::Plan(_)
            | ItemBody::TurnEnd(_)
            | ItemBody::Notice { .. } => None,
        });
        if let Some(skill) = skill.filter(|_| !result.is_error) {
            self.expected_context = Some(ExpectedContext::Skill(skill));
        }
        let output = tools::result_text(&result.content);
        // Claude Code's record says so, or the call's input asked for it.
        let launched = !result.is_error
            && (tools::launched_in_background(tool_use_result)
                || subagents::find_mut(&mut self.details.subagents, item_id)
                    .is_some_and(|subagent| subagent.run == SubagentRun::Background));
        if launched {
            self.subagent_runs_in_background(item_id);
        }
        self.subagent_call_finished(item_id, result.is_error, &output, now);
        let Some(item) = self.item_mut(item_id) else {
            return;
        };
        let (ItemBody::ToolCall(call) | ItemBody::Subagent(call)) = &mut item.body else {
            // A question or a plan: its item shows the answer.
            return;
        };
        if result.is_error {
            call.status = ToolCallStatus::Failed;
            if call.tool.parse::<ToolName>() == Ok(ToolName::Bash) {
                call.exit_code = tools::exit_code(&output);
            }
            call.output = Some(output);
            return;
        }
        call.status = ToolCallStatus::Done;
        // A background launch returns Claude Code's notes for Claude, such as the subagent's id:
        // the subagent's own lines and its end say what it did.
        call.output = (!launched).then_some(output);
        if call.edit.is_none() {
            return;
        }
        // The item's edit may have lost its texts to the size limit: the input still holds them.
        let Some(mut edit) = tools::input_edit(&call.tool, &call.input) else {
            return;
        };
        if edit.old_text.is_empty()
            && let Some(original) = tools::original_file(tool_use_result)
        {
            edit.old_text = original;
        }
        let lines = tools::changed_lines(&edit.old_text, &edit.new_text);
        let path = edit.path.clone();
        call.edit = Some(tools::without_large_texts(edit));
        details::add_changed_file(&mut self.details.changed_files, &path, lines);
        self.details_changed = true;
    }

    /// Returns whether the result ends a turn.
    #[must_use]
    fn apply_result(&mut self, result: &ResultMessage, now: Timestamp) -> bool {
        let total = result.total_cost_usd.unwrap_or(self.process_cost);
        if self.awaits_restored_cost {
            // The restored cost is unknown: the total keeps what the agent counted.
            self.cost_before_process = (self.summary.cost.get() - total).max(0.0);
        }
        self.awaits_restored_cost = false;
        let turn_cost = (total - self.process_cost).max(0.0);
        self.process_cost = total;
        self.summary.cost = CostUsd::new(self.cost_before_process + total);
        if result.num_turns == 0 && self.hidden_prompts.pop_front().is_some() {
            // A prompt sent after the hidden one started a turn, which goes on.
            if self.working {
                return false;
            }
        }
        // The result says it rather than the daemon's own `interrupt`, which may arrive after the
        // turn ended.
        let interrupted = matches!(
            result.terminal_reason,
            Some(OpenWord::Known(
                TerminalReason::AbortedStreaming | TerminalReason::AbortedTools
            ))
        );
        if result.is_error || interrupted {
            self.fail_running_calls();
        }
        let ended_status = if interrupted {
            SubagentStatus::Stopped
        } else if result.is_error {
            SubagentStatus::Failed
        } else {
            SubagentStatus::Done
        };
        let not_signed_in = self.sign_in_failed && !interrupted;
        let error = if not_signed_in {
            Some(NOT_SIGNED_IN_ERROR.to_owned())
        } else {
            turn_error(result, interrupted)
        };
        let outcome = if interrupted {
            TurnOutcome::Stopped
        } else if not_signed_in {
            TurnOutcome::NotSignedIn
        } else if error.is_some() {
            TurnOutcome::Failed
        } else {
            TurnOutcome::Completed
        };
        self.sign_in_failed = false;
        self.summary.sign_in_wait = if not_signed_in {
            SignInWait::Waiting
        } else {
            SignInWait::NotWaiting
        };
        self.sign_in_failed_at = not_signed_in.then_some(now);
        let ended = Ended {
            status: ended_status,
            error: error.clone(),
            now: Some(now),
        };
        if subagents::end_turn(&mut self.details.subagents, &ended) {
            self.details_changed = true;
        }
        self.cancel_all_pending();
        self.end_work();
        // Claude Code starts the next turn itself with a prompt Claude has not read.
        if self.has_unread_prompts() {
            self.working = true;
        }
        self.summary.activity = None;
        // A slash command Claude Code runs itself, such as `/effort`, makes no API call: it is not
        // a turn of the conversation.
        if result.num_turns == 0 && !result.is_error && !interrupted {
            return true;
        }
        self.summary.last_activity_at = Some(now);
        self.summary.turns = self.summary.turns.saturating_add(1);
        self.push_item(
            None,
            ItemBody::TurnEnd(TurnEnd {
                duration: result.duration.unwrap_or_default(),
                cost: CostUsd::new(turn_cost),
                usage: token_usage(result.usage),
                outcome,
                error,
                ended_at: Some(now),
            }),
        );
        true
    }

    fn apply_control_request(&mut self, request: IncomingControlRequest, now: Timestamp) {
        // The process task answers the other subtypes itself.
        if let IncomingRequest::CanUseTool(can_use_tool) = request.request {
            self.ask(&request.request_id, can_use_tool, now);
        }
    }

    /// Claude Code asks whether a tool call may run.
    fn ask(&mut self, request_id: &ControlRequestId, request: CanUseTool, now: Timestamp) {
        let pending = PendingId::new(request_id.as_str().to_owned());
        let tool_item = self.tool_calls.get(&request.tool_use_id).copied();
        let parent = tool_item
            .and_then(|id| find_item(&self.items, id))
            .and_then(|item| item.parent);
        let parsed =
            ToolInput::parse(&request.tool_name, &request.input).unwrap_or(ToolInput::Unknown);
        let body = match &parsed {
            ToolInput::AskUserQuestion(_) => ItemBody::Question(Question {
                pending: pending.clone(),
                questions: answers::asked_questions(&parsed).unwrap_or_default(),
                answer: AnswerState::Waiting,
            }),
            ToolInput::ExitPlanMode(plan) => ItemBody::Plan(Plan {
                pending: pending.clone(),
                markdown: plan.plan.clone().unwrap_or_default(),
                answer: AnswerState::Waiting,
            }),
            ToolInput::TodoWrite(_)
            | ToolInput::Edit(_)
            | ToolInput::Write(_)
            | ToolInput::Bash(_)
            | ToolInput::Read(_)
            | ToolInput::Skill(_)
            | ToolInput::Agent(_)
            | ToolInput::Unknown => ItemBody::Approval(Approval {
                pending: pending.clone(),
                tool: request.tool_name.clone(),
                summary: tools::summary(&request.input, &self.summary.folder),
                input: Value::Object(request.input.clone()),
                edit: tools::file_edit(&parsed).map(tools::without_large_texts),
                reason: request.decision_reason.clone().or_else(|| {
                    request
                        .blocked_path
                        .as_ref()
                        .map(|path| format!("{} is outside the allowed folders", path.display()))
                }),
                answer: AnswerState::Waiting,
                tool_call: tool_item,
            }),
        };
        // A question or a plan takes the place of its tool call's item, which says nothing more.
        let replaces_call = matches!(body, ItemBody::Question(_) | ItemBody::Plan(_));
        let item = match tool_item {
            Some(id) if replaces_call => {
                if let Some(item) = self.item_mut(id) {
                    item.body = body;
                }
                id
            }
            Some(_) | None => self.push_item(parent, body),
        };
        self.summary.activity = Some(format!("Waiting for you: {}", request.tool_name));
        if self.pending.is_empty() {
            self.summary.last_activity_at = Some(now);
        }
        self.pending.insert(
            pending,
            Pending {
                item,
                input: request.input,
            },
        );
    }

    fn cancel_pending(&mut self, pending: &PendingId) {
        let Some(waiting) = self.pending.remove(pending) else {
            return;
        };
        if let Some(item) = self.item_mut(waiting.item) {
            cancel_answer(&mut item.body);
        }
    }

    fn cancel_all_pending(&mut self) {
        let pending: Vec<PendingId> = self.pending.keys().cloned().collect();
        for id in pending {
            self.cancel_pending(&id);
        }
    }

    fn fail_running_calls(&mut self) {
        let running: Vec<ItemId> = self
            .items
            .iter()
            .filter(|item| is_running_call(&item.body))
            .map(|item| item.id)
            .collect();
        for id in running {
            if let Some(item) = self.item_mut(id)
                && let ItemBody::ToolCall(call) | ItemBody::Subagent(call) = &mut item.body
            {
                call.status = ToolCallStatus::Failed;
            }
        }
    }

    fn task_started(&mut self, task: TaskStarted, now: Timestamp) {
        let id = BackgroundTaskId::new(task.task_id.as_str().to_owned());
        let call = task
            .tool_use_id
            .as_ref()
            .and_then(|call| self.tool_calls.get(call).copied());
        let subagent = call.and_then(|item| subagents::find_mut(&mut self.details.subagents, item));
        if let Some(subagent) = subagent {
            subagent.task = Some(id.clone());
        }
        self.details
            .background_tasks
            .retain(|existing| existing.id != id);
        self.details.background_tasks.push(BackgroundTask {
            id,
            kind: details::background_kind(task.task_type.as_deref()),
            description: task.description,
            status: BackgroundTaskStatus::Running,
            started_at: now,
            ended_at: None,
            tool_calls: 0,
            call,
        });
        details::prune_background_tasks(&mut self.details.background_tasks);
        self.details_changed = true;
    }

    fn task_notified(&mut self, notification: TaskNotification, now: Timestamp) {
        // A notification reports the end of a task: completed when it does not say otherwise.
        let status = match notification.status {
            Some(OpenWord::Known(status)) => {
                words::ended_task_status(status).unwrap_or(BackgroundTaskStatus::Done)
            }
            Some(OpenWord::Unknown(_)) | None => BackgroundTaskStatus::Done,
        };
        let id = BackgroundTaskId::new(notification.task_id.as_str().to_owned());
        self.end_background_task(&id, status, notification.usage, now);
        let summary = Some(notification.summary).filter(|summary| !summary.is_empty());
        self.end_task_subagent(&id, status, notification.usage, summary, now);
    }

    fn task_progressed(&mut self, progress: TaskProgress) {
        let id = BackgroundTaskId::new(progress.task_id.as_str().to_owned());
        if let Some(task) = self.background_task_mut(&id) {
            if !progress.description.is_empty() {
                task.description = progress.description;
            }
            if let Some(usage) = progress.usage {
                task.tool_calls = usage.tool_uses;
            }
            self.details_changed = true;
        }
        if let Some(subagent) = subagents::find_task_mut(&mut self.details.subagents, &id)
            && subagents::note_progress(subagent, progress.usage, progress.last_tool_name)
        {
            self.details_changed = true;
        }
    }

    /// The subagent whose task is `id` ended, with the usage and the summary Claude Code gives.
    fn end_task_subagent(
        &mut self,
        id: &BackgroundTaskId,
        status: BackgroundTaskStatus,
        usage: Option<TaskUsage>,
        summary: Option<String>,
        now: Timestamp,
    ) {
        let Some(subagent) = subagents::find_task_mut(&mut self.details.subagents, id) else {
            return;
        };
        if subagents::note_progress(subagent, usage, None) {
            self.details_changed = true;
        }
        let item = subagent.item;
        self.end_subagent(item, status, summary, now);
    }

    fn end_subagent(
        &mut self,
        item: ItemId,
        status: BackgroundTaskStatus,
        error: Option<String>,
        now: Timestamp,
    ) {
        let Some(status) = subagents::status_from_task(status) else {
            return;
        };
        let ended = Ended {
            status,
            error,
            now: Some(now),
        };
        if subagents::end(&mut self.details.subagents, item, &ended) {
            self.details_changed = true;
        }
    }

    /// Claude Code started the subagent of `item` in the background, whatever its input asked.
    fn subagent_runs_in_background(&mut self, item: ItemId) {
        if let Some(subagent) = subagents::find_mut(&mut self.details.subagents, item)
            && subagent.run != SubagentRun::Background
        {
            subagent.run = SubagentRun::Background;
            self.details_changed = true;
        }
    }

    /// A subagent's call returned. A foreground subagent ends with it; a background one runs on,
    /// unless its call failed to start it.
    fn subagent_call_finished(&mut self, item: ItemId, failed: bool, output: &str, now: Timestamp) {
        let Some(subagent) = subagents::find_mut(&mut self.details.subagents, item) else {
            return;
        };
        if subagent.run == SubagentRun::Background && !failed {
            return;
        }
        let status = if failed {
            BackgroundTaskStatus::Failed
        } else {
            BackgroundTaskStatus::Done
        };
        self.end_subagent(item, status, Some(output.to_owned()), now);
    }

    /// The `<task-notification>` elements of a message Claude Code writes when background tasks
    /// end. Each names the call that started its task.
    fn subagent_tasks_notified(&mut self, text: &str, now: Timestamp) {
        for notification in TaskNotificationText::parse_all(text) {
            let item = notification
                .tool_use_id
                .as_ref()
                .and_then(|call| self.tool_calls.get(call).copied());
            let status = match notification.status {
                Some(OpenWord::Known(status)) => words::ended_task_status(status),
                Some(OpenWord::Unknown(_)) | None => None,
            };
            if let (Some(item), Some(status)) = (item, status) {
                self.end_subagent(item, status, notification.summary, now);
                if let Some(result) = notification.result {
                    self.note_subagent_result(item, result);
                }
            }
        }
    }

    /// The result a background subagent's task ended with, as the output of the call that started
    /// it: that call returned before the subagent did anything.
    fn note_subagent_result(&mut self, item: ItemId, result: String) {
        let background = subagents::find_mut(&mut self.details.subagents, item)
            .is_some_and(|subagent| subagent.run == SubagentRun::Background);
        let launched = background
            && find_item(&self.items, item).is_some_and(|item| {
                matches!(&item.body, ItemBody::Subagent(call)
                    if call.status == ToolCallStatus::Done && call.output.is_none())
            });
        if !launched {
            return;
        }
        if let Some(item) = self.item_mut(item)
            && let ItemBody::Subagent(call) = &mut item.body
        {
            call.output = Some(tools::truncate(result, tools::MAX_OUTPUT_BYTES));
        }
    }

    /// Ends the subagents that still run, as stopped, at `now` when known.
    fn stop_subagents(&mut self, now: Option<Timestamp>) {
        let ended = Ended {
            status: SubagentStatus::Stopped,
            error: None,
            now,
        };
        if subagents::end_running(&mut self.details.subagents, &ended) {
            self.details_changed = true;
        }
    }

    /// A subagent waits for you while one of its approvals, questions or plans waits.
    fn refresh_waiting_subagents(&mut self) {
        let waiting: BTreeSet<ItemId> = self
            .pending
            .values()
            .filter_map(|pending| find_item(&self.items, pending.item))
            .filter_map(|item| item.parent)
            .collect();
        if subagents::mark_waiting(&mut self.details.subagents, &waiting) {
            self.details_changed = true;
        }
    }

    fn end_background_task(
        &mut self,
        id: &BackgroundTaskId,
        status: BackgroundTaskStatus,
        usage: Option<TaskUsage>,
        now: Timestamp,
    ) {
        let Some(task) = self.background_task_mut(id) else {
            return;
        };
        task.status = status;
        task.ended_at = Some(now);
        if let Some(usage) = usage {
            task.tool_calls = usage.tool_uses;
        }
        self.details_changed = true;
    }

    /// Marks the running background tasks stopped, at `now` when known.
    fn stop_background_tasks(&mut self, now: Option<Timestamp>) {
        for task in &mut self.details.background_tasks {
            if task.status == BackgroundTaskStatus::Running {
                task.status = BackgroundTaskStatus::Stopped;
                task.ended_at = now.or(task.ended_at);
                self.details_changed = true;
            }
        }
    }

    fn background_task_mut(&mut self, id: &BackgroundTaskId) -> Option<&mut BackgroundTask> {
        self.details
            .background_tasks
            .iter_mut()
            .find(|task| &task.id == id)
    }

    /// Removes the sent prompts an echo shows: the one with its text, else the ones whose texts it
    /// joins, else the oldest, since Claude Code echoes the prompts in the order it got them.
    /// Returns the first one, `None` when no sent prompt waits.
    fn take_unread_prompt(&mut self, text: &str) -> Option<UnreadPrompt> {
        let prompts = &mut self.details.waiting_prompts;
        let exact = prompts
            .iter()
            .position(|prompt| prompt.state == WaitingState::Sent && prompt.text == text);
        let taken = match exact {
            Some(index) => vec![index],
            None => joined_prompts(prompts, text).or_else(|| {
                prompts
                    .iter()
                    .position(|prompt| prompt.state == WaitingState::Sent)
                    .map(|index| vec![index])
            })?,
        };
        self.details_changed = true;
        let first = taken.first().and_then(|&first| prompts.get(first));
        let sent_at = first.and_then(|prompt| prompt.sent_at);
        let origin = first.and_then(|prompt| self.origins.get(&prompt.id).cloned());
        for &index in taken.iter().rev() {
            let removed = prompts.remove(index);
            self.origins.remove(&removed.id);
        }
        Some(UnreadPrompt { sent_at, origin })
    }

    /// Claude Code answers a stop with the prompts it still holds. With none and no turn running,
    /// no turn will read the sent prompts, so they leave. One whose lines an earlier message of
    /// the transcript holds went with it. Any other becomes a "Message not sent" notice. A running
    /// turn still reads a prompt sent during it, after the stop. Returns whether any left.
    pub(crate) fn release_unheld_prompts(&mut self) -> bool {
        if self.summary.turn_started_at.is_some() {
            return false;
        }
        let (sent, kept): (Vec<WaitingPrompt>, Vec<WaitingPrompt>) =
            std::mem::take(&mut self.details.waiting_prompts)
                .into_iter()
                .partition(|prompt| prompt.state == WaitingState::Sent);
        self.details.waiting_prompts = kept;
        if sent.is_empty() {
            return false;
        }
        for prompt in &sent {
            self.origins.remove(&prompt.id);
        }
        self.details_changed = true;
        for prompt in sent {
            let read = self.items.iter().any(|item| {
                let ItemBody::UserMessage(message) = &item.body else {
                    return false;
                };
                holds_lines(&message.text, &prompt.text)
            });
            if !read {
                self.push_item(
                    None,
                    ItemBody::Notice {
                        text: UNREAD_PROMPT_NOTICE.to_owned(),
                        detail: Some(prompt.text),
                        kind: NoticeKind::Plain,
                    },
                );
            }
        }
        self.working = false;
        self.refresh_status();
        true
    }

    fn take_echo(&mut self, text: &str) -> bool {
        match self
            .awaited_echoes
            .iter()
            .position(|awaited| same_words(awaited, text))
        {
            Some(index) => {
                self.awaited_echoes.remove(index);
                true
            }
            None => false,
        }
    }

    /// The item of the subagent call a line runs under.
    fn parent_item(&self, parent_tool_use: Option<&ToolUseId>) -> Option<ItemId> {
        self.tool_calls.get(parent_tool_use?).copied()
    }

    fn push_item(&mut self, parent: Option<ItemId>, body: ItemBody) -> ItemId {
        let id = self.next_item;
        // Past `u32::MAX` items the last id repeats; an agent never gets near it.
        self.next_item = id.next().unwrap_or(id);
        self.items.push(TranscriptItem { id, parent, body });
        self.changes.push(ItemChange::Appended(id));
        id
    }

    /// The item, recorded as changed.
    fn item_mut(&mut self, id: ItemId) -> Option<&mut TranscriptItem> {
        let index = self.items.binary_search_by_key(&id, |item| item.id).ok()?;
        self.changes.push(ItemChange::Changed(id));
        self.items.get_mut(index)
    }

    /// `claude` wrote a line in the running turn: the agent is not quiet.
    fn note_output(&mut self, now: Timestamp) {
        self.last_line_at = Some(now);
        self.summary.quiet_since = None;
    }

    /// An answer to an approval, a question or a plan went to `claude`: the wait for it was the
    /// user's, not the agent's quiet.
    pub(crate) fn note_answer(&mut self, now: Timestamp) {
        if self.working {
            self.note_output(now);
        }
    }

    /// Marks the agent quiet once it wrote nothing for [`QUIET_AFTER`] in the running turn, while
    /// nothing waits for the user. Returns whether the summary changed, which then needs a
    /// publish.
    pub(crate) fn check_quiet(&mut self, now: Timestamp) -> bool {
        let Some(last) = self
            .last_line_at
            .filter(|_| self.working && self.pending.is_empty())
        else {
            return false;
        };
        if self.summary.quiet_since.is_some() || now < add(last, QUIET_AFTER) {
            return false;
        }
        self.summary.quiet_since = Some(last);
        true
    }

    /// A prompt went to `claude`: a new turn starts now, even when the last one had not ended.
    fn start_turn(&mut self, now: Timestamp) {
        self.working = true;
        self.summary.sign_in_wait = SignInWait::NotWaiting;
        self.summary.turn_started_at = Some(now);
        self.summary.last_activity_at = Some(now);
        self.note_output(now);
    }

    /// A line a hidden prompt writes too, such as `system/init`: between turns, it starts one
    /// only once the hidden prompts have their `result`.
    fn begin_work_unless_hidden(&mut self, now: Timestamp) {
        if self.hidden_prompts.is_empty() || self.working {
            self.begin_work(now);
        }
    }

    /// A line shows that a turn runs, which may be one Claude Code started without a prompt.
    fn begin_work(&mut self, now: Timestamp) {
        self.working = true;
        if self.summary.turn_started_at.is_none() {
            self.summary.turn_started_at = Some(now);
        }
    }

    fn end_work(&mut self) {
        self.working = false;
        self.summary.turn_started_at = None;
        self.summary.quiet_since = None;
        self.last_line_at = None;
    }

    fn refresh_status(&mut self) {
        let pending = self.pending.len();
        self.summary.pending_count = u16::try_from(pending).unwrap_or(u16::MAX);
        let background = self
            .details
            .background_tasks
            .iter()
            .filter(|task| task.status == BackgroundTaskStatus::Running)
            .count();
        self.summary.background_running = u16::try_from(background).unwrap_or(u16::MAX);
        self.summary.status = if self.exited {
            AgentStatus::Exited
        } else if pending > 0 || self.summary.sign_in_wait == SignInWait::Waiting {
            AgentStatus::NeedsYou
        } else if self.working {
            AgentStatus::Working
        } else {
            AgentStatus::Idle
        };
    }
}

/// The title of context Claude Code adds, such as `Skill instructions: /review`.
fn context_title(expected: Option<ExpectedContext>) -> String {
    match expected {
        Some(ExpectedContext::Skill(skill)) => cockpit_protocol::skill_instructions_title(&skill),
        Some(ExpectedContext::Summary) => SUMMARY_TITLE.to_owned(),
        None => CONTEXT_TITLE.to_owned(),
    }
}

fn untyped_subtype(value: &Value) -> Option<UntypedSystemSubtype> {
    value.get(SUBTYPE_KEY)?.as_str()?.parse().ok()
}

fn change_item(change: ItemChange) -> ItemId {
    match change {
        ItemChange::Appended(id) | ItemChange::Changed(id) => id,
    }
}

fn find_item(items: &[TranscriptItem], id: ItemId) -> Option<&TranscriptItem> {
    let index = items.binary_search_by_key(&id, |item| item.id).ok()?;
    items.get(index)
}

/// Whether a sent prompt and an echo hold the same words. Claude Code trims a slash command's
/// arguments, so `/greet  world` comes back as `/greet world`.
fn same_words(sent: &str, echo: &str) -> bool {
    sent.split_whitespace().eq(echo.split_whitespace())
}

/// The indexes of the sent prompts an echo joins, when it holds two or more, in the list's order.
/// Claude Code reads the prompts it holds at a step as one, their texts on separate lines. Their
/// order there is the order it got them, which differs from the list's for a queued prompt sent
/// with `agent.send_queued`.
fn joined_prompts(prompts: &[WaitingPrompt], echo: &str) -> Option<Vec<usize>> {
    let mut rest = echo;
    let mut taken = Vec::new();
    loop {
        let (index, after) = prompts
            .iter()
            .enumerate()
            .filter(|(index, prompt)| prompt.state == WaitingState::Sent && !taken.contains(index))
            .find_map(|(index, prompt)| {
                let after = rest.strip_prefix(prompt.text.as_str())?;
                (after.is_empty() || after.starts_with('\n')).then_some((index, after))
            })?;
        taken.push(index);
        if after.is_empty() {
            taken.sort_unstable();
            return (taken.len() > 1).then_some(taken);
        }
        rest = after.strip_prefix('\n')?;
    }
}

/// Whether `text` holds `lines` as whole lines.
fn holds_lines(text: &str, lines: &str) -> bool {
    format!("\n{text}\n").contains(&format!("\n{lines}\n"))
}

/// When Claude Code wrote a line, as its `timestamp` says.
fn line_time(timestamp: Option<&str>) -> Option<Timestamp> {
    timestamp
        .and_then(claude_protocol::line_time_millis)
        .map(Timestamp::from_unix_millis)
}

/// When Claude wrote a line's text: the line's own time, else `now` for a line `claude` just
/// wrote. A session file's line without a time has none.
fn written_at(timestamp: Option<&str>, source: LineSource, now: Timestamp) -> Option<Timestamp> {
    line_time(timestamp).or(match source {
        LineSource::Process => Some(now),
        LineSource::SessionFile => None,
    })
}

fn user_message(
    text: String,
    images: Vec<Image>,
    sent_at: Option<Timestamp>,
    origin: Option<MessageOrigin>,
) -> ItemBody {
    ItemBody::UserMessage(UserMessage {
        text,
        images,
        sent_at,
        origin,
    })
}

fn cockpit_image(image: &ImageBlock) -> Option<Image> {
    let ImageSource::Base64(base64) = &image.source else {
        return None;
    };
    Some(Image {
        media_type: words::media_type_from_word(&base64.media_type)?,
        data: Base64::new(base64.data.clone()),
    })
}

fn is_running_call(body: &ItemBody) -> bool {
    matches!(
        body,
        ItemBody::ToolCall(ToolCall {
            status: ToolCallStatus::Running,
            ..
        }) | ItemBody::Subagent(ToolCall {
            status: ToolCallStatus::Running,
            ..
        })
    )
}

fn is_unfinished(body: &ItemBody) -> bool {
    is_running_call(body)
        || matches!(
            body,
            ItemBody::Approval(Approval {
                answer: AnswerState::Waiting,
                ..
            }) | ItemBody::Question(Question {
                answer: AnswerState::Waiting,
                ..
            }) | ItemBody::Plan(Plan {
                answer: AnswerState::Waiting,
                ..
            })
        )
}

/// What a previous process left unfinished: a waiting answer is cancelled and a running call
/// failed.
fn finish_leftover(body: &mut ItemBody) {
    match body {
        ItemBody::ToolCall(call) | ItemBody::Subagent(call) => {
            call.status = ToolCallStatus::Failed;
        }
        ItemBody::Approval(_) | ItemBody::Question(_) | ItemBody::Plan(_) => cancel_answer(body),
        ItemBody::UserMessage(_)
        | ItemBody::AssistantText { .. }
        | ItemBody::Thinking { .. }
        | ItemBody::TurnEnd(_)
        | ItemBody::Notice { .. } => {}
    }
}

fn cancel_answer(body: &mut ItemBody) {
    match body {
        ItemBody::Approval(approval) => approval.answer = AnswerState::Cancelled,
        ItemBody::Question(question) => question.answer = AnswerState::Cancelled,
        ItemBody::Plan(plan) => plan.answer = AnswerState::Cancelled,
        ItemBody::UserMessage(_)
        | ItemBody::AssistantText { .. }
        | ItemBody::Thinking { .. }
        | ItemBody::ToolCall(_)
        | ItemBody::Subagent(_)
        | ItemBody::TurnEnd(_)
        | ItemBody::Notice { .. } => {}
    }
}

fn token_usage(usage: Option<Usage>) -> TokenUsage {
    let usage = usage.unwrap_or_default();
    TokenUsage {
        input: usage.input_tokens,
        output: usage.output_tokens,
        cache_creation: usage.cache_creation_input_tokens,
        cache_read: usage.cache_read_input_tokens,
    }
}

/// Why the turn failed; `None` when it succeeded or the user stopped it.
/// How an API call failed to authenticate, as Claude Code reports it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum AuthFailure {
    /// The login is missing or expired: the agent waits for a sign-in.
    NotSignedIn,
    /// The API or Cloudflare refused the request (403), as it can for a while for one session.
    /// Claude Code still marks it `authentication_failed`, but the login is fine.
    Refused,
}

fn auth_failure(message: &AssistantMessage) -> Option<AuthFailure> {
    if message.error.as_deref() != Some(AUTHENTICATION_FAILED) {
        return None;
    }
    let refused = message.message.content.iter().any(
        |block| matches!(block, ContentBlock::Text(text) if text.text.contains(REFUSED_STATUS)),
    );
    Some(if refused {
        AuthFailure::Refused
    } else {
        AuthFailure::NotSignedIn
    })
}

fn turn_error(result: &ResultMessage, interrupted: bool) -> Option<String> {
    if interrupted || !result.is_error {
        return None;
    }
    if !result.errors.is_empty() {
        return Some(result.errors.join("; "));
    }
    if let Some(text) = result.result.as_ref().filter(|text| !text.is_empty()) {
        return Some(text.clone());
    }
    Some(result.subtype.as_str().to_owned())
}

fn add(time: Timestamp, duration: Duration) -> Timestamp {
    let millis = u64::try_from(duration.as_millis()).unwrap_or(u64::MAX);
    Timestamp::from_unix_millis(time.unix_millis().saturating_add(millis))
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use claude_protocol::PermissionDecision;
    use cockpit_protocol::{
        AgentId, ApprovalAnswer, ApprovalDecision, BackgroundTaskKind, CommandKind, EditTexts,
        FileEdit, ImageMediaType, McpServerStatus, PlanAnswer, PlanDecision, QuestionAnswer,
        Subagent, TaskId, TaskProgress, TaskStatus,
    };
    use serde_json::json;

    use super::*;

    const FOLDER: &str = "/srv/work/shop";

    fn view() -> AgentView {
        let summary = AgentSummary {
            id: AgentId::new(4),
            title: "Shop".to_owned(),
            folder: PathBuf::from(FOLDER),
            status: AgentStatus::Idle,
            activity: None,
            pending_count: 0,
            model: None,
            effort: None,
            effort_source: EffortSource::Chosen,
            mode: PermissionMode::Default,
            task_progress: None,
            context_percent: None,
            cache_expires_at: None,
            turns: 0,
            cost: CostUsd::new(0.0),
            started_at: Timestamp::from_unix_millis(0),
            last_activity_at: None,
            quiet_since: None,
            turn_started_at: None,
            session: None,
            session_use: SessionUse::Own,
            position: Position::default(),
            account: AccountId::DEFAULT,
            sign_in_wait: SignInWait::NotWaiting,
            mark: Mark::Unmarked,
            repository: None,
            background_running: 0,
            claude_code_version: None,
            next_scheduled_at: None,
            task: None,
        };
        let mut view = AgentView::new(summary, Duration::from_secs(3600));
        view.mark_published();
        view
    }

    fn now() -> Timestamp {
        Timestamp::from_unix_millis(10_000)
    }

    fn apply(view: &mut AgentView, line: Value) -> Vec<FollowUp> {
        let parsed: OutputLine = line.to_string().parse().unwrap();
        view.apply(parsed, now())
    }

    fn prompt(text: &str) -> Prompt {
        Prompt {
            text: text.to_owned(),
            images: Vec::new(),
        }
    }

    fn bodies(view: &AgentView) -> Vec<&ItemBody> {
        view.items().iter().map(|item| &item.body).collect()
    }

    fn init() -> Value {
        json!({
            "type": "system", "subtype": "init", "session_id": "session-1",
            "model": "claude-test-model", "permissionMode": "default",
            "slash_commands": ["review", "tidy"], "skills": ["tidy"],
            "mcp_servers": [{"name": "notes", "status": "connected"}]
        })
    }

    fn echo(text: &str) -> Value {
        json!({"type": "user", "isReplay": true, "message": {"role": "user", "content": text}})
    }

    #[test]
    fn a_message_takes_its_lines_time_or_the_time_it_came() {
        let mut view = view();
        let timed = json!({
            "type": "user", "isReplay": true, "timestamp": "1970-01-01T00:00:05.000Z",
            "message": {"role": "user", "content": "Typed in another app"}
        });

        apply(&mut view, timed);
        apply(&mut view, echo("Without a time"));

        let times: Vec<Option<Timestamp>> = view
            .items()
            .iter()
            .filter_map(|item| match &item.body {
                ItemBody::UserMessage(message) => Some(message.sent_at),
                _ => None,
            })
            .collect();
        assert_eq!(
            times,
            [Some(Timestamp::from_unix_millis(5_000)), Some(now())]
        );
    }

    #[test]
    fn an_image_in_claude_codes_line_keeps_its_base64_text() {
        let mut view = view();
        let typed = json!({"type": "user", "isReplay": true, "message": {"role": "user", "content": [
            {"type": "image", "source": {
                "type": "base64", "media_type": "image/png", "data": "iVBORw0KGgo="
            }},
            {"type": "text", "text": "What is on this screen?"}
        ]}});

        apply(&mut view, typed);

        let image = Image {
            media_type: ImageMediaType::Png,
            data: Base64::new("iVBORw0KGgo=".to_owned()),
        };
        assert_eq!(
            bodies(&view),
            [&user_message(
                "What is on this screen?".to_owned(),
                vec![image],
                Some(now()),
                None
            )]
        );
    }

    fn assistant(content: Value) -> Value {
        json!({"type": "assistant", "message": {"content": content}})
    }

    fn tool_use(id: &str, name: &str, input: Value) -> Value {
        assistant(json!([{"type": "tool_use", "id": id, "name": name, "input": input}]))
    }

    fn tool_result(id: &str, text: &str, is_error: bool) -> Value {
        json!({"type": "user", "message": {"role": "user", "content": [
            {"type": "tool_result", "tool_use_id": id, "content": text, "is_error": is_error}
        ]}})
    }

    fn can_use_tool(request_id: &str, tool_use_id: &str, name: &str, input: Value) -> Value {
        json!({"type": "control_request", "request_id": request_id, "request": {
            "subtype": "can_use_tool", "tool_name": name, "tool_use_id": tool_use_id, "input": input
        }})
    }

    fn result(total_cost: f64) -> Value {
        json!({
            "type": "result", "subtype": "success", "is_error": false, "duration_ms": 1500,
            "num_turns": 1, "total_cost_usd": total_cost,
            "usage": {"input_tokens": 10, "output_tokens": 20,
                      "cache_creation_input_tokens": 30, "cache_read_input_tokens": 40}
        })
    }

    fn interrupted_result() -> Value {
        json!({
            "type": "result", "subtype": "error_during_execution", "is_error": true,
            "terminal_reason": "aborted_streaming", "errors": ["internal detail"]
        })
    }

    #[test]
    fn a_plain_turn_shows_the_prompt_the_answer_and_its_end() {
        let mut view = view();

        view.add_prompt(&prompt("Fix the cart total"), now());
        assert_eq!(
            view.summary().status,
            AgentStatus::Idle,
            "refreshed on publish"
        );
        view.take_events();
        assert_eq!(view.summary().status, AgentStatus::Working);
        apply(&mut view, init());
        apply(&mut view, echo("Fix the cart total"));
        apply(
            &mut view,
            assistant(json!([{"type": "thinking", "thinking": ""}])),
        );
        apply(
            &mut view,
            assistant(json!([{"type": "text", "text": "The total is fixed."}])),
        );
        let follow_ups = apply(&mut view, result(0.25));
        let events = view.take_events();

        assert_eq!(follow_ups, [FollowUp::TurnEnded]);
        assert_eq!(
            bodies(&view),
            [
                &user_message(
                    "Fix the cart total".to_owned(),
                    Vec::new(),
                    Some(now()),
                    None
                ),
                &ItemBody::AssistantText {
                    markdown: "The total is fixed.".to_owned(),
                    sent_at: Some(now()),
                },
                &ItemBody::TurnEnd(TurnEnd {
                    duration: Duration::from_millis(1500),
                    cost: CostUsd::new(0.25),
                    usage: TokenUsage {
                        input: 10,
                        output: 20,
                        cache_creation: 30,
                        cache_read: 40,
                    },
                    outcome: TurnOutcome::Completed,
                    error: None,
                    ended_at: Some(now()),
                }),
            ]
        );
        let summary = view.summary();
        assert_eq!(summary.status, AgentStatus::Idle);
        assert_eq!(summary.turns, 1);
        assert_eq!(summary.cost, CostUsd::new(0.25));
        assert_eq!(
            summary.session.as_ref().map(ClaudeSessionId::as_str),
            Some("session-1")
        );
        assert_eq!(summary.model.as_deref(), Some("claude-test-model"));
        assert_eq!(
            summary.cache_expires_at,
            Some(Timestamp::from_unix_millis(10_000 + 3_600_000))
        );
        let kinds: Vec<&str> = events
            .iter()
            .map(|event| match event {
                Event::TranscriptAppended { .. } => "appended",
                Event::TranscriptChanged { .. } => "changed",
                Event::DetailsChanged { .. } => "details",
                Event::CommandsChanged { .. } => "commands",
                Event::AgentUpdated(_) => "updated",
                _ => "other",
            })
            .collect();
        assert_eq!(
            kinds,
            ["appended", "appended", "details", "commands", "updated"]
        );
    }

    #[test]
    fn the_agents_text_takes_its_lines_time_else_the_arrival_and_the_turn_end_the_arrival() {
        let mut view = view();
        let arrived = Timestamp::from_unix_millis(1_893_456_009_000);
        let line = |line: Value| line.to_string().parse::<OutputLine>().unwrap();

        view.add_prompt(&prompt("Fix the cart total"), now());
        view.apply(line(init()), now());
        view.apply(
            line(json!({
                "type": "assistant",
                "message": {"content": [{"type": "text", "text": "Reading the cart."}]},
                "timestamp": "2030-01-01T00:00:05.000Z",
            })),
            arrived,
        );
        view.apply(
            line(assistant(
                json!([{"type": "text", "text": "The total is fixed."}]),
            )),
            arrived,
        );
        view.apply(line(result(0.25)), arrived);

        let times: Vec<(&str, Option<Timestamp>)> = view
            .items()
            .iter()
            .filter_map(|item| match &item.body {
                ItemBody::AssistantText { markdown, sent_at } => {
                    Some((markdown.as_str(), *sent_at))
                }
                ItemBody::TurnEnd(end) => Some(("end", end.ended_at)),
                _ => None,
            })
            .collect();
        assert_eq!(
            times,
            [
                (
                    "Reading the cart.",
                    Some(Timestamp::from_unix_millis(1_893_456_005_000))
                ),
                ("The total is fixed.", Some(arrived)),
                ("end", Some(arrived)),
            ]
        );
    }

    #[test]
    fn init_lists_commands_skills_and_mcp_servers() {
        let mut view = view();

        apply(&mut view, init());

        let commands: Vec<(&str, CommandKind)> = view
            .commands()
            .iter()
            .map(|command| (command.name.as_str(), command.kind))
            .collect();
        assert_eq!(
            commands,
            [
                ("review", CommandKind::Command),
                ("tidy", CommandKind::Skill)
            ]
        );
        let details = view.details();
        assert_eq!(details.mcp_servers.len(), 1);
        assert_eq!(details.mcp_servers[0].status, McpServerStatus::Connected);
    }

    /// Claude Code watches the skill files and sends the whole new list: a removed skill goes, a
    /// new command comes, and a skill stays one.
    #[test]
    fn a_commands_changed_line_replaces_the_commands() {
        let mut view = view();
        apply(&mut view, init());
        view.take_events();

        apply(
            &mut view,
            json!({"type": "system", "subtype": "commands_changed", "session_id": "session-1",
            "commands": [
                {"name": "tidy", "description": "Tidy the code", "argumentHint": ""},
                {"name": "ship-check", "description": "Check before shipping", "argumentHint": ""}
            ]}),
        );
        let changed = view
            .take_events()
            .iter()
            .any(|event| matches!(event, Event::CommandsChanged { .. }));

        assert!(changed);
        assert_eq!(
            command_kinds(&view),
            [
                ("tidy", "Tidy the code", CommandKind::Skill),
                ("ship-check", "Check before shipping", CommandKind::Command),
            ]
        );
    }

    fn command_kinds(view: &AgentView) -> Vec<(&str, &str, CommandKind)> {
        view.commands()
            .iter()
            .map(|command| {
                (
                    command.name.as_str(),
                    command.description.as_str(),
                    command.kind,
                )
            })
            .collect()
    }

    fn commands_changed(view: &mut AgentView) -> bool {
        view.take_events()
            .iter()
            .any(|event| matches!(event, Event::CommandsChanged { .. }))
    }

    /// The commands of `init()`, as `initialize` describes them, with one more.
    fn initialized_view() -> AgentView {
        let mut view = view();
        apply(&mut view, init());
        let initialize = json!({"commands": [
            {"name": "review", "description": "Review the changes"},
            {"name": "tidy", "description": "Tidy the code"},
            {"name": "compact", "description": "Summarize the conversation"}
        ]});
        view.set_commands(&InitializeResponse::try_from(&initialize).unwrap());
        view.take_events();
        view
    }

    #[test]
    fn a_skills_reload_replaces_the_skills_and_keeps_the_other_commands() {
        let mut view = initialized_view();
        let before = view.commands().to_vec();
        let answer = json!({"skills": [
            {"name": "ship-check", "description": "Check the branch before it ships"},
            {"name": "lint-fix", "description": "Fix the lints"}
        ]});

        let changes =
            view.reload_skills(&ReloadSkillsResponse::try_from(&answer).unwrap(), &before);

        assert_eq!(
            command_kinds(&view),
            [
                ("review", "Review the changes", CommandKind::Command),
                (
                    "compact",
                    "Summarize the conversation",
                    CommandKind::Command
                ),
                (
                    "ship-check",
                    "Check the branch before it ships",
                    CommandKind::Skill
                ),
                ("lint-fix", "Fix the lints", CommandKind::Skill),
            ]
        );
        assert_eq!(changes.added, ["lint-fix", "ship-check"]);
        assert_eq!(changes.removed, ["tidy"]);
        assert_eq!(view.skill_count(), 2);
        assert!(commands_changed(&mut view));
    }

    #[test]
    fn a_skills_reload_that_finds_the_same_skills_sends_no_commands() {
        let mut view = initialized_view();
        let before = view.commands().to_vec();
        let answer = json!({"skills": [{"name": "tidy", "description": "Tidy the code"}]});

        let changes =
            view.reload_skills(&ReloadSkillsResponse::try_from(&answer).unwrap(), &before);

        assert_eq!(changes, CommandChanges::default());
        assert!(!commands_changed(&mut view));
    }

    /// Claude Code sends `commands_changed` before it answers the reload.
    #[test]
    fn a_skills_reload_reports_the_changes_since_it_was_sent() {
        let mut view = initialized_view();
        let before = view.commands().to_vec();
        apply(
            &mut view,
            json!({"type": "system", "subtype": "commands_changed", "session_id": "session-1",
            "commands": [
                {"name": "review", "description": "Review the changes"},
                {"name": "compact", "description": "Summarize the conversation"},
                {"name": "ship-check", "description": "Check the branch"}
            ]}),
        );
        let answer = json!({"skills": [{"name": "ship-check", "description": "Check the branch"}]});

        let changes =
            view.reload_skills(&ReloadSkillsResponse::try_from(&answer).unwrap(), &before);

        assert_eq!(changes.added, ["ship-check"]);
        assert_eq!(changes.removed, ["tidy"]);
        assert_eq!(
            command_kinds(&view)[2],
            ("ship-check", "Check the branch", CommandKind::Skill)
        );
    }

    #[test]
    fn the_next_init_keeps_the_reloaded_skills_marked_by_its_own_list() {
        let mut view = initialized_view();
        let before = view.commands().to_vec();
        let answer = json!({"skills": [{"name": "tidy"}, {"name": "ship-check"}]});
        view.reload_skills(&ReloadSkillsResponse::try_from(&answer).unwrap(), &before);
        let mut next_init = init();
        next_init["skills"] = json!(["tidy", "ship-check"]);

        apply(&mut view, next_init);

        let kinds: Vec<(&str, CommandKind)> = command_kinds(&view)
            .into_iter()
            .map(|(name, _, kind)| (name, kind))
            .collect();
        assert_eq!(
            kinds,
            [
                ("review", CommandKind::Command),
                ("tidy", CommandKind::Skill),
                ("compact", CommandKind::Command),
                ("ship-check", CommandKind::Skill),
            ]
        );
    }

    #[test]
    fn a_plugins_reload_replaces_every_command_and_marks_the_known_skills() {
        let mut view = initialized_view();
        let before = view.commands().to_vec();
        let answer = json!({
            "commands": [
                {"name": "review", "description": "Review the changes"},
                {"name": "tidy", "description": "Tidy the code"},
                {"name": "notes:search", "description": "Search the notes"}
            ],
            "plugins": [{"name": "notes", "path": "/plugins/notes"}],
            "error_count": 2
        });

        let changes =
            view.reload_plugins(&ReloadPluginsResponse::try_from(&answer).unwrap(), &before);

        assert_eq!(
            command_kinds(&view),
            [
                ("review", "Review the changes", CommandKind::Command),
                ("tidy", "Tidy the code", CommandKind::Skill),
                ("notes:search", "Search the notes", CommandKind::Command),
            ]
        );
        assert_eq!(changes.added, ["notes:search"]);
        assert_eq!(changes.removed, ["compact"]);
        assert!(commands_changed(&mut view));
    }

    #[test]
    fn a_plugins_reload_reports_the_changes_since_it_was_sent() {
        let mut view = initialized_view();
        let before = view.commands().to_vec();
        let commands = json!([
            {"name": "review", "description": "Review the changes"},
            {"name": "tidy", "description": "Tidy the code"},
            {"name": "notes:search", "description": "Search the notes"}
        ]);
        apply(
            &mut view,
            json!({"type": "system", "subtype": "commands_changed", "session_id": "session-1",
            "commands": commands}),
        );
        let answer = json!({"commands": commands, "plugins": [], "error_count": 0});

        let changes =
            view.reload_plugins(&ReloadPluginsResponse::try_from(&answer).unwrap(), &before);

        assert_eq!(changes.added, ["notes:search"]);
        assert_eq!(changes.removed, ["compact"]);
    }

    #[test]
    fn the_summary_carries_the_claude_code_version_of_the_latest_init() {
        let mut view = view();
        let sent_versions = |view: &mut AgentView| -> Vec<Option<ClaudeCodeVersion>> {
            view.take_events()
                .into_iter()
                .filter_map(|event| match event {
                    Event::AgentUpdated(summary) => Some(summary.claude_code_version),
                    _ => None,
                })
                .collect()
        };
        let init_of = |version: &str| {
            let mut line = init();
            line["claude_code_version"] = json!(version);
            line
        };
        let version = |text: &str| Some(ClaudeCodeVersion::new(text.to_owned()));

        let before = view.summary().claude_code_version.clone();
        apply(&mut view, init_of("9.9.9"));
        let first = sent_versions(&mut view);
        apply(&mut view, result(0.25));
        sent_versions(&mut view);
        apply(&mut view, init());
        let without = view.summary().claude_code_version.clone();
        apply(&mut view, init_of("9.10.0"));
        let later = sent_versions(&mut view);

        assert_eq!(before, None, "no version before claude reports one");
        assert_eq!(first, [version("9.9.9")]);
        assert_eq!(without, version("9.9.9"), "an init without one keeps it");
        assert_eq!(later, [version("9.10.0")]);
    }

    #[test]
    fn a_failed_command_shows_its_exit_code() {
        let mut view = view();

        apply(
            &mut view,
            tool_use("t1", "Bash", json!({"command": "cargo test"})),
        );
        assert_eq!(view.summary().activity.as_deref(), Some("Bash: cargo test"));
        apply(
            &mut view,
            tool_result("t1", "Exit code 101\ntest failed", true),
        );

        let ItemBody::ToolCall(call) = &view.items()[0].body else {
            panic!("expected a tool call");
        };
        assert_eq!(call.status, ToolCallStatus::Failed);
        assert_eq!(call.exit_code, Some(101));
        assert_eq!(call.summary, "cargo test");
    }

    #[test]
    fn a_write_records_the_changed_file() {
        let mut view = view();
        let path = format!("{FOLDER}/notes.txt");

        apply(
            &mut view,
            tool_use(
                "t1",
                "Write",
                json!({"file_path": path, "content": "one\ntwo\n"}),
            ),
        );
        let mut done = tool_result("t1", "File written", false);
        done["tool_use_result"] = json!({"type": "update", "originalFile": "one\n"});
        apply(&mut view, done);

        let ItemBody::ToolCall(call) = &view.items()[0].body else {
            panic!("expected a tool call");
        };
        assert_eq!(call.summary, "notes.txt");
        let edit = call.edit.as_ref().unwrap();
        assert_eq!(edit.old_text, "one\n");
        assert_eq!(edit.texts, EditTexts::Kept);
        let file = &view.details().changed_files[0];
        assert_eq!((file.lines_added, file.lines_removed), (1, 0));
    }

    #[test]
    fn a_write_over_a_large_file_keeps_its_path_and_line_counts_and_marks_its_texts_too_large() {
        let mut view = view();
        let path = format!("{FOLDER}/prices.csv");
        apply(
            &mut view,
            tool_use(
                "t1",
                "Write",
                json!({"file_path": path, "content": "sku,price\n"}),
            ),
        );
        let mut done = tool_result("t1", "File written", false);
        // 1.2 MB, over the limit of an edit's text.
        let original = "A-1,10\n".repeat(170_000);
        done["tool_use_result"] = json!({"type": "update", "originalFile": original});

        apply(&mut view, done);

        let ItemBody::ToolCall(call) = &view.items()[0].body else {
            panic!("expected a tool call");
        };
        let edit = call.edit.as_ref().unwrap();
        assert_eq!(edit.path, PathBuf::from(&path));
        assert_eq!((edit.old_text.as_str(), edit.new_text.as_str()), ("", ""));
        assert_eq!(edit.texts, EditTexts::TooLarge);
        let file = &view.details().changed_files[0];
        assert_eq!((file.lines_added, file.lines_removed), (1, 170_000));
    }

    #[test]
    fn a_large_new_text_is_left_out_of_the_call_and_its_approval_which_say_so() {
        let mut view = view();
        let path = format!("{FOLDER}/prices.csv");
        // 1.4 MB, over the limit of an edit's text.
        let input = json!({"file_path": path, "content": "A-1,10\n".repeat(200_000)});
        apply(&mut view, tool_use("t1", "Write", input.clone()));
        apply(&mut view, can_use_tool("req-1", "t1", "Write", input));

        apply(&mut view, tool_result("t1", "File created", false));

        let edits: Vec<&FileEdit> = view
            .items()
            .iter()
            .filter_map(|item| match &item.body {
                ItemBody::ToolCall(call) => call.edit.as_ref(),
                ItemBody::Approval(approval) => approval.edit.as_ref(),
                _ => None,
            })
            .collect();
        let too_large = FileEdit {
            path: PathBuf::from(&path),
            old_text: String::new(),
            new_text: String::new(),
            texts: EditTexts::TooLarge,
        };
        assert_eq!(edits, [&too_large, &too_large]);
        let file = &view.details().changed_files[0];
        assert_eq!((file.lines_added, file.lines_removed), (200_000, 0));
    }

    #[test]
    fn each_approval_names_its_own_call_among_identical_parallel_calls() {
        let mut view = view();
        let input = json!({"command": "touch same.txt"});
        apply(&mut view, tool_use("t1", "Bash", input.clone()));
        apply(&mut view, tool_use("t2", "Bash", input.clone()));

        apply(
            &mut view,
            can_use_tool("req-2", "t2", "Bash", input.clone()),
        );
        apply(&mut view, can_use_tool("req-1", "t1", "Bash", input));

        let calls: Vec<ItemId> = view.items()[..2].iter().map(|item| item.id).collect();
        let links: Vec<Option<ItemId>> = view.items()[2..]
            .iter()
            .map(|item| match &item.body {
                ItemBody::Approval(approval) => approval.tool_call,
                other => panic!("expected an approval, got {other:?}"),
            })
            .collect();
        assert_eq!(links, [Some(calls[1]), Some(calls[0])]);
    }

    #[test]
    fn an_approval_without_a_known_call_names_none() {
        let mut view = view();

        apply(
            &mut view,
            can_use_tool("req-1", "t9", "Bash", json!({"command": "ls"})),
        );

        let [item] = view.items() else {
            panic!("expected one item, got {:?}", view.items());
        };
        assert!(matches!(
            &item.body,
            ItemBody::Approval(Approval {
                tool_call: None,
                ..
            })
        ));
    }

    #[test]
    fn an_approval_waits_then_allows_with_the_input() {
        let mut view = view();
        view.add_prompt(&prompt("Clean up"), now());
        apply(
            &mut view,
            tool_use("t1", "Bash", json!({"command": "rm -r build"})),
        );

        apply(
            &mut view,
            can_use_tool("req-1", "t1", "Bash", json!({"command": "rm -r build"})),
        );
        view.take_events();
        assert_eq!(view.summary().status, AgentStatus::NeedsYou);
        assert_eq!(view.summary().pending_count, 1);
        let ItemBody::Approval(approval) = &view.items()[2].body else {
            panic!("expected an approval, got {:?}", view.items()[2].body);
        };
        assert_eq!(approval.summary, "rm -r build");
        assert_eq!(approval.answer, AnswerState::Waiting);

        let answer = Answer::Approval(ApprovalAnswer {
            decision: ApprovalDecision::Allow,
            message: None,
        });
        let answered = view
            .answer(&PendingId::new("req-1".to_owned()), answer)
            .unwrap();
        view.take_events();

        assert_eq!(
            answered.line,
            InputLine::permission(
                ControlRequestId::new("req-1".to_owned()),
                PermissionDecision::allow(object(json!({"command": "rm -r build"})))
            )
        );
        assert_eq!(view.summary().status, AgentStatus::Working);
        let ItemBody::Approval(approval) = &view.items()[2].body else {
            panic!("expected an approval");
        };
        assert!(matches!(approval.answer, AnswerState::Answered(_)));
        let again = view.answer(
            &PendingId::new("req-1".to_owned()),
            Answer::Approval(ApprovalAnswer {
                decision: ApprovalDecision::Deny,
                message: None,
            }),
        );
        assert!(
            matches!(again, Err(AnswerError::AlreadyAnswered(_))),
            "{again:?}"
        );
    }

    #[test]
    fn a_repeated_answer_is_judged_on_the_newest_item_under_its_id() {
        let mut view = view();
        let allow = Answer::Approval(ApprovalAnswer {
            decision: ApprovalDecision::Allow,
            message: None,
        });
        let pending = PendingId::new("req-1".to_owned());
        apply(
            &mut view,
            can_use_tool("req-1", "t1", "Bash", json!({"command": "make"})),
        );
        view.answer(&pending, allow.clone()).unwrap();
        assert_eq!(
            view.answer(&pending, allow.clone()),
            Err(AnswerError::AlreadyGiven("req-1".to_owned()))
        );

        // A later process reuses the id for a request it then cancels.
        view.process_started(ProcessSession::Resumed);
        apply(
            &mut view,
            can_use_tool("req-1", "t2", "Bash", json!({"command": "make check"})),
        );
        apply(
            &mut view,
            json!({"type": "control_cancel_request", "request_id": "req-1"}),
        );

        let again = view.answer(&pending, allow);
        assert!(matches!(again, Err(AnswerError::NotFound(_))), "{again:?}");
    }

    #[test]
    fn a_question_replaces_its_tool_call_and_takes_one_answer_per_question() {
        let mut view = view();
        let input = json!({"questions": [{
            "question": "Which store?", "header": "Store",
            "options": [{"label": "Paris"}, {"label": "Lyon"}]
        }]});
        apply(&mut view, tool_use("t1", "AskUserQuestion", input.clone()));

        apply(
            &mut view,
            can_use_tool("req-2", "t1", "AskUserQuestion", input),
        );

        assert_eq!(view.items().len(), 1);
        let ItemBody::Question(question) = &view.items()[0].body else {
            panic!("expected a question");
        };
        assert_eq!(question.questions[0].text, "Which store?");
        assert_eq!(question.questions[0].options.len(), 2);
        let pending = PendingId::new("req-2".to_owned());
        let wrong = view.answer(
            &pending,
            Answer::Question {
                answers: Vec::new(),
            },
        );
        assert!(matches!(wrong, Err(AnswerError::Mismatch(_))), "{wrong:?}");
        let mismatched_kind = view.answer(
            &pending,
            Answer::Approval(ApprovalAnswer {
                decision: ApprovalDecision::Allow,
                message: None,
            }),
        );
        assert!(matches!(mismatched_kind, Err(AnswerError::Mismatch(_))));

        let answers = vec![QuestionAnswer {
            selected: vec!["Lyon".to_owned()],
            other: None,
        }];
        let answered = view.answer(&pending, Answer::Question { answers }).unwrap();

        let InputLine::ControlResponse(response) = answered.line else {
            panic!("expected a control response");
        };
        let text = serde_json::to_value(&response).unwrap();
        assert_eq!(
            text["response"]["response"]["updatedInput"]["answers"],
            json!({"Which store?": "Lyon"})
        );
        // The tool's own result is not a tool call's: the question already shows the answer.
        apply(&mut view, tool_result("t1", "User answered", false));
        assert!(matches!(view.items()[0].body, ItemBody::Question(_)));
    }

    #[test]
    fn an_accepted_plan_asks_for_the_mode_change() {
        let mut view = view();
        let input = json!({"plan": "1. Read\n2. Fix"});

        apply(
            &mut view,
            can_use_tool("req-3", "t9", "ExitPlanMode", input),
        );

        let ItemBody::Plan(plan) = &view.items()[0].body else {
            panic!("expected a plan");
        };
        assert_eq!(plan.markdown, "1. Read\n2. Fix");
        let answered = view
            .answer(
                &PendingId::new("req-3".to_owned()),
                Answer::Plan(PlanAnswer {
                    decision: PlanDecision::AcceptEdits,
                    message: None,
                }),
            )
            .unwrap();
        assert_eq!(answered.then_mode, Some(PermissionMode::AcceptEdits));
    }

    #[test]
    fn an_interrupt_cancels_what_waits_and_fails_what_runs() {
        let mut view = view();
        view.add_prompt(&prompt("Deploy"), now());
        apply(
            &mut view,
            tool_use("t1", "Bash", json!({"command": "make deploy"})),
        );
        apply(
            &mut view,
            tool_use("t2", "Bash", json!({"command": "make check"})),
        );
        apply(
            &mut view,
            can_use_tool("req-1", "t1", "Bash", json!({"command": "make deploy"})),
        );
        apply(
            &mut view,
            can_use_tool("req-2", "t2", "Bash", json!({"command": "make check"})),
        );

        apply(
            &mut view,
            json!({"type": "control_cancel_request", "request_id": "req-1"}),
        );
        for notice in [
            "[Request interrupted by user for tool use]",
            "[Request interrupted by user]",
        ] {
            apply(
                &mut view,
                json!({"type": "user", "message": {"role": "user", "content": [
                    {"type": "text", "text": notice}
                ]}}),
            );
        }
        apply(&mut view, interrupted_result());
        view.take_events();

        let answers: Vec<&AnswerState<ApprovalAnswer>> = view
            .items()
            .iter()
            .filter_map(|item| match &item.body {
                ItemBody::Approval(approval) => Some(&approval.answer),
                _ => None,
            })
            .collect();
        assert_eq!(answers, [&AnswerState::Cancelled, &AnswerState::Cancelled]);
        assert!(matches!(
            &view.items()[1].body,
            ItemBody::ToolCall(ToolCall {
                status: ToolCallStatus::Failed,
                ..
            })
        ));
        assert!(
            !view
                .items()
                .iter()
                .any(|item| matches!(item.body, ItemBody::Notice { .. })),
            "the turn end says the user stopped the turn"
        );
        let ends: Vec<&TurnEnd> = view
            .items()
            .iter()
            .filter_map(|item| match &item.body {
                ItemBody::TurnEnd(end) => Some(end),
                _ => None,
            })
            .collect();
        let [end] = ends.as_slice() else {
            panic!("expected one turn end, got {ends:?}");
        };
        assert_eq!(end.outcome, TurnOutcome::Stopped);
        assert_eq!(end.error, None);
        assert_eq!(view.summary().status, AgentStatus::Idle);
        assert_eq!(view.summary().pending_count, 0);
    }

    #[test]
    fn a_failed_turn_carries_its_error() {
        let mut view = view();
        view.add_prompt(&prompt("Refactor everything"), now());

        apply(
            &mut view,
            json!({
                "type": "result", "subtype": "error_max_turns", "is_error": true,
                "terminal_reason": "max_turns", "num_turns": 30,
                "errors": ["Reached the maximum number of turns"]
            }),
        );

        let Some(ItemBody::TurnEnd(end)) = view.items().last().map(|item| &item.body) else {
            panic!("expected a turn end");
        };
        assert_eq!(end.outcome, TurnOutcome::Failed);
        assert_eq!(
            end.error.as_deref(),
            Some("Reached the maximum number of turns")
        );
    }

    /// Claude Code's own text says to run `/login`, which an agent of the cockpit cannot: the
    /// hub's notice takes its place.
    #[test]
    fn a_failed_login_asks_for_the_sign_in_notice_once_and_names_the_turns_error() {
        let mut view = view();
        view.add_prompt(&prompt("Hello"), now());
        let failed_line = json!({
            "type": "assistant", "error": "authentication_failed",
            "message": {"model": "<synthetic>", "content": [
                {"type": "text", "text": "Not logged in · Please run /login"}
            ]}
        });

        let first = apply(&mut view, failed_line.clone());
        let second = apply(&mut view, failed_line);
        view.add_notice("The account Work is not signed in.".to_owned());
        apply(
            &mut view,
            json!({
                "type": "result", "subtype": "success", "is_error": true, "num_turns": 1,
                "result": "Not logged in · Please run /login"
            }),
        );

        assert_eq!(first, [FollowUp::SignInNeeded]);
        assert!(second.is_empty(), "{second:?}");
        let texts: Vec<String> = view
            .items()
            .iter()
            .filter_map(|item| match &item.body {
                ItemBody::Notice { text, .. } => Some(text.clone()),
                _ => None,
            })
            .collect();
        assert_eq!(texts, ["The account Work is not signed in."]);
        let Some(ItemBody::TurnEnd(end)) = view.items().last().map(|item| &item.body) else {
            panic!("expected a turn end");
        };
        assert_eq!(end.error.as_deref(), Some(NOT_SIGNED_IN_ERROR));
    }

    /// A 403, as Cloudflare's block page in front of the API gives, is no missing login: the turn
    /// fails with Claude Code's text kept, and nothing waits for a sign-in.
    #[test]
    fn a_refused_request_is_no_missing_login() {
        let mut view = view();
        view.add_prompt(&prompt("Hello"), now());
        let refused = "Failed to authenticate. API Error: 403 Attention Required! | Cloudflare";

        let follow_ups = apply(
            &mut view,
            json!({
                "type": "assistant", "error": "authentication_failed",
                "message": {"model": "<synthetic>", "content": [{"type": "text", "text": refused}]}
            }),
        );
        apply(
            &mut view,
            json!({
                "type": "result", "subtype": "success", "is_error": true, "num_turns": 1,
                "result": refused
            }),
        );

        assert!(follow_ups.is_empty(), "{follow_ups:?}");
        assert_eq!(view.summary().sign_in_wait, SignInWait::NotWaiting);
        let notices: Vec<(&str, Option<&str>)> = view
            .items()
            .iter()
            .filter_map(|item| match &item.body {
                ItemBody::Notice { text, detail, .. } => Some((text.as_str(), detail.as_deref())),
                _ => None,
            })
            .collect();
        assert_eq!(notices, [(REFUSED_NOTICE, Some(refused))]);
        let Some(ItemBody::TurnEnd(end)) = view.items().last().map(|item| &item.body) else {
            panic!("expected a turn end");
        };
        assert_eq!(end.outcome, TurnOutcome::Failed);
        assert_eq!(end.error.as_deref(), Some(refused));
    }

    /// The agent's account needs you: it waits until a message goes to Claude, or until the
    /// account's login is written after the failed turn.
    #[test]
    fn a_failed_login_waits_for_you_until_a_message_or_a_later_login() {
        let failed_turn = |view: &mut AgentView| {
            view.add_prompt(&prompt("Hello"), now());
            apply(
                view,
                json!({
                    "type": "assistant", "error": "authentication_failed",
                    "message": {"model": "<synthetic>", "content": [
                        {"type": "text", "text": "Not logged in · Please run /login"}
                    ]}
                }),
            );
            apply(
                view,
                json!({"type": "result", "subtype": "success", "is_error": true, "num_turns": 1}),
            );
            view.take_events();
        };
        let mut view = view();

        failed_turn(&mut view);
        let waiting = view.summary().clone();
        let ended = view.items().last().map(|item| item.body.clone());
        view.add_prompt(&prompt("Hello again"), now());
        view.take_events();
        let after_message = view.summary().clone();
        failed_turn(&mut view);
        let failed_at = view.summary().last_activity_at.unwrap();
        let earlier = Timestamp::from_unix_millis(failed_at.unix_millis() - 1);
        let later = Timestamp::from_unix_millis(failed_at.unix_millis() + 1);
        let stale_login = view.account_signed_in(earlier);
        let new_login = view.account_signed_in(later);
        view.take_events();

        assert_eq!(waiting.sign_in_wait, SignInWait::Waiting);
        assert_eq!(waiting.status, AgentStatus::NeedsYou);
        assert_eq!(waiting.pending_count, 0);
        assert!(
            matches!(ended, Some(ItemBody::TurnEnd(end)) if end.outcome == TurnOutcome::NotSignedIn)
        );
        assert_eq!(after_message.sign_in_wait, SignInWait::NotWaiting);
        assert_eq!(after_message.status, AgentStatus::Working);
        assert!(!stale_login);
        assert!(new_login);
        assert_eq!(view.summary().status, AgentStatus::Idle);
    }

    /// A stop and a resume after the failed turn are activity, but the login still counts from
    /// the failed turn.
    #[test]
    fn a_login_after_the_failed_turn_ends_the_wait_after_a_stop_and_a_resume() {
        let mut view = view();
        view.add_prompt(&prompt("Hello"), now());
        apply(
            &mut view,
            json!({
                "type": "assistant", "error": "authentication_failed",
                "message": {"model": "<synthetic>", "content": [
                    {"type": "text", "text": "Not logged in · Please run /login"}
                ]}
            }),
        );
        apply(
            &mut view,
            json!({"type": "result", "subtype": "success", "is_error": true, "num_turns": 1}),
        );
        let at = |millis| Timestamp::from_unix_millis(now().unix_millis() + millis);
        view.process_exited("claude exited".to_owned(), at(10));
        view.resumed_by_user(at(30));
        view.process_started(ProcessSession::Resumed);

        let ended = view.account_signed_in(at(20));
        view.take_events();

        assert!(ended);
        assert_eq!(view.summary().sign_in_wait, SignInWait::NotWaiting);
        assert_eq!(view.summary().status, AgentStatus::Idle);
    }

    #[test]
    fn subagent_lines_nest_under_their_call() {
        let mut view = view();

        apply(
            &mut view,
            tool_use(
                "t1",
                "Task",
                json!({"description": "Survey the tests", "prompt": "Look"}),
            ),
        );
        let mut nested = assistant(json!([{"type": "text", "text": "Found 12 tests."}]));
        nested["parent_tool_use_id"] = json!("t1");
        apply(&mut view, nested);
        let mut nested_prompt =
            json!({"type": "user", "message": {"role": "user", "content": "Look"}});
        nested_prompt["parent_tool_use_id"] = json!("t1");
        apply(&mut view, nested_prompt);

        let subagent = view.items()[0].id;
        assert!(matches!(view.items()[0].body, ItemBody::Subagent(_)));
        assert_eq!(view.items()[1].parent, Some(subagent));
        assert_eq!(view.items()[2].parent, Some(subagent));
        assert!(matches!(view.items()[2].body, ItemBody::UserMessage(_)));
    }

    #[test]
    fn todo_write_fills_the_task_list_and_the_progress() {
        let mut view = view();

        apply(
            &mut view,
            tool_use(
                "t1",
                "TodoWrite",
                json!({"todos": [
                    {"content": "Read", "status": "completed", "activeForm": "Reading"},
                    {"content": "Fix", "status": "in_progress", "activeForm": "Fixing the total"},
                    {"content": "Test", "status": "pending"}
                ]}),
            ),
        );

        assert_eq!(
            view.summary().task_progress,
            Some(TaskProgress { done: 1, total: 3 })
        );
        assert_eq!(view.summary().activity.as_deref(), Some("Fixing the total"));
        let statuses: Vec<TaskStatus> = view
            .details()
            .tasks
            .iter()
            .map(|task| task.status)
            .collect();
        assert_eq!(
            statuses,
            [
                TaskStatus::Completed,
                TaskStatus::InProgress,
                TaskStatus::Pending
            ]
        );
        assert_eq!(view.details().tasks[2].active_form, "Test");
    }

    /// A line of `claude_protocol`'s fixtures.
    fn fixture(text: &str) -> Value {
        serde_json::from_str(text).unwrap()
    }

    const AGENT_CALL: &str =
        include_str!("../../../claude_protocol/tests/fixtures/assistant_agent_tool_use.json");
    const CALL_IN_SUBAGENT: &str =
        include_str!("../../../claude_protocol/tests/fixtures/assistant_tool_use_in_subagent.json");
    const TASK_STARTED: &str =
        include_str!("../../../claude_protocol/tests/fixtures/system_task_started.json");
    const TASK_PROGRESS: &str =
        include_str!("../../../claude_protocol/tests/fixtures/system_task_progress.json");
    const TASK_NOTIFICATION: &str =
        include_str!("../../../claude_protocol/tests/fixtures/system_task_notification.json");
    const USER_TASK_NOTIFICATION: &str =
        include_str!("../../../claude_protocol/tests/fixtures/user_task_notification.json");

    /// The tool call id the fixtures of a subagent share.
    const FIXTURE_CALL: &str = "toolu_00000000000000000000000001";

    fn agent_call(id: &str, description: &str, background: bool) -> Value {
        tool_use(
            id,
            "Agent",
            json!({"description": description, "prompt": "Look", "run_in_background": background}),
        )
    }

    fn nested(mut line: Value, parent: &str) -> Value {
        line["parent_tool_use_id"] = json!(parent);
        line
    }

    fn subagent(view: &AgentView, item: ItemId) -> &Subagent {
        view.details()
            .subagents
            .iter()
            .find(|subagent| subagent.item == item)
            .unwrap()
    }

    fn subagent_statuses(view: &AgentView) -> Vec<SubagentStatus> {
        view.details()
            .subagents
            .iter()
            .map(|subagent| subagent.status)
            .collect()
    }

    fn has_details_event(events: &[Event]) -> bool {
        events
            .iter()
            .any(|event| matches!(event, Event::DetailsChanged { .. }))
    }

    #[test]
    fn a_subagent_follows_its_call_its_own_lines_and_its_task() {
        let mut view = view();
        view.add_prompt(&prompt("Survey the tests"), at(100));

        apply(&mut view, fixture(AGENT_CALL));
        apply(&mut view, fixture(TASK_STARTED));
        apply(&mut view, fixture(CALL_IN_SUBAGENT));
        let item = view.items()[1].id;
        let running = subagent(&view, item).clone();
        apply(&mut view, fixture(TASK_PROGRESS));
        let progressed = subagent(&view, item).clone();
        apply(
            &mut view,
            tool_result(FIXTURE_CALL, "Found 12 test files", false),
        );
        apply(&mut view, fixture(TASK_NOTIFICATION));

        assert_eq!(running.description, "Survey the test folder");
        assert_eq!(running.agent_type.as_deref(), Some("Explore"));
        assert_eq!(running.run, SubagentRun::Foreground);
        assert_eq!(running.status, SubagentStatus::Running);
        assert_eq!(running.parent, None);
        assert_eq!(running.turn, 1);
        assert_eq!(
            running.task,
            Some(BackgroundTaskId::new("task-0001".to_owned()))
        );
        assert_eq!(running.tokens, None, "no usage reported yet");
        assert_eq!(running.tool_calls, 1);
        let edit = view.items()[2].id;
        assert_eq!(
            running.last_tool,
            Some(SubagentToolCall {
                item: Some(edit),
                tool: "Edit".to_owned(),
                summary: "/home/user/project/src/main.rs".to_owned(),
            })
        );
        assert_eq!(progressed.tokens, Some(12_000));
        assert_eq!(progressed.tool_calls, 3);
        assert_eq!(
            progressed.last_tool.map(|call| call.tool),
            Some("Read".to_owned())
        );
        let ended = subagent(&view, item);
        assert_eq!(ended.status, SubagentStatus::Done);
        assert_eq!(ended.ended_at, Some(now()));
        assert_eq!(
            ended.tokens,
            Some(15_000),
            "the notification's usage counts"
        );
        assert_eq!(ended.tool_calls, 5);
        assert_eq!(ended.error, None);
    }

    #[test]
    fn a_subagent_without_task_events_shows_its_calls_and_no_tokens() {
        let mut view = view();

        apply(&mut view, agent_call("t1", "Map the request path", false));
        apply(
            &mut view,
            nested(
                tool_use("t2", "Read", json!({"file_path": "/srv/a.rs"})),
                "t1",
            ),
        );
        apply(
            &mut view,
            nested(tool_use("t3", "Grep", json!({"pattern": "limit"})), "t1"),
        );
        apply(
            &mut view,
            tool_result("t1", "API error 529: overloaded\nmore", true),
        );

        let failed = subagent(&view, view.items()[0].id);
        assert_eq!(failed.status, SubagentStatus::Failed);
        assert_eq!(failed.error.as_deref(), Some("API error 529: overloaded"));
        assert_eq!(failed.tool_calls, 2);
        assert_eq!(failed.tokens, None);
    }

    #[test]
    fn a_background_subagent_runs_on_after_its_call_returns() {
        let mut view = view();

        apply(
            &mut view,
            agent_call("toolu_01Example", "Wait a minute", true),
        );
        apply(
            &mut view,
            tool_result("toolu_01Example", "Async agent launched", false),
        );
        assert_eq!(subagent_statuses(&view), [SubagentStatus::Running]);
        assert_eq!(view.details().subagents[0].run, SubagentRun::Background);
        let ItemBody::Subagent(call) = &view.items()[0].body else {
            panic!("expected a subagent");
        };
        assert_eq!(call.output, None, "the launch's notes are for Claude");

        apply(&mut view, fixture(USER_TASK_NOTIFICATION));

        assert_eq!(subagent_statuses(&view), [SubagentStatus::Stopped]);
    }

    #[test]
    fn a_background_subagent_shows_the_result_its_task_ended_with() {
        let mut view = view();
        apply(&mut view, agent_call("toolu_01Example", "Review", true));
        apply(
            &mut view,
            tool_result("toolu_01Example", "Async agent launched", false),
        );

        let mut ended = fixture(USER_TASK_NOTIFICATION);
        ended["message"]["content"] = json!(
            "<task-notification>\n<task-id>a1b2c3</task-id>\n\
             <tool-use-id>toolu_01Example</tool-use-id>\n<status>completed</status>\n\
             <summary>Agent \"Review\" finished</summary>\n\
             <result>The change holds. One test was missing.</result>\n</task-notification>"
        );
        apply(&mut view, ended);

        assert_eq!(subagent_statuses(&view), [SubagentStatus::Done]);
        let ItemBody::Subagent(call) = &view.items()[0].body else {
            panic!("expected a subagent");
        };
        assert_eq!(
            call.output.as_deref(),
            Some("The change holds. One test was missing.")
        );
    }

    #[test]
    fn a_task_result_leaves_the_call_of_a_foreground_subagent_alone() {
        let mut view = view();
        apply(&mut view, agent_call("toolu_01Example", "Review", false));

        let mut ended = fixture(USER_TASK_NOTIFICATION);
        ended["message"]["content"] = json!(
            "<task-notification>\n<tool-use-id>toolu_01Example</tool-use-id>\n\
             <status>completed</status>\n<result>Not this call's output.</result>\n\
             </task-notification>"
        );
        apply(&mut view, ended);

        let ItemBody::Subagent(call) = &view.items()[0].body else {
            panic!("expected a subagent");
        };
        assert_eq!(
            (call.status, call.output.as_deref()),
            (ToolCallStatus::Running, None),
            "the call's own result gives its output"
        );
    }

    #[test]
    fn a_subagent_claude_code_starts_in_the_background_runs_on_and_shows_no_launch_notes() {
        let mut view = view();
        apply(
            &mut view,
            tool_use(
                "toolu_01Example",
                "Agent",
                json!({"description": "Review the change", "prompt": "Look"}),
            ),
        );

        let mut launched = tool_result(
            "toolu_01Example",
            "Async agent launched successfully. agentId: a1b2c3",
            false,
        );
        launched["tool_use_result"] =
            json!({"isAsync": true, "status": "async_launched", "agentId": "a1b2c3"});
        apply(&mut view, launched);

        assert_eq!(subagent_statuses(&view), [SubagentStatus::Running]);
        assert_eq!(view.details().subagents[0].run, SubagentRun::Background);
        let ItemBody::Subagent(call) = &view.items()[0].body else {
            panic!("expected a subagent");
        };
        assert_eq!(call.status, ToolCallStatus::Done);
        assert_eq!(call.output, None);
    }

    #[test]
    fn a_session_files_record_of_a_background_launch_reads_as_the_streams_does() {
        let mut view = view();
        apply(
            &mut view,
            tool_use(
                "toolu_01Example",
                "Agent",
                json!({"description": "Review the change", "prompt": "Look"}),
            ),
        );

        let mut launched = tool_result(
            "toolu_01Example",
            "Async agent launched successfully. agentId: a1b2c3",
            false,
        );
        launched["toolUseResult"] =
            json!({"isAsync": true, "status": "async_launched", "agentId": "a1b2c3"});
        apply(&mut view, launched);

        assert_eq!(subagent_statuses(&view), [SubagentStatus::Running]);
        assert_eq!(view.details().subagents[0].run, SubagentRun::Background);
    }

    #[test]
    fn a_nested_subagent_names_its_parent_and_is_its_parents_last_call() {
        let mut view = view();

        apply(&mut view, agent_call("t1", "Implement the bucket", true));
        apply(
            &mut view,
            nested(agent_call("t2", "Write the property tests", false), "t1"),
        );

        let (outer, inner) = (view.items()[0].id, view.items()[1].id);
        assert_eq!(subagent(&view, inner).parent, Some(outer));
        let outer = subagent(&view, outer);
        assert_eq!(outer.tool_calls, 1);
        assert_eq!(
            outer.last_tool.as_ref().and_then(|call| call.item),
            Some(inner)
        );
    }

    #[test]
    fn a_subagent_waits_for_you_while_its_approval_waits() {
        let mut view = view();
        apply(&mut view, agent_call("t1", "Clean up", false));
        apply(
            &mut view,
            nested(
                tool_use("t2", "Bash", json!({"command": "rm -r build"})),
                "t1",
            ),
        );

        apply(
            &mut view,
            can_use_tool("req-1", "t2", "Bash", json!({"command": "rm -r build"})),
        );
        view.take_events();
        assert_eq!(subagent_statuses(&view), [SubagentStatus::NeedsYou]);

        let answer = Answer::Approval(ApprovalAnswer {
            decision: ApprovalDecision::Allow,
            message: None,
        });
        view.answer(&PendingId::new("req-1".to_owned()), answer)
            .unwrap();
        let events = view.take_events();
        assert_eq!(subagent_statuses(&view), [SubagentStatus::Running]);
        assert!(has_details_event(&events));
    }

    #[test]
    fn an_interrupt_stops_the_foreground_subagents_and_an_exit_the_others() {
        let mut view = view();
        apply(&mut view, agent_call("t1", "Review the change", false));
        apply(&mut view, agent_call("t2", "Benchmark", true));
        apply(&mut view, tool_result("t2", "Async agent launched", false));

        apply(&mut view, interrupted_result());
        assert_eq!(
            subagent_statuses(&view),
            [SubagentStatus::Stopped, SubagentStatus::Running]
        );

        view.process_exited("claude exited".to_owned(), now());
        assert_eq!(
            subagent_statuses(&view),
            [SubagentStatus::Stopped, SubagentStatus::Stopped]
        );
    }

    #[test]
    fn a_turn_end_leaves_the_foreground_subagents_of_a_background_one() {
        let mut view = view();
        apply(&mut view, agent_call("t1", "Watch the build", true));
        apply(&mut view, tool_result("t1", "Async agent launched", false));
        apply(
            &mut view,
            nested(agent_call("t2", "Read the build log", false), "t1"),
        );
        apply(
            &mut view,
            nested(agent_call("t3", "Find the failing test", false), "t2"),
        );

        apply(&mut view, result(0.1));
        apply(&mut view, interrupted_result());
        let after_turns = subagent_statuses(&view);
        apply(
            &mut view,
            nested(tool_result("t3", "Found it", false), "t2"),
        );

        assert_eq!(after_turns, [SubagentStatus::Running; 3]);
        assert_eq!(
            subagent_statuses(&view),
            [
                SubagentStatus::Running,
                SubagentStatus::Running,
                SubagentStatus::Done
            ]
        );
    }

    #[test]
    fn a_subagents_text_sends_no_details() {
        let mut view = view();
        apply(&mut view, agent_call("t1", "Survey", false));
        view.take_events();

        apply(
            &mut view,
            nested(
                assistant(json!([{"type": "text", "text": "Reading the tests."}])),
                "t1",
            ),
        );
        let after_text = view.take_events();
        apply(
            &mut view,
            nested(
                tool_use("t2", "Read", json!({"file_path": "/srv/a.rs"})),
                "t1",
            ),
        );
        let after_call = view.take_events();

        assert!(!has_details_event(&after_text));
        assert!(has_details_event(&after_call));
    }

    #[test]
    fn a_subagent_belongs_to_the_turn_it_started_in() {
        let mut view = view();
        apply(&mut view, result(0.1));
        apply(&mut view, result(0.2));

        apply(&mut view, agent_call("t1", "Survey", false));

        assert_eq!(view.details().subagents[0].turn, 3);
    }

    #[test]
    fn background_tasks_follow_their_events() {
        let mut view = view();

        apply(
            &mut view,
            json!({"type": "system", "subtype": "task_started", "task_id": "bg-1",
                   "description": "Watch the build", "task_type": "local_bash"}),
        );
        apply(
            &mut view,
            json!({"type": "system", "subtype": "task_progress", "task_id": "bg-1",
                   "description": "", "usage": {"total_tokens": 5, "tool_uses": 3}}),
        );
        let running = view.details().background_tasks[0].clone();
        let counted = |view: &mut AgentView| {
            view.take_events()
                .into_iter()
                .find_map(|event| match event {
                    Event::AgentUpdated(summary) => Some(summary.background_running),
                    _ => None,
                })
        };
        assert_eq!(counted(&mut view), Some(1));
        apply(
            &mut view,
            json!({"type": "system", "subtype": "task_notification", "task_id": "bg-1",
                   "status": "failed", "summary": "The build broke"}),
        );
        assert_eq!(counted(&mut view), Some(0));

        assert_eq!(running.status, BackgroundTaskStatus::Running);
        assert_eq!(running.kind, BackgroundTaskKind::Command);
        assert_eq!(running.tool_calls, 3);
        let ended = &view.details().background_tasks[0];
        assert_eq!(ended.status, BackgroundTaskStatus::Failed);
        assert_eq!(ended.ended_at, Some(now()));
    }

    #[test]
    fn a_task_names_the_call_that_started_it() {
        let mut view = view();
        apply(
            &mut view,
            tool_use("t1", "Bash", json!({"command": "cargo build"})),
        );
        let call = view.items().last().map(|item| item.id);

        apply(
            &mut view,
            json!({"type": "system", "subtype": "task_started", "task_id": "fg-1",
                   "description": "Build", "task_type": "local_bash", "tool_use_id": "t1",
                   "is_backgrounded": false}),
        );
        apply(
            &mut view,
            json!({"type": "system", "subtype": "task_started", "task_id": "bg-2",
                   "description": "Watch", "task_type": "local_bash", "tool_use_id": "t9"}),
        );

        let calls: Vec<Option<ItemId>> = view
            .details()
            .background_tasks
            .iter()
            .map(|task| task.call)
            .collect();
        assert_eq!(calls, [call, None]);
    }

    fn user_texts(view: &AgentView) -> Vec<&str> {
        view.items()
            .iter()
            .filter_map(|item| match &item.body {
                ItemBody::UserMessage(message) => Some(message.text.as_str()),
                _ => None,
            })
            .collect()
    }

    fn waiting(view: &AgentView) -> Vec<(&str, WaitingState)> {
        view.details()
            .waiting_prompts
            .iter()
            .map(|prompt| (prompt.text.as_str(), prompt.state))
            .collect()
    }

    #[test]
    fn a_steered_prompt_joins_the_transcript_where_claude_reads_it() {
        let mut view = view();
        view.add_prompt(&prompt("First"), now());
        apply(
            &mut view,
            tool_use("t1", "Bash", json!({"command": "make"})),
        );

        view.add_waiting_prompt(&prompt("Also check the docs"), WaitingState::Sent, now());
        assert_eq!(
            waiting(&view),
            [("Also check the docs", WaitingState::Sent)]
        );
        assert_eq!(user_texts(&view), ["First"]);
        apply(&mut view, tool_result("t1", "built", false));
        apply(&mut view, echo("Also check the docs"));

        assert!(waiting(&view).is_empty());
        assert_eq!(user_texts(&view), ["First", "Also check the docs"]);
        assert!(matches!(
            view.items().last().map(|item| &item.body),
            Some(ItemBody::UserMessage(_))
        ));
    }

    #[test]
    fn an_unread_prompt_keeps_the_agent_working_past_the_turn_end() {
        let mut view = view();
        view.add_prompt(&prompt("First"), now());
        view.add_waiting_prompt(&prompt("Second"), WaitingState::Sent, now());

        apply(&mut view, result(0.1));
        view.take_events();
        assert_eq!(view.summary().status, AgentStatus::Working);
        apply(&mut view, echo("Second"));
        apply(&mut view, result(0.2));
        view.take_events();

        assert_eq!(view.summary().status, AgentStatus::Idle);
        assert_eq!(user_texts(&view), ["First", "Second"]);
    }

    #[test]
    fn an_echo_that_joins_two_sent_prompts_reads_both() {
        let mut view = view();
        view.add_prompt(&prompt("First"), now());
        view.add_waiting_prompt(&prompt("The title is fine"), WaitingState::Sent, now());
        view.add_waiting_prompt(&prompt("2.\nPost the review"), WaitingState::Sent, now());

        apply(&mut view, result(0.1));
        apply(&mut view, echo("The title is fine\n2.\nPost the review"));
        apply(&mut view, result(0.2));
        view.take_events();

        assert_eq!(view.summary().status, AgentStatus::Idle);
        assert!(view.details().waiting_prompts.is_empty());
        assert_eq!(
            user_texts(&view),
            ["First", "The title is fine\n2.\nPost the review"]
        );
    }

    #[test]
    fn a_stop_releases_the_sent_prompts_claude_code_no_longer_holds() {
        let mut view = view();
        view.add_prompt(&prompt("First"), now());
        view.add_waiting_prompt(&prompt("First"), WaitingState::Sent, now());
        view.add_waiting_prompt(&prompt("Lost on the way"), WaitingState::Sent, now());
        apply(&mut view, result(0.1));
        view.take_events();
        assert_eq!(view.summary().status, AgentStatus::Working);

        view.release_unheld_prompts();
        view.take_events();

        assert_eq!(view.summary().status, AgentStatus::Idle);
        assert!(view.details().waiting_prompts.is_empty());
        // "First" is in the transcript already: only the other one says it was not sent.
        let notices: Vec<Option<&str>> = view
            .items()
            .iter()
            .filter_map(|item| match &item.body {
                ItemBody::Notice { text, detail, .. } if text == UNREAD_PROMPT_NOTICE => {
                    Some(detail.as_deref())
                }
                _ => None,
            })
            .collect();
        assert_eq!(notices, [Some("Lost on the way")]);
    }

    #[test]
    fn an_echo_joins_the_sent_prompts_in_the_order_claude_code_got_them() {
        let mut view = view();
        view.add_prompt(&prompt("First"), now());
        let queued = view.add_waiting_prompt(&prompt("Queued"), WaitingState::Queued, now());
        view.add_waiting_prompt(&prompt("Steered"), WaitingState::Sent, now());
        view.queued_prompt_steered(queued);

        apply(&mut view, result(0.1));
        apply(&mut view, echo("Steered\nQueued"));
        apply(&mut view, result(0.2));
        view.take_events();

        assert_eq!(view.summary().status, AgentStatus::Idle);
        assert!(view.details().waiting_prompts.is_empty());
    }

    #[test]
    fn a_stop_counts_a_prompt_read_only_as_whole_lines_of_a_message() {
        let mut view = view();
        view.add_prompt(&prompt("Ship it, ok"), now());
        view.add_waiting_prompt(&prompt("ok"), WaitingState::Sent, now());
        apply(&mut view, result(0.1));

        view.release_unheld_prompts();

        let notices: Vec<Option<&str>> = view
            .items()
            .iter()
            .filter_map(|item| match &item.body {
                ItemBody::Notice { text, detail, .. } if text == UNREAD_PROMPT_NOTICE => {
                    Some(detail.as_deref())
                }
                _ => None,
            })
            .collect();
        assert_eq!(notices, [Some("ok")]);
    }

    #[test]
    fn a_stop_during_a_turn_keeps_the_prompt_sent_during_it() {
        let mut view = view();
        view.add_prompt(&prompt("First"), now());
        view.add_waiting_prompt(&prompt("Steered"), WaitingState::Sent, now());

        view.release_unheld_prompts();

        assert_eq!(view.details().waiting_prompts.len(), 1);
    }

    #[test]
    fn an_unread_prompt_keeps_the_agent_working_past_an_idle_state() {
        let mut view = view();
        view.add_prompt(&prompt("First"), now());
        view.add_waiting_prompt(&prompt("Second"), WaitingState::Sent, now());

        apply(
            &mut view,
            json!({"type": "system", "subtype": "session_state_changed", "state": "idle"}),
        );
        view.take_events();

        assert_eq!(view.summary().status, AgentStatus::Working);
        assert!(view.is_busy());
    }

    #[test]
    fn an_echo_with_other_text_takes_the_oldest_sent_prompt() {
        let mut view = view();
        view.add_prompt(&prompt("First"), now());
        view.add_waiting_prompt(&prompt("Later"), WaitingState::Queued, now());
        view.add_waiting_prompt(&prompt("Second "), WaitingState::Sent, now());
        view.add_waiting_prompt(&prompt("Third"), WaitingState::Sent, now());

        apply(&mut view, echo("Second"));

        assert_eq!(
            waiting(&view),
            [
                ("Later", WaitingState::Queued),
                ("Third", WaitingState::Sent)
            ]
        );
    }

    #[test]
    fn a_queued_prompt_starts_the_next_turn_and_its_echo_adds_nothing() {
        let mut view = view();
        view.add_prompt(&prompt("First"), now());
        let queued = view.add_waiting_prompt(&prompt("Second"), WaitingState::Queued, now());

        apply(&mut view, result(0.1));
        assert!(!view.is_busy());
        view.queued_prompt_started(queued, &prompt("Second"), now());
        apply(&mut view, echo("Second"));

        assert!(waiting(&view).is_empty());
        assert_eq!(user_texts(&view), ["First", "Second"]);
        assert!(matches!(view.items()[1].body, ItemBody::TurnEnd(_)));
        assert!(view.is_busy());
    }

    /// A run of a task sends its prompt to a working agent: the message names the task where
    /// Claude reads it, whether the queue sends it after the turn or Claude reads it during it.
    #[test]
    fn a_waiting_prompt_keeps_what_sent_it_until_claude_reads_it() {
        let mut view = view();
        let task = |name: &str| MessageOrigin::Task {
            task: TaskId::new(4),
            name: name.to_owned(),
        };
        view.add_prompt(&prompt("First"), now());
        let queued = view.add_waiting_prompt_from(
            &prompt("Queued"),
            WaitingState::Queued,
            Some(task("Queued run")),
            now(),
        );
        view.add_waiting_prompt_from(
            &prompt("Steered"),
            WaitingState::Sent,
            Some(task("Steered run")),
            now(),
        );

        apply(&mut view, echo("Steered"));
        apply(&mut view, result(0.1));
        view.queued_prompt_started(queued, &prompt("Queued"), now());

        let origins: Vec<(&str, Option<&MessageOrigin>)> = view
            .items()
            .iter()
            .filter_map(|item| match &item.body {
                ItemBody::UserMessage(message) => {
                    Some((message.text.as_str(), message.origin.as_ref()))
                }
                _ => None,
            })
            .collect();
        assert_eq!(
            origins,
            [
                ("First", None),
                ("Steered", Some(&task("Steered run"))),
                ("Queued", Some(&task("Queued run"))),
            ]
        );
        assert!(view.origins.is_empty());
    }

    #[test]
    fn a_steered_queued_prompt_waits_for_its_echo() {
        let mut view = view();
        view.add_prompt(&prompt("First"), now());
        let queued = view.add_waiting_prompt(&prompt("Second"), WaitingState::Queued, now());

        view.queued_prompt_steered(queued);

        assert_eq!(waiting(&view), [("Second", WaitingState::Sent)]);
        assert!(view.has_unread_prompts());
    }

    #[test]
    fn a_cancelled_prompt_leaves_no_trace() {
        let mut view = view();
        view.add_prompt(&prompt("First"), now());
        let queued = view.add_waiting_prompt(&prompt("Later"), WaitingState::Queued, now());
        view.take_events();

        view.remove_waiting_prompt(queued);
        let events = view.take_events();

        assert!(waiting(&view).is_empty());
        assert_eq!(user_texts(&view), ["First"]);
        assert!(
            events
                .iter()
                .any(|event| matches!(event, Event::DetailsChanged { .. }))
        );
    }

    #[test]
    fn the_prompts_an_ended_process_never_read_become_notices() {
        let mut view = view();
        view.add_prompt(&prompt("First"), now());
        view.add_waiting_prompt(&prompt("Sent one"), WaitingState::Sent, now());
        view.add_waiting_prompt(&prompt("Queued one"), WaitingState::Queued, now());

        view.process_exited("claude exited".to_owned(), now());

        assert!(waiting(&view).is_empty());
        let notices: Vec<&ItemBody> = view.items().iter().skip(2).map(|item| &item.body).collect();
        assert_eq!(
            notices,
            [
                &ItemBody::Notice {
                    text: UNREAD_PROMPT_NOTICE.to_owned(),
                    detail: Some("Sent one".to_owned()),
                    kind: NoticeKind::Plain,
                },
                &ItemBody::Notice {
                    text: UNREAD_PROMPT_NOTICE.to_owned(),
                    detail: Some("Queued one".to_owned()),
                    kind: NoticeKind::Plain,
                },
            ]
        );
    }

    #[test]
    fn the_cost_adds_up_across_processes() {
        let mut view = view();
        apply(&mut view, result(0.5));
        apply(&mut view, result(0.75));

        view.process_exited("claude exited".to_owned(), now());
        view.process_started(ProcessSession::New);
        apply(&mut view, result(0.25));

        assert_eq!(view.summary().cost, CostUsd::new(1.0));
        assert_eq!(view.summary().turns, 3);
        let costs: Vec<CostUsd> = view
            .items()
            .iter()
            .filter_map(|item| match &item.body {
                ItemBody::TurnEnd(end) => Some(end.cost),
                _ => None,
            })
            .collect();
        assert_eq!(
            costs,
            [CostUsd::new(0.5), CostUsd::new(0.25), CostUsd::new(0.25)]
        );
    }

    #[test]
    fn a_resumed_session_counts_from_the_cost_claude_code_restores() {
        let mut view = view();
        apply(&mut view, result(0.5));
        view.process_exited("claude exited".to_owned(), now());

        view.process_started(ProcessSession::Resumed);
        view.set_restored_cost(CostUsd::new(86.0));
        let restored = view.summary().cost;
        apply(&mut view, result(88.5));
        apply(&mut view, result(89.0));

        assert_eq!(restored, CostUsd::new(86.0));
        assert_eq!(view.summary().cost, CostUsd::new(89.0));
        assert_eq!(
            turn_costs(&view),
            [CostUsd::new(0.5), CostUsd::new(2.5), CostUsd::new(0.5)]
        );
    }

    #[test]
    fn a_restored_cost_after_the_first_result_changes_nothing() {
        let mut view = view();
        view.process_started(ProcessSession::Resumed);

        apply(&mut view, result(88.5));
        view.set_restored_cost(CostUsd::new(86.0));
        apply(&mut view, result(89.0));

        assert_eq!(view.summary().cost, CostUsd::new(89.0));
        assert_eq!(turn_costs(&view), [CostUsd::new(88.5), CostUsd::new(0.5)]);
    }

    #[test]
    fn a_clear_before_the_restored_cost_keeps_the_cost_spent() {
        let mut view = view();
        apply(&mut view, result(2.0));
        view.process_exited("claude exited".to_owned(), now());
        view.process_started(ProcessSession::Resumed);

        apply(
            &mut view,
            json!({"type": "conversation_reset", "trigger": "clear", "session_id": "session-1"}),
        );
        view.set_restored_cost(CostUsd::new(2.0));
        apply(&mut view, result(0.25));

        assert_eq!(view.summary().cost, CostUsd::new(2.25));
        assert_eq!(turn_costs(&view), [CostUsd::new(2.0), CostUsd::new(0.25)]);
    }

    /// A process killed with the daemon writes no `cost-state`, so Claude Code restores less than
    /// the agent spent, here nothing.
    #[test]
    fn a_resume_after_a_kill_keeps_the_cost_the_agent_counted() {
        let mut view = view();
        apply(&mut view, result(2.0));
        view.process_exited("claude was killed by signal 9".to_owned(), now());

        view.process_started(ProcessSession::Resumed);
        view.set_restored_cost(CostUsd::new(0.0));
        let restored = view.summary().cost;
        apply(&mut view, result(0.25));

        assert_eq!(restored, CostUsd::new(2.0));
        assert_eq!(view.summary().cost, CostUsd::new(2.25));
        assert_eq!(turn_costs(&view), [CostUsd::new(2.0), CostUsd::new(0.25)]);
    }

    /// The daemon reads the restored cost from the session file, which may take longer than the
    /// first turn, or not be found.
    #[test]
    fn a_first_result_before_the_restored_cost_keeps_the_cost_the_agent_counted() {
        let mut view = view();
        apply(&mut view, result(2.0));
        view.process_exited("claude was killed by signal 9".to_owned(), now());

        view.process_started(ProcessSession::Resumed);
        apply(&mut view, result(0.25));
        let first = view.summary().cost;
        apply(&mut view, result(0.75));

        assert_eq!(first, CostUsd::new(2.0));
        assert_eq!(view.summary().cost, CostUsd::new(2.5));
    }

    /// Claude Code restores the cost of the conversation a `/clear` started, not of the one
    /// before it.
    #[test]
    fn a_resume_after_a_clear_keeps_the_cost_spent_before_it() {
        let mut view = view();
        apply(&mut view, result(1.5));
        apply(
            &mut view,
            json!({"type": "conversation_reset", "trigger": "clear", "session_id": "session-1"}),
        );
        apply(&mut view, result(0.25));
        view.process_exited("claude exited".to_owned(), now());

        view.process_started(ProcessSession::Resumed);
        view.set_restored_cost(CostUsd::new(0.25));
        let restored = view.summary().cost;
        apply(&mut view, result(0.75));

        assert_eq!(restored, CostUsd::new(1.75));
        assert_eq!(view.summary().cost, CostUsd::new(2.25));
        assert_eq!(
            turn_costs(&view),
            [CostUsd::new(1.5), CostUsd::new(0.25), CostUsd::new(0.5)]
        );
    }

    fn turn_costs(view: &AgentView) -> Vec<CostUsd> {
        view.items()
            .iter()
            .filter_map(|item| match &item.body {
                ItemBody::TurnEnd(end) => Some(end.cost),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn an_exit_cancels_what_waits_and_shows_a_notice() {
        let mut view = view();
        apply(
            &mut view,
            can_use_tool("req-1", "t1", "Bash", json!({"command": "ls"})),
        );

        view.process_exited("claude exited with status 1".to_owned(), now());
        view.take_events();

        assert_eq!(view.summary().status, AgentStatus::Exited);
        assert!(matches!(
            &view.items()[0].body,
            ItemBody::Approval(Approval {
                answer: AnswerState::Cancelled,
                ..
            })
        ));
        assert_eq!(
            view.items()[1].body,
            ItemBody::Notice {
                text: "claude exited with status 1".to_owned(),
                detail: None,
                kind: NoticeKind::Plain,
            }
        );
    }

    #[test]
    fn a_restored_agent_continues_its_ids_and_closes_what_was_open() {
        let mut live = view();
        live.add_prompt(&prompt("Go"), now());
        apply(
            &mut live,
            tool_use("t1", "Bash", json!({"command": "sleep 100"})),
        );
        apply(
            &mut live,
            can_use_tool("req-1", "t1", "Bash", json!({"command": "sleep 100"})),
        );
        live.add_waiting_prompt(&prompt("Then this"), WaitingState::Queued, now());
        live.take_events();

        let mut restored = AgentView::restore(
            live.summary().clone(),
            live.details().clone(),
            live.commands().to_vec(),
            live.items().to_vec(),
            Duration::from_secs(60),
        );
        let events = restored.take_events();

        assert_eq!(restored.summary().status, AgentStatus::Exited);
        assert!(matches!(
            &restored.items()[1].body,
            ItemBody::ToolCall(ToolCall {
                status: ToolCallStatus::Failed,
                ..
            })
        ));
        assert!(matches!(
            &restored.items()[2].body,
            ItemBody::Approval(Approval {
                answer: AnswerState::Cancelled,
                ..
            })
        ));
        assert_eq!(
            restored.items()[3].body,
            ItemBody::Notice {
                text: UNREAD_PROMPT_NOTICE.to_owned(),
                detail: Some("Then this".to_owned()),
                kind: NoticeKind::Plain,
            }
        );
        assert!(restored.details().waiting_prompts.is_empty());
        let changed = events
            .iter()
            .filter(|event| matches!(event, Event::TranscriptChanged { .. }))
            .count();
        assert_eq!(changed, 2);
        assert!(
            events
                .iter()
                .any(|event| matches!(event, Event::AgentUpdated(_)))
        );
        restored.process_started(ProcessSession::Resumed);
        let next = restored.add_prompt(&prompt("Again"), now());
        assert_eq!(next, ItemId::new(5));
    }

    #[test]
    fn a_typed_command_reads_as_typed_and_its_echo_adds_nothing() {
        let mut view = view();
        view.add_prompt(&prompt("/greet world"), now());

        apply(
            &mut view,
            echo(
                "<command-message>greet</command-message>\n\
                 <command-name>/greet</command-name>\n<command-args>world</command-args>",
            ),
        );
        apply(
            &mut view,
            echo("<command-message>review</command-message>\n<command-name>/review</command-name>"),
        );

        assert_eq!(
            bodies(&view),
            [
                &user_message("/greet world".to_owned(), Vec::new(), Some(now()), None),
                &user_message("/review".to_owned(), Vec::new(), Some(now()), None),
            ]
        );
    }

    #[test]
    fn a_typed_command_with_extra_spaces_still_matches_its_echo() {
        let mut view = view();
        view.add_prompt(&prompt("/greet  big   world\n"), now());

        apply(
            &mut view,
            echo(
                "<command-message>greet</command-message>\n\
                 <command-name>/greet</command-name>\n<command-args>big   world</command-args>",
            ),
        );

        assert_eq!(user_texts(&view), ["/greet  big   world\n"]);
    }

    #[test]
    fn a_local_commands_output_shows_as_a_notice() {
        let mut view = view();

        apply(
            &mut view,
            echo("<local-command-stdout>Compacted </local-command-stdout>"),
        );
        apply(
            &mut view,
            echo("<local-command-stdout></local-command-stdout>"),
        );

        assert_eq!(
            bodies(&view),
            [&ItemBody::Notice {
                text: "Compacted".to_owned(),
                detail: None,
                kind: NoticeKind::Plain,
            }]
        );
    }

    #[test]
    fn untyped_system_subtypes_are_pinned() {
        let words: Vec<&str> = UntypedSystemSubtype::VARIANTS
            .iter()
            .map(|&subtype| subtype.into())
            .collect();

        assert_eq!(
            words,
            [
                "compact_boundary",
                "local_command",
                "session_title_changed",
                "commands_changed",
            ]
        );
    }

    #[test]
    fn a_cleared_conversation_shows_a_notice_and_keeps_the_cost_spent() {
        let mut view = view();
        apply(&mut view, init());
        apply(&mut view, result(0.5));
        view.add_prompt(&prompt("/clear"), now());

        apply(
            &mut view,
            json!({"type": "conversation_reset", "trigger": "clear", "session_id": "session-1",
                   "new_conversation_id": "session-2"}),
        );
        let mut new_session = init();
        new_session["session_id"] = json!("session-2");
        apply(&mut view, new_session);
        let mut empty = result(0.0);
        empty["num_turns"] = json!(0);
        empty["usage"] = json!({});
        apply(&mut view, empty);
        let cleared = view.summary().cost;
        apply(&mut view, result(0.25));

        let kinds: Vec<String> = bodies(&view)
            .into_iter()
            .map(|body| match body {
                ItemBody::TurnEnd(end) => format!("end {}", end.cost.get()),
                ItemBody::UserMessage(message) => format!("user {}", message.text),
                ItemBody::Notice { text, .. } => format!("notice {text}"),
                other => format!("{other:?}"),
            })
            .collect();
        assert_eq!(
            kinds,
            [
                "end 0.5",
                "user /clear",
                "notice Conversation cleared",
                "end 0.25"
            ]
        );
        assert_eq!(cleared, CostUsd::new(0.5));
        assert_eq!(view.summary().cost, CostUsd::new(0.75));
        assert_eq!(view.summary().turns, 2);
        assert_eq!(
            view.summary().session.as_ref().map(ClaudeSessionId::as_str),
            Some("session-2")
        );
    }

    #[test]
    fn claude_code_naming_the_session_renames_the_agent() {
        let mut view = view();
        let renames_session = view.initialized();

        apply(
            &mut view,
            json!({"type": "system", "subtype": "session_title_changed", "title": " Cart fix ",
                   "session_id": "session-1"}),
        );
        let named = view.summary().title.clone();
        apply(
            &mut view,
            json!({"type": "system", "subtype": "session_title_changed", "title": "",
                   "session_id": "session-1"}),
        );

        assert!(!renames_session, "Claude Code restated no name");
        assert_eq!(named, "Cart fix");
        assert_eq!(view.summary().title, "Cart fix");
    }

    fn named(title: &str) -> Value {
        json!({"type": "system", "subtype": "session_title_changed", "title": title,
               "session_id": "session-1"})
    }

    #[test]
    fn the_name_claude_code_restates_as_it_starts_keeps_the_agents_own() {
        let mut view = view();
        view.process_exited("claude exited".to_owned(), now());
        view.set_title("Checkout".to_owned());

        view.process_started(ProcessSession::Resumed);
        apply(&mut view, named("Cart total"));
        let at_start = view.summary().title.clone();
        let renames_session = view.initialized();
        apply(&mut view, named("Cart fix"));

        assert_eq!(at_start, "Checkout");
        assert!(renames_session, "the session still has its old name");
        assert_eq!(view.summary().title, "Cart fix");
    }

    #[test]
    fn a_restated_name_that_is_the_agents_needs_no_rename() {
        let mut view = view();
        view.set_title("Checkout".to_owned());

        view.process_started(ProcessSession::Resumed);
        apply(&mut view, named("  Checkout "));
        let same = view.initialized();
        view.process_started(ProcessSession::Resumed);
        let none = view.initialized();

        assert!(!same, "the session has the agent's name");
        assert!(!none, "Claude Code restated no name");
        assert_eq!(view.summary().title, "Checkout");
    }

    #[test]
    fn a_given_effort_replaces_the_default_one_and_is_no_default() {
        let mut view = view();

        view.set_default_effort(Some(Effort::Medium));
        let default = (view.summary().effort, view.summary().effort_source);
        view.set_effort(Effort::High);
        let given = (view.summary().effort, view.summary().effort_source);
        view.set_default_effort(None);
        let unknown = (view.summary().effort, view.summary().effort_source);

        assert_eq!(
            default,
            (Some(Effort::Medium), EffortSource::ClaudeCodeDefault)
        );
        assert_eq!(given, (Some(Effort::High), EffortSource::Chosen));
        assert_eq!(unknown, (None, EffortSource::Chosen));
    }

    fn synthetic(text: &str) -> Value {
        json!({"type": "user", "isSynthetic": true, "message": {
            "role": "user", "content": [{"type": "text", "text": text}]
        }})
    }

    fn notice(text: &str, detail: Option<&str>) -> ItemBody {
        ItemBody::Notice {
            text: text.to_owned(),
            detail: detail.map(str::to_owned),
            kind: NoticeKind::Plain,
        }
    }

    const GREET: &str = "# /greet — greet someone by name\n\nAnswer `Hello, <name>!`.";

    #[test]
    fn a_skills_instructions_become_a_titled_notice_that_unfolds_to_them() {
        let mut view = view();

        apply(
            &mut view,
            tool_use("t1", "Skill", json!({"skill": "greet", "args": "world"})),
        );
        apply(
            &mut view,
            tool_result("t1", "Launching skill: greet", false),
        );
        apply(&mut view, synthetic(GREET));
        apply(&mut view, echo("Hello there"));

        let bodies = bodies(&view);
        assert!(matches!(bodies[0], ItemBody::ToolCall(_)), "{bodies:?}");
        assert_eq!(
            bodies[1..],
            [
                &notice("Skill instructions: /greet", Some(GREET)),
                &user_message("Hello there".to_owned(), Vec::new(), Some(now()), None),
            ]
        );
    }

    #[test]
    fn the_summary_after_a_compaction_becomes_a_titled_notice() {
        let mut view = view();
        let summary = "This session is being continued.\n\n1. The user asked for a parser.";

        apply(
            &mut view,
            json!({"type": "system", "subtype": "compact_boundary", "compact_metadata": {}}),
        );
        apply(&mut view, synthetic(summary));

        assert_eq!(
            bodies(&view),
            [
                &notice(COMPACTED_NOTICE, None),
                &notice(SUMMARY_TITLE, Some(summary)),
            ]
        );
    }

    #[test]
    fn context_nothing_explains_gets_a_plain_title() {
        let mut view = view();

        apply(
            &mut view,
            tool_use("t1", "Skill", json!({"skill": "missing"})),
        );
        apply(&mut view, tool_result("t1", "Unknown skill: missing", true));
        apply(&mut view, synthetic("Some context"));
        apply(
            &mut view,
            assistant(json!([{"type": "text", "text": "Done."}])),
        );
        apply(&mut view, synthetic("More context"));

        let notices: Vec<&ItemBody> = bodies(&view)
            .into_iter()
            .filter(|body| matches!(body, ItemBody::Notice { .. }))
            .collect();
        assert_eq!(
            notices,
            [
                &notice(CONTEXT_TITLE, Some("Some context")),
                &notice(CONTEXT_TITLE, Some("More context")),
            ]
        );
    }

    #[test]
    fn a_report_another_source_wrote_unfolds_to_it() {
        let mut view = view();
        let mut report = synthetic(
            "[Subagent hand-back] The report follows:\n  All tests pass.\n  Nothing is pushed.",
        );
        report["origin"] = json!({"kind": "peer"});
        report["isReplay"] = json!(true);

        apply(&mut view, report);

        assert_eq!(
            bodies(&view),
            [&ItemBody::Notice {
                text: "All tests pass.".to_owned(),
                detail: Some("All tests pass.\nNothing is pushed.".to_owned()),
                kind: NoticeKind::Message,
            }]
        );
    }

    #[test]
    fn a_compaction_shows_a_notice() {
        let mut view = view();

        apply(
            &mut view,
            json!({"type": "system", "subtype": "compact_boundary", "compact_metadata": {}}),
        );

        assert_eq!(
            view.items()[0].body,
            ItemBody::Notice {
                text: COMPACTED_NOTICE.to_owned(),
                detail: None,
                kind: NoticeKind::Plain,
            }
        );
    }

    #[test]
    fn a_task_notification_shows_its_summary_as_a_notice() {
        let mut view = view();
        let summary = "Task \"Wait 60 seconds, then print finished\" was stopped by the user or by the app connected to this session";

        apply(
            &mut view,
            json!({
                "type": "user", "isReplay": true, "parent_tool_use_id": null,
                "message": {"role": "user", "content": format!(
                    "<task-notification>\n<task-id>b7k2q</task-id>\n\
                     <tool-use-id>toolu_01Example</tool-use-id>\n\
                     <output-file>/tmp/example/tasks/b7k2q.output</output-file>\n\
                     <status>killed</status>\n<summary>{summary}</summary>\n</task-notification>"
                )},
                "origin": {"kind": "task-notification", "runId": "example-run"}
            }),
        );
        apply(&mut view, echo("Typed in another app"));

        assert_eq!(
            bodies(&view),
            [
                &ItemBody::Notice {
                    text: summary.to_owned(),
                    detail: None,
                    kind: NoticeKind::TaskStopped,
                },
                &user_message(
                    "Typed in another app".to_owned(),
                    Vec::new(),
                    Some(now()),
                    None
                ),
            ]
        );
    }

    /// The answer to a slash command Claude Code runs itself, such as `/effort`.
    fn local_answer(text: &str) -> Value {
        let mut answer = assistant(json!([{"type": "text", "text": text}]));
        answer["message"]["model"] = json!(SYNTHETIC_MODEL);
        answer
    }

    /// The result of a slash command Claude Code runs itself: it makes no API call.
    fn local_result() -> Value {
        let mut done = result(0.0);
        done["num_turns"] = json!(0);
        done
    }

    #[test]
    fn a_local_command_shows_a_notice_and_no_turn() {
        let mut view = view();
        view.hidden_prompt_sent("/effort low".to_owned());

        apply(&mut view, init());
        apply(&mut view, local_answer("Set effort level to low"));
        let busy_before_its_result = view.is_busy();
        let follow_ups = apply(&mut view, local_result());
        view.take_events();

        assert!(!busy_before_its_result, "a local command is no turn");
        assert_eq!(follow_ups, [FollowUp::TurnEnded]);
        assert_eq!(
            bodies(&view),
            [&ItemBody::Notice {
                text: "Set effort level to low".to_owned(),
                detail: None,
                kind: NoticeKind::Plain,
            }]
        );
        assert_eq!(view.summary().turns, 0);
        assert_eq!(view.summary().status, AgentStatus::Idle);
        assert_eq!(view.summary().cache_expires_at, None);
    }

    #[test]
    fn a_quiet_prompt_shows_no_notice_and_the_next_hidden_one_does() {
        let mut view = view();
        view.quiet_prompt_sent("/rename Cart total".to_owned());
        view.hidden_prompt_sent("/rename Checkout".to_owned());

        apply(&mut view, init());
        apply(&mut view, local_answer("Session renamed to: Cart total"));
        let _ = apply(&mut view, local_result());
        apply(&mut view, local_answer("Session renamed to: Checkout"));
        let _ = apply(&mut view, local_result());

        assert_eq!(
            bodies(&view),
            [&ItemBody::Notice {
                text: "Session renamed to: Checkout".to_owned(),
                detail: None,
                kind: NoticeKind::Plain,
            }]
        );
        assert_eq!(view.summary().status, AgentStatus::Idle);
    }

    /// A new agent's first message goes right after its quiet `/rename`: Claude Code's text in
    /// that message's turn still shows.
    #[test]
    fn the_turn_after_a_quiet_prompt_shows_claude_codes_text() {
        let mut view = view();
        view.quiet_prompt_sent("/rename Cart total".to_owned());
        view.add_prompt(&prompt("Fix the cart"), now());

        apply(&mut view, init());
        apply(&mut view, local_answer("Session renamed to: Cart total"));
        let _ = apply(&mut view, local_result());
        apply(&mut view, echo("Fix the cart"));
        apply(
            &mut view,
            local_answer("API Error: 500 Internal server error"),
        );
        let follow_ups = apply(
            &mut view,
            json!({
                "type": "result", "subtype": "success", "is_error": true, "num_turns": 1,
                "result": "API Error: 500 Internal server error"
            }),
        );

        let notices: Vec<&ItemBody> = bodies(&view)
            .into_iter()
            .filter(|body| matches!(body, ItemBody::Notice { .. }))
            .collect();
        assert_eq!(
            notices,
            [&notice("API Error: 500 Internal server error", None)]
        );
        assert_eq!(follow_ups, [FollowUp::TurnEnded]);
        assert_eq!(view.summary().turns, 1);
    }

    #[test]
    fn a_prompt_sent_while_a_hidden_one_runs_works_until_its_own_result() {
        let mut view = view();
        view.hidden_prompt_sent("/rename Cart total".to_owned());
        view.add_prompt(&prompt("Fix the cart"), now());

        apply(&mut view, init());
        apply(&mut view, local_answer("Session renamed to: Cart total"));
        let after_rename = apply(&mut view, local_result());
        let busy_after_rename = view.is_busy();
        apply(&mut view, echo("Fix the cart"));
        apply(&mut view, init());
        apply(
            &mut view,
            assistant(json!([{"type": "text", "text": "Fixed."}])),
        );
        let after_turn = apply(&mut view, result(0.01));

        assert_eq!(after_rename, []);
        assert!(busy_after_rename, "the prompt's turn runs on");
        assert_eq!(after_turn, [FollowUp::TurnEnded]);
        assert!(!view.is_busy());
        assert_eq!(view.summary().turns, 1);
    }

    #[test]
    fn a_turn_claude_code_starts_before_a_hidden_prompt_shows_working() {
        let mut view = view();
        view.hidden_prompt_sent("/rename Cart total".to_owned());

        apply(&mut view, init());
        apply(
            &mut view,
            assistant(json!([{"type": "text", "text": "Resuming."}])),
        );
        let busy_in_its_turn = view.is_busy();
        let after_turn = apply(&mut view, result(0.01));
        apply(&mut view, local_answer("Session renamed to: Cart total"));
        let busy_in_the_rename = view.is_busy();
        apply(&mut view, local_result());

        assert!(busy_in_its_turn);
        assert_eq!(after_turn, [FollowUp::TurnEnded]);
        assert!(!busy_in_the_rename);
        assert!(!view.is_busy());
        assert_eq!(view.summary().turns, 1);
    }

    #[test]
    fn an_answer_clears_the_waiting_activity() {
        let mut view = view();
        apply(
            &mut view,
            can_use_tool("req-1", "t1", "Bash", json!({"command": "ls"})),
        );
        assert_eq!(
            view.summary().activity.as_deref(),
            Some("Waiting for you: Bash")
        );

        let answer = Answer::Approval(ApprovalAnswer {
            decision: ApprovalDecision::Allow,
            message: None,
        });
        view.answer(&PendingId::new("req-1".to_owned()), answer)
            .unwrap();

        assert_eq!(view.summary().activity, None);
    }

    #[test]
    fn a_rate_limit_event_goes_to_the_hub() {
        let mut view = view();

        let follow_ups = apply(
            &mut view,
            json!({"type": "rate_limit_event", "rate_limit_info": {"status": "allowed"}}),
        );

        assert!(matches!(follow_ups.as_slice(), [FollowUp::RateLimit(_)]));
    }

    fn at(seconds: u64) -> Timestamp {
        Timestamp::from_unix_millis(seconds * 1000)
    }

    fn apply_at(view: &mut AgentView, line: Value, seconds: u64) -> Vec<FollowUp> {
        let parsed: OutputLine = line.to_string().parse().unwrap();
        view.apply(parsed, at(seconds))
    }

    /// The summary's last activity and turn start.
    fn times(view: &AgentView) -> (Option<Timestamp>, Option<Timestamp>) {
        let summary = view.summary();
        (summary.last_activity_at, summary.turn_started_at)
    }

    #[test]
    fn a_turn_is_activity_from_its_prompt_to_its_result() {
        let mut view = view();

        view.add_prompt(&prompt("Fix the cart total"), at(100));
        assert_eq!(times(&view), (Some(at(100)), Some(at(100))));
        apply_at(&mut view, init(), 101);
        apply_at(
            &mut view,
            assistant(json!([{"type": "text", "text": "Done."}])),
            140,
        );
        assert_eq!(times(&view), (Some(at(100)), Some(at(100))));
        apply_at(&mut view, result(0.5), 142);

        assert_eq!(times(&view), (Some(at(142)), None));
    }

    #[test]
    fn a_turn_claude_code_starts_itself_starts_at_its_first_line() {
        let mut view = view();

        apply_at(&mut view, init(), 300);
        apply_at(
            &mut view,
            assistant(json!([{"type": "text", "text": "Again."}])),
            330,
        );

        assert_eq!(times(&view), (None, Some(at(300))));
        view.take_events();
        assert_eq!(view.summary().status, AgentStatus::Working);
    }

    #[test]
    fn the_agent_turns_quiet_after_a_few_seconds_without_a_line() {
        let mut view = view();
        let at = |millis: u64| Timestamp::from_unix_millis(millis);
        view.add_prompt(&prompt("Fix the cart total"), at(100_000));
        let thinking = json!({"type": "system", "subtype": "thinking_tokens",
                              "estimated_tokens": 50, "estimated_tokens_delta": 50});
        let line = |view: &mut AgentView, millis: u64| {
            let parsed: OutputLine = thinking.to_string().parse().unwrap();
            view.apply(parsed, at(millis));
        };

        line(&mut view, 102_000);
        let early = view.check_quiet(at(106_000));
        let quiet = view.check_quiet(at(107_000));
        let again = view.check_quiet(at(108_000));
        assert_eq!((early, quiet, again), (false, true, false));
        assert_eq!(view.summary().quiet_since, Some(at(102_000)));

        line(&mut view, 109_000);
        assert_eq!(view.summary().quiet_since, None);

        view.note_answer(at(120_000));
        assert!(!view.check_quiet(at(124_000)), "an answer counts as a line");
    }

    #[test]
    fn a_request_that_waits_for_you_keeps_the_agent_from_turning_quiet() {
        let mut view = view();
        view.add_prompt(&prompt("Deploy"), at(100));
        apply_at(
            &mut view,
            can_use_tool(
                "req-1",
                "toolu_1",
                "Bash",
                json!({"command": "make deploy"}),
            ),
            101,
        );

        assert!(!view.check_quiet(at(200)));
        assert_eq!(view.summary().quiet_since, None);
    }

    #[test]
    fn the_turns_end_clears_the_quiet() {
        let mut view = view();
        view.add_prompt(&prompt("Fix the cart total"), at(100));
        assert!(view.check_quiet(at(110)));

        apply_at(&mut view, result(0.5), 120);

        assert_eq!(view.summary().quiet_since, None);
    }

    #[test]
    fn an_agent_between_turns_is_never_quiet() {
        let mut view = view();
        view.take_events();

        apply(
            &mut view,
            json!({"type": "system", "subtype": "thinking_tokens",
                   "estimated_tokens": 50, "estimated_tokens_delta": 50}),
        );

        assert!(!view.check_quiet(Timestamp::from_unix_millis(u64::MAX / 2)));
        assert_eq!(view.summary().quiet_since, None);
        assert_eq!(view.take_events(), Vec::new());
    }

    #[test]
    fn a_queued_prompt_sent_at_a_turns_end_starts_a_new_turn() {
        let mut view = view();
        view.add_prompt(&prompt("First"), at(100));
        let queued = view.add_waiting_prompt(&prompt("Second"), WaitingState::Queued, now());
        assert_eq!(times(&view), (Some(at(100)), Some(at(100))));

        apply_at(&mut view, result(0.5), 200);
        view.queued_prompt_started(queued, &prompt("Second"), at(200));

        assert_eq!(times(&view), (Some(at(200)), Some(at(200))));
    }

    #[test]
    fn a_prompt_sent_while_claude_works_keeps_the_time_the_user_sent_it() {
        let mut view = view();
        view.add_prompt(&prompt("First"), at(100));
        view.add_waiting_prompt(&prompt("Steered"), WaitingState::Sent, at(110));
        let queued = view.add_waiting_prompt(&prompt("Queued"), WaitingState::Queued, at(120));

        apply_at(&mut view, echo("Steered"), 150);
        apply_at(&mut view, result(0.5), 200);
        view.queued_prompt_started(queued, &prompt("Queued"), at(200));

        let times: Vec<Option<Timestamp>> = view
            .items()
            .iter()
            .filter_map(|item| match &item.body {
                ItemBody::UserMessage(message) => Some(message.sent_at),
                _ => None,
            })
            .collect();
        assert_eq!(times, [Some(at(100)), Some(at(110)), Some(at(120))]);
        assert_eq!(view.summary().turn_started_at, Some(at(200)));
    }

    #[test]
    fn waiting_for_you_counts_from_the_first_request() {
        let mut view = view();
        view.add_prompt(&prompt("Deploy"), at(100));
        apply_at(
            &mut view,
            tool_use("t1", "Bash", json!({"command": "ls"})),
            110,
        );
        apply_at(
            &mut view,
            tool_use("t2", "Bash", json!({"command": "pwd"})),
            110,
        );

        apply_at(
            &mut view,
            can_use_tool("req-1", "t1", "Bash", json!({"command": "ls"})),
            120,
        );
        apply_at(
            &mut view,
            can_use_tool("req-2", "t2", "Bash", json!({"command": "pwd"})),
            125,
        );

        assert_eq!(times(&view), (Some(at(120)), Some(at(100))));
    }

    #[test]
    fn a_command_that_runs_no_turn_moves_no_activity() {
        let mut view = view();
        view.add_prompt(&prompt("Fix it"), at(100));
        apply_at(&mut view, result(0.5), 150);

        apply_at(&mut view, init(), 900);
        apply_at(
            &mut view,
            json!({"type": "result", "subtype": "success", "is_error": false, "num_turns": 0}),
            901,
        );

        assert_eq!(times(&view), (Some(at(150)), None));
    }

    #[test]
    fn the_session_state_starts_and_ends_a_turn() {
        let mut view = view();
        let state = |state: &str| json!({"type": "system", "subtype": "session_state_changed", "state": state});

        apply_at(&mut view, state("running"), 300);
        let running = times(&view);
        apply_at(&mut view, state("running"), 320);
        let again = times(&view);
        apply_at(&mut view, state("idle"), 340);

        assert_eq!(running, (None, Some(at(300))));
        assert_eq!(again, (None, Some(at(300))), "a turn starts once");
        assert_eq!(times(&view), (None, None));
    }

    #[test]
    fn an_interrupted_turn_is_activity_when_it_ends() {
        let mut view = view();
        view.add_prompt(&prompt("Go"), at(100));

        apply_at(
            &mut view,
            json!({"type": "result", "subtype": "error_during_execution", "is_error": true,
                   "num_turns": 0, "terminal_reason": "aborted_streaming"}),
            130,
        );

        assert_eq!(times(&view), (Some(at(130)), None));
    }

    #[test]
    fn a_new_process_starts_with_no_turn() {
        let mut view = view();
        view.add_prompt(&prompt("Go"), at(100));

        view.process_started(ProcessSession::Resumed);

        assert_eq!(times(&view), (Some(at(100)), None));
    }

    #[test]
    fn an_exit_is_activity_and_ends_the_turn() {
        let mut view = view();
        view.add_prompt(&prompt("Go"), at(100));

        view.process_exited("claude exited".to_owned(), at(160));

        assert_eq!(times(&view), (Some(at(160)), None));
    }

    #[test]
    fn a_turn_the_daemon_cut_off_was_last_active_at_its_start_or_later() {
        let logged = |last: u64, turn: u64| AgentSummary {
            status: AgentStatus::Working,
            last_activity_at: Some(at(last)),
            quiet_since: None,
            turn_started_at: Some(at(turn)),
            ..view().summary().clone()
        };
        let restore = |summary: AgentSummary| {
            AgentView::restore(
                summary,
                AgentDetails::default(),
                Vec::new(),
                Vec::new(),
                Duration::ZERO,
            )
        };

        // A turn that started after the last activity, or one that waited for you since.
        assert_eq!(times(&restore(logged(50, 100))), (Some(at(100)), None));
        assert_eq!(times(&restore(logged(130, 100))), (Some(at(130)), None));
    }

    #[test]
    fn a_turn_the_daemon_cut_off_while_quiet_is_no_longer_quiet() {
        let logged = AgentSummary {
            status: AgentStatus::Working,
            quiet_since: Some(at(90)),
            turn_started_at: Some(at(80)),
            ..view().summary().clone()
        };

        let restored = AgentView::restore(
            logged,
            AgentDetails::default(),
            Vec::new(),
            Vec::new(),
            Duration::ZERO,
        );

        assert_eq!(restored.summary().quiet_since, None);
    }

    fn object(value: Value) -> Map<String, Value> {
        let Value::Object(map) = value else {
            panic!("not an object");
        };
        map
    }
}
