use std::collections::{HashMap, VecDeque};
use std::time::Duration;

use acp_protocol::{
    Chunk, Command, Content, Cost, FormAnswer, FormRequest, MessageId, OpenWord, OptionId,
    OptionKind, PermissionRequest, PlanEntry, PlanStatus, PromptAnswer, RequestId,
    SessionId as AcpSessionId, SessionUpdate, StopReason, TokenCounts, ToolCall as ToldCall,
    ToolCallId, UsageUpdate,
};
use cockpit_protocol::{
    AgentOption, AllowOnce, AlwaysChoice, AlwaysChoiceId, Answer, AnswerState, Approval,
    ApprovalDecision, CommandKind, ContextUsage, CostUsd, HarnessVersion, ItemBody, ItemId,
    PendingId, Prompt, SessionId, SlashCommand, SubagentStatus, TaskListItem, TaskStatus,
    Timestamp, TokenUsage, ToolCallStatus, ToolKind, TurnEnd as TurnRecord, TurnOutcome,
};
use serde_json::Value;

use crate::harness::acp::form::Form;
use crate::harness::acp::past::Past;
use crate::harness::acp::{AcpLine, AcpMessage, AcpPrompt, DEFAULT_MODE, Opened, TurnEnd, calls};
use crate::harness::{Answered, Line, ProcessSession};
use crate::transcript::tools::{ChangedLines, changed_lines};
use crate::transcript::{
    ANSWER_KIND_MISMATCH, AgentView, AnswerError, Asked, FollowUp, TurnEnding, user_message,
};

/// A message or a thought shows as a whole. One that grows past this shows in parts.
const MAX_MESSAGE_BYTES: usize = 256 * 1024;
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

/// What the agent writes piece by piece.
#[derive(Debug)]
struct Speech {
    kind: SpeechKind,
    /// The message, for an agent that tells.
    message: Option<MessageId>,
    text: String,
    /// Where it shows already: between two turns, nothing ends a message.
    item: Option<ItemId>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SpeechKind {
    /// A prompt of the user, which a program repeats.
    Prompt,
    Message,
    Thought,
}

/// A tool call of the running turn, or of the last one: work an agent leaves running can end later.
#[derive(Debug)]
struct Call {
    item: ItemId,
    /// All the agent told of it so far.
    told: ToldCall,
    turn_ended: bool,
}

/// A request that waits for the user.
#[derive(Debug)]
struct Pending {
    id: RequestId,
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
    speech: Option<Speech>,
    calls: HashMap<ToolCallId, Call>,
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
        self.say(view, now);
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
            AcpMessage::Updated(update) => {
                self.updated(view, update, now);
                Vec::new()
            }
            AcpMessage::Repeated(update) => {
                let folder = &view.summary().folder;
                let past = self
                    .past
                    .get_or_insert_with(|| Box::new(Past::new(folder.clone())));
                past.add(update);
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
                self.pending.retain(|pending, waits| {
                    let withdrawn = waits.id == id;
                    if withdrawn {
                        view.cancel_pending(pending);
                    }
                    !withdrawn
                });
                Vec::new()
            }
            AcpMessage::Cleared {
                session,
                options,
                notices,
                next,
            } => {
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
    pub(super) fn repeated(&mut self, view: &mut AgentView, update: SessionUpdate, now: Timestamp) {
        match update {
            SessionUpdate::UserMessage(chunk) => {
                let goes_on = self.speech.as_ref().is_some_and(|speech| {
                    speech.kind == SpeechKind::Prompt && speech.message == chunk.message_id
                });
                if !goes_on {
                    // Nothing else marks the end of the turn before.
                    self.forget_calls();
                }
                self.speak(view, SpeechKind::Prompt, chunk, now);
            }
            update => self.updated(view, update, now),
        }
    }

    fn updated(&mut self, view: &mut AgentView, update: SessionUpdate, now: Timestamp) {
        match update {
            SessionUpdate::AgentMessage(chunk) => {
                self.keep_session(view);
                self.speak(view, SpeechKind::Message, chunk, now);
            }
            SessionUpdate::AgentThought(chunk) => {
                self.keep_session(view);
                self.speak(view, SpeechKind::Thought, chunk, now);
            }
            SessionUpdate::ToolCall(call) => {
                self.keep_session(view);
                self.call_started(view, call, now);
            }
            SessionUpdate::ToolCallUpdate(call) => {
                self.keep_session(view);
                self.call_told(view, call, now);
            }
            SessionUpdate::Plan(entries) => view.set_task_list(task_list(entries)),
            SessionUpdate::Commands(commands) => {
                let commands: Vec<SlashCommand> = commands.into_iter().map(slash_command).collect();
                view.replace_commands(commands);
            }
            SessionUpdate::Usage(usage) => self.count(view, usage),
            // The daemon shows a prompt as it sends it, and the protocol's state keeps the options.
            SessionUpdate::UserMessage(_)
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

    fn speak(&mut self, view: &mut AgentView, kind: SpeechKind, chunk: Chunk, now: Timestamp) {
        let text = match chunk.content {
            Content::Text(text) | Content::Resource { text, .. } => text,
            Content::Link { name, uri } => format!("[{name}]({uri})"),
            Content::Other(_) => return,
        };
        let goes_on = self.speech.as_ref().is_some_and(|speech| {
            speech.kind == kind
                && speech.message == chunk.message_id
                && speech.text.len() < MAX_MESSAGE_BYTES
                && speech.item.is_none() == view.is_working()
        });
        if !goes_on {
            self.say(view, now);
        }
        let speech = self.speech.get_or_insert_with(|| Speech {
            kind,
            message: chunk.message_id,
            text: String::new(),
            item: None,
        });
        speech.text.push_str(&text);
        if !view.is_working() {
            show(speech, view, now);
        }
    }

    /// Shows what the agent said so far: something else starts.
    fn say(&mut self, view: &mut AgentView, now: Timestamp) {
        if let Some(mut speech) = self.speech.take()
            && speech.item.is_none()
        {
            show(&mut speech, view, now);
        }
    }

    /// The agent tells a call. Some models number their calls again in each turn, so one with a
    /// title is none of the last turn's.
    fn call_started(&mut self, view: &mut AgentView, told: ToldCall, now: Timestamp) -> ItemId {
        let last = self.calls.get(&told.id);
        if told.title.is_some() && last.is_some_and(|call| call.turn_ended) {
            self.calls.remove(&told.id);
        }
        self.call_told(view, told, now)
    }

    fn call_told(&mut self, view: &mut AgentView, told: ToldCall, now: Timestamp) -> ItemId {
        let folder = view.summary().folder.clone();
        let id = told.id.clone();
        let Some(call) = self.calls.get_mut(&id) else {
            self.say(view, now);
            let shown = calls::shown(&told, &folder);
            let done = shown.status == ToolCallStatus::Done;
            let item = view.start_tool_call(None, shown);
            if done {
                note_changes(view, &told);
            }
            let call = Call {
                item,
                told,
                turn_ended: false,
            };
            self.calls.insert(id, call);
            return item;
        };
        let was_done = calls::status(&call.told) == ToolCallStatus::Done;
        let tells_status = told.status.is_some();
        calls::merge(&mut call.told, told);
        let mut shown = calls::shown(&call.told, &folder);
        // The turn's end said how the call ended, for want of the agent's word.
        if call.turn_ended
            && !tells_status
            && let Some(ItemBody::ToolCall(settled)) = view.item(call.item).map(|item| &item.body)
        {
            shown.status = settled.status;
        }
        let done = shown.status == ToolCallStatus::Done;
        let differs = view
            .item(call.item)
            .is_some_and(|item| item.body != ItemBody::ToolCall(shown.clone()));
        if differs && let Some(item) = view.item_mut(call.item) {
            item.body = ItemBody::ToolCall(shown);
        }
        if done && !was_done {
            note_changes(view, &call.told);
        }
        call.item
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
        self.say(view, now);
        if end.is_complete() {
            self.keep_session(view);
        } else {
            self.pending.clear();
        }
        let (outcome, error, usage) = match end {
            TurnEnd::Answered(answer) => answered(answer),
            TurnEnd::Stopped => (TurnOutcome::Stopped, None, None),
            TurnEnd::SignedOut(error) => (TurnOutcome::NotSignedIn, Some(error), None),
            TurnEnd::Failed(error) => (TurnOutcome::Failed, Some(error), None),
        };
        self.settle_calls(view, outcome);
        let cost = self.turn_cost();
        let not_signed_in = outcome == TurnOutcome::NotSignedIn;
        let ending = TurnEnding {
            subagents: match outcome {
                TurnOutcome::Completed => SubagentStatus::Done,
                TurnOutcome::Stopped => SubagentStatus::Stopped,
                TurnOutcome::Failed | TurnOutcome::NotSignedIn => SubagentStatus::Failed,
            },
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

    /// Ends the calls whose end the agent did not tell, and forgets those of the turn before.
    fn settle_calls(&mut self, view: &mut AgentView, outcome: TurnOutcome) {
        if outcome != TurnOutcome::Completed {
            view.fail_running_calls_under(None);
        }
        for call in self.calls.values() {
            let shown = view.item(call.item).map(|item| &item.body);
            let runs = matches!(
                shown,
                Some(ItemBody::ToolCall(shown)) if shown.status == ToolCallStatus::Running
            );
            if runs
                && let Some(item) = view.item_mut(call.item)
                && let ItemBody::ToolCall(call) = &mut item.body
            {
                call.status = ToolCallStatus::Done;
            }
        }
        self.forget_calls();
    }

    /// A turn ended: its calls can still end, and those of the turn before are forgotten.
    fn forget_calls(&mut self) {
        self.calls
            .retain(|_, call| !std::mem::replace(&mut call.turn_ended, true));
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
        self.say(view, now);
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
        let item = self.call_started(view, asked.tool_call, now);
        let shown = match view.item(item).map(|item| &item.body) {
            Some(ItemBody::ToolCall(call)) => call.clone(),
            _ => return,
        };
        let tool = shown.tool.clone();
        let told = self.calls.get(&call).map(|call| &call.told);
        let input = told.and_then(calls::untold_change);
        let approval = Approval {
            pending: pending.clone(),
            tool: shown.tool,
            summary: shown.summary,
            input: input.unwrap_or(shown.input),
            edit: shown.edit,
            reason: offered.allow.is_none().then(|| NO_ALLOW_ONCE.to_owned()),
            answer: AnswerState::Waiting,
            tool_call: Some(item),
            always,
            allow_once: AllowOnce::Offered,
        };
        let place = Asked {
            parent: None,
            replaces: None,
            tool,
        };
        view.ask(pending.clone(), ItemBody::Approval(approval), place, now);
        let asked = Waits::Permission(offered);
        self.pending.insert(pending, Pending { id, asked });
    }

    fn form_asked(
        &mut self,
        view: &mut AgentView,
        id: RequestId,
        asked: &FormRequest,
        now: Timestamp,
    ) {
        self.keep_session(view);
        self.say(view, now);
        let pending = self.pending_id(&id, now);
        let form = Form::new(asked);
        let question = form.question(pending.clone(), &asked.message);
        let place = Asked {
            parent: None,
            replaces: None,
            tool: QUESTION_TOOL.to_owned(),
        };
        view.ask(pending.clone(), ItemBody::Question(question), place, now);
        let asked = Waits::Form(form);
        self.pending.insert(pending, Pending { id, asked });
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

/// Shows what the agent said so far, in the item it shows in already if any.
fn show(speech: &mut Speech, view: &mut AgentView, now: Timestamp) {
    let text = speech.text.clone();
    if text.trim().is_empty() {
        return;
    }
    let body = match speech.kind {
        SpeechKind::Prompt => user_message(text, Vec::new(), Some(now), None),
        SpeechKind::Message => ItemBody::AssistantText {
            markdown: text,
            sent_at: Some(now),
        },
        SpeechKind::Thought => ItemBody::Thinking { text },
    };
    match speech.item.and_then(|item| view.item_mut(item)) {
        Some(item) => item.body = body,
        None => speech.item = Some(view.push_item(None, body)),
    }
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

/// The files a finished call changed, and an item for each after the first.
fn note_changes(view: &mut AgentView, call: &ToldCall) {
    let folder = view.summary().folder.clone();
    let edits = calls::edits(call, &folder);
    if edits.is_empty()
        && let Some(ToolKind::FileEdit { path }) = calls::shown(call, &folder).kind
    {
        let untold = ChangedLines {
            added: 0,
            removed: 0,
        };
        view.add_changed_file(&path, untold);
    }
    for edit in edits {
        let lines = changed_lines(&edit.old_text, &edit.new_text);
        view.add_changed_file(&edit.path, lines);
    }
    for change in calls::more_changes(call, &folder) {
        view.start_tool_call(None, change);
    }
}

fn answered(answer: PromptAnswer) -> (TurnOutcome, Option<String>, Option<TokenCounts>) {
    let failed = |why: &str| (TurnOutcome::Failed, Some(why.to_owned()));
    let (outcome, error) = match answer.stop_reason {
        Some(OpenWord::Known(StopReason::Cancelled)) => (TurnOutcome::Stopped, None),
        Some(OpenWord::Known(StopReason::MaxTokens)) => {
            failed("the model reached the most tokens it may write")
        }
        Some(OpenWord::Known(StopReason::MaxTurnRequests)) => {
            failed("the agent reached the most requests of a turn")
        }
        Some(OpenWord::Known(StopReason::Refusal)) => failed("the agent refused to go on"),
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

    use acp_protocol::{AgentMessage, AgentNotification, AgentRequest};
    use cockpit_protocol::{AgentStatus, ApprovalAnswer, Event, QuestionAnswer, ToolCall};
    use serde_json::json;

    use super::*;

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
            "notices": []})
    }

    fn update_of(update: &Value) -> SessionUpdate {
        let line = json!({"jsonrpc": "2.0", "method": "session/update",
            "params": {"sessionId": "s1", "update": update}});
        let AgentMessage::Notification(AgentNotification::SessionUpdated(updated)) =
            line.to_string().parse().unwrap()
        else {
            panic!("not an update");
        };
        updated.update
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
        let line = json!({"jsonrpc": "2.0", "id": id, "method": "session/request_permission",
            "params": {"sessionId": "s1", "options": options,
                "toolCall": {"toolCallId": "c1", "title": "cargo test", "kind": "execute"}}});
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
            "takes_images": false, "notices": []});
        other.reader.read_opened(&mut other.view, &session).unwrap();

        let first = talk.ask(7, &once());
        let same_number = other.ask(7, &once());
        talk.reader
            .process_started(&mut talk.view, ProcessSession::Resumed);
        talk.reader.read_opened(&mut talk.view, &opened()).unwrap();
        let AcpMessage::Permission { id, asked } = question(7, &once()) else {
            panic!("a question");
        };
        let message = AcpMessage::Permission { id, asked };
        talk.reader.apply(&mut talk.view, message, at(9000));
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

        let allowed = talk.answer(&pending, ApprovalDecision::Allow, None);
        let denied = talk.answer(&pending, ApprovalDecision::Deny, None);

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

        let line = json!({"jsonrpc": "2.0", "id": 7, "method": "session/request_permission",
            "params": {"sessionId": "s1", "options": once(), "toolCall": {"toolCallId": "c1"}}});
        let AgentMessage::Request {
            id,
            request: AgentRequest::Permission(asked),
        } = line.to_string().parse().unwrap()
        else {
            panic!("not a permission request");
        };
        talk.apply(AcpMessage::Permission { id, asked });

        assert_eq!(talk.approval().summary, "cargo test");
        assert_eq!(talk.calls().len(), 1);
    }

    /// The daemon's card is all the user sees of what they allow.
    #[test]
    fn a_question_about_a_file_says_what_happens_to_it() {
        let ask = |kind: &str, input: &Value| {
            let line = json!({"jsonrpc": "2.0", "id": 7, "method": "session/request_permission",
                "params": {"sessionId": "s1", "options": once(), "toolCall": {
                    "toolCallId": "c1", "kind": kind, "rawInput": input,
                    "locations": [{"path": "/srv/shop/a.rs"}]}}});
            let AgentMessage::Request {
                id,
                request: AgentRequest::Permission(asked),
            } = line.to_string().parse().unwrap()
            else {
                panic!("not a permission request");
            };
            let mut talk = Talk::new();
            talk.apply(AcpMessage::Permission { id, asked });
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
