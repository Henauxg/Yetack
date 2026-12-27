//! An agent as clients see it: its transcript, its details and its summary. A harness reads its
//! process's lines into the view through its methods, which keep the view's own rules: what
//! waits for an answer, whether a turn runs, and how subagents and tasks end.

use std::collections::{BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::time::Duration;

use cockpit_protocol::{
    AgentDetails, AgentId, AgentOption, AgentOptionId, AgentOptionValue, AgentStatus, AgentSummary,
    Answer, AnswerState, Approval, AskedQuestion, BackgroundTask, BackgroundTaskId,
    BackgroundTaskKind, BackgroundTaskStatus, ContextUsage, CostUsd, Decline, Effort, EffortSource,
    Event, ForkSupport, HarnessKind, HarnessVersion, Image, ItemBody, ItemId, Mark, McpServer,
    McpToolId, MessageOrigin, ModelWait, NoticeKind, PendingId, PermissionMode, Plan, Position,
    ProfileId, Prompt, PromptId, Question, QuestionAnswer, Repository, Requirement,
    ScheduledPrompt, SessionId, SessionUse, SignInWait, SlashCommand, SubagentRun, SubagentStatus,
    SubagentToolCall, TaskListItem, Timestamp, ToolCall, ToolCallStatus, ToolKind, TranscriptItem,
    TurnEnd, UserMessage, WaitingPrompt, WaitingState,
};

use crate::harness::{ChosenOption, PlanUsageReport, SubagentCall};
use crate::transcript::past_view::LAST_PAST_ID;
use crate::transcript::subagents::{Ended, Started, TaskCounts};
use crate::transcript::tools::ChangedLines;
use crate::transcript::{details, subagents, tools};

/// What the hub does after a line, beyond publishing the view's events.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum FollowUp {
    /// The turn ended: ask for the context usage, and send the next queued prompt.
    TurnEnded,
    /// The profile's plan usage may have changed.
    PlanUsage(PlanUsageReport),
    /// The agent spent this, at API prices, since the last such follow-up: the profile's spend
    /// counts it.
    Spent(CostUsd),
    /// The harness could not sign in to the agent's profile: the transcript needs to say how to
    /// sign in. Once per turn.
    SignInNeeded,
    /// The agent goes on in a new conversation, which is no session yet.
    SessionCleared,
    /// An MCP server started, or failed to: ask for the status of them all.
    McpServersChanged,
    /// This call started a subagent: the agent's record keeps it.
    SubagentStarted(SubagentCall),
    /// The subagent of this item handed back its first report: the agent's record keeps that.
    SubagentReported(ItemId),
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub(crate) enum AnswerError {
    #[error("nothing waits for an answer under `{0}`")]
    NotFound(String),
    /// The item already holds this very answer: the app sent it twice.
    #[error("the answer under `{0}` was already given")]
    AlreadyGiven(String),
    /// The item holds another answer, which the harness already has.
    #[error("this card was already answered with another choice, which Claude Code has")]
    AlreadyAnswered(String),
    #[error("{0}")]
    Mismatch(String),
}

/// How a turn ends, as its harness says.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct TurnEnding {
    /// How the turn's foreground subagents end.
    pub(crate) subagents: SubagentStatus,
    pub(crate) error: Option<String>,
    /// The turn found no valid login: the agent waits for a sign-in.
    pub(crate) not_signed_in: bool,
    /// What still waits for an answer after the turn, as a question of a subagent that runs on.
    pub(crate) still_asked: Vec<PendingId>,
    /// The turn's end in the transcript. `None` for a turn of no conversation, such as a command
    /// the harness ran itself.
    pub(crate) record: Option<TurnEnd>,
}

/// Where the item of a request for an answer goes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Asked {
    /// The item of the subagent call it runs under.
    pub(crate) parent: Option<ItemId>,
    /// The item it takes the place of, such as the call of a question, which says nothing more.
    pub(crate) replaces: Option<ItemId>,
    /// The tool it asks about, which the summary's activity names.
    pub(crate) tool: String,
}

/// The start of a subagent, from the call that starts it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct SubagentStart {
    pub(crate) item: ItemId,
    pub(crate) parent: Option<ItemId>,
    /// The call's summary, for a call that gives no description.
    pub(crate) summary: String,
    pub(crate) description: String,
    pub(crate) agent_type: Option<String>,
    pub(crate) background: bool,
}

/// The first of the sent prompts the agent read.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct ReadPrompt {
    pub(crate) sent_at: Option<Timestamp>,
    /// What sent it in the user's place.
    pub(crate) origin: Option<MessageOrigin>,
}

/// How long the process writes nothing during a turn before the summary says the agent is quiet.
const QUIET_AFTER: Duration = Duration::from_secs(5);
/// A prompt the agent never read, because its process ended. The notice unfolds to its text.
pub(crate) const UNREAD_PROMPT_NOTICE: &str = "Message not sent";
/// The user starts the conversation over with `/clear`.
pub(crate) const CLEARED_NOTICE: &str = "Conversation cleared";
pub(crate) const COMPACTED_NOTICE: &str = "Conversation compacted";
/// Titles what an agent keeps of a conversation it compacted.
pub(crate) const SUMMARY_TITLE: &str = "Conversation summary";
/// Why an answer of one kind cannot answer an item that waits for another.
pub(crate) const ANSWER_KIND_MISMATCH: &str = "the answer's kind does not match what waits";
const NO_DECLINE: &str = "this question cannot be declined";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ItemChange {
    Appended(ItemId),
    Changed(ItemId),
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
    /// The item of each request that waits for a client's answer.
    pending: HashMap<PendingId, ItemId>,
    /// From a prompt, or the start of a turn, until the turn ends.
    working: bool,
    exited: bool,
    /// The end of the last daemon cut off a turn.
    cut_off: bool,
    /// The summary's harness version is the running process's, not an earlier one's.
    version_known: bool,
    /// When the process last wrote a line in the running turn, or the turn started, or an answer
    /// went to it: `quiet_since` takes it once the agent stays quiet.
    last_line_at: Option<Timestamp>,
    /// When the last turn ended without a valid login. `None` in a view restored from the log.
    sign_in_failed_at: Option<Timestamp>,
    /// What sent each waiting prompt in the user's place, for its item once the agent reads it.
    origins: HashMap<PromptId, MessageOrigin>,
    next_prompt: PromptId,
    /// Calls per MCP tool, for the MCP servers' tool counts.
    mcp_calls: HashMap<McpToolId, u32>,
}

impl AgentView {
    /// A new agent, whose process is starting.
    pub(crate) fn new(summary: AgentSummary) -> Self {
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
            pending: HashMap::new(),
            working: false,
            exited: false,
            cut_off: false,
            version_known: false,
            last_line_at: None,
            sign_in_failed_at: None,
            origins: HashMap::new(),
            next_prompt: PromptId::new(1),
            mcp_calls: HashMap::new(),
        }
    }

    /// An agent read back from its event log, as the last events left it. Its process ended with
    /// the previous daemon: what waited is cancelled and what ran failed.
    pub(crate) fn restore(
        summary: AgentSummary,
        details: AgentDetails,
        commands: Vec<SlashCommand>,
        items: Vec<TranscriptItem>,
    ) -> Self {
        let next_item = items
            .last()
            .and_then(|item| item.id.next())
            .unwrap_or(ItemId::new(1));
        let mut view = Self::new(summary.clone());
        view.cut_off = summary.turn_started_at.is_some()
            || matches!(summary.status, AgentStatus::Working | AgentStatus::NeedsYou);
        view.published = Some(summary);
        view.details = details;
        view.commands = commands;
        view.items = items;
        view.next_item = next_item;
        view.exited = true;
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
        view.summary.starting_since = None;
        view.summary.model_wait = None;
        // The log does not say when a turn the previous daemon cut off last did something: the
        // later of its start and the last activity logged stands for it.
        let turn_started = view.summary.turn_started_at.take();
        view.summary.last_activity_at = view.summary.last_activity_at.max(turn_started);
        view.summary.quiet_since = None;
        view.refresh_status();
        view
    }

    /// A view that reads a past session's lines, for their items alone. `folder` is the
    /// session's, which tool summaries show paths relative to.
    pub(crate) fn new_for_session_file(folder: PathBuf) -> Self {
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
            profile: ProfileId::DEFAULT,
            harness: HarnessKind::default(),
            sign_in_wait: SignInWait::NotWaiting,
            background_running: 0,
            mark: Mark::Unmarked,
            repository: None,
            harness_version: None,
            fork_support: None,
            starting_since: None,
            next_scheduled_at: None,
            task: None,
            model_wait: None,
        };
        Self::new(summary)
    }

    /// Forgets all but the newest `keep` items, and the changes no event will publish.
    pub(crate) fn keep_newest(&mut self, keep: usize) {
        let older = self.items.len().saturating_sub(keep);
        self.items.drain(..older);
        self.changes.clear();
    }

    /// The items, as an ended process leaves them: what ran failed, what waited is cancelled.
    pub(crate) fn into_finished_items(self) -> Vec<TranscriptItem> {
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

    /// The next start brings the past of the session, all of it: drops what an earlier start
    /// showed of it before the daemon died, and keeps its ids free.
    pub(crate) fn await_past(&mut self) {
        self.items.retain(|item| item.id.get() > LAST_PAST_ID);
        self.show_past(Vec::new());
    }

    /// Shows the past of a session as the harness repeated it, once clients know the agent: each
    /// item goes out as an event. The agent's own items must come after [`LAST_PAST_ID`] already.
    pub(crate) fn add_past(&mut self, past: Vec<TranscriptItem>) {
        let own = self.items.len();
        self.show_past(past);
        let added = self.items.len().saturating_sub(own);
        let past = self.items.iter().take(added);
        self.changes
            .extend(past.map(|item| ItemChange::Appended(item.id)));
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

    /// Whether the view still keeps what sent a prompt in the user's place.
    #[cfg(test)]
    pub(crate) fn keeps_origins(&self) -> bool {
        !self.origins.is_empty()
    }

    /// Whether an approval, a question or a plan waits for an answer.
    pub(crate) fn waits_for_user(&self) -> bool {
        !self.pending.is_empty()
    }

    /// Whether a prompt sent now would wait for the current turn.
    pub(crate) fn is_busy(&self) -> bool {
        self.working || self.waits_for_user()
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

    /// Marks a pending approval, question or plan answered with `answer`, and returns its item as
    /// it was asked, for the harness to answer its request.
    pub(crate) fn answer(
        &mut self,
        pending: &PendingId,
        answer: Answer,
    ) -> Result<ItemBody, AnswerError> {
        let not_found = || AnswerError::NotFound(pending.as_str().to_owned());
        let Some(&item_id) = self.pending.get(pending) else {
            return Err(self.not_waiting(pending, &answer));
        };
        let asked = find_item(&self.items, item_id)
            .map(|item| item.body.clone())
            .ok_or_else(not_found)?;
        let body = match (asked.clone(), answer) {
            (ItemBody::Approval(approval), Answer::Approval(answer)) => {
                ItemBody::Approval(Approval {
                    answer: AnswerState::Answered(answer),
                    ..approval
                })
            }
            (ItemBody::Question(question), Answer::Question { answers }) => {
                if answers.len() != question.questions.len() {
                    return Err(AnswerError::Mismatch(format!(
                        "{} questions wait for an answer, the request answers {}",
                        question.questions.len(),
                        answers.len()
                    )));
                }
                let mut asked = question.questions.iter().zip(&answers).enumerate();
                if let Some((index, (unanswered, _))) =
                    asked.find(|(_, (asked, answer))| lacks_answer(asked, answer))
                {
                    let name = match unanswered.header.trim() {
                        "" => format!("question {}", index.saturating_add(1)),
                        header => header.to_owned(),
                    };
                    return Err(AnswerError::Mismatch(format!("{name} needs an answer")));
                }
                ItemBody::Question(Question {
                    answer: AnswerState::Answered(answers),
                    ..question
                })
            }
            (ItemBody::Question(question), Answer::Decline) => {
                if question.decline != Decline::Offered {
                    return Err(AnswerError::Mismatch(NO_DECLINE.to_owned()));
                }
                ItemBody::Question(Question {
                    answer: AnswerState::Cancelled,
                    decline: Decline::Declined,
                    ..question
                })
            }
            (ItemBody::Plan(plan), Answer::Plan(answer)) => ItemBody::Plan(Plan {
                answer: AnswerState::Answered(answer),
                ..plan
            }),
            (_, _) => {
                return Err(AnswerError::Mismatch(ANSWER_KIND_MISMATCH.to_owned()));
            }
        };
        self.pending.remove(pending);
        if let Some(item) = self.item_mut(item_id) {
            item.body = body;
        }
        if self.pending.is_empty() {
            self.summary.activity = None;
        }
        Ok(asked)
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
                    Answer::Question { .. } | Answer::Decline | Answer::Plan(_) => None,
                },
                id,
            ),
            Some(ItemBody::Question(question)) if question.is_declined() => {
                if *answer == Answer::Decline {
                    AnswerError::AlreadyGiven(id)
                } else {
                    AnswerError::AlreadyAnswered(id)
                }
            }
            Some(ItemBody::Question(question)) => error(
                &question.answer,
                match answer {
                    Answer::Question { answers } => Some(answers),
                    Answer::Approval(_) | Answer::Decline | Answer::Plan(_) => None,
                },
                id,
            ),
            Some(ItemBody::Plan(plan)) => error(
                &plan.answer,
                match answer {
                    Answer::Plan(given) => Some(given),
                    Answer::Approval(_) | Answer::Question { .. } | Answer::Decline => None,
                },
                id,
            ),
            _ => AnswerError::NotFound(id),
        }
    }

    /// A new process runs for the agent: no turn runs, and nothing waits for an answer.
    pub(crate) fn process_started(&mut self) {
        self.exited = false;
        self.version_known = false;
        self.end_work();
        self.pending.clear();
    }

    /// The agent goes on in a new conversation: what waited or ran in the old one ends, and its
    /// task list, its context and its session go.
    pub(crate) fn clear_conversation(&mut self, now: Timestamp) {
        self.cancel_all_pending();
        self.fail_running_calls();
        self.stop_subagents(Some(now));
        self.set_task_list(Vec::new());
        self.details.context = None;
        self.summary.context_percent = None;
        self.summary.session = None;
        self.go_idle();
        self.add_notice(CLEARED_NOTICE.to_owned());
    }

    /// The profile's credentials file was written at `modified`. An agent whose turn found no
    /// login before that stops waiting for you. Returns whether it did.
    pub(crate) fn profile_signed_in(&mut self, modified: Timestamp) -> bool {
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

    /// The user resumed the exited agent. A daemon restart that resumes it is no activity.
    pub(crate) fn resumed_by_user(&mut self, now: Timestamp) {
        self.summary.last_activity_at = Some(now);
    }

    /// The harness refused the sent prompt `text`, which leaves for a notice that keeps its text.
    pub(crate) fn waiting_prompt_refused(&mut self, text: &str) {
        let refused = self
            .details
            .waiting_prompts
            .iter()
            .find(|prompt| prompt.state == WaitingState::Sent && prompt.text == text)
            .map(|prompt| prompt.id);
        if let Some(id) = refused {
            self.remove_waiting_prompt(id);
            self.add_unsent_prompt(text.to_owned());
        }
    }

    /// A prompt the agent will not read.
    pub(crate) fn add_unsent_prompt(&mut self, text: String) {
        self.push_item(
            None,
            ItemBody::Notice {
                text: UNREAD_PROMPT_NOTICE.to_owned(),
                detail: Some(text),
                kind: NoticeKind::Plain,
            },
        );
    }

    /// The `claude` process ended: what waited is cancelled, what ran failed.
    pub(crate) fn process_exited(&mut self, notice: String, now: Timestamp) {
        self.end_process(notice, now);
        self.drop_waiting_prompts();
    }

    fn end_process(&mut self, notice: String, now: Timestamp) {
        self.exited = true;
        self.end_work();
        self.summary.last_activity_at = Some(now);
        self.cancel_all_pending();
        self.fail_running_calls();
        self.stop_background_tasks(Some(now));
        self.stop_subagents(Some(now));
        self.summary.activity = None;
        self.summary.starting_since = None;
        self.summary.model_wait = None;
        self.push_item(
            None,
            ItemBody::Notice {
                text: notice,
                detail: None,
                kind: NoticeKind::Plain,
            },
        );
    }

    /// The process of an idle agent ended to start again. That is no activity of the agent. The
    /// messages that wait in the hub go to the next process, which tries its login anew.
    pub(crate) fn process_restarts(&mut self, notice: String, now: Timestamp) {
        let last_activity_at = self.summary.last_activity_at;
        self.end_process(notice, now);
        self.summary.last_activity_at = last_activity_at;
        self.summary.sign_in_wait = SignInWait::NotWaiting;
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
            self.add_unsent_prompt(prompt.text);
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

    /// The agent's commands and skills, which go out apart from the details.
    pub(crate) fn set_commands(&mut self, commands: Vec<SlashCommand>) {
        self.commands = commands;
        self.commands_changed = true;
    }

    /// The agent's commands and skills, which go out when they changed.
    pub(crate) fn replace_commands(&mut self, commands: Vec<SlashCommand>) {
        if commands != self.commands {
            self.commands = commands;
            self.commands_changed = true;
        }
    }

    pub(crate) fn set_context(&mut self, usage: ContextUsage) {
        self.summary.context_percent = Some(usage.percent);
        self.details.context = Some(usage);
        self.details_changed = true;
    }

    pub(crate) fn set_mcp_servers(&mut self, servers: Vec<McpServer>) {
        self.details.mcp_servers = servers;
        self.details_changed = true;
    }

    /// The calls of each MCP tool so far, for the MCP servers' tool counts.
    pub(crate) fn mcp_calls(&self) -> &HashMap<McpToolId, u32> {
        &self.mcp_calls
    }

    /// The files the agent read or changed, most recent first, each once.
    pub(crate) fn touched_files(&self) -> Vec<PathBuf> {
        tools::touched_files(&self.items, &self.details.changed_files)
    }

    /// Gives each tool call that has no kind yet, such as one read back from the log or from a
    /// past session, the kind `kind_of` finds from the call and the agent's MCP servers.
    pub(crate) fn classify_tool_calls(
        &mut self,
        kind_of: impl Fn(&ToolCall, &[McpServer]) -> ToolKind,
    ) {
        for item in &mut self.items {
            if let ItemBody::ToolCall(call) | ItemBody::Subagent(call) = &mut item.body
                && call.kind.is_none()
            {
                call.kind = Some(kind_of(call, &self.details.mcp_servers));
            }
        }
    }

    pub(crate) fn set_model(&mut self, model: String) {
        if let Some(option) = self.model_option() {
            option.current = AgentOptionValue::Choice(model.clone());
            self.details_changed = true;
        }
        self.summary.model = Some(model);
    }

    /// Takes the settings of the agent's program. One of them can be its model.
    pub(crate) fn set_options(&mut self, options: Vec<AgentOption>) {
        self.details.options = options;
        self.details_changed = true;
        if let Some(option) = self.model_option()
            && let AgentOptionValue::Choice(model) = option.current.clone()
        {
            self.summary.model = Some(model);
        }
    }

    /// Shows a choice of the user, of an option other than the model's.
    pub(crate) fn set_option(&mut self, choice: &ChosenOption) {
        let mut options = self.details.options.iter_mut();
        if let Some(option) = options.find(|option| option.id == choice.option) {
            option.current = choice.value.clone();
            self.details_changed = true;
        }
    }

    /// Whether the option of this id chooses the agent's model.
    pub(crate) fn is_model_option(&self, id: &AgentOptionId) -> bool {
        let mut options = self.details.options.iter();
        options
            .find(|option| option.chooses_model())
            .is_some_and(|option| option.id == *id)
    }

    fn model_option(&mut self) -> Option<&mut AgentOption> {
        let mut options = self.details.options.iter_mut();
        options.find(|option| option.chooses_model())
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
            EffortSource::HarnessDefault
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

    pub(crate) fn set_profile(&mut self, profile: ProfileId) {
        self.summary.profile = profile;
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

    pub(crate) fn set_session(&mut self, session: SessionId) {
        self.summary.session = Some(session);
    }

    pub(crate) fn set_harness_version(&mut self, version: HarnessVersion) {
        self.summary.harness_version = Some(version);
        self.version_known = true;
    }

    pub(crate) fn set_fork_support(&mut self, support: ForkSupport) {
        self.summary.fork_support = Some(support);
    }

    /// The harness on the machine has `version`. A process says its own only as its first turn
    /// starts: until then, it counts as running this one.
    pub(crate) fn assume_harness_version(&mut self, version: &HarnessVersion) {
        if !self.version_known {
            self.set_harness_version(version.clone());
        }
    }

    /// The agent's program starts, and does nothing until it answers.
    pub(crate) fn set_starting(&mut self, now: Timestamp) {
        self.summary.starting_since = Some(now);
    }

    pub(crate) fn set_model_wait(&mut self, wait: Option<ModelWait>) {
        self.summary.model_wait = wait;
    }

    /// The turn that was cut off waits for its model. It stays in the log as cut off, for the next
    /// daemon, until the agent's program starts.
    pub(crate) fn hold_cut_off_turn(&mut self) {
        self.summary.turn_started_at = self.summary.last_activity_at;
    }

    /// Whether the end of the last daemon cut off a turn of the agent's.
    pub(crate) fn was_cut_off(&self) -> bool {
        self.cut_off
    }

    pub(crate) fn set_started(&mut self) {
        self.summary.starting_since = None;
    }

    pub(crate) fn set_activity(&mut self, activity: Option<String>) {
        self.summary.activity = activity;
    }

    /// When the prompt cache of the agent's last call expires.
    pub(crate) fn set_cache_expiry(&mut self, at: Option<Timestamp>) {
        self.summary.cache_expires_at = at;
    }

    pub(crate) fn set_cost(&mut self, cost: CostUsd) {
        self.summary.cost = cost;
    }

    /// What the agent's conversation cost: its turns since the last `/clear`, if any.
    pub(crate) fn conversation_cost(&self) -> CostUsd {
        let mut turns = Vec::new();
        for item in self.items.iter().rev() {
            match &item.body {
                ItemBody::TurnEnd(turn) => turns.push(turn.cost.get()),
                ItemBody::Notice { text, .. } if text == CLEARED_NOTICE => {
                    return CostUsd::new(turns.iter().sum());
                }
                _ => {}
            }
        }
        self.summary.cost
    }

    pub(crate) fn is_working(&self) -> bool {
        self.working
    }

    /// The harness says the agent is idle. As at a turn's end, a prompt the harness holds that
    /// the agent has not read starts the next turn.
    pub(crate) fn go_idle(&mut self) {
        self.end_work();
        if self.has_unread_prompts() {
            self.working = true;
        }
    }

    /// The turn ended: its foreground subagents end, what waits for an answer is cancelled, and
    /// its record, if any, closes it in the transcript.
    pub(crate) fn end_turn(&mut self, ending: TurnEnding, now: Timestamp) {
        let TurnEnding {
            subagents: status,
            error,
            not_signed_in,
            still_asked,
            record,
        } = ending;
        self.summary.sign_in_wait = if not_signed_in {
            SignInWait::Waiting
        } else {
            SignInWait::NotWaiting
        };
        self.sign_in_failed_at = not_signed_in.then_some(now);
        let ended = Ended {
            status,
            error,
            now: Some(now),
        };
        if subagents::end_turn(&mut self.details.subagents, &ended) {
            self.details_changed = true;
        }
        let withdrawn: Vec<PendingId> = self
            .pending
            .keys()
            .filter(|pending| !still_asked.contains(pending))
            .cloned()
            .collect();
        for pending in withdrawn {
            self.cancel_pending(&pending);
        }
        self.end_work();
        // The harness starts the next turn itself with a prompt the agent has not read.
        if self.has_unread_prompts() {
            self.working = true;
        }
        if self.pending.is_empty() {
            self.summary.activity = None;
        }
        let Some(record) = record else {
            return;
        };
        self.summary.last_activity_at = Some(now);
        self.summary.turns = self.summary.turns.saturating_add(1);
        self.push_item(None, ItemBody::TurnEnd(record));
    }

    /// A tool call starts, as a subagent's item when it starts a subagent. A call of an MCP tool
    /// counts for its server.
    pub(crate) fn start_tool_call(&mut self, parent: Option<ItemId>, call: ToolCall) -> ItemId {
        let kind = call.kind.clone();
        let body = if kind == Some(ToolKind::Subagent) {
            ItemBody::Subagent(call)
        } else {
            ItemBody::ToolCall(call)
        };
        let item = self.push_item(parent, body);
        if let Some(ToolKind::Mcp(tool)) = kind {
            let count = self.mcp_calls.entry(tool).or_default();
            *count = count.saturating_add(1);
            details::count_mcp_calls(&mut self.details.mcp_servers, &self.mcp_calls);
            self.details_changed = true;
        }
        item
    }

    /// The agent's task list, which also gives the summary's progress and activity.
    pub(crate) fn set_task_list(&mut self, tasks: Vec<TaskListItem>) {
        self.details.tasks = tasks;
        self.summary.task_progress = details::task_progress(&self.details.tasks);
        self.summary.activity = details::task_in_progress(&self.details.tasks);
        self.details_changed = true;
    }

    pub(crate) fn add_changed_file(&mut self, path: &Path, lines: ChangedLines) {
        details::add_changed_file(&mut self.details.changed_files, path, lines);
        self.details_changed = true;
    }

    /// The subagent of a call starts, in the turn that runs.
    pub(crate) fn start_subagent(&mut self, start: SubagentStart, now: Timestamp) {
        let SubagentStart {
            item,
            parent,
            summary,
            description,
            agent_type,
            background,
        } = start;
        let started = Started {
            item,
            parent,
            summary,
            description,
            agent_type,
            background,
            turn: self.summary.turns.saturating_add(1),
            now,
        };
        subagents::start(&mut self.details.subagents, started);
        self.details_changed = true;
    }

    /// A call of the subagent that the call `owner` started.
    pub(crate) fn note_subagent_call(&mut self, owner: ItemId, call: SubagentToolCall) {
        if subagents::note_call(&mut self.details.subagents, owner, call) {
            self.details_changed = true;
        }
    }

    /// The subagent that runs, or last ran, as the task.
    pub(crate) fn subagent_of_task(&self, task: &BackgroundTaskId) -> Option<ItemId> {
        let mut subagents = self.details.subagents.iter();
        subagents
            .find(|subagent| subagent.task.as_ref() == Some(task))
            .map(|subagent| subagent.item)
    }

    /// Whether the harness reports the subagent of `item` as a task, whose events then say when it
    /// ends.
    pub(crate) fn subagent_has_task(&self, item: ItemId) -> bool {
        let mut subagents = self.details.subagents.iter();
        subagents.any(|subagent| subagent.item == item && subagent.task.is_some())
    }

    /// Whether the details list a subagent that the call of `item` started.
    pub(crate) fn has_subagent(&self, item: ItemId) -> bool {
        let mut subagents = self.details.subagents.iter();
        subagents.any(|subagent| subagent.item == item)
    }

    pub(crate) fn has_running_subagents(&self) -> bool {
        let mut subagents = self.details.subagents.iter();
        subagents.any(|subagent| subagent.status.is_running())
    }

    /// How the subagent of the call `item` runs, `None` for a call that started none.
    pub(crate) fn subagent_run(&self, item: ItemId) -> Option<SubagentRun> {
        self.details
            .subagents
            .iter()
            .find(|subagent| subagent.item == item)
            .map(|subagent| subagent.run)
    }

    /// The harness asks whether a tool may run, or asks the user questions: `body` waits for an
    /// answer under `pending`.
    pub(crate) fn ask(&mut self, pending: PendingId, body: ItemBody, asked: Asked, now: Timestamp) {
        let item = match asked.replaces {
            Some(id) => {
                if let Some(item) = self.item_mut(id) {
                    item.body = body;
                }
                id
            }
            None => self.push_item(asked.parent, body),
        };
        self.summary.activity = Some(format!("Waiting for you: {}", asked.tool));
        if self.pending.is_empty() {
            self.summary.last_activity_at = Some(now);
        }
        self.pending.insert(pending, item);
    }

    pub(crate) fn cancel_pending(&mut self, pending: &PendingId) {
        let Some(waiting) = self.pending.remove(pending) else {
            return;
        };
        if let Some(item) = self.item_mut(waiting) {
            cancel_answer(&mut item.body);
        }
        if self.pending.is_empty() {
            self.summary.activity = None;
        }
    }

    pub(crate) fn cancel_all_pending(&mut self) {
        let pending: Vec<PendingId> = self.pending.keys().cloned().collect();
        for id in pending {
            self.cancel_pending(&id);
        }
    }

    pub(crate) fn fail_running_calls(&mut self) {
        self.fail_running_calls_where(|_| true);
    }

    /// Fails the running calls of the subagent that the call `owner` started, `None` for the
    /// agent's own.
    pub(crate) fn fail_running_calls_under(&mut self, owner: Option<ItemId>) {
        self.fail_running_calls_where(|parent| parent == owner);
    }

    fn fail_running_calls_where(&mut self, is_under: impl Fn(Option<ItemId>) -> bool) {
        let running: Vec<ItemId> = self
            .items
            .iter()
            .filter(|item| is_under(item.parent) && is_running_call(&item.body))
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

    /// A background task started, by the call `call` when known. The subagent that call started,
    /// or else the one that already ran as this task, runs as the task.
    pub(crate) fn start_task(
        &mut self,
        id: BackgroundTaskId,
        kind: BackgroundTaskKind,
        description: String,
        call: Option<ItemId>,
        now: Timestamp,
    ) {
        // A subagent that works again keeps its task's id. The new task names the subagent's call,
        // or the one that sent it a message.
        let item = call
            .filter(|&item| self.has_subagent(item))
            .or_else(|| self.subagent_of_task(&id));
        if let Some(item) = item
            && let Some(subagent) = subagents::find_mut(&mut self.details.subagents, item)
        {
            subagent.task = Some(id.clone());
            if !subagent.status.is_running() {
                // It works again in the background, however it first ran.
                subagent.run = SubagentRun::Background;
                subagent.started_at = now;
                self.subagent_works(item);
            }
        }
        self.details
            .background_tasks
            .retain(|existing| existing.id != id);
        self.details.background_tasks.push(BackgroundTask {
            id,
            kind,
            description,
            status: BackgroundTaskStatus::Running,
            started_at: now,
            ended_at: None,
            tool_calls: 0,
            call,
        });
        details::prune_background_tasks(&mut self.details.background_tasks);
        self.details_changed = true;
    }

    /// A background task's progress: its new description unless empty, what it used so far, and
    /// its latest tool.
    pub(crate) fn progress_task(
        &mut self,
        id: &BackgroundTaskId,
        description: String,
        counts: Option<TaskCounts>,
        last_tool: Option<String>,
    ) {
        if let Some(task) = self.background_task_mut(id) {
            if !description.is_empty() {
                task.description = description;
            }
            if let Some(counts) = counts {
                task.tool_calls = counts.tool_uses;
            }
            self.details_changed = true;
        }
        if let Some(subagent) = subagents::find_task_mut(&mut self.details.subagents, id)
            && subagents::note_progress(subagent, counts, last_tool)
        {
            self.details_changed = true;
        }
    }

    /// A background task ended, with what it used and its summary when the harness says them.
    pub(crate) fn end_task(
        &mut self,
        id: &BackgroundTaskId,
        status: BackgroundTaskStatus,
        counts: Option<TaskCounts>,
        summary: Option<String>,
        now: Timestamp,
    ) {
        self.end_background_task(id, status, counts.map(|counts| counts.tool_uses), now);
        self.end_task_subagent(id, status, counts, summary, now);
    }

    /// The subagent whose task is `id` ended, with the usage and the summary Claude Code gives.
    fn end_task_subagent(
        &mut self,
        id: &BackgroundTaskId,
        status: BackgroundTaskStatus,
        counts: Option<TaskCounts>,
        summary: Option<String>,
        now: Timestamp,
    ) {
        let Some(subagent) = subagents::find_task_mut(&mut self.details.subagents, id) else {
            return;
        };
        if subagents::note_progress(subagent, counts, None) {
            self.details_changed = true;
        }
        let item = subagent.item;
        self.end_subagent(item, status, summary, now);
    }

    pub(crate) fn end_subagent(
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

    /// The subagent of `item` works, for the first time or again.
    pub(crate) fn subagent_works(&mut self, item: ItemId) {
        if let Some(subagent) = subagents::find_mut(&mut self.details.subagents, item)
            && !subagent.status.is_running()
        {
            subagent.status = SubagentStatus::Running;
            subagent.ended_at = None;
            subagent.error = None;
            self.details_changed = true;
        }
    }

    /// What stops the subagent alone, `None` once nothing does.
    pub(crate) fn set_subagent_task(&mut self, item: ItemId, task: Option<BackgroundTaskId>) {
        if let Some(subagent) = subagents::find_mut(&mut self.details.subagents, item)
            && subagent.task != task
        {
            subagent.task = task;
            self.details_changed = true;
        }
    }

    /// The subagents that wait for the user between two turns, by what stops each one. During a
    /// turn, a stop is of the turn alone.
    pub(crate) fn waiting_subagents(&self) -> Vec<BackgroundTaskId> {
        if self.working {
            return Vec::new();
        }
        self.waiting_tasks().cloned().collect()
    }

    fn waiting_tasks(&self) -> impl Iterator<Item = &BackgroundTaskId> {
        let subagents = self.details.subagents.iter();
        subagents
            .filter(|subagent| subagent.status == SubagentStatus::NeedsYou)
            .filter_map(|subagent| subagent.task.as_ref())
    }

    /// Whether the subagent that `task` stops waits for the user.
    pub(crate) fn waits_in_task(&self, task: &BackgroundTaskId) -> bool {
        self.waiting_tasks().any(|waiting| waiting == task)
    }

    /// Whether `task`, a subagent's or another one, ran and does no more. False for one the view
    /// does not know.
    pub(crate) fn has_task_ended(&self, task: &BackgroundTaskId) -> bool {
        let subagents = self.details.subagents.iter();
        let subagents = subagents
            .filter(|subagent| subagent.task.as_ref() == Some(task))
            .map(|subagent| subagent.status.is_running());
        let others = self.details.background_tasks.iter();
        let others = others
            .filter(|other| other.id == *task)
            .map(|other| other.status == BackgroundTaskStatus::Running);
        let mut running = subagents.chain(others).peekable();
        running.peek().is_some() && !running.any(|runs| runs)
    }

    /// The program gives the subagent of `item` another name.
    pub(crate) fn rename_subagent(&mut self, item: ItemId, name: &str) {
        let name = tools::one_line(name);
        if let Some(subagent) = subagents::find_mut(&mut self.details.subagents, item)
            && subagent.description != name
        {
            subagent.description.clone_from(&name);
            self.details_changed = true;
        }
        let named = find_item(&self.items, item).is_some_and(
            |item| matches!(&item.body, ItemBody::Subagent(call) if call.summary == name),
        );
        if !named
            && let Some(item) = self.item_mut(item)
            && let ItemBody::Subagent(call) = &mut item.body
        {
            call.summary = name;
        }
    }

    /// Claude Code started the subagent of `item` in the background, whatever its input asked.
    pub(crate) fn subagent_runs_in_background(&mut self, item: ItemId) {
        if let Some(subagent) = subagents::find_mut(&mut self.details.subagents, item)
            && subagent.run != SubagentRun::Background
        {
            subagent.run = SubagentRun::Background;
            self.details_changed = true;
        }
    }

    /// A subagent's call returned. A foreground subagent ends with it; a background one runs on,
    /// unless its call failed to start it.
    pub(crate) fn subagent_call_finished(
        &mut self,
        item: ItemId,
        failed: bool,
        output: &str,
        now: Timestamp,
    ) {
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

    /// The result of a subagent's latest run, as the output of the call that started the subagent.
    pub(crate) fn set_subagent_result(&mut self, item: ItemId, result: String) {
        if let Some(item) = self.item_mut(item)
            && let ItemBody::Subagent(call) = &mut item.body
        {
            call.output = Some(tools::truncate(result, tools::MAX_OUTPUT_BYTES));
        }
    }

    /// The result a background subagent's task ended with, as the output of the call that started
    /// it: that call returned before the subagent did anything.
    pub(crate) fn note_subagent_result(&mut self, item: ItemId, result: String) {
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
        self.set_subagent_result(item, result);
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
            .filter_map(|&item| find_item(&self.items, item))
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
        tool_calls: Option<u32>,
        now: Timestamp,
    ) {
        let Some(task) = self.background_task_mut(id) else {
            return;
        };
        task.status = status;
        task.ended_at = Some(now);
        if let Some(tool_calls) = tool_calls {
            task.tool_calls = tool_calls;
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

    /// Removes the sent prompts the agent read as `text`: the one with that text, else the ones
    /// whose texts it joins, else the oldest, since a harness reads the prompts in the order it got
    /// them. Returns the first one, `None` when no sent prompt waits.
    pub(crate) fn take_read_prompt(&mut self, text: &str) -> Option<ReadPrompt> {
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
        Some(ReadPrompt { sent_at, origin })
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
                self.add_unsent_prompt(prompt.text);
            }
        }
        self.working = false;
        self.refresh_status();
        true
    }

    pub(crate) fn push_item(&mut self, parent: Option<ItemId>, body: ItemBody) -> ItemId {
        let id = self.next_item;
        // Past `u32::MAX` items the last id repeats; an agent never gets near it.
        self.next_item = id.next().unwrap_or(id);
        self.items.push(TranscriptItem { id, parent, body });
        self.changes.push(ItemChange::Appended(id));
        id
    }

    pub(crate) fn item(&self, id: ItemId) -> Option<&TranscriptItem> {
        find_item(&self.items, id)
    }

    /// The item, recorded as changed.
    pub(crate) fn item_mut(&mut self, id: ItemId) -> Option<&mut TranscriptItem> {
        let index = self.items.binary_search_by_key(&id, |item| item.id).ok()?;
        self.changes.push(ItemChange::Changed(id));
        self.items.get_mut(index)
    }

    /// `claude` wrote a line in the running turn: the agent is not quiet.
    pub(crate) fn note_output(&mut self, now: Timestamp) {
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

    /// A line shows that a turn runs, which may be one Claude Code started without a prompt.
    pub(crate) fn note_work(&mut self, now: Timestamp) {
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

fn change_item(change: ItemChange) -> ItemId {
    match change {
        ItemChange::Appended(id) | ItemChange::Changed(id) => id,
    }
}

/// Whether `answer` leaves empty a question that needs an answer. A blank text is none, but the
/// label of an option can be blank.
fn lacks_answer(asked: &AskedQuestion, answer: &QuestionAnswer) -> bool {
    let offered = |label: &String| asked.options.iter().any(|option| option.label == *label);
    let picked = |label: &String| !label.trim().is_empty() || offered(label);
    asked.requirement == Requirement::Required
        && !answer.selected.iter().any(picked)
        && answer
            .other
            .as_deref()
            .is_none_or(|text| text.trim().is_empty())
}

fn find_item(items: &[TranscriptItem], id: ItemId) -> Option<&TranscriptItem> {
    let index = items.binary_search_by_key(&id, |item| item.id).ok()?;
    items.get(index)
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

pub(crate) fn user_message(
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

fn add(time: Timestamp, duration: Duration) -> Timestamp {
    let millis = u64::try_from(duration.as_millis()).unwrap_or(u64::MAX);
    Timestamp::from_unix_millis(time.unix_millis().saturating_add(millis))
}
