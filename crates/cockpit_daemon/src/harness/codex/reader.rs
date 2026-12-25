use std::collections::{HashMap, VecDeque};
use std::time::{Duration, SystemTime};

use cockpit_protocol::{
    Answer, BackgroundTaskId, BackgroundTaskStatus, ContextUsage, CostUsd, HarnessVersion,
    ItemBody, ItemId, McpToolId, NoticeKind, PendingId, Prompt, SessionId, SubagentStatus,
    SubagentToolCall, TaskListItem, TaskStatus, Timestamp, TokenUsage, ToolCall, ToolCallStatus,
    TurnEnd, TurnOutcome,
};
use codex_protocol::{
    ClientMessage, CollabTool, ErrorKind, FileChanges, ItemId as CodexItemId, Notification,
    OpenWord, PastItem, PastTurn, PlanStepStatus, PlanUpdate, Question as CodexQuestion, RequestId,
    ServerRequest, ThreadId, ThreadItem, TokenCounts, Turn, TurnId, TurnStatus, UserContent,
    UserInput, UserMessage,
};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::harness::codex::items::{self, Ending};
use crate::harness::codex::past::no_time;
use crate::harness::codex::prompts::{command_line, image_of};
use crate::harness::codex::words::effort_from_word;
use crate::harness::codex::{CodexLine, CodexMessage, Opened, approvals, skills};
use crate::harness::{Answered, AppliedSettings, Line, PlanUsageReport};
use crate::transcript::tools::changed_lines;
use crate::transcript::{
    ANSWER_KIND_MISMATCH, AgentView, AnswerError, Asked, COMPACTED_NOTICE, FollowUp, SubagentStart,
    TurnEnding, user_message,
};

const QUESTION_TOOL: &str = "a question";
const SECRET_NOTICE: &str = "Codex asked for a secret, and Yetack does not pass secrets to Codex";

/// One of Codex's requests that waits for the user.
#[derive(Debug)]
struct Pending {
    id: RequestId,
    kind: PendingKind,
    thread: ThreadId,
    turn: Option<TurnId>,
}

#[derive(Debug)]
enum PendingKind {
    /// A command or a change of files.
    Approval,
    McpTool,
    Questions(Vec<CodexQuestion>),
}

/// A subagent's thread.
#[derive(Debug)]
struct Subagent {
    /// The call that started it, which its items run under.
    call: ItemId,
    last_message: Option<String>,
}

/// Reads Codex's messages into an agent's view.
#[derive(Debug, Default)]
pub(crate) struct Reader {
    /// The agent's own thread. Every other one is a subagent's.
    thread: Option<ThreadId>,
    subagents: HashMap<ThreadId, Subagent>,
    /// The calls of each item: a change of several files has one per file.
    calls: HashMap<CodexItemId, Vec<ItemId>>,
    /// The running call of each MCP tool, which its approval does not name.
    mcp_calls: HashMap<McpToolId, ItemId>,
    pending: HashMap<PendingId, Pending>,
    /// The prompts the transcript shows already, until Codex repeats them.
    shown: VecDeque<String>,
    /// The messages that went with a denial, which show once Codex reads them.
    denials: VecDeque<String>,
    /// What the running turn used.
    usage: TokenUsage,
}

impl Reader {
    /// A reader of the agent whose own thread is `thread`.
    pub(super) fn of_thread(thread: ThreadId) -> Self {
        Self {
            thread: Some(thread),
            ..Self::default()
        }
    }

    pub(crate) fn process_started(&mut self, view: &mut AgentView) {
        *self = Self::default();
        view.process_started();
    }

    /// Reads the answer to [`HarnessRequest::Open`](crate::harness::HarnessRequest::Open).
    pub(crate) fn read_opened(&mut self, view: &mut AgentView, body: &Value) -> Result<(), String> {
        let opened = Opened::deserialize(body).map_err(|error| error.to_string())?;
        if let Some(past) = opened.past {
            let folder = view.summary().folder.clone();
            view.add_past(past.into_items(opened.thread.clone(), folder));
        }
        if let Some(notice) = opened.notice {
            view.add_notice(notice);
        }
        view.set_model(opened.model);
        view.set_mode(opened.mode);
        if let Some(version) = opened.version {
            view.set_harness_version(HarnessVersion::new(version));
        }
        self.thread = Some(opened.thread);
        Ok(())
    }

    /// A prompt the transcript shows went to Codex, which repeats all but a command.
    pub(crate) fn prompt_sent(&mut self, prompt: &Prompt) {
        if command_line(prompt).is_none() {
            self.shown.push_back(prompt.text.clone());
        }
    }

    pub(crate) fn apply(
        &mut self,
        view: &mut AgentView,
        message: CodexMessage,
        now: Timestamp,
    ) -> Vec<FollowUp> {
        if view.is_working() {
            view.note_output(now);
        }
        match message {
            CodexMessage::Notification(notification) => self.notified(view, notification, now),
            CodexMessage::Request { id, request } => {
                self.asked(view, id, request, now);
                Vec::new()
            }
            CodexMessage::TurnRefused { error, prompt } => {
                if let Some(text) = prompt {
                    self.prompt_refused(view, &text);
                }
                self.end_turn(view, TurnOutcome::Failed, Some(error), Duration::ZERO, now)
            }
            CodexMessage::TurnEndedUnread { turn, prompt } => {
                self.prompt_refused(view, &prompt);
                self.turn_completed(view, turn, now)
            }
            CodexMessage::SubagentMissed { text } => {
                view.add_unsent_prompt(text);
                Vec::new()
            }
            CodexMessage::Cleared { thread, model } => {
                *self = Self::of_thread(thread);
                view.set_model(model);
                view.clear_conversation(now);
                vec![FollowUp::SessionCleared, FollowUp::TurnEnded]
            }
            CodexMessage::Skills(list) => {
                view.replace_commands(skills::commands(&list));
                Vec::new()
            }
            CodexMessage::McpServersChanged => vec![FollowUp::McpServersChanged],
            CodexMessage::SecretRefused { thread } => {
                let parent = self.parent(&thread).flatten();
                view.push_item(parent, notice(SECRET_NOTICE.to_owned()));
                Vec::new()
            }
        }
    }

    fn notified(
        &mut self,
        view: &mut AgentView,
        notification: Notification,
        now: Timestamp,
    ) -> Vec<FollowUp> {
        match notification {
            Notification::TurnStarted { thread, .. } if self.is_own(&thread) => {
                self.usage = TokenUsage::default();
                view.note_work(now);
            }
            Notification::TurnCompleted { thread, turn } => {
                if self.is_own(&thread) {
                    return self.turn_completed(view, turn, now);
                }
                self.subagent_ended(view, &thread, &turn, now);
            }
            Notification::ItemStarted(event) => {
                self.item_started(view, &event.thread_id, event.item, now);
            }
            Notification::ItemCompleted(event) => {
                self.item_completed(view, &event.thread_id, event.item, now);
            }
            Notification::TokenUsage(usage) if self.is_own(&usage.thread_id) => {
                self.count(view, &usage.usage);
            }
            Notification::PlanUpdated(plan) if self.is_own(&plan.thread_id) => {
                view.set_task_list(task_list(plan));
            }
            Notification::RequestResolved(resolved) => {
                self.pending.retain(|pending, waits| {
                    let ended = waits.id == resolved.request_id;
                    if ended {
                        view.cancel_pending(pending);
                    }
                    !ended
                });
            }
            Notification::RateLimitsUpdated(limits) => {
                return vec![FollowUp::PlanUsage(PlanUsageReport::Codex(limits))];
            }
            Notification::Warning(warning) => {
                view.push_item(None, notice(warning.message));
            }
            // The turn's end tells an error Codex does not try again after.
            Notification::Error(_)
            | Notification::TurnStarted { .. }
            | Notification::TokenUsage(_)
            | Notification::PlanUpdated(_)
            | Notification::ThreadStarted(_)
            | Notification::ThreadNamed(_)
            | Notification::LoginCompleted(_)
            | Notification::AccountUpdated
            | Notification::SkillsChanged
            | Notification::McpStartup(_) => {}
        }
        Vec::new()
    }

    /// An id no other agent has, nor a later process of this one: each process of Codex numbers
    /// its own requests.
    fn pending_id(&self, request: &RequestId, now: Timestamp) -> PendingId {
        let thread = self.thread.as_ref().map_or("", ThreadId::as_str);
        PendingId::new(format!("{thread}/{}/{request}", now.unix_millis()))
    }

    fn is_own(&self, thread: &ThreadId) -> bool {
        self.thread.as_ref() == Some(thread)
    }

    /// The call an item of `thread` runs under: `Some(None)` for the agent's own thread, `None`
    /// for a thread no call started.
    fn parent(&self, thread: &ThreadId) -> Option<Option<ItemId>> {
        if self.is_own(thread) {
            return Some(None);
        }
        self.subagents
            .get(thread)
            .map(|subagent| Some(subagent.call))
    }

    /// Reads a turn of the agent's thread that Codex kept, as its messages would have told it.
    pub(super) fn read_past_turn(&mut self, view: &mut AgentView, past: PastTurn) {
        let PastTurn {
            mut turn,
            items,
            started_at,
            completed_at,
        } = past;
        let Some(thread) = self.thread.clone() else {
            return;
        };
        let known = |time: Option<SystemTime>| time.and_then(Timestamp::from_system_time);
        let mut now = known(started_at.or(completed_at)).unwrap_or(no_time());
        view.note_work(now);
        for PastItem { completed_at, item } in items {
            now = known(completed_at).unwrap_or(now);
            self.item_started(view, &thread, item.clone(), now);
            self.item_completed(view, &thread, item, now);
        }
        // Its process ended before it did.
        if turn.status == OpenWord::Known(TurnStatus::InProgress) {
            turn.status = OpenWord::Known(TurnStatus::Interrupted);
        }
        self.turn_completed(view, turn, known(completed_at).unwrap_or(now));
    }

    fn item_started(
        &mut self,
        view: &mut AgentView,
        thread: &ThreadId,
        item: ThreadItem,
        now: Timestamp,
    ) {
        let Some(parent) = self.parent(thread) else {
            return;
        };
        match item {
            ThreadItem::CommandExecution(run) => {
                self.start_call(view, parent, run.id.clone(), items::command_call(&run));
            }
            ThreadItem::FileChange(changes) => self.start_changes(view, parent, &changes),
            ThreadItem::McpToolCall(call) => {
                let item = self.start_call(view, parent, call.id.clone(), items::mcp_call(&call));
                self.mcp_calls.insert(items::mcp_tool(&call), item);
            }
            ThreadItem::WebSearch(search) => {
                self.start_call(view, parent, search.id.clone(), items::web_call(&search));
            }
            ThreadItem::CollabAgentToolCall(call)
                if call.tool == OpenWord::Known(CollabTool::SpawnAgent) =>
            {
                let shown = items::subagent_call(&call);
                let summary = shown.summary.clone();
                let item = self.start_call(view, parent, call.id, shown);
                let start = SubagentStart {
                    item,
                    parent,
                    summary: summary.clone(),
                    description: summary,
                    agent_type: None,
                    // Its call returns at once, and it runs on by itself.
                    background: true,
                };
                view.start_subagent(start, now);
            }
            // These show once they end, and the calls that wait for a subagent or write to it say
            // nothing its own items do not.
            ThreadItem::UserMessage(_)
            | ThreadItem::AgentMessage(_)
            | ThreadItem::Reasoning(_)
            | ThreadItem::CollabAgentToolCall(_)
            | ThreadItem::SubAgentActivity(_)
            | ThreadItem::ContextCompaction
            | ThreadItem::Unknown(_) => {}
        }
    }

    fn start_call(
        &mut self,
        view: &mut AgentView,
        parent: Option<ItemId>,
        id: CodexItemId,
        call: ToolCall,
    ) -> ItemId {
        let (tool, summary) = (call.tool.clone(), call.summary.clone());
        let item = view.start_tool_call(parent, call);
        self.calls.entry(id).or_default().push(item);
        if let Some(owner) = parent {
            let noted = SubagentToolCall {
                item: Some(item),
                tool,
                summary,
            };
            view.note_subagent_call(owner, noted);
        }
        item
    }

    fn start_changes(
        &mut self,
        view: &mut AgentView,
        parent: Option<ItemId>,
        changes: &FileChanges,
    ) {
        let folder = view.summary().folder.clone();
        for change in &changes.changes {
            let call = items::change_call(change, &folder);
            self.start_call(view, parent, changes.id.clone(), call);
        }
    }

    fn item_completed(
        &mut self,
        view: &mut AgentView,
        thread: &ThreadId,
        item: ThreadItem,
        now: Timestamp,
    ) {
        let Some(parent) = self.parent(thread) else {
            return;
        };
        match item {
            ThreadItem::UserMessage(message) => self.prompt_read(view, parent, message, now),
            ThreadItem::AgentMessage(message) => {
                if let Some(subagent) = self.subagents.get_mut(thread) {
                    subagent.last_message = Some(message.text.clone());
                }
                let body = ItemBody::AssistantText {
                    markdown: message.text,
                    sent_at: Some(now),
                };
                view.push_item(parent, body);
            }
            ThreadItem::Reasoning(reasoning) => {
                let parts = if reasoning.content.is_empty() {
                    reasoning.summary
                } else {
                    reasoning.content
                };
                let text = parts.join("\n\n");
                if !text.trim().is_empty() {
                    view.push_item(parent, ItemBody::Thinking { text });
                }
            }
            ThreadItem::CommandExecution(run) => {
                self.finish_calls(view, &run.id, &items::command_ending(&run));
            }
            ThreadItem::FileChange(changes) => self.finish_changes(view, &changes),
            ThreadItem::McpToolCall(call) => {
                let ending = items::mcp_ending(&call);
                self.finish_calls(view, &call.id, &ending);
                self.mcp_calls.remove(&items::mcp_tool(&call));
            }
            ThreadItem::WebSearch(search) => {
                let summary = items::web_summary(&search);
                for item in self.calls.remove(&search.id).unwrap_or_default() {
                    if let Some(item) = view.item_mut(item)
                        && let ItemBody::ToolCall(call) = &mut item.body
                    {
                        call.input = json!({"query": summary});
                        call.summary.clone_from(&summary);
                        call.status = ToolCallStatus::Done;
                    }
                }
            }
            ThreadItem::CollabAgentToolCall(call)
                if call.tool == OpenWord::Known(CollabTool::SpawnAgent) =>
            {
                self.subagent_started(view, &call.id, call.receiver_thread_ids, now);
            }
            ThreadItem::ContextCompaction => {
                view.push_item(parent, notice(COMPACTED_NOTICE.to_owned()));
            }
            ThreadItem::CollabAgentToolCall(_)
            | ThreadItem::SubAgentActivity(_)
            | ThreadItem::Unknown(_) => {}
        }
    }

    fn finish_calls(&mut self, view: &mut AgentView, id: &CodexItemId, ending: &Ending) {
        for item in self.calls.remove(id).unwrap_or_default() {
            if let Some(item) = view.item_mut(item)
                && let ItemBody::ToolCall(call) = &mut item.body
            {
                call.status = ending.status;
                call.output.clone_from(&ending.output);
                call.exit_code = ending.exit_code;
            }
        }
    }

    fn finish_changes(&mut self, view: &mut AgentView, changes: &FileChanges) {
        let status = items::call_status(&changes.status);
        let ending = Ending {
            status,
            output: None,
            exit_code: None,
        };
        self.finish_calls(view, &changes.id, &ending);
        if status != ToolCallStatus::Done {
            return;
        }
        for change in &changes.changes {
            let edit = items::file_edit(change);
            let lines = changed_lines(&edit.old_text, &edit.new_text);
            view.add_changed_file(&edit.path, lines);
        }
    }

    /// Codex refused a prompt, or dropped it unread. The turn's end says why under one the
    /// transcript shows already.
    fn prompt_refused(&mut self, view: &mut AgentView, text: &str) {
        if take_text(&mut self.shown, text) {
            return;
        }
        if take_text(&mut self.denials, text) {
            view.add_unsent_prompt(text.to_owned());
        } else {
            view.waiting_prompt_refused(text);
        }
    }

    /// Codex read a prompt.
    fn prompt_read(
        &mut self,
        view: &mut AgentView,
        parent: Option<ItemId>,
        message: UserMessage,
        now: Timestamp,
    ) {
        let mut texts = Vec::new();
        let mut images = Vec::new();
        for part in message.content {
            match part {
                UserContent::Text { text } => texts.push(text),
                UserContent::Image { url } => images.extend(url.as_deref().and_then(image_of)),
                UserContent::Other => {}
            }
        }
        let text = texts.join("\n");
        if parent.is_some() {
            view.push_item(parent, user_message(text, Vec::new(), Some(now), None));
            return;
        }
        // Codex keeps a thread from its first prompt on: it could not resume one without.
        if let Some(thread) = &self.thread {
            view.set_session(SessionId::new(thread.as_str().to_owned()));
        }
        if take_text(&mut self.shown, &text) {
            return;
        }
        if take_text(&mut self.denials, &text) {
            view.push_item(None, user_message(text, Vec::new(), Some(now), None));
            return;
        }
        let read = view.take_read_prompt(&text);
        let sent_at = read.as_ref().and_then(|read| read.sent_at).or(Some(now));
        let origin = read.and_then(|read| read.origin);
        view.note_work(now);
        view.push_item(None, user_message(text, images, sent_at, origin));
    }

    /// The call that starts a subagent ended: it names the subagent's thread.
    fn subagent_started(
        &mut self,
        view: &mut AgentView,
        id: &CodexItemId,
        threads: Vec<ThreadId>,
        now: Timestamp,
    ) {
        let Some(item) = self
            .calls
            .remove(id)
            .and_then(|calls| calls.first().copied())
        else {
            return;
        };
        let status = if threads.is_empty() {
            view.end_subagent(item, BackgroundTaskStatus::Failed, None, now);
            ToolCallStatus::Failed
        } else {
            ToolCallStatus::Done
        };
        if let Some(item) = view.item_mut(item)
            && let ItemBody::Subagent(call) = &mut item.body
        {
            call.status = status;
        }
        // Several threads of one call show as one subagent, which nothing stops as a whole.
        if let [thread] = threads.as_slice() {
            let task = BackgroundTaskId::new(thread.as_str().to_owned());
            view.set_subagent_task(item, Some(task));
        }
        for thread in threads {
            let subagent = Subagent {
                call: item,
                last_message: None,
            };
            self.subagents.insert(thread, subagent);
        }
    }

    fn subagent_ended(
        &mut self,
        view: &mut AgentView,
        thread: &ThreadId,
        turn: &Turn,
        now: Timestamp,
    ) {
        self.withdraw(view, thread);
        let Some(subagent) = self.subagents.get_mut(thread) else {
            return;
        };
        let item = subagent.call;
        let last_message = subagent.last_message.take();
        let error = turn.error.as_ref().map(|error| error.message.clone());
        let status = match &turn.status {
            OpenWord::Known(TurnStatus::Failed) => BackgroundTaskStatus::Failed,
            OpenWord::Known(TurnStatus::Interrupted) => BackgroundTaskStatus::Stopped,
            OpenWord::Known(TurnStatus::Completed | TurnStatus::InProgress)
            | OpenWord::Unknown(_) => BackgroundTaskStatus::Done,
        };
        if let Some(result) = last_message {
            view.note_subagent_result(item, result);
        }
        if status != BackgroundTaskStatus::Done {
            self.fail_calls(view, Some(item), now);
        }
        view.end_subagent(item, status, error, now);
    }

    /// Withdraws what `thread` asked, whose turn ended.
    fn withdraw(&mut self, view: &mut AgentView, thread: &ThreadId) {
        self.pending.retain(|pending, waits| {
            let ended = waits.thread == *thread;
            if ended {
                view.cancel_pending(pending);
            }
            !ended
        });
    }

    /// Ends the calls under `owner`, `None` for the agent's own, after a stop or a failure: Codex
    /// says nothing of them.
    fn fail_calls(&mut self, view: &mut AgentView, owner: Option<ItemId>, now: Timestamp) {
        let under = |view: &AgentView, item: ItemId| {
            view.item(item).is_none_or(|item| item.parent == owner)
        };
        // A subagent whose call has not named its thread never tells its end.
        for &item in self.calls.values().flatten() {
            if under(view, item) {
                view.end_subagent(item, BackgroundTaskStatus::Stopped, None, now);
            }
        }
        view.fail_running_calls_under(owner);
        self.calls
            .retain(|_, items| !items.iter().any(|&item| under(view, item)));
        self.mcp_calls.retain(|_, item| !under(view, *item));
    }

    fn count(&mut self, view: &mut AgentView, counts: &TokenCounts) {
        let last = counts.last;
        let cached = last
            .cached_input_tokens
            .saturating_add(last.cache_write_input_tokens);
        let usage = &mut self.usage;
        usage.input = usage
            .input
            .saturating_add(last.input_tokens.saturating_sub(cached));
        usage.output = usage.output.saturating_add(last.output_tokens);
        usage.cache_read = usage.cache_read.saturating_add(last.cached_input_tokens);
        usage.cache_creation = usage
            .cache_creation
            .saturating_add(last.cache_write_input_tokens);
        let Some(max) = counts.model_context_window.filter(|&max| max > 0) else {
            return;
        };
        let percent = last.total_tokens.saturating_mul(100) / max;
        view.set_context(ContextUsage {
            tokens: u32::try_from(last.total_tokens).unwrap_or(u32::MAX),
            max_tokens: u32::try_from(max).unwrap_or(u32::MAX),
            percent: u8::try_from(percent.min(100)).unwrap_or(100),
            categories: Vec::new(),
        });
    }

    fn turn_completed(
        &mut self,
        view: &mut AgentView,
        turn: Turn,
        now: Timestamp,
    ) -> Vec<FollowUp> {
        let signed_out = turn
            .error
            .as_ref()
            .is_some_and(|error| error.kind == Some(OpenWord::Known(ErrorKind::Unauthorized)));
        let outcome = match &turn.status {
            OpenWord::Known(TurnStatus::Interrupted) => TurnOutcome::Stopped,
            OpenWord::Known(TurnStatus::Failed) if signed_out => TurnOutcome::NotSignedIn,
            OpenWord::Known(TurnStatus::Failed) => TurnOutcome::Failed,
            OpenWord::Known(TurnStatus::Completed | TurnStatus::InProgress)
            | OpenWord::Unknown(_) => TurnOutcome::Completed,
        };
        let failed = matches!(outcome, TurnOutcome::Failed | TurnOutcome::NotSignedIn);
        let error = failed.then(|| {
            turn.error
                .map_or_else(|| "Codex gave no reason".to_owned(), |error| error.message)
        });
        let duration = turn.duration.unwrap_or_default();
        self.end_turn(view, outcome, error, duration, now)
    }

    fn end_turn(
        &mut self,
        view: &mut AgentView,
        outcome: TurnOutcome,
        error: Option<String>,
        duration: Duration,
        now: Timestamp,
    ) -> Vec<FollowUp> {
        if outcome != TurnOutcome::Completed {
            self.fail_calls(view, None, now);
        }
        if let Some(own) = self.thread.clone() {
            self.withdraw(view, &own);
        }
        let not_signed_in = outcome == TurnOutcome::NotSignedIn;
        let ending = TurnEnding {
            subagents: match outcome {
                TurnOutcome::Completed => SubagentStatus::Done,
                TurnOutcome::Stopped => SubagentStatus::Stopped,
                TurnOutcome::Failed | TurnOutcome::NotSignedIn => SubagentStatus::Failed,
            },
            error: error.clone(),
            not_signed_in,
            // A subagent runs on after the turn, and still waits for its answers.
            still_asked: self.pending.keys().cloned().collect(),
            record: Some(TurnEnd {
                duration,
                cost: CostUsd::new(0.0),
                usage: std::mem::take(&mut self.usage),
                outcome,
                error,
                ended_at: Some(now),
            }),
        };
        view.end_turn(ending, now);
        let mut follow_ups = vec![FollowUp::TurnEnded];
        if not_signed_in {
            follow_ups.push(FollowUp::SignInNeeded);
        }
        follow_ups
    }

    fn asked(
        &mut self,
        view: &mut AgentView,
        id: RequestId,
        request: ServerRequest,
        now: Timestamp,
    ) {
        let pending = self.pending_id(&id, now);
        let (body, waits) = match request {
            ServerRequest::CommandApproval(asked) => {
                let item = self.calls_of(&asked.item_id).first().copied();
                let approval = approvals::command_approval(view, pending.clone(), item, &asked);
                let waits = Pending {
                    id,
                    kind: PendingKind::Approval,
                    thread: asked.thread_id,
                    turn: Some(asked.turn_id),
                };
                (ItemBody::Approval(approval), waits)
            }
            ServerRequest::FileChangeApproval(asked) => {
                let calls = self.calls_of(&asked.item_id);
                let approval = approvals::change_approval(view, pending.clone(), calls, &asked);
                let waits = Pending {
                    id,
                    kind: PendingKind::Approval,
                    thread: asked.thread_id,
                    turn: Some(asked.turn_id),
                };
                (ItemBody::Approval(approval), waits)
            }
            ServerRequest::Elicitation(asked) => {
                let tool = approvals::asked_tool(&asked);
                let item = self.mcp_calls.get(&tool).copied();
                let approval = approvals::tool_approval(pending.clone(), item, &tool, &asked);
                let waits = Pending {
                    id,
                    kind: PendingKind::McpTool,
                    thread: asked.thread_id,
                    turn: asked.turn_id,
                };
                (ItemBody::Approval(approval), waits)
            }
            ServerRequest::Questions(asked) => {
                let question = approvals::question(pending.clone(), &asked.questions);
                let waits = Pending {
                    id,
                    kind: PendingKind::Questions(asked.questions),
                    thread: asked.thread_id,
                    turn: Some(asked.turn_id),
                };
                (ItemBody::Question(question), waits)
            }
            // The protocol's state refused it.
            ServerRequest::Unknown { .. } => return,
        };
        let tool = match &body {
            ItemBody::Approval(approval) => approval.tool.clone(),
            _ => QUESTION_TOOL.to_owned(),
        };
        let asked = Asked {
            // A thread no call started still waits for the user, so its question shows.
            parent: self.parent(&waits.thread).flatten(),
            replaces: None,
            tool,
        };
        view.ask(pending.clone(), body, asked, now);
        self.pending.insert(pending, waits);
    }

    fn calls_of(&self, id: &CodexItemId) -> &[ItemId] {
        self.calls.get(id).map_or(&[], Vec::as_slice)
    }

    /// The lines that answer a request of Codex's, whose item is marked answered.
    pub(crate) fn answer(
        &mut self,
        view: &mut AgentView,
        pending: &PendingId,
        answer: Answer,
    ) -> Result<Answered, AnswerError> {
        let waits = self.pending.get(pending).map(|waits| &waits.kind);
        let matches = match (waits, &answer) {
            (Some(PendingKind::Approval | PendingKind::McpTool), Answer::Approval(_))
            | (Some(PendingKind::Questions(_)), Answer::Question { .. } | Answer::Decline)
            // The view says why nothing waits, or that the question takes no refusal.
            | (None, _) => true,
            (Some(_), _) => false,
        };
        if !matches {
            return Err(AnswerError::Mismatch(ANSWER_KIND_MISMATCH.to_owned()));
        }
        view.answer(pending, answer.clone())?;
        let Pending {
            id,
            kind,
            thread,
            turn,
        } = self
            .pending
            .remove(pending)
            .ok_or_else(|| AnswerError::NotFound(pending.as_str().to_owned()))?;
        let mut denial = None;
        let message = match (kind, answer) {
            (PendingKind::Approval, Answer::Approval(answer)) => {
                let decision = approvals::codex_decision(&answer);
                denial = answer.message;
                ClientMessage::approval(id, decision)
            }
            (PendingKind::McpTool, Answer::Approval(answer)) => {
                let decision = approvals::codex_decision(&answer);
                denial = answer.message;
                ClientMessage::tool_approval(id, decision)
            }
            (PendingKind::Questions(asked), Answer::Question { answers }) => {
                ClientMessage::questions(id, approvals::codex_answers(&asked, answers))
            }
            (_, _) => return Err(AnswerError::Mismatch(ANSWER_KIND_MISMATCH.to_owned())),
        };
        let mut lines = vec![Line::Codex(CodexLine::Answer(message))];
        // Codex's answer has no place for the message, so it goes as a prompt of the turn.
        if let Some(text) = denial.filter(|text| !text.trim().is_empty()) {
            let line = match turn {
                Some(turn) if !self.is_own(&thread) => CodexLine::ToSubagent { thread, turn, text },
                Some(_) | None => {
                    self.denials.push_back(text.clone());
                    CodexLine::Prompt(vec![UserInput::Text { text }])
                }
            };
            lines.push(Line::Codex(line));
        }
        Ok(Answered {
            lines,
            then_mode: None,
        })
    }
}

/// Reads the answer to
/// [`HarnessRequest::AppliedSettings`](crate::harness::HarnessRequest::AppliedSettings). An effort
/// the cockpit has no level for reads as none.
pub(crate) fn read_applied_settings(body: &Value) -> AppliedSettings {
    let word = body.get("effort").and_then(Value::as_str);
    AppliedSettings {
        model: None,
        effort: word.and_then(effort_from_word),
    }
}

fn task_list(plan: PlanUpdate) -> Vec<TaskListItem> {
    plan.steps
        .into_iter()
        .map(|step| TaskListItem {
            active_form: step.step.clone(),
            content: step.step,
            status: match step.status {
                OpenWord::Known(PlanStepStatus::InProgress) => TaskStatus::InProgress,
                OpenWord::Known(PlanStepStatus::Completed) => TaskStatus::Completed,
                OpenWord::Known(PlanStepStatus::Pending) | OpenWord::Unknown(_) => {
                    TaskStatus::Pending
                }
            },
        })
        .collect()
}

/// Takes `text` out of `texts`. False when it is not there.
fn take_text(texts: &mut VecDeque<String>, text: &str) -> bool {
    let index = texts.iter().position(|waiting| waiting == text);
    index.and_then(|index| texts.remove(index)).is_some()
}

fn notice(text: String) -> ItemBody {
    ItemBody::Notice {
        text,
        detail: None,
        kind: NoticeKind::Plain,
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use cockpit_protocol::{ApprovalAnswer, ApprovalDecision, QuestionAnswer, WaitingState};
    use codex_protocol::ServerMessage;

    use super::*;

    const OWN: &str = "thread-1";
    const CHILD: &str = "thread-2";

    /// A reader whose agent runs a turn, and the agent's view.
    struct Talk {
        reader: Reader,
        view: AgentView,
    }

    impl Talk {
        fn new() -> Self {
            let mut talk = Self {
                reader: Reader::default(),
                view: AgentView::new_for_session_file(PathBuf::from("/srv/shop")),
            };
            let opened = json!({"thread": OWN, "model": "gpt-example", "mode": "auto",
                "effort": null, "version": null});
            talk.reader.read_opened(&mut talk.view, &opened).unwrap();
            talk.turn("turn/started", OWN, "inProgress");
            talk
        }

        fn receive(&mut self, line: &Value) {
            let message = match line.to_string().parse().unwrap() {
                ServerMessage::Notification(notification) => {
                    CodexMessage::Notification(notification)
                }
                ServerMessage::Request { id, request } => CodexMessage::Request { id, request },
                other => panic!("no message for the reader: {other:?}"),
            };
            self.apply(message);
        }

        fn apply(&mut self, message: CodexMessage) {
            let now = Timestamp::from_unix_millis(1000);
            self.reader.apply(&mut self.view, message, now);
        }

        fn turn(&mut self, method: &str, thread: &str, status: &str) {
            self.receive(&json!({"method": method, "params": {"threadId": thread,
                "turn": {"id": format!("turn-of-{thread}"), "status": status}}}));
        }

        fn item(&mut self, method: &str, thread: &str, item: Value) {
            self.receive(&json!({"method": method, "params": {"threadId": thread,
                "turnId": format!("turn-of-{thread}"), "startedAtMs": 0, "item": item}}));
        }

        /// Starts a command, as the item `id`.
        fn command(&mut self, thread: &str, id: &str) {
            let item = json!({"type": "commandExecution", "id": id, "command": "cargo test",
                "cwd": "/srv/shop", "commandActions": [], "status": "inProgress"});
            self.item("item/started", thread, item);
        }

        fn command_done(&mut self, thread: &str, id: &str) {
            let item = json!({"type": "commandExecution", "id": id, "command": "cargo test",
                "cwd": "/srv/shop", "commandActions": [], "status": "completed"});
            self.item("item/completed", thread, item);
        }

        fn spawn(&mut self, method: &str, threads: &[&str]) {
            let item = json!({"type": "collabAgentToolCall", "id": "spawn", "tool": "spawnAgent",
                "status": "inProgress", "receiverThreadIds": threads, "prompt": "Count"});
            self.item(method, OWN, item);
        }

        /// Starts a subagent, which has the thread [`CHILD`].
        fn subagent(&mut self) {
            self.spawn("item/started", &[]);
            self.spawn("item/completed", &[CHILD]);
        }

        /// Asks whether the command of the item `id` may run.
        fn ask(&mut self, thread: &str, id: &str, command: &str) -> PendingId {
            self.receive(
                &json!({"id": 7, "method": "item/commandExecution/requestApproval",
                "params": {"threadId": thread, "turnId": format!("turn-of-{thread}"),
                    "itemId": id, "startedAtMs": 0, "command": command, "cwd": "/srv/shop"}}),
            );
            let waiting = self.reader.pending.keys().next();
            waiting.expect("the request waits").clone()
        }

        fn deny(&mut self, pending: &PendingId, message: &str) -> Vec<Line> {
            let denial = Answer::Approval(ApprovalAnswer {
                decision: ApprovalDecision::Deny,
                message: Some(message.to_owned()),
                always: None,
            });
            let answered = self.reader.answer(&mut self.view, pending, denial);
            answered.unwrap().lines
        }

        /// How each command stands, in order.
        fn commands(&self) -> Vec<ToolCallStatus> {
            let calls = self
                .view
                .items()
                .iter()
                .filter_map(|item| match &item.body {
                    ItemBody::ToolCall(call) => Some(call.status),
                    _ => None,
                });
            calls.collect()
        }

        fn subagent_status(&self) -> SubagentStatus {
            self.view.details().subagents[0].status
        }

        /// The text of each message that was not sent.
        fn unsent(&self) -> Vec<&str> {
            let notices = self
                .view
                .items()
                .iter()
                .filter_map(|item| match &item.body {
                    ItemBody::Notice { text, detail, .. } if text == "Message not sent" => {
                        detail.as_deref()
                    }
                    _ => None,
                });
            notices.collect()
        }
    }

    /// Each process of Codex numbers its own requests, and the app keeps what the user types for
    /// an answer by the request's id alone.
    #[test]
    fn the_requests_of_two_agents_never_share_an_id() {
        let first = Talk::new().ask(OWN, "run", "cargo test");
        let mut other = Talk::new();
        let opened = json!({"thread": "thread-9", "model": "gpt-example", "mode": "auto",
            "effort": null, "version": null});
        other.reader.read_opened(&mut other.view, &opened).unwrap();

        let second = other.ask("thread-9", "run", "cargo test");

        assert_ne!(first, second);
    }

    /// One the turn refused, such as a text over Codex's limit, waits in the details.
    #[test]
    fn a_waiting_prompt_codex_refuses_is_not_sent() {
        let mut talk = Talk::new();
        let prompt = Prompt {
            text: "too long".to_owned(),
            images: Vec::new(),
        };
        let now = Timestamp::from_unix_millis(1000);
        talk.view
            .add_waiting_prompt(&prompt, WaitingState::Sent, now);
        talk.turn("turn/completed", OWN, "completed");

        talk.apply(CodexMessage::TurnRefused {
            error: "the input is too long".to_owned(),
            prompt: Some("too long".to_owned()),
        });

        assert!(!talk.view.is_busy());
        assert!(talk.view.details().waiting_prompts.is_empty());
        assert_eq!(talk.unsent(), ["too long"]);
    }

    /// The user sends it again during a later turn, which reads it.
    #[test]
    fn a_shown_prompt_a_stop_kept_from_its_turn_is_not_expected_any_more() {
        let mut talk = Talk::new();
        let prompt = Prompt {
            text: "Go on".to_owned(),
            images: Vec::new(),
        };
        let now = Timestamp::from_unix_millis(1000);
        talk.view.add_prompt(&prompt, now);
        talk.reader.prompt_sent(&prompt);
        let turn = json!({"id": "turn-1", "status": "interrupted"});
        talk.apply(CodexMessage::TurnEndedUnread {
            turn: serde_json::from_value(turn).unwrap(),
            prompt: "Go on".to_owned(),
        });

        talk.turn("turn/started", OWN, "inProgress");
        talk.view
            .add_waiting_prompt(&prompt, WaitingState::Sent, now);
        let content = json!([{"type": "text", "text": "Go on"}]);
        let item = json!({"type": "userMessage", "id": "item-1", "content": content});
        talk.item("item/completed", OWN, item);

        assert!(talk.view.details().waiting_prompts.is_empty());
        assert!(talk.unsent().is_empty());
    }

    /// A subagent runs on after the turn that started it, and waits for its answer.
    #[test]
    fn a_subagents_question_outlives_the_agents_turn() {
        let mut talk = Talk::new();
        talk.subagent();
        talk.command(CHILD, "run");
        let pending = talk.ask(CHILD, "run", "cargo test");

        talk.turn("turn/completed", OWN, "completed");
        talk.view.mark_published();
        let status = talk.view.summary().status;
        let lines = talk.deny(&pending, "");

        assert_eq!(status, cockpit_protocol::AgentStatus::NeedsYou);
        assert_eq!(lines.len(), 1);
    }

    #[test]
    fn a_question_declined_or_left_empty_says_why_it_waits_on() {
        let mut talk = Talk::new();
        talk.receive(
            &json!({"id": 7, "method": "item/tool/requestUserInput", "params": {
            "threadId": OWN, "turnId": format!("turn-of-{OWN}"), "itemId": "ask",
            "questions": [{"id": "store", "header": "Store", "question": "Which store?",
                "options": [{"label": "SQLite", "description": ""}]}]}}),
        );
        let pending = talk.reader.pending.keys().next().unwrap().clone();

        let declined = talk
            .reader
            .answer(&mut talk.view, &pending, Answer::Decline)
            .map(|answered| answered.lines);
        let nothing = Answer::Question {
            answers: vec![QuestionAnswer {
                selected: Vec::new(),
                other: None,
            }],
        };
        let empty = talk
            .reader
            .answer(&mut talk.view, &pending, nothing)
            .map(|answered| answered.lines);
        let answers = vec![QuestionAnswer {
            selected: vec!["SQLite".to_owned()],
            other: None,
        }];
        let given = Answer::Question { answers };
        let answered = talk.reader.answer(&mut talk.view, &pending, given);

        let why = "this question cannot be declined".to_owned();
        assert_eq!(declined, Err(AnswerError::Mismatch(why)));
        let why = "Store needs an answer".to_owned();
        assert_eq!(empty, Err(AnswerError::Mismatch(why)));
        assert_eq!(answered.unwrap().lines.len(), 1);
    }

    #[test]
    fn a_subagents_question_ends_with_its_own_turn() {
        let mut talk = Talk::new();
        talk.subagent();
        talk.ask(CHILD, "run", "cargo test");

        talk.turn("turn/completed", CHILD, "interrupted");

        talk.view.mark_published();
        assert_eq!(talk.view.summary().pending_count, 0);
    }

    #[test]
    fn a_stop_ends_the_agents_own_calls_and_a_subagents_stop_its() {
        let mut talk = Talk::new();
        talk.subagent();
        talk.command(OWN, "own");
        talk.command(CHILD, "first");
        talk.command(CHILD, "second");

        talk.turn("turn/completed", OWN, "interrupted");
        let stopped = talk.commands();
        talk.command_done(CHILD, "first");
        talk.turn("turn/completed", CHILD, "interrupted");

        let (running, done, failed) = (
            ToolCallStatus::Running,
            ToolCallStatus::Done,
            ToolCallStatus::Failed,
        );
        assert_eq!(stopped, [failed, running, running]);
        assert_eq!(talk.commands(), [failed, done, failed]);
        assert_eq!(talk.subagent_status(), SubagentStatus::Stopped);
    }

    #[test]
    fn a_stop_ends_the_subagent_that_starts() {
        let mut talk = Talk::new();
        talk.spawn("item/started", &[]);

        talk.turn("turn/completed", OWN, "interrupted");

        assert_eq!(talk.subagent_status(), SubagentStatus::Stopped);
    }

    #[test]
    fn a_denials_message_goes_to_the_subagent_that_asked() {
        let mut talk = Talk::new();
        talk.subagent();
        talk.command(CHILD, "run");
        let pending = talk.ask(CHILD, "run", "cargo test");

        let lines = talk.deny(&pending, "Use nextest");
        talk.apply(CodexMessage::SubagentMissed {
            text: "Use nextest".to_owned(),
        });

        let Some(Line::Codex(CodexLine::ToSubagent { thread, turn, text })) = lines.last() else {
            panic!("the message goes to the subagent: {lines:?}");
        };
        assert_eq!(thread.as_str(), CHILD);
        assert_eq!(turn.as_str(), "turn-of-thread-2");
        assert_eq!(text, "Use nextest");
        assert_eq!(talk.unsent(), ["Use nextest"]);
    }

    /// Codex can ask about one command of a script, under the item of the script.
    #[test]
    fn an_approval_shows_the_command_it_is_about() {
        let mut talk = Talk::new();
        talk.command(OWN, "run");

        talk.ask(OWN, "run", "/bin/bash -lc 'rm -r build'");

        let approval = talk.view.items().iter().find_map(|item| match &item.body {
            ItemBody::Approval(approval) => Some(approval),
            _ => None,
        });
        let approval = approval.unwrap();
        assert_eq!(approval.summary, "rm -r build");
        assert_eq!(
            approval.input,
            json!({"command": "rm -r build", "cwd": "/srv/shop"})
        );
        assert!(approval.tool_call.is_some());
    }

    /// Codex runs on with the old thread's messages, which the protocol's state holds back.
    #[test]
    fn a_clear_starts_the_view_over() {
        let mut talk = Talk::new();
        let content = json!([{"type": "text", "text": "Hello"}]);
        let item = json!({"type": "userMessage", "id": "item-1", "content": content});
        talk.item("item/completed", OWN, item);
        talk.receive(
            &json!({"method": "turn/plan/updated", "params": {"threadId": OWN,
            "turnId": "turn-1", "plan": [{"step": "Read", "status": "inProgress"}]}}),
        );
        talk.receive(&json!({"method": "thread/tokenUsage/updated", "params": {
            "threadId": OWN, "turnId": "turn-1", "tokenUsage": {
                "last": {"inputTokens": 1, "cachedInputTokens": 0, "outputTokens": 1,
                    "totalTokens": 50},
                "total": {"inputTokens": 1, "cachedInputTokens": 0, "outputTokens": 1,
                    "totalTokens": 50},
                "modelContextWindow": 100}}}));
        talk.subagent();
        talk.command(CHILD, "run");
        talk.turn("turn/completed", OWN, "completed");
        talk.ask(CHILD, "run", "cargo test");
        let turns = talk.view.summary().turns;

        let follow_ups = talk.reader.apply(
            &mut talk.view,
            CodexMessage::Cleared {
                thread: ThreadId::new("thread-3".to_owned()),
                model: "gpt-other".to_owned(),
            },
            Timestamp::from_unix_millis(2000),
        );
        talk.view.mark_published();

        assert_eq!(follow_ups, [FollowUp::SessionCleared, FollowUp::TurnEnded]);
        assert_eq!(talk.subagent_status(), SubagentStatus::Stopped);
        assert_eq!(talk.commands(), [ToolCallStatus::Failed]);
        assert!(talk.view.details().tasks.is_empty());
        assert_eq!(talk.view.details().context, None);
        let summary = talk.view.summary();
        assert_eq!(summary.status, cockpit_protocol::AgentStatus::Idle);
        assert_eq!((summary.pending_count, summary.turns), (0, turns));
        assert_eq!((&summary.session, summary.context_percent), (&None, None));
        assert_eq!((&summary.activity, &summary.task_progress), (&None, &None));
        assert_eq!(summary.model.as_deref(), Some("gpt-other"));
        assert!(matches!(
            talk.view.items().last().map(|item| &item.body),
            Some(ItemBody::Notice { text, .. }) if text == "Conversation cleared"
        ));
    }

    #[test]
    fn a_refused_secret_shows_where_codex_asked() {
        let mut talk = Talk::new();
        talk.subagent();

        for thread in [OWN, CHILD] {
            let thread = ThreadId::new(thread.to_owned());
            talk.apply(CodexMessage::SecretRefused { thread });
        }

        let notices = talk.view.items().iter().filter(
            |item| matches!(&item.body, ItemBody::Notice { text, .. } if text == SECRET_NOTICE),
        );
        let parents: Vec<Option<ItemId>> = notices.map(|item| item.parent).collect();
        let subagent = talk.view.details().subagents[0].item;
        assert_eq!(parents, [None, Some(subagent)]);
    }

    /// Codex keeps no thread without a prompt, and could not resume it.
    #[test]
    fn a_thread_is_the_agents_session_once_it_has_a_prompt() {
        let mut talk = Talk::new();
        let before = talk.view.summary().session.clone();

        let content = json!([{"type": "text", "text": "Hello"}]);
        let item = json!({"type": "userMessage", "id": "item-1", "content": content});
        talk.item("item/completed", OWN, item);

        assert_eq!(before, None);
        let session = talk.view.summary().session.as_ref();
        assert_eq!(session.map(SessionId::as_str), Some(OWN));
    }
}
