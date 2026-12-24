//! What one session of the agent says and does: the agent's own, or a subagent's.

use std::collections::HashMap;

use acp_protocol::{
    Chunk, Compaction, MessageId, OpenWord, SessionId, SessionMessage, SessionMessageChunk,
    SummaryChunk, ToolCall as ToldCall, ToolCallId, ToolCallStatus as ToldStatus,
};
use cockpit_protocol::{
    BackgroundTaskStatus, ItemBody, ItemId, SubagentToolCall, Timestamp, ToolCall, ToolCallStatus,
    ToolKind,
};

use crate::harness::acp::calls;
use crate::harness::acp::compactions::Compactions;
use crate::harness::acp::session_messages::SessionMessages;
use crate::transcript::tools::{ChangedLines, changed_lines};
use crate::transcript::{AgentView, SubagentStart, user_message};

/// A message or a thought shows as a whole. One that grows past this shows in parts.
const MAX_MESSAGE_BYTES: usize = 256 * 1024;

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
pub(super) enum SpeechKind {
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
    /// The agent map counts it for the subagent that made it.
    counted: bool,
    starts: Starts,
}

/// Whether a call starts a subagent.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Starts {
    Nothing,
    /// The agent map shows the subagent, and nothing but the call tells of it.
    Unnamed,
    /// The subagent has a session of its own, which tells what it does.
    Named,
}

#[derive(Debug, Default)]
pub(super) struct Track {
    /// The call that started the subagent, which its items show under. `None` for the agent's
    /// own session.
    parent: Option<ItemId>,
    /// What the program puts before the titles of the subagent's calls.
    prefix: Option<String>,
    speech: Option<Speech>,
    /// The last whole message of a subagent, which is its result.
    last_message: Option<String>,
    calls: HashMap<ToolCallId, Call>,
    compactions: Compactions,
    messages: SessionMessages,
}

impl Track {
    /// The session of the subagent that `item` started, under the name `title`.
    pub(super) fn of_subagent(item: ItemId, title: Option<&str>) -> Self {
        Self {
            parent: Some(item),
            prefix: title.map(|title| format!("{title}: ")),
            ..Self::default()
        }
    }

    pub(super) fn parent(&self) -> Option<ItemId> {
        self.parent
    }

    pub(super) fn speak(
        &mut self,
        view: &mut AgentView,
        kind: SpeechKind,
        chunk: Chunk,
        now: Timestamp,
    ) {
        let Some(text) = chunk.content.into_text() else {
            return;
        };
        // A turn of the agent parts its messages, and not those of a subagent.
        let in_same_turn =
            |speech: &Speech| self.parent.is_some() || speech.item.is_none() == view.is_working();
        let goes_on = self.speech.as_ref().is_some_and(|speech| {
            speech.kind == kind
                && speech.message == chunk.message_id
                && speech.text.len() < MAX_MESSAGE_BYTES
                && in_same_turn(speech)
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
        if !view.is_working() || speech.item.is_some() {
            speech.show(view, self.parent, now);
        }
    }

    /// Whether `chunk` goes on with the prompt that the program repeats.
    pub(super) fn repeats_same_prompt(&self, chunk: &Chunk) -> bool {
        self.speech.as_ref().is_some_and(|speech| {
            speech.kind == SpeechKind::Prompt && speech.message == chunk.message_id
        })
    }

    /// Shows what the session said so far: something else starts.
    pub(super) fn say(&mut self, view: &mut AgentView, now: Timestamp) {
        let Some(mut speech) = self.speech.take() else {
            return;
        };
        if speech.item.is_none() {
            speech.show(view, self.parent, now);
        }
        if self.parent.is_some()
            && speech.kind == SpeechKind::Message
            && !speech.text.trim().is_empty()
        {
            self.last_message = Some(speech.text);
        }
    }

    pub(super) fn compaction_told(
        &mut self,
        view: &mut AgentView,
        told: Compaction,
        now: Timestamp,
    ) {
        self.say(view, now);
        self.compactions.told(view, self.parent, told);
    }

    pub(super) fn summary_told(
        &mut self,
        view: &mut AgentView,
        piece: SummaryChunk,
        now: Timestamp,
    ) {
        self.say(view, now);
        self.compactions.summary_told(view, self.parent, piece);
    }

    pub(super) fn message_told(
        &mut self,
        view: &mut AgentView,
        session: &SessionId,
        told: SessionMessage,
        now: Timestamp,
    ) {
        self.say(view, now);
        self.messages.told(view, session, self.parent, told);
    }

    pub(super) fn message_piece_told(
        &mut self,
        view: &mut AgentView,
        session: &SessionId,
        piece: SessionMessageChunk,
        now: Timestamp,
    ) {
        self.say(view, now);
        self.messages.piece_told(view, session, self.parent, piece);
    }

    /// The agent tells a call. Some models number their calls again in each turn, so one with a
    /// title is none of the last turn's.
    pub(super) fn call_started(
        &mut self,
        view: &mut AgentView,
        told: ToldCall,
        now: Timestamp,
    ) -> ItemId {
        let last = self.calls.get(&told.id);
        if told.title.is_some() && last.is_some_and(|call| call.turn_ended) {
            self.calls.remove(&told.id);
        }
        self.call_told(view, told, now)
    }

    pub(super) fn call_told(
        &mut self,
        view: &mut AgentView,
        mut told: ToldCall,
        now: Timestamp,
    ) -> ItemId {
        if let (Some(prefix), Some(title)) = (&self.prefix, &told.title)
            && let Some(own) = title.strip_prefix(prefix.as_str())
        {
            told.title = Some(own.to_owned());
        }
        let folder = view.summary().folder.clone();
        let id = told.id.clone();
        let Some(call) = self.calls.get_mut(&id) else {
            self.say(view, now);
            let shown = calls::shown(&told, &folder);
            let item = view.start_tool_call(self.parent, shown.clone());
            if shown.status == ToolCallStatus::Done {
                note_changes(view, self.parent, &told);
            }
            let mut call = Call {
                item,
                told,
                turn_ended: false,
                counted: false,
                starts: Starts::Nothing,
            };
            call.note(view, self.parent, &shown, now);
            self.calls.insert(id, call);
            return item;
        };
        let was_done = calls::status(&call.told) == ToolCallStatus::Done;
        let tells_status = told.status.is_some();
        calls::merge(&mut call.told, told);
        let mut shown = calls::shown(&call.told, &folder);
        let last = view.item(call.item).map(|item| &item.body);
        if let Some(ItemBody::ToolCall(last) | ItemBody::Subagent(last)) = last {
            // The turn's end said how the call ended, for want of the agent's word.
            if call.turn_ended && !tells_status {
                shown.status = last.status;
            }
            // What the call answers is for the model. What the subagent answers stands there.
            if call.starts == Starts::Named {
                shown.output.clone_from(&last.output);
            }
        }
        let done = shown.status == ToolCallStatus::Done;
        let body = body_of(shown.clone());
        let differs = last.is_some_and(|last| *last != body);
        if differs && let Some(item) = view.item_mut(call.item) {
            item.body = body;
        }
        if done && !was_done {
            note_changes(view, self.parent, &call.told);
        }
        call.note(view, self.parent, &shown, now);
        call.item
    }

    /// All the agent told of the call so far.
    pub(super) fn call(&self, id: &ToolCallId) -> Option<&ToldCall> {
        self.calls.get(id).map(|call| &call.told)
    }

    /// The oldest call that starts a subagent described as `name`, whose session is not known
    /// yet. It is known from now on. A call that failed started none, and one that runs goes
    /// first.
    pub(super) fn name_subagent(&mut self, name: &str) -> Option<ItemId> {
        let calls = self.calls.values_mut();
        let call = calls
            .filter(|call| {
                call.starts == Starts::Unnamed
                    && calls::status(&call.told) != ToolCallStatus::Failed
                    && calls::subagent_description(&call.told) == Some(name)
            })
            .min_by_key(|call| {
                let is_done = calls::status(&call.told) == ToolCallStatus::Done;
                (is_done, call.item)
            })?;
        call.starts = Starts::Named;
        Some(call.item)
    }

    /// A turn ended: its calls can still end, and those of the turn before are forgotten.
    pub(super) fn forget_calls(&mut self) {
        self.calls
            .retain(|_, call| !std::mem::replace(&mut call.turn_ended, true));
    }

    /// The session's work ended: ends the calls whose end the agent did not tell, and the
    /// subagents that nothing else tells of. A call that ran fails unless the work is done.
    pub(super) fn settle(
        &mut self,
        view: &mut AgentView,
        status: BackgroundTaskStatus,
        now: Timestamp,
    ) {
        self.say(view, now);
        self.end_calls(view, status, now);
        self.forget_calls();
    }

    /// The agent's work between two turns was stopped, and nothing tells its end: what it ran
    /// failed, unless the agent tells more of it.
    pub(super) fn stopped(&mut self, view: &mut AgentView, now: Timestamp) {
        self.end_calls(view, BackgroundTaskStatus::Stopped, now);
        for call in self.calls.values_mut() {
            call.turn_ended = true;
        }
    }

    fn end_calls(&self, view: &mut AgentView, status: BackgroundTaskStatus, now: Timestamp) {
        if status != BackgroundTaskStatus::Done {
            view.fail_running_calls_under(self.parent);
        }
        for call in self.calls.values() {
            let runs = matches!(
                view.item(call.item).map(|item| &item.body),
                Some(ItemBody::ToolCall(shown) | ItemBody::Subagent(shown))
                    if shown.status == ToolCallStatus::Running
            );
            if runs
                && let Some(item) = view.item_mut(call.item)
                && let ItemBody::ToolCall(call) | ItemBody::Subagent(call) = &mut item.body
            {
                call.status = ToolCallStatus::Done;
            }
            if call.starts == Starts::Unnamed {
                view.end_subagent(call.item, status, None, now);
            }
        }
    }

    /// The last message of the subagent since its last end.
    pub(super) fn take_result(&mut self) -> Option<String> {
        self.last_message.take()
    }
}

impl Speech {
    /// Shows it, in the item it shows in already if any.
    fn show(&mut self, view: &mut AgentView, parent: Option<ItemId>, now: Timestamp) {
        let text = self.text.clone();
        if text.trim().is_empty() {
            return;
        }
        let body = match self.kind {
            SpeechKind::Prompt => user_message(text, Vec::new(), Some(now), None),
            SpeechKind::Message => ItemBody::AssistantText {
                markdown: text,
                sent_at: Some(now),
            },
            SpeechKind::Thought => ItemBody::Thinking { text },
        };
        match self.item.and_then(|item| view.item_mut(item)) {
            Some(item) => item.body = body,
            None => self.item = Some(view.push_item(parent, body)),
        }
    }
}

impl Call {
    /// Tells the agent map what the call, which shows as `shown`, says of a subagent: the one that
    /// makes it, and the one it starts.
    fn note(
        &mut self,
        view: &mut AgentView,
        parent: Option<ItemId>,
        shown: &ToolCall,
        now: Timestamp,
    ) {
        // A call that is not ready yet may lack its parameters.
        let is_ready = self.told.status != Some(OpenWord::Known(ToldStatus::Pending));
        if let Some(owner) = parent
            && is_ready
            && !std::mem::replace(&mut self.counted, true)
        {
            let noted = SubagentToolCall {
                item: Some(self.item),
                tool: shown.tool.clone(),
                summary: shown.summary.clone(),
            };
            view.note_subagent_call(owner, noted);
        }
        if self.starts == Starts::Nothing
            && let Some(description) = calls::subagent_description(&self.told)
        {
            self.starts = Starts::Unnamed;
            let start = SubagentStart {
                item: self.item,
                parent,
                summary: shown.summary.clone(),
                description: description.to_owned(),
                agent_type: calls::subagent_type(&self.told),
                // A program can let it run on after the call and after the turn.
                background: true,
            };
            view.start_subagent(start, now);
        }
        if self.starts == Starts::Unnamed {
            let status = match shown.status {
                ToolCallStatus::Running => return,
                ToolCallStatus::Done => BackgroundTaskStatus::Done,
                ToolCallStatus::Failed => BackgroundTaskStatus::Failed,
            };
            view.end_subagent(self.item, status, shown.output.clone(), now);
        }
    }
}

fn body_of(call: ToolCall) -> ItemBody {
    if call.kind == Some(ToolKind::Subagent) {
        ItemBody::Subagent(call)
    } else {
        ItemBody::ToolCall(call)
    }
}

/// The files a finished call changed, and an item for each after the first.
fn note_changes(view: &mut AgentView, parent: Option<ItemId>, call: &ToldCall) {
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
        view.start_tool_call(parent, change);
    }
}
