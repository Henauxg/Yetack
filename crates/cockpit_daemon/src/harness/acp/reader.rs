use std::collections::{HashMap, VecDeque};
use std::time::Duration;

use acp_protocol::{
    Command, Cost, FormAnswer, FormRequest, OpenWord, OptionId, OptionKind, PermissionRequest,
    PlanEntry, PlanStatus, PromptAnswer, RequestId, SessionId as AcpSessionId, SessionUpdate,
    SessionUpdated, StopReason, TokenCounts, UsageUpdate,
};
use cockpit_protocol::{
    AgentOption, AllowOnce, AlwaysChoice, AlwaysChoiceId, Answer, AnswerState, Approval,
    ApprovalDecision, BackgroundTaskId, BackgroundTaskStatus, CommandKind, ContextUsage, CostUsd,
    HarnessVersion, ItemBody, PendingId, Prompt, SessionId, SlashCommand, SubagentStatus,
    TaskListItem, TaskStatus, Timestamp, TokenUsage, TurnEnd as TurnRecord, TurnOutcome,
};
use serde_json::Value;

use crate::harness::acp::form::Form;
use crate::harness::acp::past::Past;
use crate::harness::acp::subagents::{
    self, REFUSED, REQUESTS_SPENT, Subagents, TOKENS_SPENT, ToldSubagent,
};
use crate::harness::acp::track::{SpeechKind, Track};
use crate::harness::acp::{
    AcpLine, AcpMessage, AcpPrompt, DEFAULT_MODE, Interrupted, Opened, TurnEnd, calls,
};
use crate::harness::{Answered, Line, ProcessSession};
use crate::transcript::{
    ANSWER_KIND_MISMATCH, AgentView, AnswerError, Asked, FollowUp, TurnEnding, user_message,
};

/// The one currency the cockpit counts in.
const DOLLARS: &str = "USD";
const NO_ALLOW_ONCE: &str = "The agent offers no way to allow this only once.";
const NO_SUCH_ALWAYS: &str = "the agent did not offer this answer";
/// The name of an "always" answer the agent gave none.
const ALWAYS_ALLOW: &str = "Always allow";
const QUESTION_TOOL: &str = "a question";
const NO_IMAGES: &str = "this agent takes no images";
/// For a prompt whose images the user could not know the agent does not take.
const IMAGES_LEFT_OUT: &str = "The agent takes no images: the message went without them.";

/// A request that waits for the user.
#[derive(Debug)]
struct Pending {
    id: RequestId,
    /// The session whose work waits: a subagent can ask in the session of its parent.
    asker: AcpSessionId,
    asked: Waits,
}

#[derive(Debug)]
enum Waits {
    Permission(Offered),
    Form(Form),
}

/// The options of a permission request that the answers pick.
#[derive(Debug)]
struct Offered {
    allow: Option<OptionId>,
    always: Vec<OptionId>,
    deny: Option<OptionId>,
}

impl Offered {
    /// The option that allows the request, `always` being the user's pick among those that allow
    /// more than this once.
    fn allowing(&self, always: Option<&AlwaysChoiceId>) -> Result<OptionId, AnswerError> {
        let option = match always {
            Some(picked) => {
                let mut offered = self.always.iter();
                offered.find(|option| option.as_str() == picked.as_str())
            }
            None => self.allow.as_ref(),
        };
        let missing = if always.is_some() {
            NO_SUCH_ALWAYS
        } else {
            NO_ALLOW_ONCE
        };
        option
            .cloned()
            .ok_or_else(|| AnswerError::Mismatch(missing.to_owned()))
    }
}

/// Reads the agent's messages into its view.
#[derive(Debug, Default)]
pub(crate) struct Reader {
    session: Option<AcpSessionId>,
    /// Whether the agent takes images, `None` before it told.
    takes_images: Option<bool>,
    /// A prompt with images went before the agent told.
    images_sent_early: bool,
    own: Track,
    subagents: Subagents,
    pending: HashMap<PendingId, Pending>,
    /// The messages that went with a denial. They go once the turn ended.
    denials: VecDeque<String>,
    /// The session's cost as the agent last told it, and as the last turn left it.
    told_cost: Option<CostUsd>,
    counted_cost: CostUsd,
    /// What the session cost before the process is unknown: the last total the program tells
    /// until the session opened stands for it, else the first one after.
    unknown_cost: bool,
    /// What the program repeated so far of the session it opens.
    past: Option<Box<Past>>,
}

impl Reader {
    pub(crate) fn process_started(&mut self, view: &mut AgentView, session: ProcessSession) {
        *self = Self {
            // The agent counts from its session's start.
            counted_cost: match session {
                ProcessSession::New | ProcessSession::TakenUp => CostUsd::default(),
                ProcessSession::Resumed => view.conversation_cost(),
            },
            unknown_cost: session == ProcessSession::TakenUp,
            ..Self::default()
        };
        view.process_started();
    }

    /// The process ended: what the agent was saying shows as far as it came.
    pub(crate) fn process_ended(&mut self, view: &mut AgentView, now: Timestamp) {
        self.own.say(view, now);
        self.subagents.say(view, now);
    }

    /// Reads the answer to [`HarnessRequest::Open`](crate::harness::HarnessRequest::Open).
    pub(crate) fn read_opened(&mut self, view: &mut AgentView, body: &Value) -> Result<(), String> {
        let opened: Opened =
            serde_json::from_value(body.clone()).map_err(|error| error.to_string())?;
        if let Some(past) = self.past.take() {
            view.add_past(past.into_items());
        }
        view.set_options(opened.options);
        view.set_mode(DEFAULT_MODE);
        if let Some(version) = opened.version {
            view.set_harness_version(HarnessVersion::new(version));
        }
        view.set_fork_support(opened.fork_support);
        for notice in opened.notices {
            view.add_notice(notice);
        }
        if std::mem::take(&mut self.images_sent_early) && !opened.takes_images {
            view.add_notice(IMAGES_LEFT_OUT.to_owned());
        }
        self.session = Some(opened.session);
        self.takes_images = Some(opened.takes_images);
        self.unknown_cost &= self.told_cost.is_none();
        Ok(())
    }

    /// Reads the answer to a change of the model or of an option.
    pub(crate) fn read_options(&self, view: &mut AgentView, body: Value) {
        // A choice made while the session opens is answered without them.
        if let Ok(options) = serde_json::from_value::<Vec<AgentOption>>(body) {
            view.set_options(options);
        }
    }

    /// Reads the answer to [`HarnessRequest::Interrupt`](crate::harness::HarnessRequest::Interrupt).
    /// True when the stop ended what the agent did between two turns.
    pub(crate) fn read_interrupted(
        &mut self,
        view: &mut AgentView,
        body: &Value,
        now: Timestamp,
    ) -> bool {
        let read = serde_json::from_value::<Interrupted>(body.clone());
        if !read.is_ok_and(|interrupted| interrupted.between_turns) {
            return false;
        }
        self.own.stopped(view, now);
        let subagents = &self.subagents;
        let is_own = |waits: &Pending| !subagents.is_known(&waits.asker);
        withdraw(&mut self.pending, view, is_own);
        true
    }

    /// The program took the stop of one subagent, whose task is its session: nobody waits for the
    /// answers to what it asked any more, however the program tells its end. True when it had
    /// asked something.
    pub(crate) fn subagent_stopped(
        &mut self,
        view: &mut AgentView,
        task: &BackgroundTaskId,
    ) -> bool {
        let before = self.pending.len();
        withdraw(&mut self.pending, view, |waits| {
            waits.asker.as_str() == task.as_str()
        });
        self.pending.len() < before
    }

    /// Why the agent cannot take `prompt`. `None` when it can, or has not told.
    pub(crate) fn refusal_of(&self, prompt: &Prompt) -> Option<&'static str> {
        (!prompt.images.is_empty() && self.takes_images == Some(false)).then_some(NO_IMAGES)
    }

    /// A prompt went to the agent. One that [`Self::refusal_of`] let pass before the agent told
    /// can lose its images.
    pub(crate) fn prompt_sent(&mut self, view: &mut AgentView, prompt: &Prompt) {
        if prompt.images.is_empty() {
            return;
        }
        match self.takes_images {
            Some(true) => {}
            Some(false) => view.add_notice(IMAGES_LEFT_OUT.to_owned()),
            None => self.images_sent_early = true,
        }
    }

    pub(crate) fn apply(
        &mut self,
        view: &mut AgentView,
        message: AcpMessage,
        now: Timestamp,
    ) -> Vec<FollowUp> {
        if view.is_working() {
            view.note_output(now);
        }
        match message {
            AcpMessage::Updated(SessionUpdated { session_id, update }) => {
                self.updated(view, &session_id, update, now);
                Vec::new()
            }
            AcpMessage::Subagent(told) => {
                let ended = told.drops_questions().then(|| told.session.clone());
                self.subagents.told(view, &mut self.own, told, now);
                if let Some(ended) = ended {
                    withdraw(&mut self.pending, view, |waits| waits.asker == ended);
                }
                Vec::new()
            }
            AcpMessage::Repeated(SessionUpdated { session_id, update }) => {
                let folder = &view.summary().folder;
                let past = self
                    .past
                    .get_or_insert_with(|| Box::new(Past::new(folder.clone())));
                past.add(&session_id, update);
                Vec::new()
            }
            AcpMessage::Options(options) => {
                view.set_options(options);
                Vec::new()
            }
            AcpMessage::Permission { id, asked } => {
                self.asked(view, id, asked, now);
                Vec::new()
            }
            AcpMessage::Form { id, asked } => {
                self.form_asked(view, id, &asked, now);
                Vec::new()
            }
            AcpMessage::Withdrawn(id) => {
                withdraw(&mut self.pending, view, |waits| waits.id == id);
                Vec::new()
            }
            AcpMessage::Cleared {
                session,
                options,
                notices,
                next,
            } => {
                self.subagents.say(view, now);
                // The new session counts its cost from nothing.
                *self = Self {
                    session: Some(session),
                    takes_images: self.takes_images,
                    denials: std::mem::take(&mut self.denials),
                    ..Self::default()
                };
                view.clear_conversation(now);
                view.set_options(options);
                for notice in notices {
                    view.add_notice(notice);
                }
                let mut follow_ups = vec![FollowUp::SessionCleared];
                follow_ups.extend(self.go_on(view, next, now));
                follow_ups
            }
            AcpMessage::TurnEnded { end, next, dropped } => {
                self.turn_ended(view, end, next, dropped, now)
            }
        }
    }

    /// Reads a part of a past conversation, whose prompts the program tells too.
    pub(super) fn repeated(
        &mut self,
        view: &mut AgentView,
        session: &AcpSessionId,
        update: SessionUpdate,
        now: Timestamp,
    ) {
        match update {
            SessionUpdate::UserMessage(chunk) if !self.subagents.is_known(session) => {
                if !self.own.repeats_same_prompt(&chunk) {
                    // Nothing else marks the end of the turn before.
                    self.own.forget_calls();
                }
                self.own.speak(view, SpeechKind::Prompt, chunk, now);
            }
            update => self.updated(view, session, update, now),
        }
    }

    /// Reads what `session` tells: the agent's own, but for that of a known subagent.
    fn updated(
        &mut self,
        view: &mut AgentView,
        session: &AcpSessionId,
        update: SessionUpdate,
        now: Timestamp,
    ) {
        if matches!(
            update,
            SessionUpdate::AgentMessage(_)
                | SessionUpdate::AgentThought(_)
                | SessionUpdate::ToolCall(_)
                | SessionUpdate::ToolCallUpdate(_)
        ) {
            self.keep_session(view);
        }
        let is_own = !self.subagents.is_known(session);
        let track = self.subagents.track_mut(session).unwrap_or(&mut self.own);
        match update {
            SessionUpdate::AgentMessage(chunk) => {
                track.speak(view, SpeechKind::Message, chunk, now);
            }
            SessionUpdate::AgentThought(chunk) => {
                track.speak(view, SpeechKind::Thought, chunk, now);
            }
            SessionUpdate::ToolCall(call) => {
                track.call_started(view, call, now);
            }
            SessionUpdate::ToolCallUpdate(call) => {
                track.call_told(view, call, now);
            }
            SessionUpdate::Compaction(told) => track.compaction_told(view, told, now),
            SessionUpdate::CompactionSummary(piece) => track.summary_told(view, piece, now),
            SessionUpdate::SessionMessage(told) => track.message_told(view, session, told, now),
            SessionUpdate::SessionMessageChunk(piece) => {
                track.message_piece_told(view, session, piece, now);
            }
            SessionUpdate::Subagent(update) => {
                let told = ToldSubagent::new(session.clone(), update);
                self.subagents.told(view, &mut self.own, told, now);
            }
            SessionUpdate::Plan(entries) if is_own => view.set_task_list(task_list(entries)),
            SessionUpdate::Commands(commands) if is_own => {
                let commands: Vec<SlashCommand> = commands.into_iter().map(slash_command).collect();
                view.replace_commands(commands);
            }
            SessionUpdate::Usage(usage) if is_own => self.count(view, usage),
            // The daemon shows a prompt as it sends it, and the protocol's state keeps the
            // options. The agent's own plan, commands and use of tokens are the ones that show.
            SessionUpdate::UserMessage(_)
            | SessionUpdate::Plan(_)
            | SessionUpdate::Commands(_)
            | SessionUpdate::Usage(_)
            | SessionUpdate::ConfigOptions(_)
            | SessionUpdate::CurrentMode(_)
            | SessionUpdate::Unknown(_) => {}
        }
    }

    /// An id no other agent has, nor a later process of this one: each program numbers its own
    /// requests.
    fn pending_id(&self, request: &RequestId, now: Timestamp) -> PendingId {
        let session = self.session.as_ref().map_or("", AcpSessionId::as_str);
        PendingId::new(format!("{session}/{}/{request}", now.unix_millis()))
    }

    /// The agent can be started again on its session from its first prompt on: some keep none
    /// without one.
    fn keep_session(&self, view: &mut AgentView) {
        if view.summary().session.is_none()
            && let Some(session) = &self.session
        {
            view.set_session(SessionId::new(session.as_str().to_owned()));
        }
    }

    fn count(&mut self, view: &mut AgentView, usage: UsageUpdate) {
        if let Some(Cost { amount, currency }) = usage.cost
            && currency == DOLLARS
            && amount.is_finite()
        {
            let total = CostUsd::new(amount);
            if self.unknown_cost {
                self.counted_cost = total;
                self.unknown_cost = self.session.is_none();
            }
            if self.told_cost.is_none() && total < self.counted_cost {
                // The program that started counts from nothing again.
                self.counted_cost = CostUsd::default();
            }
            self.told_cost = Some(total);
        }
        if usage.size == 0 {
            return;
        }
        let percent = usage.used.saturating_mul(100) / usage.size;
        view.set_context(ContextUsage {
            tokens: u32::try_from(usage.used).unwrap_or(u32::MAX),
            max_tokens: u32::try_from(usage.size).unwrap_or(u32::MAX),
            percent: u8::try_from(percent.min(100)).unwrap_or(100),
            categories: Vec::new(),
        });
    }

    fn turn_ended(
        &mut self,
        view: &mut AgentView,
        end: TurnEnd,
        next: Option<String>,
        dropped: Vec<String>,
        now: Timestamp,
    ) -> Vec<FollowUp> {
        if end.is_complete() {
            self.keep_session(view);
        } else {
            // What a subagent asked waits on.
            let subagents = &self.subagents;
            self.pending
                .retain(|_, waits| subagents.is_known(&waits.asker));
        }
        let (outcome, error, usage) = match end {
            TurnEnd::Answered(answer) => answered(answer),
            TurnEnd::Stopped => (TurnOutcome::Stopped, None, None),
            TurnEnd::SignedOut(error) => (TurnOutcome::NotSignedIn, Some(error), None),
            TurnEnd::Failed(error) => (TurnOutcome::Failed, Some(error), None),
        };
        let (work, subagents) = match outcome {
            TurnOutcome::Completed => (BackgroundTaskStatus::Done, SubagentStatus::Done),
            TurnOutcome::Stopped => (BackgroundTaskStatus::Stopped, SubagentStatus::Stopped),
            TurnOutcome::Failed | TurnOutcome::NotSignedIn => {
                (BackgroundTaskStatus::Failed, SubagentStatus::Failed)
            }
        };
        self.own.settle(view, work, now);
        self.subagents.turn_ended(view, now);
        let cost = self.turn_cost();
        let not_signed_in = outcome == TurnOutcome::NotSignedIn;
        let ending = TurnEnding {
            subagents,
            error: error.clone(),
            not_signed_in,
            // Work the agent left running can still ask.
            still_asked: self.pending.keys().cloned().collect(),
            record: Some(TurnRecord {
                duration: elapsed(view.summary().turn_started_at, now),
                cost,
                usage: usage.map(token_usage).unwrap_or_default(),
                outcome,
                error,
                ended_at: Some(now),
            }),
        };
        view.end_turn(ending, now);
        let mut follow_ups = Vec::new();
        if cost > CostUsd::default() {
            view.set_cost(CostUsd::new(view.summary().cost.get() + cost.get()));
            follow_ups.push(FollowUp::Spent(cost));
        }
        if not_signed_in {
            follow_ups.push(FollowUp::SignInNeeded);
        }
        for text in dropped {
            self.forget_denial(&text);
            view.add_unsent_prompt(text);
        }
        follow_ups.extend(self.go_on(view, next, now));
        follow_ups
    }

    /// Starts the turn of the prompt that waited for the last one's end, if any. A denial's message
    /// that left as the turn ended reaches the agent between turns, and starts one too.
    fn go_on(
        &mut self,
        view: &mut AgentView,
        next: Option<String>,
        now: Timestamp,
    ) -> Option<FollowUp> {
        let Some(text) = next.or_else(|| self.denials.pop_front()) else {
            return Some(FollowUp::TurnEnded);
        };
        self.forget_denial(&text);
        start_turn(view, text, now);
        None
    }

    fn forget_denial(&mut self, text: &str) {
        if let Some(index) = self.denials.iter().position(|denial| denial == text) {
            self.denials.remove(index);
        }
    }

    /// What the turn cost, from the session's total.
    fn turn_cost(&mut self) -> CostUsd {
        let Some(total) = self.told_cost else {
            return CostUsd::default();
        };
        let cost = CostUsd::new((total.get() - self.counted_cost.get()).max(0.0));
        self.counted_cost = total;
        cost
    }

    fn asked(
        &mut self,
        view: &mut AgentView,
        id: RequestId,
        asked: PermissionRequest,
        now: Timestamp,
    ) {
        self.keep_session(view);
        let asker = subagents::asker(&asked, |session| self.subagents.is_known(session)).clone();
        let pending = self.pending_id(&id, now);
        let option = |kind| asked.option(kind).map(|option| option.id.clone());
        let always = always_choices(&asked);
        let offered = Offered {
            allow: option(OptionKind::AllowOnce),
            always: asked
                .options_of(OptionKind::AllowAlways)
                .map(|option| option.id.clone())
                .collect(),
            deny: option(OptionKind::RejectOnce),
        };
        let call = asked.tool_call.id.clone();
        let track = self.subagents.track_mut(&asker).unwrap_or(&mut self.own);
        track.say(view, now);
        let item = track.call_started(view, asked.tool_call, now);
        let shown = match view.item(item).map(|item| &item.body) {
            Some(ItemBody::ToolCall(call) | ItemBody::Subagent(call)) => call.clone(),
            _ => return,
        };
        let tool = shown.tool.clone();
        let input = track.call(&call).and_then(calls::untold_parameters);
        let parent = track.parent();
        let approval = Approval {
            pending: pending.clone(),
            tool: shown.tool,
            summary: shown.summary,
            input: input.unwrap_or(shown.input),
            edit: shown.edit,
            // An app older than `allow_once` offers it all the same.
            reason: offered.allow.is_none().then(|| NO_ALLOW_ONCE.to_owned()),
            answer: AnswerState::Waiting,
            tool_call: Some(item),
            always,
            allow_once: if offered.allow.is_some() {
                AllowOnce::Offered
            } else {
                AllowOnce::Unavailable
            },
        };
        let place = Asked {
            parent,
            replaces: None,
            tool,
        };
        view.ask(pending.clone(), ItemBody::Approval(approval), place, now);
        let waits = Pending {
            id,
            asker,
            asked: Waits::Permission(offered),
        };
        self.pending.insert(pending, waits);
    }

    fn form_asked(
        &mut self,
        view: &mut AgentView,
        id: RequestId,
        asked: &FormRequest,
        now: Timestamp,
    ) {
        self.keep_session(view);
        let asker = asked.session_id.clone();
        let track = self.subagents.track_mut(&asker).unwrap_or(&mut self.own);
        track.say(view, now);
        let parent = track.parent();
        let pending = self.pending_id(&id, now);
        let form = Form::new(asked);
        let question = form.question(pending.clone(), &asked.message);
        let place = Asked {
            parent,
            replaces: None,
            tool: QUESTION_TOOL.to_owned(),
        };
        view.ask(pending.clone(), ItemBody::Question(question), place, now);
        let waits = Pending {
            id,
            asker,
            asked: Waits::Form(form),
        };
        self.pending.insert(pending, waits);
    }

    /// The lines that answer a permission request or a form, whose item is marked answered.
    pub(crate) fn answer(
        &mut self,
        view: &mut AgentView,
        pending: &PendingId,
        answer: Answer,
        now: Timestamp,
    ) -> Result<Answered, AnswerError> {
        let Some(waits) = self.pending.get(pending) else {
            // The view knows whether the item has this answer already.
            view.answer(pending, answer)?;
            return Err(AnswerError::NotFound(pending.as_str().to_owned()));
        };
        let id = waits.id.clone();
        let (line, message) = match (&waits.asked, &answer) {
            (Waits::Permission(offered), Answer::Approval(given)) => {
                let option = match given.decision {
                    ApprovalDecision::Allow => Some(offered.allowing(given.always.as_ref())?),
                    ApprovalDecision::Deny => offered.deny.clone(),
                };
                (AcpLine::Permission { id, option }, given.message.clone())
            }
            (Waits::Form(form), Answer::Question { answers }) => {
                let answer = form.answer(answers)?;
                (AcpLine::Form { id, answer }, None)
            }
            (Waits::Form(_), Answer::Decline) => {
                let answer = FormAnswer::Decline;
                (AcpLine::Form { id, answer }, None)
            }
            _ => return Err(AnswerError::Mismatch(ANSWER_KIND_MISMATCH.to_owned())),
        };
        view.answer(pending, answer)?;
        self.pending.remove(pending);
        let mut lines = vec![Line::Acp(line)];
        // The answer has no place for the message, so it goes as the next prompt: at once between
        // two turns.
        if let Some(text) = message.filter(|text| !text.trim().is_empty()) {
            if view.is_working() {
                self.denials.push_back(text.clone());
            } else {
                start_turn(view, text.clone(), now);
            }
            lines.push(Line::Acp(AcpLine::Prompt(AcpPrompt::of_text(text))));
        }
        Ok(Answered {
            lines,
            then_mode: None,
        })
    }
}

/// Takes back the cards of the requests that `is_over` picks.
fn withdraw(
    pending: &mut HashMap<PendingId, Pending>,
    view: &mut AgentView,
    is_over: impl Fn(&Pending) -> bool,
) {
    pending.retain(|pending, waits| {
        let over = is_over(waits);
        if over {
            view.cancel_pending(pending);
        }
        !over
    });
}

/// The agent got `text` as a prompt of its own, which starts a turn.
fn start_turn(view: &mut AgentView, text: String, now: Timestamp) {
    view.note_work(now);
    view.push_item(None, user_message(text, Vec::new(), Some(now), None));
}

/// The answers that allow more than this once, as the card shows them.
fn always_choices(asked: &PermissionRequest) -> Vec<AlwaysChoice> {
    asked
        .options_of(OptionKind::AllowAlways)
        .map(|option| AlwaysChoice {
            id: AlwaysChoiceId::new(option.id.as_str().to_owned()),
            name: match option.name.trim() {
                "" => ALWAYS_ALLOW.to_owned(),
                name => name.to_owned(),
            },
        })
        .collect()
}

fn answered(answer: PromptAnswer) -> (TurnOutcome, Option<String>, Option<TokenCounts>) {
    let failed = |why: &str| (TurnOutcome::Failed, Some(why.to_owned()));
    let (outcome, error) = match answer.stop_reason {
        Some(OpenWord::Known(StopReason::Cancelled)) => (TurnOutcome::Stopped, None),
        Some(OpenWord::Known(StopReason::MaxTokens)) => failed(TOKENS_SPENT),
        Some(OpenWord::Known(StopReason::MaxTurnRequests)) => failed(REQUESTS_SPENT),
        Some(OpenWord::Known(StopReason::Refusal)) => failed(REFUSED),
        Some(OpenWord::Known(StopReason::EndTurn) | OpenWord::Unknown(_)) | None => {
            (TurnOutcome::Completed, None)
        }
    };
    (outcome, error, answer.usage)
}

/// The cached tokens are part of the input an agent tells.
fn token_usage(counts: TokenCounts) -> TokenUsage {
    let cached = counts
        .cached_read_tokens
        .saturating_add(counts.cached_write_tokens);
    TokenUsage {
        input: counts.input_tokens.saturating_sub(cached),
        output: counts.output_tokens,
        cache_creation: counts.cached_write_tokens,
        cache_read: counts.cached_read_tokens,
    }
}

fn task_list(entries: Vec<PlanEntry>) -> Vec<TaskListItem> {
    entries
        .into_iter()
        .map(|entry| TaskListItem {
            active_form: entry.content.clone(),
            content: entry.content,
            status: match entry.status {
                Some(OpenWord::Known(PlanStatus::InProgress)) => TaskStatus::InProgress,
                Some(OpenWord::Known(PlanStatus::Completed)) => TaskStatus::Completed,
                Some(OpenWord::Known(PlanStatus::Pending) | OpenWord::Unknown(_)) | None => {
                    TaskStatus::Pending
                }
            },
        })
        .collect()
}

fn slash_command(command: Command) -> SlashCommand {
    SlashCommand {
        name: command.name.trim_start_matches('/').to_owned(),
        description: command.description,
        kind: CommandKind::Command,
    }
}

/// Zero when the clocks disagree.
fn elapsed(since: Option<Timestamp>, now: Timestamp) -> Duration {
    let since = since.and_then(Timestamp::to_system_time);
    match (since, now.to_system_time()) {
        (Some(since), Some(now)) => now.duration_since(since).unwrap_or_default(),
        _ => Duration::ZERO,
    }
}

#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};

    use acp_protocol::{AgentMessage, AgentNotification, AgentRequest, ChildSession, ChildStatus};
    use cockpit_protocol::{
        AgentStatus, ApprovalAnswer, Event, ItemId, NoticeKind, QuestionAnswer, Subagent, ToolCall,
        ToolCallStatus, TranscriptItem,
    };
    use serde_json::json;

    use super::*;
    use crate::transcript::tools::MAX_OUTPUT_BYTES;
    use crate::transcript::{COMPACTED_NOTICE, SUMMARY_TITLE};

    /// A reader whose agent runs a turn, and the agent's view.
    struct Talk {
        reader: Reader,
        view: AgentView,
    }

    fn at(millis: u64) -> Timestamp {
        Timestamp::from_unix_millis(millis)
    }

    fn opened() -> Value {
        json!({"session": "s1", "options": [], "version": "2.6.0", "takes_images": false,
            "fork_support": "unsupported", "notices": []})
    }

    fn update_of(update: &Value) -> SessionUpdated {
        update_in("s1", update)
    }

    fn update_in(session: &str, update: &Value) -> SessionUpdated {
        let line = json!({"jsonrpc": "2.0", "method": "session/update",
            "params": {"sessionId": session, "update": update}});
        let AgentMessage::Notification(AgentNotification::SessionUpdated(updated)) =
            line.to_string().parse().unwrap()
        else {
            panic!("not an update");
        };
        *updated
    }

    impl Talk {
        fn new() -> Self {
            let mut talk = Self {
                reader: Reader::default(),
                view: AgentView::new_for_session_file(PathBuf::from("/srv/shop")),
            };
            talk.reader.read_opened(&mut talk.view, &opened()).unwrap();
            talk.view.note_work(at(1000));
            talk
        }

        /// In another process, on the same session.
        fn starts_again(&mut self) {
            self.reader
                .process_started(&mut self.view, ProcessSession::Resumed);
        }

        fn apply(&mut self, message: AcpMessage) -> Vec<FollowUp> {
            self.reader.apply(&mut self.view, message, at(4000))
        }

        fn update(&mut self, update: &Value) {
            self.apply(AcpMessage::Updated(update_of(update)));
        }

        fn piece(&mut self, kind: &str, message: Option<&str>, text: &str) {
            self.update(&json!({"sessionUpdate": kind, "messageId": message,
                "content": {"type": "text", "text": text}}));
        }

        fn call(&mut self, id: &str, status: &str) {
            self.update(
                &json!({"sessionUpdate": "tool_call", "toolCallId": id, "title": "cargo test",
                "kind": "execute", "status": status}),
            );
        }

        fn ask(&mut self, id: i64, options: &Value) -> PendingId {
            self.apply(question(id, options));
            self.waiting()
        }

        /// The question asked last.
        fn waiting(&self) -> PendingId {
            self.approval().pending.clone()
        }

        fn waiting_approvals(&self) -> Vec<&TranscriptItem> {
            let items = self.view.items().iter();
            items
                .filter(|item| {
                    matches!(&item.body, ItemBody::Approval(approval)
                        if approval.answer == AnswerState::Waiting)
                })
                .collect()
        }

        fn approval(&self) -> &Approval {
            let mut items = self.view.items().iter().rev();
            let asked = items.find_map(|item| match &item.body {
                ItemBody::Approval(approval) => Some(approval),
                _ => None,
            });
            asked.unwrap()
        }

        fn answer(
            &mut self,
            pending: &PendingId,
            decision: ApprovalDecision,
            message: Option<&str>,
        ) -> Result<Vec<Line>, AnswerError> {
            let answer = Answer::Approval(ApprovalAnswer {
                decision,
                message: message.map(str::to_owned),
                always: None,
            });
            self.reader
                .answer(&mut self.view, pending, answer, at(4000))
                .map(|answered| answered.lines)
        }

        fn answer_always(
            &mut self,
            pending: &PendingId,
            always: &str,
        ) -> Result<Vec<Line>, AnswerError> {
            let answer = Answer::Approval(ApprovalAnswer {
                decision: ApprovalDecision::Allow,
                message: None,
                always: Some(AlwaysChoiceId::new(always.to_owned())),
            });
            self.reader
                .answer(&mut self.view, pending, answer, at(4000))
                .map(|answered| answered.lines)
        }

        fn end(&mut self, end: TurnEnd) -> Vec<FollowUp> {
            self.apply(AcpMessage::TurnEnded {
                end,
                next: None,
                dropped: Vec::new(),
            })
        }

        fn stop_reason(&mut self, reason: &str) -> Vec<FollowUp> {
            let answer = PromptAnswer::try_from(json!({"stopReason": reason})).unwrap();
            self.end(TurnEnd::Answered(answer))
        }

        /// The messages, the thoughts after `~ ` and the calls after `$ `, in order.
        fn shown(&self) -> Vec<String> {
            let items = self.view.items().iter();
            items
                .filter_map(|item| match &item.body {
                    ItemBody::AssistantText { markdown, .. } => Some(markdown.clone()),
                    ItemBody::Thinking { text } => Some(format!("~ {text}")),
                    ItemBody::ToolCall(call) => Some(format!("$ {}", call.summary)),
                    ItemBody::UserMessage(message) => Some(format!("> {}", message.text)),
                    ItemBody::Notice { text, .. } => Some(format!("! {text}")),
                    _ => None,
                })
                .collect()
        }

        fn calls(&self) -> Vec<&ToolCall> {
            let items = self.view.items().iter();
            items
                .filter_map(|item| match &item.body {
                    ItemBody::ToolCall(call) => Some(call),
                    _ => None,
                })
                .collect()
        }

        fn last_turn(&self) -> &TurnRecord {
            let mut items = self.view.items().iter().rev();
            items
                .find_map(|item| match &item.body {
                    ItemBody::TurnEnd(record) => Some(record),
                    _ => None,
                })
                .unwrap()
        }
    }

    fn question(id: i64, options: &Value) -> AcpMessage {
        question_in("s1", id, &cargo_test("c1"), options)
    }

    fn cargo_test(call: &str) -> Value {
        json!({"toolCallId": call, "title": "cargo test", "kind": "execute"})
    }

    /// What opencode asks for its subagent `s2`, in the session of the parent.
    fn question_of_child(id: i64) -> AcpMessage {
        let mut call = cargo_test("s2:c1");
        call["_meta"] = json!({"opencode/child-session": {"id": "s2", "parentID": "s1"}});
        question_in("s1", id, &call, &once())
    }

    fn question_in(session: &str, id: i64, call: &Value, options: &Value) -> AcpMessage {
        let line = json!({"jsonrpc": "2.0", "id": id, "method": "session/request_permission",
            "params": {"sessionId": session, "options": options, "toolCall": call}});
        let AgentMessage::Request {
            id,
            request: AgentRequest::Permission(asked),
        } = line.to_string().parse().unwrap()
        else {
            panic!("not a permission request");
        };
        AcpMessage::Permission { id, asked }
    }

    fn once() -> Value {
        json!([
            {"optionId": "a", "name": "Always", "kind": "allow_always"},
            {"optionId": "y", "name": "Yes", "kind": "allow_once"},
            {"optionId": "n", "name": "No", "kind": "reject_once"},
        ])
    }

    #[test]
    fn pieces_show_as_whole_messages() {
        let mut talk = Talk::new();
        talk.piece("agent_thought_chunk", None, "The tax ");
        talk.piece("agent_thought_chunk", None, "comes twice.");
        talk.piece("agent_message_chunk", Some("m1"), "Let me ");
        talk.piece("agent_message_chunk", Some("m1"), "look.");
        talk.piece("agent_message_chunk", Some("m2"), "First, ");
        talk.piece("agent_message_chunk", Some("m2"), "the tests.");
        talk.call("c1", "in_progress");
        // An update of a call goes on beside the message.
        talk.piece("agent_message_chunk", None, "All ");
        talk.call("c1", "completed");
        talk.piece("agent_message_chunk", None, "pass.");
        talk.stop_reason("end_turn");

        assert_eq!(
            talk.shown(),
            [
                "~ The tax comes twice.",
                "Let me look.",
                "First, the tests.",
                "$ cargo test",
                "All pass."
            ]
        );
    }

    fn compaction(status: &str, more: &Value) -> Value {
        let mut update = json!({"sessionUpdate": "compaction_update", "compactionId": "k1",
            "status": status});
        let more = more.as_object().unwrap().clone();
        update.as_object_mut().unwrap().extend(more);
        update
    }

    fn summary_piece(text: &str) -> Value {
        json!({"sessionUpdate": "compaction_summary_chunk", "compactionId": "k1",
            "content": {"type": "text", "text": text}})
    }

    impl Talk {
        fn notices(&self) -> Vec<(&str, Option<&str>)> {
            let items = self.view.items().iter();
            items
                .filter_map(|item| match &item.body {
                    ItemBody::Notice { text, detail, .. } => {
                        Some((text.as_str(), detail.as_deref()))
                    }
                    _ => None,
                })
                .collect()
        }
    }

    #[test]
    fn a_compaction_shows_while_it_runs_and_once_it_ends() {
        let mut talk = Talk::new();
        talk.piece("agent_message_chunk", None, "One moment.");
        talk.update(&compaction("in_progress", &json!({})));
        let running = talk.view.summary().activity.clone();
        // The program tries again, and tells the whole at the end.
        for text in ["Taxes ", "are done.", "Taxes "] {
            talk.update(&summary_piece(text));
        }
        assert_eq!(running.as_deref(), Some("Compacting the conversation"));
        assert_eq!(talk.shown(), ["One moment."]);

        let whole = json!({"summary": [{"type": "text", "text": "Taxes are done."}]});
        talk.update(&compaction("completed", &whole));

        let done = |summary| [(COMPACTED_NOTICE, None), (SUMMARY_TITLE, Some(summary))];
        assert_eq!(talk.view.summary().activity, None);
        assert_eq!(talk.notices(), done("Taxes are done."));

        // A piece can come late.
        talk.update(&summary_piece(" The cart is next."));
        assert_eq!(talk.notices(), done("Taxes are done. The cart is next."));
    }

    #[test]
    fn a_compaction_that_does_not_end_well_says_so() {
        let failed = json!({"summary": null, "error": "The model is busy\nTry later"});
        for (status, more, notice) in [
            (
                "failed",
                &failed,
                "The conversation was not compacted: The model is busy",
            ),
            ("failed", &json!({}), "The conversation was not compacted"),
            ("cancelled", &json!({}), "The compaction was stopped"),
        ] {
            let mut talk = Talk::new();
            talk.update(&summary_piece("Taxes"));

            talk.update(&compaction(status, more));

            assert_eq!(talk.notices(), [(notice, None)]);
            assert_eq!(talk.view.summary().activity, None);
        }
    }

    /// The sidebar tells what waits for the user from it.
    #[test]
    fn a_compaction_leaves_what_waits_for_the_user_in_sight() {
        let mut talk = Talk::new();
        let pending = talk.ask(7, &json!([]));
        let waiting = talk.view.summary().activity.clone();
        assert!(waiting.as_deref().unwrap().starts_with("Waiting for you"));

        for update in [
            compaction("in_progress", &json!({})),
            summary_piece("Taxes"),
            compaction("completed", &json!({})),
        ] {
            talk.update(&update);
            assert_eq!(talk.view.summary().activity, waiting);
        }

        talk.answer(&pending, ApprovalDecision::Deny, None).unwrap();
        assert_eq!(talk.view.summary().activity, None);
    }

    #[test]
    fn a_question_taken_back_no_longer_waits_for_the_user() {
        let mut talk = Talk::new();
        talk.ask(7, &json!([]));

        talk.apply(AcpMessage::Withdrawn(RequestId::Number(7)));

        assert_eq!(talk.view.summary().activity, None);
    }

    /// Nothing but the daemon's own answer says that it stopped. What the program tells after it,
    /// if anything, still counts.
    #[test]
    fn a_stop_between_two_turns_ends_the_agents_own_work() {
        for (told, status) in [
            (None, ToolCallStatus::Failed),
            (Some("failed"), ToolCallStatus::Failed),
            (Some("completed"), ToolCallStatus::Done),
        ] {
            let mut talk = Talk::new();
            talk.update(&subagent_update(&json!({"state": {"state": "running"}})));
            talk.stop_reason("end_turn");
            talk.call("c1", "in_progress");
            talk.ask(7, &json!([]));
            let call = json!({"toolCallId": "c2"});
            talk.apply(question_in("s2", 8, &call, &json!([])));

            let turn = json!({"between_turns": false});
            assert!(
                !talk
                    .reader
                    .read_interrupted(&mut talk.view, &turn, at(5000))
            );
            assert_eq!(talk.waiting_approvals().len(), 2);
            let alone = json!({"between_turns": true});
            assert!(
                talk.reader
                    .read_interrupted(&mut talk.view, &alone, at(5000))
            );

            assert_eq!(talk.waiting_approvals().len(), 1, "the subagent's");
            assert_eq!(talk.calls()[0].status, ToolCallStatus::Failed);
            assert!(talk.view.has_running_subagents());
            let calls = talk.calls().len();
            if let Some(told) = told {
                talk.update(
                    &json!({"sessionUpdate": "tool_call_update", "toolCallId": "c1",
                    "status": told}),
                );
            }
            assert_eq!(talk.calls()[0].status, status);
            assert_eq!(talk.calls().len(), calls, "no other call");
        }
    }

    /// Its program may never tell the end.
    #[test]
    fn a_compaction_left_running_ends_with_the_turn() {
        let mut talk = Talk::new();
        talk.update(&compaction("in_progress", &json!({})));

        talk.stop_reason("end_turn");
        talk.update(&summary_piece("Taxes"));

        assert_eq!(talk.view.summary().activity, None);
        assert_eq!(talk.notices(), []);
    }

    #[test]
    fn a_compactions_summary_stays_small() {
        let mut talk = Talk::new();
        for _ in 0..40 {
            talk.update(&summary_piece(&"tax ".repeat(1024)));
        }
        talk.update(&compaction("completed", &json!({})));

        let notices = talk.notices();
        let summary = notices.last().and_then(|(_, detail)| *detail).unwrap();
        assert!(summary.len() <= MAX_OUTPUT_BYTES);
    }

    /// opencode's own word on the subagent `child` of the session `parent`.
    fn child_status(parent: &str, child: &str, status: &str) -> ToldSubagent {
        let session = |id: &str| AcpSessionId::new(id.to_owned());
        let child = ChildSession {
            id: session(child),
            parent: session(parent),
            title: Some("Check the rates".to_owned()),
        };
        let Ok(status) = status.parse::<OpenWord<ChildStatus>>();
        let error = (status == OpenWord::Known(ChildStatus::Failed))
            .then(|| "The model is busy".to_owned());
        ToldSubagent::of_opencode(child, /* closes */ true, &status, error)
    }

    fn subagent_update(fields: &Value) -> Value {
        let mut update = json!({"sessionUpdate": "subagent_update", "sessionId": "s2"});
        let fields = fields.as_object().unwrap().clone();
        update.as_object_mut().unwrap().extend(fields);
        update
    }

    impl Talk {
        fn update_in(&mut self, session: &str, update: &Value) {
            self.apply(AcpMessage::Updated(update_in(session, update)));
        }

        fn say_in(&mut self, session: &str, text: &str) {
            let update = json!({"sessionUpdate": "agent_message_chunk", "messageId": text,
                "content": {"type": "text", "text": text}});
            self.update_in(session, &update);
        }

        /// opencode starts a subagent as `s2`.
        fn launch(&mut self) {
            let input = json!({"agent": "explore", "description": "Check the rates",
                "prompt": "Look for old rates"});
            self.update(&json!({"sessionUpdate": "tool_call", "toolCallId": "c1",
                "name": "subagent", "title": "subagent", "kind": "think", "status": "pending",
                "rawInput": {}}));
            self.update(
                &json!({"sessionUpdate": "tool_call_update", "toolCallId": "c1",
                "title": "subagent", "status": "in_progress", "rawInput": input}),
            );
            self.child("s1", "s2", "created");
            self.update(
                &json!({"sessionUpdate": "tool_call_update", "toolCallId": "c1",
                "status": "completed", "content": [{"type": "content",
                    "content": {"type": "text", "text": "It works in the background."}}]}),
            );
            self.child("s1", "s2", "running");
        }

        fn child(&mut self, parent: &str, child: &str, status: &str) {
            self.apply(AcpMessage::Subagent(child_status(parent, child, status)));
        }

        fn subagents(&self) -> &[Subagent] {
            &self.view.details().subagents
        }

        fn statuses(&self) -> Vec<SubagentStatus> {
            let subagents = self.subagents().iter();
            subagents.map(|subagent| subagent.status).collect()
        }

        /// The call that started the subagent `index`.
        fn launch_of(&self, index: usize) -> &ToolCall {
            let item = self.view.item(self.subagents()[index].item).unwrap();
            let ItemBody::Subagent(call) = &item.body else {
                panic!("not a subagent: {item:?}");
            };
            call
        }

        /// The texts under `parent`.
        fn texts_under(&self, parent: Option<ItemId>) -> Vec<&str> {
            let items = self.view.items().iter();
            items
                .filter(|item| item.parent == parent)
                .filter_map(|item| match &item.body {
                    ItemBody::AssistantText { markdown, .. } => Some(markdown.as_str()),
                    ItemBody::ToolCall(call) => Some(call.summary.as_str()),
                    _ => None,
                })
                .collect()
        }
    }

    #[test]
    fn a_subagent_of_opencode_shows_under_the_call_that_starts_it() {
        let mut talk = Talk::new();
        talk.launch();
        talk.call("c2", "in_progress");
        // It numbers its calls as its parent does.
        for status in ["pending", "in_progress"] {
            talk.update_in(
                "s2",
                &json!({"sessionUpdate": "tool_call", "toolCallId": "c2", "kind": "other",
                    "title": "Check the rates: Read the rates", "status": status}),
            );
        }
        talk.say_in("s2", "Two rates are old.");
        talk.child("s1", "s2", "completed");
        talk.say_in("s1", "Done.");
        talk.stop_reason("end_turn");

        let [subagent] = talk.subagents() else {
            panic!("one subagent: {:?}", talk.subagents());
        };
        assert_eq!(subagent.description, "Check the rates");
        assert_eq!(subagent.agent_type.as_deref(), Some("explore"));
        assert_eq!(subagent.status, SubagentStatus::Done);
        assert_eq!(subagent.tool_calls, 1);
        assert_eq!(
            talk.texts_under(Some(subagent.item)),
            ["Read the rates", "Two rates are old."]
        );
        assert_eq!(talk.texts_under(None), ["cargo test", "Done."]);
        let launch = talk.launch_of(0);
        assert_eq!(launch.summary, "Check the rates");
        assert_eq!(launch.output.as_deref(), Some("Two rates are old."));
    }

    #[test]
    fn a_subagent_runs_on_after_the_turn_and_its_question_waits() {
        let mut talk = Talk::new();
        talk.launch();
        talk.update_in(
            "s2",
            &json!({"sessionUpdate": "tool_call", "toolCallId": "s2:c1", "title": "cargo test",
                "kind": "execute", "status": "in_progress"}),
        );
        talk.stop_reason("end_turn");
        talk.apply(question_of_child(7));
        talk.view.take_events();

        let item = talk.subagents()[0].item;
        let running = talk.calls().last().unwrap().status;
        assert_eq!(running, ToolCallStatus::Running);
        assert_eq!(talk.statuses(), [SubagentStatus::NeedsYou]);
        assert_eq!(talk.texts_under(Some(item)), ["cargo test"]);
        assert!(matches!(
            talk.waiting_approvals().as_slice(),
            [asked] if asked.parent == Some(item)
        ));

        let pending = talk.waiting();
        let lines = talk.answer(&pending, ApprovalDecision::Allow, None);
        assert_eq!(lines.unwrap().len(), 1);
        talk.child("s1", "s2", "completed");
        assert_eq!(talk.statuses(), [SubagentStatus::Done]);
    }

    #[test]
    fn a_subagent_that_stops_takes_its_question_and_its_calls_with_it() {
        for (status, shown) in [
            ("interrupted", SubagentStatus::Stopped),
            ("failed", SubagentStatus::Failed),
        ] {
            let mut talk = Talk::new();
            talk.apply(AcpMessage::Updated(update_of(&subagent_update(
                &json!({"title": "Check the rates", "state": {"state": "running"}}),
            ))));
            talk.apply(question_in("s2", 7, &cargo_test("c1"), &once()));
            let own = talk.ask(8, &once());

            talk.child("s1", "s2", status);

            assert_eq!(talk.statuses(), [shown]);
            assert_eq!(talk.waiting(), own);
            let states: Vec<bool> = talk
                .view
                .items()
                .iter()
                .filter_map(|item| match &item.body {
                    ItemBody::Approval(approval) => Some(approval.answer == AnswerState::Waiting),
                    _ => None,
                })
                .collect();
            assert_eq!(states, [false, true]);
            assert_eq!(talk.calls()[0].status, ToolCallStatus::Failed);
        }
    }

    /// A stop is of the agent's own session alone.
    #[test]
    fn a_stop_leaves_the_question_of_a_subagent() {
        let mut talk = Talk::new();
        talk.update(&subagent_update(&json!({"state": {"state": "running"}})));
        talk.apply(question_in("s2", 7, &cargo_test("c1"), &once()));
        let pending = talk.waiting();

        talk.stop_reason("cancelled");

        assert_eq!(talk.statuses(), [SubagentStatus::Running]);
        let lines = talk.answer(&pending, ApprovalDecision::Deny, None);
        assert_eq!(lines.unwrap().len(), 1);
    }

    /// Its program may say that it ended as any other does.
    #[test]
    fn a_subagent_stopped_alone_leaves_no_question_behind() {
        let mut talk = Talk::new();
        talk.update(&subagent_update(&json!({"state": {"state": "running"}})));
        talk.apply(question_in("s2", 7, &cargo_test("c1"), &once()));
        let own = talk.ask(8, &once());
        let task = BackgroundTaskId::new("s2".to_owned());

        assert!(talk.reader.subagent_stopped(&mut talk.view, &task));
        talk.update(&subagent_update(&json!({"state": {"state": "idle"}})));

        assert_eq!(talk.statuses(), [SubagentStatus::Done]);
        assert_eq!(talk.waiting_approvals().len(), 1, "the agent's own");
        assert_eq!(talk.waiting(), own);
        assert!(!talk.reader.subagent_stopped(&mut talk.view, &task));
    }

    #[test]
    fn subagents_in_the_protocols_form_nest_and_work_again() {
        let mut talk = Talk::new();
        talk.update(&subagent_update(
            &json!({"description": "Looks for old rates"}),
        ));
        talk.update(&subagent_update(
            &json!({"title": "Check the rates", "state": {"state": "running"}}),
        ));
        talk.update_in(
            "s2",
            &json!({"sessionUpdate": "subagent_update", "sessionId": "s3", "title": "Count",
                "state": {"state": "requires_action"}}),
        );
        talk.say_in("s3", "Two.");
        talk.update_in(
            "s2",
            &json!({"sessionUpdate": "subagent_update", "sessionId": "s3",
                "state": {"state": "idle", "stopReason": "error",
                    "error": {"code": 1, "message": "The model is busy"}}}),
        );
        talk.update(&subagent_update(&json!({"state": {"state": "idle"}})));
        // It is no subagent of its own subagent, nor of itself.
        talk.update_in("s3", &subagent_update(&json!({"title": "Check the rates"})));

        let [first, second] = talk.subagents() else {
            panic!("two subagents: {:?}", talk.subagents());
        };
        assert_eq!(first.description, "Check the rates");
        assert_eq!((first.parent, second.parent), (None, Some(first.item)));
        assert_eq!(second.error.as_deref(), Some("The model is busy"));
        assert_eq!(talk.texts_under(Some(second.item)), ["Two."]);
        assert_eq!(talk.launch_of(0).summary, "Check the rates");
        assert_eq!(
            talk.statuses(),
            [SubagentStatus::Done, SubagentStatus::Failed]
        );

        talk.update(&subagent_update(&json!({"state": {"state": "running"}})));
        assert_eq!(talk.statuses()[0], SubagentStatus::Running);
    }

    /// Its program may never tell how it goes.
    #[test]
    fn a_subagent_without_a_state_ends_with_the_turn() {
        let mut talk = Talk::new();
        talk.update(&subagent_update(&json!({"state": {"state": "unknown"}})));
        talk.say_in("s2", "Two rates are old.");
        let before = talk.statuses();

        talk.stop_reason("end_turn");

        assert_eq!(before, [SubagentStatus::Running]);
        assert_eq!(talk.statuses(), [SubagentStatus::Done]);
        assert_eq!(talk.launch_of(0).summary, "Subagent");
        let result = talk.launch_of(0).output.as_deref();
        assert_eq!(result, Some("Two rates are old."));
    }

    /// Another program can name a tool so, and tell nothing of what it starts.
    #[test]
    fn a_subagent_known_by_its_call_alone_ends_with_it() {
        let launch = |status: &str| {
            json!({"sessionUpdate": "tool_call", "toolCallId": "c1", "name": "subagent",
                "title": "subagent", "status": status,
                "rawInput": {"description": "Check the rates"},
                "content": [{"type": "content", "content": {"type": "text", "text": "Two."}}]})
        };
        for (status, shown) in [
            ("completed", SubagentStatus::Done),
            ("failed", SubagentStatus::Failed),
        ] {
            let mut talk = Talk::new();
            talk.update(&launch("in_progress"));
            assert_eq!(talk.statuses(), [SubagentStatus::Running]);

            talk.update(&launch(status));

            assert_eq!(talk.statuses(), [shown]);
            assert_eq!(talk.launch_of(0).output.as_deref(), Some("Two."));
        }

        let mut talk = Talk::new();
        talk.update(&launch("in_progress"));
        talk.stop_reason("cancelled");
        assert_eq!(talk.statuses(), [SubagentStatus::Stopped]);
    }

    /// The model tries again in the same words when a launch fails.
    #[test]
    fn a_subagent_shows_under_the_launch_that_did_not_fail() {
        let mut talk = Talk::new();
        for (call, status) in [("c0", "failed"), ("c9", "completed"), ("c1", "in_progress")] {
            talk.update(&json!({"sessionUpdate": "tool_call", "toolCallId": call,
                "name": "subagent", "title": "subagent", "status": status,
                "rawInput": {"description": "Check the rates"}}));
        }

        talk.child("s1", "s2", "created");
        talk.child("s1", "s2", "running");

        assert_eq!(
            talk.statuses(),
            [
                SubagentStatus::Failed,
                SubagentStatus::Done,
                SubagentStatus::Running
            ]
        );
    }

    /// The program lost sight of it, and may never tell of it again: a restart would wait for it
    /// for ever.
    #[test]
    fn a_subagent_in_an_unknown_state_does_not_run_on_after_the_turn() {
        let runs = json!({"title": "Check the rates", "state": {"state": "running"}});
        for lost in [
            json!({"state": {"state": "unknown"}}),
            json!({"state": null}),
        ] {
            let mut talk = Talk::new();
            talk.update(&subagent_update(&runs));
            talk.update(&subagent_update(&lost));
            assert_eq!(talk.statuses(), [SubagentStatus::Running]);
            talk.stop_reason("end_turn");
            assert_eq!(talk.statuses(), [SubagentStatus::Done]);

            // It is seen again, and lost once more, between two turns.
            talk.update(&subagent_update(&runs));
            assert_eq!(talk.statuses(), [SubagentStatus::Running]);
            talk.update(&subagent_update(&lost));
            assert_eq!(talk.statuses(), [SubagentStatus::Done]);
        }
    }

    #[test]
    fn a_subagent_told_without_a_state_between_two_turns_does_not_run() {
        let mut talk = Talk::new();
        talk.stop_reason("end_turn");

        talk.update(&subagent_update(&json!({"title": "Check the rates"})));

        assert!(!talk.view.has_running_subagents());
    }

    /// A stop can come between the two words of opencode.
    #[test]
    fn a_subagent_that_was_made_and_never_ran_ends_with_the_turn() {
        let mut talk = Talk::new();
        talk.child("s1", "s2", "created");
        assert_eq!(talk.statuses(), [SubagentStatus::Running]);

        talk.stop_reason("cancelled");

        assert_eq!(talk.statuses(), [SubagentStatus::Done]);
    }

    /// opencode asks in the session of the parent, whose turn ends in any way.
    #[test]
    fn what_opencode_asks_for_a_subagent_outlives_the_parents_turn() {
        for reason in ["cancelled", "max_tokens", "end_turn"] {
            let mut talk = Talk::new();
            talk.launch();
            talk.ask(7, &once());
            talk.apply(question_of_child(8));
            let pending = talk.waiting();

            talk.stop_reason(reason);

            let lines = talk.answer(&pending, ApprovalDecision::Allow, None);
            assert_eq!(lines.map(|lines| lines.len()), Ok(1), "{reason}");
        }
    }

    #[test]
    fn a_clear_keeps_what_a_subagent_was_saying() {
        let mut talk = Talk::new();
        talk.launch();
        talk.say_in("s2", "Two rates are old.");
        talk.stop_reason("end_turn");
        let item = talk.subagents()[0].item;

        talk.apply(AcpMessage::Cleared {
            session: AcpSessionId::new("s9".to_owned()),
            options: Vec::new(),
            notices: Vec::new(),
            next: None,
        });

        assert_eq!(talk.texts_under(Some(item)), ["Two rates are old."]);
    }

    #[test]
    fn a_message_between_sessions_shows_where_it_goes() {
        let mut talk = Talk::new();
        talk.update(&subagent_update(&json!({"title": "Check the rates"})));
        let piece = json!({"sessionUpdate": "session_message_chunk", "messageId": "m1",
            "content": {"type": "text", "text": "Look for old rates.\nBe quick."}});
        let reader = json!({"sessionUpdate": "session_message", "messageId": "m1",
            "senderSessionId": "s1", "recipientSessionId": "s2"});
        // Both sessions tell it.
        for session in ["s1", "s2"] {
            talk.update_in(session, &piece);
            talk.update_in(session, &reader);
        }

        let messages: Vec<(Option<ItemId>, &str, Option<&str>)> = talk
            .view
            .items()
            .iter()
            .filter_map(|item| match &item.body {
                ItemBody::Notice { text, detail, kind } => {
                    assert_eq!(*kind, NoticeKind::Message);
                    Some((item.parent, text.as_str(), detail.as_deref()))
                }
                _ => None,
            })
            .collect();
        let item = talk.subagents()[0].item;
        assert_eq!(
            messages,
            [(
                Some(item),
                "Look for old rates.",
                Some("Look for old rates.\nBe quick.")
            )]
        );
    }

    /// Nothing ends a message between two turns.
    #[test]
    fn what_the_agent_says_after_its_turn_shows_at_once() {
        let mut talk = Talk::new();
        talk.piece("agent_message_chunk", None, "Started.");
        talk.stop_reason("end_turn");

        talk.piece("agent_message_chunk", None, "The build ");
        talk.piece("agent_message_chunk", None, "passes.");
        assert_eq!(talk.shown(), ["Started.", "The build passes."]);

        talk.view.note_work(at(5000));
        talk.piece("agent_message_chunk", None, "Hello");
        talk.stop_reason("end_turn");
        assert_eq!(talk.shown(), ["Started.", "The build passes.", "Hello"]);
    }

    #[test]
    fn a_call_can_end_after_its_turn() {
        let mut talk = Talk::new();
        talk.call("c1", "in_progress");
        talk.stop_reason("end_turn");
        let output = |status: Option<&str>, text: &str| {
            json!({"sessionUpdate": "tool_call_update", "toolCallId": "c1", "status": status,
                "content": [{"type": "content", "content": {"type": "text", "text": text}}]})
        };

        talk.update(&output(None, "1 of 2"));
        let settled = talk.calls()[0].status;
        talk.update(&output(Some("failed"), "1 failed"));

        assert_eq!(settled, ToolCallStatus::Done);
        assert_eq!(talk.shown(), ["$ cargo test"]);
        assert_eq!(talk.calls()[0].status, ToolCallStatus::Failed);
        assert_eq!(talk.calls()[0].output.as_deref(), Some("1 failed"));

        // Some models number their calls again in each turn.
        talk.view.note_work(at(5000));
        talk.call("c1", "in_progress");
        assert_eq!(talk.calls().len(), 2);
    }

    #[test]
    fn a_message_the_agent_did_not_finish_shows_once_it_ends() {
        let mut talk = Talk::new();
        talk.piece("agent_message_chunk", None, "Half an ans");
        assert!(talk.shown().is_empty());

        talk.reader.process_ended(&mut talk.view, at(5000));

        assert_eq!(talk.shown(), ["Half an ans"]);
    }

    #[test]
    fn a_call_that_changes_two_files_shows_both() {
        let mut talk = Talk::new();
        talk.update(
            &json!({"sessionUpdate": "tool_call", "toolCallId": "c1", "title": "Patch",
            "kind": "edit", "status": "in_progress"}),
        );
        for _ in 0..2 {
            talk.update(
                &json!({"sessionUpdate": "tool_call_update", "toolCallId": "c1",
                "status": "completed", "content": [
                    {"type": "diff", "path": "/srv/shop/a.rs", "oldText": "a\n", "newText": "b\n"},
                    {"type": "diff", "path": "/srv/shop/b.rs", "newText": "c\n"},
                ]}),
            );
        }

        let calls = talk.calls();
        assert_eq!(calls.len(), 2);
        assert!(calls.iter().all(|call| call.status == ToolCallStatus::Done));
        let changed: Vec<&Path> = talk
            .view
            .details()
            .changed_files
            .iter()
            .map(|file| file.path.as_path())
            .collect();
        assert_eq!(changed.len(), 2);
        assert!(changed.contains(&Path::new("/srv/shop").join("b.rs").as_path()));
    }

    #[test]
    fn a_write_told_without_its_lines_still_lists_its_file() {
        let mut talk = Talk::new();
        for status in ["in_progress", "completed", "completed"] {
            talk.update(
                &json!({"sessionUpdate": "tool_call_update", "toolCallId": "c1", "title": "write",
                "kind": "edit", "status": status, "locations": [{"path": "/srv/shop/a.rs"}]}),
            );
        }

        let changed: Vec<(&Path, u32)> = talk
            .view
            .details()
            .changed_files
            .iter()
            .map(|file| (file.path.as_path(), file.lines_added))
            .collect();
        assert_eq!(
            changed,
            [(Path::new("/srv/shop").join("a.rs").as_path(), 0)]
        );
    }

    #[test]
    fn an_answer_picks_an_option_of_the_request() {
        for (decision, option) in [
            (ApprovalDecision::Allow, "y"),
            (ApprovalDecision::Deny, "n"),
        ] {
            let mut talk = Talk::new();
            talk.call("c1", "pending");
            let pending = talk.ask(7, &once());
            talk.view.mark_published();
            assert_eq!(talk.view.summary().status, AgentStatus::NeedsYou);

            let lines = talk.answer(&pending, decision, None).unwrap();

            assert_eq!(
                lines,
                [Line::Acp(AcpLine::Permission {
                    id: RequestId::Number(7),
                    option: Some(OptionId::new(option.to_owned())),
                })]
            );
            // The question is about the call the agent told.
            assert_eq!(talk.calls().len(), 1);
        }
    }

    #[test]
    fn a_yes_or_no_form_that_got_a_decline_waits_on() {
        let mut talk = Talk::new();
        let line = json!({"jsonrpc": "2.0", "id": 7, "method": "elicitation/create",
            "params": {"mode": "form", "sessionId": "s1", "message": "Send the report?",
                "requestedSchema": {"type": "object", "properties": {}}}});
        let AgentMessage::Request {
            id,
            request: AgentRequest::Form(asked),
        } = line.to_string().parse().unwrap()
        else {
            panic!("not a form");
        };
        talk.apply(AcpMessage::Form { id, asked });
        let Some(ItemBody::Question(question)) = talk.view.items().last().map(|item| &item.body)
        else {
            panic!("not a question");
        };
        let pending = question.pending.clone();
        let mut answer = |answer| {
            let answered = talk
                .reader
                .answer(&mut talk.view, &pending, answer, at(4000));
            answered.map(|answered| answered.lines)
        };

        let declined = answer(Answer::Decline);
        let no = answer(Answer::Question {
            answers: vec![QuestionAnswer {
                selected: vec!["No".to_owned()],
                other: None,
            }],
        });

        assert!(
            matches!(declined, Err(AnswerError::Mismatch(_))),
            "{declined:?}"
        );
        assert_eq!(
            no.unwrap(),
            [Line::Acp(AcpLine::Form {
                id: RequestId::Number(7),
                answer: FormAnswer::Decline,
            })]
        );
    }

    /// The app keeps the answer being typed under the question's id.
    #[test]
    fn a_question_has_an_id_of_its_own_among_agents() {
        let mut talk = Talk::new();
        let mut other = Talk::new();
        let session = json!({"session": "s2", "options": [], "version": null,
            "takes_images": false, "fork_support": "unsupported", "notices": []});
        other.reader.read_opened(&mut other.view, &session).unwrap();

        let first = talk.ask(7, &once());
        let same_number = other.ask(7, &once());
        talk.reader
            .process_started(&mut talk.view, ProcessSession::Resumed);
        talk.reader.read_opened(&mut talk.view, &opened()).unwrap();
        talk.reader
            .apply(&mut talk.view, question(7, &once()), at(9000));
        let next_process = talk.waiting();

        assert_ne!(first, same_number);
        assert_ne!(first, next_process);
    }

    /// Some programs keep no session a stop cut off before it said anything, and could not take
    /// it up again.
    #[test]
    fn a_first_turn_stopped_at_once_keeps_no_session() {
        let mut stopped = Talk::new();
        stopped.stop_reason("cancelled");
        let mut failed = Talk::new();
        failed.end(TurnEnd::Failed("no".to_owned()));
        let mut ended = Talk::new();
        ended.stop_reason("end_turn");

        assert_eq!(stopped.view.summary().session, None);
        assert_eq!(failed.view.summary().session, None);
        assert!(ended.view.summary().session.is_some());
    }

    #[test]
    fn a_picked_always_goes_as_the_agents_own_option() {
        let mut talk = Talk::new();
        let options = json!([
            {"optionId": "y", "name": "Yes", "kind": "allow_once"},
            {"optionId": "folder", "name": "Always in this folder", "kind": "allow_always"},
            {"optionId": "tool", "kind": "allow_always"},
            {"optionId": "n", "name": "No", "kind": "reject_once"},
        ]);
        let pending = talk.ask(7, &options);
        let offered: Vec<(String, String)> = talk
            .approval()
            .always
            .iter()
            .map(|choice| (choice.id.as_str().to_owned(), choice.name.clone()))
            .collect();

        // An id of another kind, or of no option, is no "always".
        let once = talk.answer_always(&pending, "y");
        let unknown = talk.answer_always(&pending, "other");
        let picked = talk.answer_always(&pending, "folder");

        assert_eq!(
            offered,
            [
                ("folder".to_owned(), "Always in this folder".to_owned()),
                ("tool".to_owned(), ALWAYS_ALLOW.to_owned()),
            ]
        );
        assert!(matches!(once, Err(AnswerError::Mismatch(_))));
        assert!(matches!(unknown, Err(AnswerError::Mismatch(_))));
        assert_eq!(
            picked.unwrap(),
            [Line::Acp(AcpLine::Permission {
                id: RequestId::Number(7),
                option: Some(OptionId::new("folder".to_owned())),
            })]
        );
    }

    /// "Allow" asks for less than "always": the daemon must not widen it.
    #[test]
    fn an_allow_never_becomes_an_always() {
        let mut talk = Talk::new();
        let pending = talk.ask(
            7,
            &json!([
                {"optionId": "a", "name": "Always", "kind": "allow_always"},
                {"optionId": "z", "name": "Never", "kind": "reject_always"},
            ]),
        );

        let offered = talk.approval().allow_once;
        let allowed = talk.answer(&pending, ApprovalDecision::Allow, None);
        let denied = talk.answer(&pending, ApprovalDecision::Deny, None);

        assert_eq!(offered, AllowOnce::Unavailable);
        assert!(matches!(allowed, Err(AnswerError::Mismatch(_))));
        assert!(matches!(
            denied.unwrap().as_slice(),
            [Line::Acp(AcpLine::Permission { option: None, .. })]
        ));
    }

    #[test]
    fn a_denials_message_shows_once_it_goes() {
        let mut talk = Talk::new();
        let pending = talk.ask(7, &once());
        let lines = talk
            .answer(&pending, ApprovalDecision::Deny, Some("Use nextest"))
            .unwrap();
        assert_eq!(lines.len(), 2);

        let answer = PromptAnswer::default();
        let follow_ups = talk.apply(AcpMessage::TurnEnded {
            end: TurnEnd::Answered(answer),
            next: Some("Use nextest".to_owned()),
            dropped: Vec::new(),
        });

        // The next turn runs already: the queue waits for its end.
        assert!(follow_ups.is_empty());
        assert!(talk.view.is_busy());
        assert_eq!(talk.shown().last().unwrap(), "> Use nextest");
    }

    /// The denial left as the turn ended: the agent gets its message at once, as a new turn.
    #[test]
    fn a_denials_message_that_the_turns_end_missed_shows_too() {
        let mut talk = Talk::new();
        let pending = talk.ask(7, &once());
        talk.answer(&pending, ApprovalDecision::Deny, Some("Use nextest"))
            .unwrap();

        let ended = talk.stop_reason("end_turn");

        assert!(ended.is_empty());
        assert!(talk.view.is_busy());
        assert_eq!(talk.shown().last().unwrap(), "> Use nextest");
        assert_eq!(talk.stop_reason("end_turn"), [FollowUp::TurnEnded]);

        // The same as a `/clear` ends.
        let pending = talk.ask(8, &once());
        talk.view.note_work(at(5000));
        talk.answer(&pending, ApprovalDecision::Deny, Some("Use nextest"))
            .unwrap();
        let cleared = talk.apply(AcpMessage::Cleared {
            session: AcpSessionId::new("s2".to_owned()),
            options: Vec::new(),
            notices: Vec::new(),
            next: None,
        });
        assert_eq!(cleared, [FollowUp::SessionCleared]);
        assert!(talk.view.is_busy());
    }

    /// The question gives the call's id alone, and the card must still name what the user allows.
    #[test]
    fn a_question_about_a_call_of_the_last_turn_names_it() {
        let mut talk = Talk::new();
        talk.call("c1", "in_progress");
        talk.stop_reason("end_turn");

        let call = json!({"toolCallId": "c1"});
        talk.apply(question_in("s1", 7, &call, &once()));

        assert_eq!(talk.approval().summary, "cargo test");
        assert_eq!(talk.calls().len(), 1);
    }

    /// The daemon's card is all the user sees of what they allow.
    #[test]
    fn a_question_says_what_the_call_does() {
        let ask = |kind: &str, input: &Value| {
            let call = json!({"toolCallId": "c1", "kind": kind, "rawInput": input,
                "locations": [{"path": "/srv/shop/a.rs"}]});
            let mut talk = Talk::new();
            talk.apply(question_in("s1", 7, &call, &once()));
            let approval = talk.approval();
            (approval.tool.clone(), approval.input.clone())
        };
        let path = |tool: &str| (tool.to_owned(), json!({"file_path": "/srv/shop/a.rs"}));

        let moved = json!({"from": "a.rs", "to": "b.rs"});
        let changed = json!({"filePath": "a.rs", "oldString": "a", "newString": "b"});
        assert_eq!(ask("move", &moved), ("Move".to_owned(), moved));
        assert_eq!(ask("edit", &changed), ("Edit".to_owned(), changed));
        assert_eq!(ask("delete", &Value::Null), path("Delete"));
        // The app reads a `command` as a shell's.
        assert_eq!(ask("edit", &json!({"command": "insert"})), path("Edit"));

        let shell = |input: &Value| ("Shell".to_owned(), input.clone());
        let in_words = json!({"command": ["rm", "-r", "dist"], "cwd": "/srv/shop"});
        let named_otherwise = json!({"cmd": "rm -r dist"});
        let whole = json!({"command": "rm -r dist", "cwd": "/srv/shop"});
        assert_eq!(ask("execute", &in_words), shell(&in_words));
        assert_eq!(ask("execute", &named_otherwise), shell(&named_otherwise));
        assert_eq!(
            ask("execute", &whole),
            shell(&json!({"command": "rm -r dist"}))
        );
    }

    #[test]
    fn a_stop_ends_the_calls_and_the_question() {
        let mut talk = Talk::new();
        talk.call("c2", "in_progress");
        let pending = talk.ask(7, &once());

        talk.apply(AcpMessage::TurnEnded {
            end: TurnEnd::Stopped,
            next: None,
            dropped: vec!["Use nextest".to_owned()],
        });

        talk.view.mark_published();
        assert_eq!(talk.view.summary().status, AgentStatus::Idle);
        assert!(
            talk.calls()
                .iter()
                .all(|call| call.status == ToolCallStatus::Failed)
        );
        assert_eq!(talk.last_turn().outcome, TurnOutcome::Stopped);
        assert_eq!(talk.shown().last().unwrap(), "! Message not sent");
        let late = talk.answer(&pending, ApprovalDecision::Allow, None);
        assert!(late.is_err());
    }

    #[test]
    fn a_turn_ends_as_the_agent_says() {
        for (reason, outcome) in [
            ("end_turn", TurnOutcome::Completed),
            ("a_new_reason", TurnOutcome::Completed),
            ("cancelled", TurnOutcome::Stopped),
            ("max_tokens", TurnOutcome::Failed),
            ("max_turn_requests", TurnOutcome::Failed),
            ("refusal", TurnOutcome::Failed),
        ] {
            let mut talk = Talk::new();
            // Its end is never told.
            talk.call("c1", "in_progress");
            talk.stop_reason(reason);

            let record = talk.last_turn();
            assert_eq!(record.outcome, outcome, "{reason}");
            assert_eq!(record.duration, Duration::from_secs(3));
            assert_ne!(talk.calls()[0].status, ToolCallStatus::Running, "{reason}");
            assert!(!talk.view.is_busy());
        }
    }

    #[test]
    fn a_turn_without_a_login_asks_for_one() {
        let mut talk = Talk::new();

        let follow_ups = talk.end(TurnEnd::SignedOut("Log in".to_owned()));

        assert_eq!(follow_ups, [FollowUp::SignInNeeded, FollowUp::TurnEnded]);
        assert_eq!(talk.last_turn().outcome, TurnOutcome::NotSignedIn);
    }

    /// The prompt sent before the session opened comes after the old conversation.
    #[test]
    fn a_repeated_conversation_shows_above_the_agents_own() {
        let mut talk = Talk {
            reader: Reader::default(),
            view: AgentView::new_for_session_file(PathBuf::from("/srv/shop")),
        };
        talk.view.show_past(Vec::new());
        talk.view.push_item(
            None,
            user_message("New".to_owned(), Vec::new(), Some(at(1)), None),
        );
        talk.view.take_events();
        let content = |text: &str| json!({"type": "text", "text": text});
        for update in [
            json!({"sessionUpdate": "user_message_chunk", "messageId": "m1",
                "content": content("Old ")}),
            json!({"sessionUpdate": "user_message_chunk", "messageId": "m1",
                "content": content("one")}),
            json!({"sessionUpdate": "agent_thought_chunk", "content": content("Hm.")}),
            json!({"sessionUpdate": "tool_call", "toolCallId": "c1", "title": "cargo test",
                "kind": "execute", "status": "completed"}),
            json!({"sessionUpdate": "agent_message_chunk", "content": content("Done")}),
            json!({"sessionUpdate": "user_message_chunk", "messageId": "m2",
                "content": content("Old two")}),
        ] {
            talk.apply(AcpMessage::Repeated(update_of(&update)));
        }
        assert_eq!(talk.view.items().len(), 1);

        talk.reader.read_opened(&mut talk.view, &opened()).unwrap();

        let shown: Vec<(u32, String)> = talk
            .view
            .items()
            .iter()
            .map(|item| {
                let text = match &item.body {
                    ItemBody::UserMessage(message) => {
                        format!("> {} {:?}", message.text, message.sent_at)
                    }
                    ItemBody::AssistantText { markdown, sent_at } => {
                        format!("{markdown} {sent_at:?}")
                    }
                    ItemBody::Thinking { text } => format!("~ {text}"),
                    ItemBody::ToolCall(call) => format!("$ {}", call.summary),
                    other => panic!("unexpected {other:?}"),
                };
                (item.id.get(), text)
            })
            .collect();
        let sent = Some(at(1));
        assert_eq!(
            shown,
            [
                (1997, "> Old one None".to_owned()),
                (1998, "~ Hm.".to_owned()),
                (1999, "$ cargo test".to_owned()),
                (2000, "Done None".to_owned()),
                (2001, "> Old two None".to_owned()),
                (2002, format!("> New {sent:?}")),
            ]
        );
        let sent: Vec<u32> = talk
            .view
            .take_events()
            .iter()
            .filter_map(|event| match event {
                Event::TranscriptAppended { item, .. } => Some(item.id.get()),
                _ => None,
            })
            .collect();
        assert_eq!(sent, [1997, 1998, 1999, 2000, 2001]);
    }

    /// Some models number their calls again in each turn.
    #[test]
    fn a_repeated_call_is_not_one_of_an_earlier_turn() {
        let mut talk = Talk {
            reader: Reader::default(),
            view: AgentView::new_for_session_file(PathBuf::from("/srv/shop")),
        };
        for (prompt, command) in [("One", "cargo test"), ("Two", "cargo build")] {
            for update in [
                json!({"sessionUpdate": "user_message_chunk",
                    "content": {"type": "text", "text": prompt}}),
                json!({"sessionUpdate": "tool_call", "toolCallId": "c1", "title": command,
                    "kind": "execute", "status": "pending"}),
                json!({"sessionUpdate": "tool_call_update", "toolCallId": "c1",
                    "status": "completed"}),
            ] {
                talk.apply(AcpMessage::Repeated(update_of(&update)));
            }
        }

        talk.reader.read_opened(&mut talk.view, &opened()).unwrap();

        assert_eq!(
            talk.shown(),
            ["> One", "$ cargo test", "> Two", "$ cargo build"]
        );
        let mut calls = talk.calls().into_iter();
        assert!(calls.all(|call| call.status == ToolCallStatus::Done));
    }

    /// What the session cost before counts for no turn of the agent, however often the program
    /// tells it as it repeats the conversation.
    #[test]
    fn a_session_from_elsewhere_costs_from_what_its_program_tells_first() {
        for repeated in [[].as_slice(), &[2.0, 5.0]] {
            let mut talk = Talk::new();
            let tell = |talk: &mut Talk, total: f64| {
                talk.update(
                    &json!({"sessionUpdate": "usage_update", "used": 1, "size": 10,
                    "cost": {"amount": total, "currency": "USD"}}),
                );
            };
            talk.reader
                .process_started(&mut talk.view, ProcessSession::TakenUp);
            for &total in repeated {
                tell(&mut talk, total);
            }
            talk.reader.read_opened(&mut talk.view, &opened()).unwrap();
            let mut turn = |total: f64| {
                talk.view.note_work(at(1000));
                tell(&mut talk, total);
                talk.end(TurnEnd::Answered(PromptAnswer::default()));
                talk.last_turn().cost.get()
            };

            let costs = [turn(5.0), turn(5.25)];

            assert_eq!(costs, [0.0, 0.25], "{repeated:?}");
        }
    }

    /// The agent tells the session's cost, not the turn's.
    #[test]
    fn a_turn_costs_what_it_added_to_the_session() {
        let mut talk = Talk::new();
        let spent = |talk: &mut Talk, total: f64, currency: &str| {
            talk.update(
                &json!({"sessionUpdate": "usage_update", "used": 50, "size": 200,
                "cost": {"amount": total, "currency": currency}}),
            );
            talk.stop_reason("end_turn");
            talk.last_turn().cost.get()
        };

        assert!((spent(&mut talk, 0.25, "USD") - 0.25).abs() < 1e-9);
        assert!((spent(&mut talk, 0.75, "USD") - 0.5).abs() < 1e-9);
        assert!((spent(&mut talk, 90.0, "credits")).abs() < 1e-9);
        assert!((talk.view.summary().cost.get() - 0.75).abs() < 1e-9);
        assert_eq!(talk.view.summary().context_percent, Some(25));

        // Another process of the same session goes on from there, or from nothing.
        talk.starts_again();
        assert!((spent(&mut talk, 1.0, "USD") - 0.25).abs() < 1e-9);
        talk.starts_again();
        assert!((spent(&mut talk, 0.1, "USD") - 0.1).abs() < 1e-9);

        // After a `/clear`, the program knows only the new session's cost.
        talk.apply(AcpMessage::Cleared {
            session: AcpSessionId::new("s2".to_owned()),
            options: Vec::new(),
            notices: Vec::new(),
            next: None,
        });
        assert!((spent(&mut talk, 0.5, "USD") - 0.5).abs() < 1e-9);
        talk.starts_again();
        assert!((spent(&mut talk, 0.75, "USD") - 0.25).abs() < 1e-9);
    }

    #[test]
    fn the_session_is_kept_from_the_first_answer_on() {
        let mut talk = Talk::new();
        talk.update(&json!({"sessionUpdate": "available_commands_update",
            "availableCommands": [{"name": "/compact", "description": "Compact"}]}));
        let before = talk.view.summary().session.clone();
        talk.piece("agent_message_chunk", None, "Hello");

        assert_eq!(before, None);
        assert_eq!(talk.view.commands()[0].name, "compact");
        let session = talk.view.summary().session.as_ref();
        assert_eq!(session.map(SessionId::as_str), Some("s1"));
    }

    #[test]
    fn an_agent_without_images_refuses_them() {
        use cockpit_protocol::{Base64, Image, ImageMediaType};

        let prompt = Prompt {
            text: "Look".to_owned(),
            images: vec![Image {
                media_type: ImageMediaType::Png,
                data: Base64::new("iVBORw0KGgo=".to_owned()),
            }],
        };
        let text = Prompt {
            images: Vec::new(),
            ..prompt.clone()
        };
        let talk = Talk::new();

        assert!(talk.reader.refusal_of(&prompt).is_some());
        assert!(talk.reader.refusal_of(&text).is_none());
        assert!(Reader::default().refusal_of(&prompt).is_none());
    }

    /// The agent can tell while a prompt is on its way to it, or waits for the turn to end.
    #[test]
    fn a_prompt_that_loses_its_images_says_so_whenever_the_agent_told() {
        use cockpit_protocol::{Base64, Image, ImageMediaType};

        let prompt = Prompt {
            text: "Look".to_owned(),
            images: vec![Image {
                media_type: ImageMediaType::Png,
                data: Base64::new("iVBORw0KGgo=".to_owned()),
            }],
        };
        let told = |takes_images: bool, sent_first: bool| {
            let mut reader = Reader::default();
            let mut view = AgentView::new_for_session_file(PathBuf::from("/srv/shop"));
            let mut body = opened();
            body["takes_images"] = json!(takes_images);
            if sent_first {
                reader.prompt_sent(&mut view, &prompt);
            }
            reader.read_opened(&mut view, &body).unwrap();
            if !sent_first {
                reader.prompt_sent(&mut view, &prompt);
            }
            let notices = view.items().iter().filter(|item| {
                matches!(&item.body, ItemBody::Notice { text, .. } if text == IMAGES_LEFT_OUT)
            });
            notices.count()
        };

        assert_eq!([told(false, true), told(false, false)], [1, 1]);
        assert_eq!([told(true, true), told(true, false)], [0, 0]);
    }
}
