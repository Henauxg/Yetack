//! Codex's protocol with one process. Codex takes a prompt only for an open thread, as a new turn
//! or for the turn that runs. This state opens the thread, keeps prompts back until Codex can take
//! them, and picks how each one goes.

use std::collections::{HashMap, HashSet, VecDeque};
use std::time::Duration;

use cockpit_protocol::{BackgroundTaskId, MCP_SERVER_NAME};
use codex_protocol::{
    Answer, ApprovalDecision, ClientInfo, ClientMessage, ClientRequest, CollabTool,
    InitializeAnswer, InitializeParams, ItemEvent, McpServerListParams, McpStartup,
    McpStartupStatus, Notification, OpenWord, ParseError, PromptTag, ReasoningEffort,
    RequestId as CodexRequestId, RpcError, ServerMessage, ServerRequest, SkillList,
    SkillListParams, SteerAnswer, ThreadAnswer, ThreadId, ThreadItem, ThreadName, ThreadRef,
    ThreadResume, ThreadStart, Turn as CodexTurn, TurnAnswer, TurnId, TurnInterrupt,
    TurnListParams, TurnStart, TurnStatus, TurnSteer, UserInput,
};
use serde_json::{Value, json};
use tokio::time::Instant;

use crate::harness::codex::prompts::input_text;
use crate::harness::codex::skills::Skills;
use crate::harness::codex::words::{effort_word, reasoning_effort};
use crate::harness::codex::{CodexLine, CodexMessage, Opened, Opening, PastTurns, Permissions};
use crate::harness::{HarnessRequest, Outgoing, Received, RequestId, Requested, UNHANDLED_REQUEST};

/// The id of [`HarnessRequest::Open`], which takes several of Codex's requests.
const OPEN_ID: &str = "open";
/// The id of the request for the skills, which no one waits for.
const SKILLS_ID: &str = "skills";
const CLIENT_NAME: &str = "yetack";
const NOT_FOR_CODEX: &str = "Codex agents do not have this yet";
const NO_SUCH_MODE: &str = "Codex has no such permission mode";
const NOT_OPEN: &str = "Codex did not open the conversation";
const PAST_NOT_READ: &str = "Codex did not give the conversation so far";
const NOT_CLEARED: &str = "Codex did not start a new conversation";
/// How many turns the daemon asks for at once.
const TURNS_PER_PAGE: u32 = 20;
/// How long the opening waits for the turns from before the agent. The hub gives up on the whole
/// opening after three minutes.
const PAST_TIME: Duration = Duration::from_secs(30);
/// How long a prompt that starts with `/` waits for the skills.
const SKILLS_TIME: Duration = Duration::from_secs(30);
const TOO_LONG: &str = "its answer is too long";
const NO_ANSWER: &str = "it did not answer in time";
/// The daemon reads no more pages of MCP servers than this.
const MAX_MCP_PAGES: usize = 20;
/// What Codex gets for a request of a conversation the user cleared.
const LEFT_THREAD: &str = "The user left this conversation";
const NO_SECRETS: &str = "Yetack does not pass secrets";
/// What Codex says to a stop that comes as the turn ends. Its code is that of any refusal.
const NO_ACTIVE_TURN: &str = "no active turn";
const NO_SUCH_SUBAGENT: &str = "Codex has no such subagent";

#[derive(Debug)]
enum Phase {
    Opening { version: Option<String> },
    Open(ThreadId),
    Failed,
}

#[derive(Debug, PartialEq, Eq)]
enum Turn {
    None,
    /// Codex has the prompt, and has not named its turn yet.
    Starting {
        /// Stop the turn once it has a name.
        interrupt: bool,
    },
    Running {
        id: TurnId,
        /// The turn refused a prompt, as a compaction does: the next ones wait for its end.
        refuses_prompts: bool,
    },
    /// Codex opens the thread that takes this one's place. Every prompt waits for it.
    Clearing {
        /// A turn that Codex started in this thread meanwhile.
        started: Option<TurnId>,
    },
}

/// The turn of a subagent's thread.
#[derive(Debug, PartialEq, Eq)]
enum SubagentTurn {
    /// The thread is new, and Codex has not named its turn yet.
    Awaited {
        /// Stop the turn once it has a name.
        interrupt: bool,
    },
    Running(TurnId),
    Ended,
}

/// What one of the daemon's requests to Codex is for.
#[derive(Debug)]
enum Purpose {
    Initialize,
    OpenThread,
    /// Reads the turns of the thread that opened, before the hub knows that it did.
    ReadPast(Box<PastListing>),
    StartTurn {
        /// The prompt's text.
        prompt: String,
        settings: NextTurn,
    },
    /// Starts a turn too, which `turn/started` alone names.
    Compact,
    Steer(PromptTag),
    /// Holds the text.
    TellSubagent(String),
    /// Opens the thread that takes the place of a cleared one. Holds the settings it starts with,
    /// which stay for the next turn when Codex refuses.
    Clear(NextTurn),
    /// Stops the turn. The hub waits for the answer.
    Interrupt(TurnId),
    StopSubagent,
    McpServers(McpListing),
    ReloadMcpServers,
    ReloadSkills,
    /// No one waits for the answer.
    Quiet,
}

/// A request of the hub's that needs the thread.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ThreadRequest {
    McpStatus,
    ReloadMcpServers,
    ReloadSkills,
}

/// Where Codex takes a list of the skills from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SkillsFrom {
    /// What it read before, if it did.
    Memory,
    Files,
}

/// The turns of a thread that opened, which come page by page.
#[derive(Debug)]
struct PastListing {
    opened: ThreadAnswer,
    turns: PastTurns,
    /// Where the page asked for starts.
    cursor: Option<String>,
    turns_per_page: u32,
}

/// The status of a thread's MCP servers, which comes page by page.
#[derive(Debug)]
struct McpListing {
    thread: ThreadId,
    /// The request for the first page, which the hub waits for. `None` in that request itself.
    first: Option<i64>,
    pages: Vec<Value>,
}

/// A prompt that went to a running turn, which has not read it yet.
#[derive(Debug)]
struct Steered {
    tag: PromptTag,
    turn: TurnId,
    input: Vec<UserInput>,
    /// Codex answered that the turn takes it.
    taken: bool,
}

/// What the next turn changes, which holds for the turns after it.
#[derive(Debug, Clone, Default)]
struct NextTurn {
    model: Option<String>,
    effort: Option<ReasoningEffort>,
    permissions: Option<Permissions>,
}

impl NextTurn {
    /// These settings, with those of `earlier` for the ones not set since.
    fn or(self, earlier: Self) -> Self {
        Self {
            model: self.model.or(earlier.model),
            effort: self.effort.or(earlier.effort),
            permissions: self.permissions.or(earlier.permissions),
        }
    }
}

#[derive(Debug)]
pub(crate) struct Wire {
    /// Its mode, effort and name follow the user's choices: a cleared thread's successor gets
    /// them.
    opening: Opening,
    phase: Phase,
    turn: Turn,
    next: NextTurn,
    /// The model in force, once the thread is open.
    model: Option<String>,
    /// The thread's name, as far as the daemon knows.
    thread_name: Option<String>,
    /// The subagents' threads.
    subagents: HashMap<ThreadId, SubagentTurn>,
    /// The threads a `/clear` left. The reader hears nothing more of them.
    left: HashSet<ThreadId>,
    /// The word for the effort in force, `None` when the daemon does not know it.
    effort: Option<String>,
    /// The hub waits for the status of the MCP servers, or asks for it next: a server that starts
    /// meanwhile is no news.
    awaits_mcp: bool,
    skills: Skills,
    /// When the daemon goes on without the list of the skills it asked for.
    skills_deadline: Option<Instant>,
    /// When it goes on without the turns it asked for.
    past_deadline: Option<Instant>,
    steered: Vec<Steered>,
    /// The prompt that started the turn, with its text, until the turn reads it.
    unread_start: Option<(PromptTag, String)>,
    /// The prompts a turn refused or left unread, which go before those held.
    returned: VecDeque<Vec<UserInput>>,
    held: VecDeque<CodexLine>,
    /// The hub's requests that wait for the thread, each with the number it goes under.
    early: Vec<(i64, ThreadRequest)>,
    /// The user stopped the first turn before its thread opened, at the start or after a clear.
    stops_first_turn: bool,
    purposes: HashMap<i64, Purpose>,
    requests: i64,
    prompts: u64,
}

impl Wire {
    pub(crate) fn new(opening: Opening) -> Self {
        // No request that opens a thread takes an effort.
        let next = NextTurn {
            effort: opening.effort.map(reasoning_effort),
            ..NextTurn::default()
        };
        Self {
            opening,
            phase: Phase::Opening { version: None },
            turn: Turn::None,
            next,
            model: None,
            thread_name: None,
            subagents: HashMap::new(),
            left: HashSet::new(),
            effort: None,
            awaits_mcp: false,
            skills: Skills::default(),
            skills_deadline: None,
            past_deadline: None,
            steered: Vec::new(),
            unread_start: None,
            returned: VecDeque::new(),
            held: VecDeque::new(),
            early: Vec::new(),
            stops_first_turn: false,
            purposes: HashMap::new(),
            requests: 0,
            prompts: 0,
        }
    }

    pub(crate) fn request(
        &mut self,
        request: HarnessRequest,
        out: &mut Vec<Outgoing>,
    ) -> Requested {
        let done = || Requested::Answered(Ok(Value::Null));
        let refused = |why: &str| Requested::Answered(Err(why.to_owned()));
        match request {
            HarnessRequest::Open => {
                let hello = ClientRequest::Initialize(initialize());
                self.ask(hello, Purpose::Initialize, out);
                Requested::Waits(RequestId::new(OPEN_ID.to_owned()))
            }
            HarnessRequest::Interrupt => self.stop(out).map_or_else(done, Requested::Waits),
            HarnessRequest::StopTask(task) => self.stop_subagent(&task, out),
            HarnessRequest::SetMode(mode) => match Permissions::of(mode) {
                Some(permissions) => {
                    self.next.permissions = Some(permissions);
                    self.opening.mode = mode;
                    done()
                }
                None => refused(NO_SUCH_MODE),
            },
            HarnessRequest::SetModel(model) => {
                self.next.model = Some(model.clone());
                self.model = Some(model);
                // The model has a default effort of its own.
                self.effort = None;
                done()
            }
            HarnessRequest::AppliedSettings => {
                Requested::Answered(Ok(json!({ "effort": self.effort })))
            }
            HarnessRequest::McpStatus => self.request_in_thread(ThreadRequest::McpStatus, out),
            // Codex starts every server that failed again, and has no request for one of them.
            HarnessRequest::McpReconnect { .. } => {
                self.request_in_thread(ThreadRequest::ReloadMcpServers, out)
            }
            HarnessRequest::ReloadSkills => {
                self.request_in_thread(ThreadRequest::ReloadSkills, out)
            }
            // Codex tells the context after each of its steps.
            HarnessRequest::ContextUsage
            | HarnessRequest::PlanUsage
            | HarnessRequest::McpToggle { .. }
            | HarnessRequest::McpSignIn { .. }
            | HarnessRequest::McpSignInCallback { .. }
            | HarnessRequest::SetOption(_)
            | HarnessRequest::ReloadPlugins => refused(NOT_FOR_CODEX),
        }
    }

    /// Sends a request that needs the thread, or holds it back until the thread opens. When it
    /// never does, the hub stops the process, whose end answers what waits.
    fn request_in_thread(&mut self, request: ThreadRequest, out: &mut Vec<Outgoing>) -> Requested {
        if matches!(self.phase, Phase::Failed) {
            return Requested::Answered(Err(NOT_OPEN.to_owned()));
        }
        let number = self.next_request();
        self.early.push((number, request));
        self.send_early(out);
        Requested::Waits(request_id(number))
    }

    /// Sends the requests that waited for the thread, once it is open.
    fn send_early(&mut self, out: &mut Vec<Outgoing>) {
        let Phase::Open(thread) = &self.phase else {
            return;
        };
        let thread = thread.clone();
        for (number, request) in std::mem::take(&mut self.early) {
            match request {
                ThreadRequest::McpStatus => {
                    self.awaits_mcp = true;
                    let params = McpServerListParams::new(thread.clone(), None);
                    let listing = McpListing {
                        thread: thread.clone(),
                        first: None,
                        pages: Vec::new(),
                    };
                    let request = ClientRequest::McpServerList(params);
                    self.ask_as(number, request, Purpose::McpServers(listing), out);
                }
                ThreadRequest::ReloadMcpServers => {
                    self.awaits_mcp = true;
                    let request = ClientRequest::McpServerReload;
                    self.ask_as(number, request, Purpose::ReloadMcpServers, out);
                }
                ThreadRequest::ReloadSkills => {
                    let request = self.skill_list(SkillsFrom::Files);
                    self.ask_as(number, request, Purpose::ReloadSkills, out);
                }
            }
        }
    }

    /// Stops the turn that runs or starts. Returns the id of the request to wait for, if any.
    fn stop(&mut self, out: &mut Vec<Outgoing>) -> Option<RequestId> {
        match &mut self.turn {
            Turn::None | Turn::Clearing { .. } => {
                let opens = matches!(self.phase, Phase::Opening { .. })
                    || matches!(self.turn, Turn::Clearing { .. });
                self.stops_first_turn = opens
                    && self
                        .held
                        .iter()
                        .any(|line| matches!(line, CodexLine::Prompt(_) | CodexLine::Compact));
                None
            }
            Turn::Starting { interrupt } => {
                *interrupt = true;
                None
            }
            Turn::Running { id, .. } => {
                let turn = id.clone();
                self.interrupt(turn.clone(), Purpose::Interrupt(turn), out)
            }
        }
    }

    pub(crate) fn write(&mut self, line: CodexLine, out: &mut Vec<Outgoing>) {
        match line {
            CodexLine::Answer(message) => out.push(outgoing(&message)),
            CodexLine::ToSubagent { thread, turn, text } => {
                self.tell_subagent(thread, turn, text, out);
            }
            line => {
                self.held.push_back(line);
                self.send_held(out);
            }
        }
    }

    pub(crate) fn receive(&mut self, line: &str, out: &mut Vec<Outgoing>) -> Received {
        let message = match line.parse() {
            Ok(message) => message,
            Err(error) => {
                if let ParseError::MalformedMessage {
                    request_id: Some(id),
                    ..
                } = &error
                {
                    let code = RpcError::INVALID_PARAMS;
                    out.push(refusal(id.clone(), code, UNHANDLED_REQUEST));
                }
                return Received::Unreadable {
                    error: error.to_string(),
                };
            }
        };
        match message {
            ServerMessage::Answer(answer) => self.answered(answer, out),
            ServerMessage::Notification(notification) if self.has_left(notification.thread()) => {
                self.note_left(&notification, out);
                Received::Ignored
            }
            ServerMessage::Notification(notification) => {
                let unread = self.take_unread_start(&notification);
                self.note(&notification, out);
                let message = match (notification, unread) {
                    (Notification::SkillsChanged, _) => {
                        self.ask_skills(out);
                        return Received::Ignored;
                    }
                    (Notification::McpStartup(startup), _) => {
                        if !self.mcp_changed(&startup) {
                            return Received::Ignored;
                        }
                        CodexMessage::McpServersChanged
                    }
                    (Notification::TurnCompleted { turn, .. }, Some(prompt)) => {
                        CodexMessage::TurnEndedUnread { turn, prompt }
                    }
                    (notification, _) => CodexMessage::Notification(notification),
                };
                Received::Message(message.into())
            }
            ServerMessage::Request { id, request } if self.has_left(request.thread()) => {
                out.push(refusal(id, RpcError::INVALID_REQUEST, LEFT_THREAD));
                Received::Ignored
            }
            ServerMessage::Request { id, request } => asked(id, request, out),
            ServerMessage::Unknown(_) => Received::Ignored,
        }
    }

    /// Codex wrote a line too long to read. When it is an answer, what waits for it goes on.
    pub(crate) fn skipped(&mut self, start: &str, out: &mut Vec<Outgoing>) -> Received {
        let Some(id) = answered_id(start) else {
            return Received::Ignored;
        };
        let error = RpcError {
            code: RpcError::INVALID_REQUEST,
            message: TOO_LONG.to_owned(),
        };
        let answer = Answer {
            id,
            result: Err(error),
        };
        self.answered(answer, out)
    }

    pub(crate) fn deadline(&self) -> Option<Instant> {
        self.past_deadline
            .into_iter()
            .chain(self.skills_deadline)
            .min()
    }

    /// Goes on without the answer that did not come by [`Self::deadline`].
    pub(crate) fn expire(&mut self, out: &mut Vec<Outgoing>) -> Received {
        let is_for_skills = self.skills_deadline.is_some_and(|skills| {
            let past = self.past_deadline;
            past.is_none_or(|past| skills <= past)
        });
        if is_for_skills {
            return self.skills_listed(Err(NO_ANSWER.to_owned()), out);
        }
        self.past_deadline = None;
        let is_past = |purpose: &Purpose| matches!(purpose, Purpose::ReadPast(_));
        let asked = self.purposes.iter().find(|(_, purpose)| is_past(purpose));
        let number = asked.map(|(number, _)| *number);
        match number.and_then(|number| self.purposes.remove(&number)) {
            Some(Purpose::ReadPast(listing)) => self.past_ended(*listing, Some(NO_ANSWER), out),
            _ => Received::Ignored,
        }
    }

    /// Whether a server that starts changes what the hub knows. If so, the hub asks for the
    /// status of them all.
    fn mcp_changed(&mut self, startup: &McpStartup) -> bool {
        let is_own =
            matches!(&self.phase, Phase::Open(own) if startup.thread_id.as_ref() == Some(own));
        let changed = is_own
            && !self.awaits_mcp
            && startup.status != OpenWord::Known(McpStartupStatus::Starting);
        self.awaits_mcp |= changed;
        changed
    }

    fn has_left(&self, thread: Option<&ThreadId>) -> bool {
        thread.is_some_and(|thread| self.left.contains(thread))
    }

    /// The prompt that started the agent's turn, when `notification` ends the turn and it never
    /// read it, as after a stop while the thread's MCP servers start.
    fn take_unread_start(&mut self, notification: &Notification) -> Option<String> {
        let is_own = matches!(&self.phase, Phase::Open(own) if notification.thread() == Some(own));
        match notification {
            Notification::TurnCompleted { turn, .. } if is_own => {
                let (_, prompt) = self.unread_start.take()?;
                (turn.status != OpenWord::Known(TurnStatus::Completed)).then_some(prompt)
            }
            Notification::ItemCompleted(event) if is_own => {
                if let ThreadItem::UserMessage(message) = &event.item {
                    self.unread_start
                        .take_if(|(tag, _)| message.tag.as_ref() == Some(tag));
                }
                None
            }
            _ => None,
        }
    }

    /// Follows the turns of the agent's own thread, and those of its subagents' threads.
    fn note(&mut self, notification: &Notification, out: &mut Vec<Outgoing>) {
        let Phase::Open(own) = &self.phase else {
            return;
        };
        let is_own = notification.thread() == Some(own);
        match notification {
            Notification::TurnStarted { turn, .. } if is_own => match &mut self.turn {
                Turn::Clearing { started } => *started = Some(turn.id.clone()),
                Turn::Running { id, .. } if *id == turn.id => {}
                Turn::Running { .. } | Turn::Starting { .. } | Turn::None => {
                    self.turn_named(turn.id.clone(), out);
                }
            },
            Notification::TurnCompleted { turn, .. } if is_own => {
                if let Turn::Clearing { started } = &mut self.turn {
                    *started = None;
                    return;
                }
                self.turn = Turn::None;
                self.settle_steered(turn);
                self.send_held(out);
            }
            Notification::TurnStarted { thread, turn } => {
                let running = SubagentTurn::Running(turn.id.clone());
                let before = self.subagents.insert(thread.clone(), running);
                if before == Some(SubagentTurn::Awaited { interrupt: true }) {
                    self.interrupt_in(thread.clone(), turn.id.clone(), Purpose::Quiet, out);
                }
            }
            Notification::TurnCompleted { thread, .. } => {
                self.subagents.insert(thread.clone(), SubagentTurn::Ended);
            }
            Notification::ItemCompleted(event) => {
                if let ThreadItem::UserMessage(message) = &event.item
                    && is_own
                {
                    self.steered
                        .retain(|steered| message.tag.as_ref() != Some(&steered.tag));
                }
                for thread in spawned(event) {
                    self.subagents
                        .entry(thread.clone())
                        .or_insert(SubagentTurn::Awaited { interrupt: false });
                }
            }
            _ => {}
        }
    }

    /// Stops what still starts in a thread the agent left.
    fn note_left(&mut self, notification: &Notification, out: &mut Vec<Outgoing>) {
        match notification {
            Notification::TurnStarted { thread, turn } => {
                self.interrupt_in(thread.clone(), turn.id.clone(), Purpose::Quiet, out);
            }
            Notification::ItemCompleted(event) => {
                for thread in spawned(event) {
                    self.leave(thread.clone(), None, out);
                }
            }
            _ => {}
        }
    }

    /// Stops the turn of a thread, and has Codex unload the thread with the MCP servers it runs.
    fn leave(&mut self, thread: ThreadId, turn: Option<TurnId>, out: &mut Vec<Outgoing>) {
        if let Some(turn) = turn {
            self.interrupt_in(thread.clone(), turn, Purpose::Quiet, out);
        }
        let unsubscribe = ClientRequest::ThreadUnsubscribe(ThreadRef {
            thread_id: thread.clone(),
        });
        self.ask(unsubscribe, Purpose::Quiet, out);
        self.left.insert(thread);
    }

    /// A turn that completes read every prompt it took. Codex drops those that a stopped or a
    /// failed one did not read.
    fn settle_steered(&mut self, turn: &CodexTurn) {
        let (unread, others): (Vec<Steered>, Vec<Steered>) = std::mem::take(&mut self.steered)
            .into_iter()
            .partition(|steered| steered.taken && steered.turn == turn.id);
        self.steered = others;
        if turn.status != OpenWord::Known(TurnStatus::Completed) {
            self.returned
                .extend(unread.into_iter().map(|steered| steered.input));
        }
    }

    fn turn_named(&mut self, id: TurnId, out: &mut Vec<Outgoing>) {
        let interrupt = self.turn == Turn::Starting { interrupt: true };
        self.turn = Turn::Running {
            id: id.clone(),
            refuses_prompts: false,
        };
        if interrupt {
            self.interrupt(id, Purpose::Quiet, out);
        }
        self.send_held(out);
    }

    fn answered(&mut self, answer: Answer, out: &mut Vec<Outgoing>) -> Received {
        let result = answer.result.map_err(|error| error.message);
        let number = match answer.id {
            CodexRequestId::Number(number) => number,
            CodexRequestId::Text(id) if id == SKILLS_ID => return self.skills_listed(result, out),
            CodexRequestId::Text(_) => return Received::Ignored,
        };
        let Some(purpose) = self.purposes.remove(&number) else {
            return Received::Ignored;
        };
        match purpose {
            Purpose::Initialize => match result.and_then(read::<InitializeAnswer>) {
                Ok(started) => {
                    self.open_thread(&started, out);
                    Received::Ignored
                }
                Err(error) => self.open_failed(error),
            },
            Purpose::OpenThread => match result.and_then(read::<ThreadAnswer>) {
                Ok(opened) if self.opening.shows_past => {
                    self.past_deadline = Some(Instant::now() + PAST_TIME);
                    let listing = PastListing {
                        opened,
                        turns: PastTurns::default(),
                        cursor: None,
                        turns_per_page: TURNS_PER_PAGE,
                    };
                    self.ask_turns(listing, out);
                    Received::Ignored
                }
                Ok(opened) => self.opened(opened, None, None, out),
                Err(error) => self.open_failed(error),
            },
            Purpose::ReadPast(listing) => self.turns_read(*listing, result, out),
            Purpose::StartTurn { prompt, settings } => match result.and_then(read::<TurnAnswer>) {
                Ok(answer) => {
                    // The turn may have its name from `turn/started`, or have ended already.
                    if matches!(self.turn, Turn::Starting { .. }) {
                        self.turn_named(answer.turn.id, out);
                    }
                    Received::Ignored
                }
                Err(error) => {
                    self.next = std::mem::take(&mut self.next).or(settings);
                    self.turn_refused(error, Some(prompt), out)
                }
            },
            Purpose::Compact => match result {
                Ok(_) => Received::Ignored,
                Err(error) => self.turn_refused(error, None, out),
            },
            Purpose::Steer(tag) => {
                self.steer_answered(&tag, result.and_then(read::<SteerAnswer>), out);
                Received::Ignored
            }
            Purpose::TellSubagent(text) => match result {
                Ok(_) => Received::Ignored,
                Err(error) => {
                    tracing::debug!(error, "a subagent's turn took no text");
                    Received::Message(CodexMessage::SubagentMissed { text }.into())
                }
            },
            Purpose::Clear(settings) => match result.and_then(read::<ThreadAnswer>) {
                Ok(answer) => self.cleared(answer, out),
                Err(error) => self.clear_refused(&error, settings, out),
            },
            Purpose::Interrupt(turn) => Received::Answer {
                id: request_id(number),
                result: result.or_else(|error| self.stop_refused(&turn, error)),
            },
            Purpose::StopSubagent => Received::Answer {
                id: request_id(number),
                result: result.or_else(|error| {
                    if error.contains(NO_ACTIVE_TURN) {
                        Ok(Value::Null)
                    } else {
                        Err(error)
                    }
                }),
            },
            Purpose::McpServers(listing) => self.mcp_servers_read(number, listing, result, out),
            Purpose::ReloadMcpServers => {
                self.awaits_mcp = result.is_ok();
                Received::Answer {
                    id: request_id(number),
                    result,
                }
            }
            Purpose::ReloadSkills => {
                if let Ok(list) = result.clone().and_then(read::<SkillList>) {
                    self.skills.set(&list);
                }
                Received::Answer {
                    id: request_id(number),
                    result,
                }
            }
            Purpose::Quiet => {
                if let Err(error) = result {
                    tracing::debug!(error, "codex refused a request");
                }
                Received::Ignored
            }
        }
    }

    fn ask_mcp_servers(
        &mut self,
        listing: McpListing,
        cursor: Option<String>,
        out: &mut Vec<Outgoing>,
    ) -> i64 {
        let params = McpServerListParams::new(listing.thread.clone(), cursor);
        let request = ClientRequest::McpServerList(params);
        self.ask(request, Purpose::McpServers(listing), out)
    }

    /// Codex answered the request `number` with a page: asks for the next one, or answers the hub
    /// with them all.
    fn mcp_servers_read(
        &mut self,
        number: i64,
        mut listing: McpListing,
        page: Result<Value, String>,
        out: &mut Vec<Outgoing>,
    ) -> Received {
        let first = *listing.first.get_or_insert(number);
        let result = match page {
            Ok(page) => {
                let next = next_cursor(&page);
                listing.pages.push(page);
                if next.is_some() && listing.pages.len() < MAX_MCP_PAGES {
                    self.ask_mcp_servers(listing, next, out);
                    return Received::Ignored;
                }
                Ok(Value::Array(listing.pages))
            }
            Err(error) => Err(error),
        };
        self.awaits_mcp = false;
        Received::Answer {
            id: request_id(first),
            result,
        }
    }

    /// Opens the thread, once Codex answered the handshake.
    fn open_thread(&mut self, started: &InitializeAnswer, out: &mut Vec<Outgoing>) {
        self.phase = Phase::Opening {
            version: version(&started.user_agent),
        };
        out.push(outgoing(&ClientMessage::initialized()));
        let options = self.opening.options.clone();
        let request = match self.opening.thread.clone() {
            Some(thread) => ClientRequest::ThreadResume(ThreadResume::new(thread, options)),
            None => ClientRequest::ThreadStart(ThreadStart::new(options)),
        };
        self.ask(request, Purpose::OpenThread, out);
        self.ask_skills(out);
    }

    fn ask_turns(&mut self, listing: PastListing, out: &mut Vec<Outgoing>) {
        let thread = listing.opened.thread.id.clone();
        let params = TurnListParams::new(thread, listing.cursor.clone(), listing.turns_per_page);
        let request = ClientRequest::TurnList(params);
        self.ask(request, Purpose::ReadPast(Box::new(listing)), out);
    }

    /// Codex answered with a page of turns: asks for the next one, or goes on with the opening.
    /// A page that does not come may be too long for a line: the turns then come one by one.
    fn turns_read(
        &mut self,
        mut listing: PastListing,
        page: Result<Value, String>,
        out: &mut Vec<Outgoing>,
    ) -> Received {
        match page {
            Ok(page) => {
                listing.cursor = listing.turns.add(page);
                if listing.cursor.is_none() {
                    return self.past_ended(listing, None, out);
                }
            }
            Err(_) if listing.turns_per_page > 1 => listing.turns_per_page = 1,
            Err(error) => return self.past_ended(listing, Some(&error), out),
        }
        self.ask_turns(listing, out);
        Received::Ignored
    }

    /// Goes on with the opening. `error` says why the older turns do not come: the agent works
    /// without its past too.
    fn past_ended(
        &mut self,
        listing: PastListing,
        error: Option<&str>,
        out: &mut Vec<Outgoing>,
    ) -> Received {
        self.past_deadline = None;
        let PastListing {
            opened, mut turns, ..
        } = listing;
        let notice = match error {
            Some(error) if turns.is_empty() => Some(format!("{PAST_NOT_READ}: {error}")),
            Some(error) => {
                tracing::warn!(error, "codex did not give the older turns of a thread");
                turns.cut();
                None
            }
            None => None,
        };
        self.opened(opened, Some(turns), notice, out)
    }

    /// Lists the skills, or does so again once the list on its way is there.
    fn ask_skills(&mut self, out: &mut Vec<Outgoing>) {
        if self.skills.wants_list() {
            self.send_skills_request(out);
        }
    }

    fn send_skills_request(&mut self, out: &mut Vec<Outgoing>) {
        self.skills_deadline = Some(Instant::now() + SKILLS_TIME);
        let id = CodexRequestId::Text(SKILLS_ID.to_owned());
        out.push(outgoing(&ClientMessage::request(
            id,
            self.skill_list(SkillsFrom::Memory),
        )));
    }

    fn skill_list(&self, from: SkillsFrom) -> ClientRequest {
        ClientRequest::SkillList(SkillListParams {
            folders: self.opening.options.cwd.iter().cloned().collect(),
            force_reload: from == SkillsFrom::Files,
        })
    }

    fn skills_listed(
        &mut self,
        result: Result<Value, String>,
        out: &mut Vec<Outgoing>,
    ) -> Received {
        self.skills_deadline = None;
        if self.skills.list_ended() {
            self.send_skills_request(out);
        }
        let list = match result.and_then(read::<SkillList>) {
            Ok(list) => list,
            Err(error) => {
                tracing::debug!(error, "codex listed no skills");
                if self.skills.are_known() {
                    return Received::Ignored;
                }
                // The commands of the daemon's own are there all the same.
                SkillList {
                    folders: Vec::new(),
                }
            }
        };
        self.skills.set(&list);
        self.send_held(out);
        Received::Message(CodexMessage::Skills(list).into())
    }

    /// A subagent is its thread, whose turn stops. One whose turn ended has nothing to stop.
    fn stop_subagent(&mut self, task: &BackgroundTaskId, out: &mut Vec<Outgoing>) -> Requested {
        let thread = ThreadId::new(task.as_str().to_owned());
        match self.subagents.get_mut(&thread) {
            Some(SubagentTurn::Running(turn)) => {
                let turn = turn.clone();
                let number = self.interrupt_in(thread, turn, Purpose::StopSubagent, out);
                Requested::Waits(request_id(number))
            }
            Some(SubagentTurn::Awaited { interrupt }) => {
                *interrupt = true;
                Requested::Answered(Ok(Value::Null))
            }
            Some(SubagentTurn::Ended) => Requested::Answered(Ok(Value::Null)),
            None => Requested::Answered(Err(NO_SUCH_SUBAGENT.to_owned())),
        }
    }

    /// A refused stop is done all the same when `turn` ended by itself.
    fn stop_refused(&self, turn: &TurnId, error: String) -> Result<Value, String> {
        let runs = matches!(&self.turn, Turn::Running { id, .. } if id == turn);
        if runs && !error.contains(NO_ACTIVE_TURN) {
            Err(error)
        } else {
            Ok(Value::Null)
        }
    }

    fn steer_answered(
        &mut self,
        tag: &PromptTag,
        result: Result<SteerAnswer, String>,
        out: &mut Vec<Outgoing>,
    ) {
        // The turn read it already.
        let Some(index) = self.steered.iter().position(|steered| steered.tag == *tag) else {
            return;
        };
        let running = match &mut self.turn {
            Turn::Running {
                id,
                refuses_prompts,
            } if self
                .steered
                .get(index)
                .is_some_and(|steered| steered.turn == *id) =>
            {
                Some(refuses_prompts)
            }
            Turn::Running { .. } | Turn::Starting { .. } | Turn::Clearing { .. } | Turn::None => {
                None
            }
        };
        match (result, running) {
            (Ok(_), Some(_)) => {
                if let Some(steered) = self.steered.get_mut(index) {
                    steered.taken = true;
                }
                return;
            }
            // The turn ended before Codex answered, and did not read it.
            (Ok(_), None) => {}
            (Err(error), running) => {
                tracing::debug!(error, "codex took no prompt during the turn");
                if let Some(refuses_prompts) = running {
                    *refuses_prompts = true;
                }
            }
        }
        let steered = self.steered.remove(index);
        self.returned.push_back(steered.input);
        self.send_held(out);
    }

    fn turn_refused(
        &mut self,
        error: String,
        prompt: Option<String>,
        out: &mut Vec<Outgoing>,
    ) -> Received {
        self.turn = Turn::None;
        self.unread_start = None;
        self.send_held(out);
        Received::Message(CodexMessage::TurnRefused { error, prompt }.into())
    }

    fn opened(
        &mut self,
        answer: ThreadAnswer,
        past: Option<PastTurns>,
        notice: Option<String>,
        out: &mut Vec<Outgoing>,
    ) -> Received {
        let version = match &mut self.phase {
            Phase::Opening { version } => version.take(),
            Phase::Open(_) | Phase::Failed => None,
        };
        let (thread, model) = self.take_thread(answer, out);
        // The hub asks for it once the thread is open.
        self.awaits_mcp = true;
        self.send_early(out);
        self.send_held(out);
        let opened = Opened {
            thread,
            model,
            mode: self.opening.mode,
            effort: self.effort.clone(),
            version,
            past,
            notice,
        };
        Received::Answer {
            id: RequestId::new(OPEN_ID.to_owned()),
            result: serde_json::to_value(opened).map_err(|error| error.to_string()),
        }
    }

    /// Talks in the thread of `answer` from now on. Returns it, with the model it runs on.
    fn take_thread(&mut self, answer: ThreadAnswer, out: &mut Vec<Outgoing>) -> (ThreadId, String) {
        let ThreadAnswer {
            thread,
            model,
            reasoning_effort,
        } = answer;
        self.phase = Phase::Open(thread.id.clone());
        self.thread_name = thread.name;
        // A model chosen meanwhile has a default effort of its own.
        let chosen = self.next.model.clone();
        let default_effort = reasoning_effort.filter(|_| chosen.is_none());
        let effort = self.next.effort.clone().or(default_effort);
        self.effort = effort.map(|effort| effort.as_str().to_owned());
        let model = chosen.unwrap_or(model);
        self.model = Some(model.clone());
        self.name_thread(out);
        (thread.id, model)
    }

    /// Opens the thread that takes this one's place, with the settings in force.
    fn clear(&mut self, out: &mut Vec<Outgoing>) {
        let mut options = self.opening.options.clone();
        options.model.clone_from(&self.model);
        if let Some(permissions) = Permissions::of(self.opening.mode) {
            permissions.set_in(&mut options);
        }
        self.turn = Turn::Clearing { started: None };
        let settings = std::mem::take(&mut self.next);
        let request = ClientRequest::ThreadStart(ThreadStart::after_clear(options));
        self.ask(request, Purpose::Clear(settings), out);
    }

    fn cleared(&mut self, answer: ThreadAnswer, out: &mut Vec<Outgoing>) -> Received {
        let started = self.clearing_ended();
        for (thread, turn) in std::mem::take(&mut self.subagents) {
            let running = match turn {
                SubagentTurn::Running(turn) => Some(turn),
                SubagentTurn::Awaited { .. } | SubagentTurn::Ended => None,
            };
            self.leave(thread, running, out);
        }
        if let Phase::Open(thread) = &self.phase {
            self.leave(thread.clone(), started, out);
        }
        // No request that opens a thread takes an effort.
        let effort = self.opening.effort.map(reasoning_effort);
        self.next.effort = self.next.effort.take().or(effort);
        let (thread, model) = self.take_thread(answer, out);
        // The new thread starts servers of its own.
        self.awaits_mcp = false;
        self.send_held(out);
        Received::Message(CodexMessage::Cleared { thread, model }.into())
    }

    /// The agent stays in its thread.
    fn clear_refused(
        &mut self,
        error: &str,
        settings: NextTurn,
        out: &mut Vec<Outgoing>,
    ) -> Received {
        self.next = std::mem::take(&mut self.next).or(settings);
        if let Some(id) = self.clearing_ended() {
            // A stop meanwhile was for it.
            self.turn = self.starting_turn();
            self.turn_named(id, out);
        }
        self.name_thread(out);
        self.send_held(out);
        let refused = CodexMessage::TurnRefused {
            error: format!("{NOT_CLEARED}: {error}"),
            prompt: None,
        };
        Received::Message(refused.into())
    }

    /// Returns the turn that started in the old thread meanwhile.
    fn clearing_ended(&mut self) -> Option<TurnId> {
        match std::mem::replace(&mut self.turn, Turn::None) {
            Turn::Clearing { started } => started,
            Turn::Running { .. } | Turn::Starting { .. } | Turn::None => None,
        }
    }

    /// Gives the thread the agent's name, unless it has it or another one takes its place.
    fn name_thread(&mut self, out: &mut Vec<Outgoing>) {
        let Phase::Open(thread) = &self.phase else {
            return;
        };
        let Some(name) = self.opening.name.clone() else {
            return;
        };
        if self.thread_name.as_ref() == Some(&name) || matches!(self.turn, Turn::Clearing { .. }) {
            return;
        }
        self.thread_name = Some(name.clone());
        let name = ThreadName {
            thread_id: thread.clone(),
            name,
        };
        self.ask(ClientRequest::ThreadName(name), Purpose::Quiet, out);
    }

    fn open_failed(&mut self, error: String) -> Received {
        self.phase = Phase::Failed;
        self.held.clear();
        Received::Answer {
            id: RequestId::new(OPEN_ID.to_owned()),
            result: Err(format!("{NOT_OPEN}: {error}")),
        }
    }

    /// Sends the lines held back, up to the first one Codex cannot take yet.
    fn send_held(&mut self, out: &mut Vec<Outgoing>) {
        while let Phase::Open(thread) = &self.phase {
            let thread = thread.clone();
            let next_is_prompt = !self.returned.is_empty()
                || matches!(self.held.front(), Some(CodexLine::Prompt(_)));
            if next_is_prompt && !self.takes_prompts() {
                return;
            }
            if self.returned.is_empty()
                && let Some(CodexLine::Prompt(prompt)) = self.held.front()
                && self.skills.may_come_for(prompt)
            {
                return;
            }
            let next_needs_rest = self.returned.is_empty()
                && matches!(
                    self.held.front(),
                    Some(CodexLine::Compact | CodexLine::Clear)
                );
            // A prompt whose steering has no answer yet may come back, and goes before.
            if next_needs_rest && (self.turn != Turn::None || !self.steered.is_empty()) {
                return;
            }
            if let Some(prompt) = self.returned.pop_front() {
                self.send_prompt(thread, prompt, out);
                continue;
            }
            match self.held.pop_front() {
                Some(CodexLine::Prompt(prompt)) => {
                    let prompt = self.skills.named_in(prompt);
                    self.send_prompt(thread, prompt, out);
                }
                Some(CodexLine::Compact) => {
                    self.turn = self.starting_turn();
                    let request = ClientRequest::ThreadCompact(ThreadRef { thread_id: thread });
                    self.ask(request, Purpose::Compact, out);
                }
                Some(CodexLine::Clear) => self.clear(out),
                Some(CodexLine::Rename(name)) => {
                    self.opening.name = Some(name);
                    self.name_thread(out);
                }
                Some(CodexLine::Effort(effort)) => {
                    self.opening.effort = Some(effort);
                    self.next.effort = Some(reasoning_effort(effort));
                    self.effort = Some(effort_word(effort).to_owned());
                }
                Some(CodexLine::Answer(message)) => out.push(outgoing(&message)),
                Some(CodexLine::ToSubagent { thread, turn, text }) => {
                    self.tell_subagent(thread, turn, text, out);
                }
                None => return,
            }
        }
    }

    fn starting_turn(&mut self) -> Turn {
        Turn::Starting {
            interrupt: std::mem::take(&mut self.stops_first_turn),
        }
    }

    fn takes_prompts(&self) -> bool {
        match &self.turn {
            Turn::None => true,
            Turn::Starting { .. } | Turn::Clearing { .. } => false,
            Turn::Running {
                refuses_prompts, ..
            } => !refuses_prompts,
        }
    }

    fn send_prompt(&mut self, thread: ThreadId, input: Vec<UserInput>, out: &mut Vec<Outgoing>) {
        let tag = self.next_tag();
        if let Turn::Running { id, .. } = &self.turn {
            let steer = TurnSteer {
                thread_id: thread,
                expected_turn_id: id.clone(),
                input: input.clone(),
                tag: tag.clone(),
            };
            self.steered.push(Steered {
                tag: tag.clone(),
                turn: id.clone(),
                input,
                taken: false,
            });
            self.ask(ClientRequest::TurnSteer(steer), Purpose::Steer(tag), out);
            return;
        }
        let prompt = input_text(&input);
        let settings = std::mem::take(&mut self.next);
        let NextTurn {
            model,
            effort,
            permissions,
        } = settings.clone();
        self.unread_start = Some((tag.clone(), prompt.clone()));
        let start = TurnStart {
            thread_id: thread,
            input,
            tag,
            model,
            effort,
            approval_policy: permissions.map(|permissions| permissions.approval_policy),
            approvals_reviewer: permissions.map(|permissions| permissions.approvals_reviewer),
            sandbox_policy: permissions.map(|permissions| permissions.sandbox.into()),
        };
        self.turn = self.starting_turn();
        self.ask(
            ClientRequest::TurnStart(start),
            Purpose::StartTurn { prompt, settings },
            out,
        );
    }

    fn tell_subagent(
        &mut self,
        thread: ThreadId,
        turn: TurnId,
        text: String,
        out: &mut Vec<Outgoing>,
    ) {
        let tag = self.next_tag();
        let steer = TurnSteer {
            thread_id: thread,
            expected_turn_id: turn,
            input: vec![UserInput::Text { text: text.clone() }],
            tag,
        };
        self.ask(
            ClientRequest::TurnSteer(steer),
            Purpose::TellSubagent(text),
            out,
        );
    }

    fn next_tag(&mut self) -> PromptTag {
        self.prompts = self.prompts.saturating_add(1);
        PromptTag::new(format!("prompt-{}", self.prompts))
    }

    /// Stops the turn, and returns the id of the request. `None` without a thread.
    fn interrupt(
        &mut self,
        turn: TurnId,
        purpose: Purpose,
        out: &mut Vec<Outgoing>,
    ) -> Option<RequestId> {
        let Phase::Open(thread) = &self.phase else {
            return None;
        };
        let number = self.interrupt_in(thread.clone(), turn, purpose, out);
        Some(request_id(number))
    }

    fn interrupt_in(
        &mut self,
        thread: ThreadId,
        turn: TurnId,
        purpose: Purpose,
        out: &mut Vec<Outgoing>,
    ) -> i64 {
        let request = ClientRequest::TurnInterrupt(TurnInterrupt {
            thread_id: thread,
            turn_id: turn,
        });
        self.ask(request, purpose, out)
    }

    fn ask(&mut self, request: ClientRequest, purpose: Purpose, out: &mut Vec<Outgoing>) -> i64 {
        let number = self.next_request();
        self.ask_as(number, request, purpose, out);
        number
    }

    fn ask_as(
        &mut self,
        number: i64,
        request: ClientRequest,
        purpose: Purpose,
        out: &mut Vec<Outgoing>,
    ) {
        let id = CodexRequestId::Number(number);
        out.push(outgoing(&ClientMessage::request(id, request)));
        self.purposes.insert(number, purpose);
    }

    fn next_request(&mut self) -> i64 {
        self.requests = self.requests.saturating_add(1);
        self.requests
    }
}

/// The first request to a process.
pub(crate) fn initialize() -> InitializeParams {
    InitializeParams::new(ClientInfo {
        name: CLIENT_NAME.to_owned(),
        version: cockpit_protocol::RELEASE_VERSION.to_owned(),
    })
}

/// What to do with a request of Codex's: most go to the reader. The tools of the daemon's own MCP
/// server only read what the user shares with the agent, so they run without a question.
fn asked(id: CodexRequestId, request: ServerRequest, out: &mut Vec<Outgoing>) -> Received {
    match request {
        ServerRequest::Unknown { method, .. } => {
            out.push(refusal(id, RpcError::METHOD_NOT_FOUND, UNHANDLED_REQUEST));
            Received::Refused { what: method }
        }
        ServerRequest::Questions(asked)
            if asked.questions.iter().any(|question| question.is_secret) =>
        {
            out.push(refusal(id, RpcError::INVALID_REQUEST, NO_SECRETS));
            let thread = asked.thread_id;
            Received::Message(CodexMessage::SecretRefused { thread }.into())
        }
        ServerRequest::Elicitation(asked) if asked.tool.is_none() => {
            let decision = ApprovalDecision::Decline;
            out.push(outgoing(&ClientMessage::tool_approval(id, decision)));
            Received::Refused {
                what: format!("a question of the MCP server {}", asked.server_name),
            }
        }
        ServerRequest::Elicitation(asked) if asked.server_name == MCP_SERVER_NAME => {
            let decision = ApprovalDecision::Accept;
            out.push(outgoing(&ClientMessage::tool_approval(id, decision)));
            Received::Ignored
        }
        request => Received::Message(CodexMessage::Request { id, request }.into()),
    }
}

/// The threads of the subagents an item started.
fn spawned(event: &ItemEvent) -> &[ThreadId] {
    match &event.item {
        ThreadItem::CollabAgentToolCall(call)
            if call.tool == OpenWord::Known(CollabTool::SpawnAgent) =>
        {
            &call.receiver_thread_ids
        }
        _ => &[],
    }
}

/// The request that a line answers, from how the line starts.
fn answered_id(start: &str) -> Option<CodexRequestId> {
    let (id, rest) = start.strip_prefix(r#"{"id":"#)?.split_once(',')?;
    let is_answer = rest.starts_with(r#""result":"#);
    serde_json::from_str(id).ok().filter(|_| is_answer)
}

/// The version in `yetack/0.171.0 (Linux; x86_64)`, which names the client before it.
fn version(user_agent: &str) -> Option<String> {
    let (_, rest) = user_agent.split_once('/')?;
    rest.split_whitespace().next().map(str::to_owned)
}

fn read<T>(answer: Value) -> Result<T, String>
where
    T: TryFrom<Value, Error = ParseError>,
{
    T::try_from(answer).map_err(|error| error.to_string())
}

/// The cursor of the page after `page`, in any list of Codex.
pub(super) fn next_cursor(page: &Value) -> Option<String> {
    let next = page.get("nextCursor").and_then(Value::as_str);
    next.map(str::to_owned)
}

fn refusal(id: CodexRequestId, code: i64, message: &str) -> Outgoing {
    let error = RpcError {
        code,
        message: message.to_owned(),
    };
    outgoing(&ClientMessage::refusal(id, error))
}

fn outgoing(message: &ClientMessage) -> Outgoing {
    Outgoing::whole(message.to_line().map_err(|error| error.to_string()))
}

fn request_id(number: i64) -> RequestId {
    RequestId::new(number.to_string())
}

#[cfg(test)]
mod tests {
    use cockpit_protocol::{Effort, ItemBody, PermissionMode, Prompt, Timestamp, WaitingState};
    use codex_protocol::ThreadOptions;

    use super::*;
    use crate::harness::Message;
    use crate::harness::codex::{DEFAULT_MODE, Reader, prompt_line};
    use crate::transcript::AgentView;

    /// A wire, and what it wrote since the last look.
    struct Talk {
        wire: Wire,
        out: Vec<Outgoing>,
    }

    impl Talk {
        fn new(thread: Option<&str>) -> Self {
            Self {
                wire: Wire::new(Opening {
                    thread: thread.map(|thread| ThreadId::new(thread.to_owned())),
                    options: ThreadOptions::default(),
                    mode: DEFAULT_MODE,
                    effort: None,
                    name: None,
                    shows_past: false,
                }),
                out: Vec::new(),
            }
        }

        /// With its thread open, as `thread-1`.
        fn open() -> Self {
            let mut talk = Self::new(None);
            talk.opens(&thread_answer());
            talk.written();
            talk
        }

        /// Opens its thread, which `thread` answers.
        fn opens(&mut self, thread: &Value) {
            assert!(matches!(
                self.request(HarnessRequest::Open),
                Requested::Waits(_)
            ));
            self.answer(1, &initialize_answer());
            self.answer(2, thread);
        }

        fn request(&mut self, request: HarnessRequest) -> Requested {
            self.wire.request(request, &mut self.out)
        }

        fn prompt(&mut self, text: &str) {
            let prompt = Prompt {
                text: text.to_owned(),
                images: Vec::new(),
            };
            self.wire
                .write(prompt_line(&prompt).unwrap(), &mut self.out);
        }

        fn receive(&mut self, line: &Value) -> Received {
            self.wire.receive(&line.to_string(), &mut self.out)
        }

        fn answer(&mut self, id: i64, result: &Value) -> Received {
            self.receive(&json!({"id": id, "result": result}))
        }

        fn refuse(&mut self, id: i64) -> Received {
            self.receive(&json!({"id": id, "error": {"code": -32600, "message": "no"}}))
        }

        fn turn(&mut self, method: &str, turn: &str) {
            self.turn_in("thread-1", method, turn);
        }

        fn turn_in(&mut self, thread: &str, method: &str, turn: &str) -> Received {
            self.receive(&json!({"method": method, "params": {"threadId": thread,
                "turn": {"id": turn, "status": "completed"}}}))
        }

        /// The agent starts a subagent, in the thread `thread`.
        fn spawns(&mut self, thread: &str) {
            self.receive(&json!({"method": "item/completed", "params": {
                "threadId": "thread-1", "turnId": "turn-1", "completedAtMs": 0,
                "item": {"type": "collabAgentToolCall", "id": "spawn", "tool": "spawnAgent",
                    "status": "completed", "receiverThreadIds": [thread]}}}));
        }

        /// The method and the text of each message written, and its other telling parts.
        fn written(&mut self) -> Vec<String> {
            self.out
                .drain(..)
                .map(|line| {
                    let value: Value = serde_json::from_str(&line.text.unwrap()).unwrap();
                    let part = |pointer: &str| value.pointer(pointer).and_then(Value::as_str);
                    [
                        part("/method"),
                        part("/params/threadId"),
                        part("/params/expectedTurnId"),
                        part("/params/turnId"),
                        part("/params/input/0/text"),
                        part("/params/model"),
                        part("/params/effort"),
                        part("/params/approvalPolicy"),
                        part("/params/sessionStartSource"),
                        part("/params/name"),
                        part("/result/action"),
                        part("/error/message"),
                    ]
                    .into_iter()
                    .flatten()
                    .collect::<Vec<&str>>()
                    .join(" ")
                })
                .collect()
        }
    }

    fn initialize_answer() -> Value {
        json!({"userAgent": "yetack/0.171.0 (Linux)", "codexHome": "/h"})
    }

    fn thread_answer() -> Value {
        json!({"thread": {"id": "thread-1"}, "model": "gpt-example", "reasoningEffort": "medium"})
    }

    fn started(turn: &str) -> Value {
        json!({"turn": {"id": turn, "status": "inProgress"}})
    }

    #[test]
    fn it_opens_a_thread_and_then_sends_what_waited() {
        let mut talk = Talk::new(None);
        let Requested::Waits(open) = talk.request(HarnessRequest::Open) else {
            panic!("the opening waits");
        };
        talk.prompt("first");
        assert_eq!(talk.written(), ["initialize"]);

        talk.answer(1, &initialize_answer());
        assert_eq!(
            talk.written(),
            ["initialized", "thread/start", "skills/list"]
        );
        let Received::Answer { id, result } = talk.answer(2, &thread_answer()) else {
            panic!("the thread's answer ends the opening");
        };

        assert_eq!(id, open);
        let opened: Opened = serde_json::from_value(result.unwrap()).unwrap();
        assert_eq!(opened.thread.as_str(), "thread-1");
        assert_eq!(opened.model, "gpt-example");
        assert_eq!(opened.mode, PermissionMode::Auto);
        assert_eq!(opened.effort.as_deref(), Some("medium"));
        assert_eq!(opened.version.as_deref(), Some("0.171.0"));
        assert_eq!(talk.written(), ["turn/start thread-1 first"]);
    }

    #[test]
    fn it_resumes_a_thread_and_says_why_it_cannot() {
        let mut talk = Talk::new(Some("thread-9"));
        talk.request(HarnessRequest::Open);
        talk.prompt("never sent");
        talk.answer(1, &initialize_answer());
        assert_eq!(
            talk.written(),
            [
                "initialize",
                "initialized",
                "thread/resume thread-9",
                "skills/list"
            ]
        );

        let Received::Answer { result, .. } = talk.refuse(2) else {
            panic!("the refusal ends the opening");
        };

        assert_eq!(
            result.unwrap_err(),
            "Codex did not open the conversation: no"
        );
        assert!(talk.written().is_empty());
    }

    #[test]
    fn a_prompt_starts_a_turn_or_joins_the_one_that_runs() {
        let mut talk = Talk::open();
        talk.prompt("one");
        // Its turn has no name yet, so the next one cannot say which turn it is for.
        talk.prompt("two");
        assert_eq!(talk.written(), ["turn/start thread-1 one"]);

        talk.answer(3, &started("turn-1"));
        assert_eq!(talk.written(), ["turn/steer thread-1 turn-1 two"]);
        talk.answer(4, &json!({"turnId": "turn-1"}));
        talk.turn("turn/completed", "turn-1");
        talk.prompt("three");

        assert_eq!(talk.written(), ["turn/start thread-1 three"]);
    }

    /// The turn ended while the prompt was on its way.
    #[test]
    fn a_prompt_too_late_for_its_turn_starts_the_next_one() {
        let mut talk = Talk::open();
        talk.prompt("one");
        talk.answer(3, &started("turn-1"));
        talk.prompt("late");
        talk.prompt("later");
        talk.written();

        talk.turn("turn/completed", "turn-1");
        talk.refuse(4);
        assert_eq!(talk.written(), ["turn/start thread-1 late"]);
        talk.refuse(5);
        talk.answer(6, &started("turn-2"));

        assert_eq!(talk.written(), ["turn/steer thread-1 turn-2 later"]);
    }

    /// Codex drops what a stopped turn has not read, though it took it.
    #[test]
    fn a_prompt_a_stopped_turn_left_unread_starts_the_next_one() {
        let mut talk = Talk::open();
        talk.prompt("one");
        talk.answer(3, &started("turn-1"));
        for text in ["read", "unread", "late"] {
            talk.prompt(text);
        }
        talk.answer(4, &json!({"turnId": "turn-1"}));
        talk.answer(5, &json!({"turnId": "turn-1"}));
        talk.receive(&json!({"method": "item/completed", "params": {
            "threadId": "thread-1", "turnId": "turn-1", "completedAtMs": 0,
            "item": {"type": "userMessage", "id": "item-1", "clientId": "prompt-2",
                "content": [{"type": "text", "text": "read"}]}}}));
        talk.written();

        talk.receive(
            &json!({"method": "turn/completed", "params": {"threadId": "thread-1",
            "turn": {"id": "turn-1", "status": "interrupted"}}}),
        );
        assert_eq!(talk.written(), ["turn/start thread-1 unread"]);
        // Its answer comes after the turn it was for.
        talk.answer(6, &json!({"turnId": "turn-1"}));
        talk.answer(7, &started("turn-2"));

        assert_eq!(talk.written(), ["turn/steer thread-1 turn-2 late"]);
    }

    /// Codex reads the prompt of a turn once its MCP servers run. A stop before then drops it.
    #[test]
    fn a_prompt_a_stop_kept_from_its_turn_waits_no_more() {
        let now = Timestamp::from_unix_millis(1000);
        let prompt = Prompt {
            text: "Go on".to_owned(),
            images: Vec::new(),
        };
        let read = json!({"method": "item/completed", "params": {
            "threadId": "thread-1", "turnId": "turn-1", "completedAtMs": 0,
            "item": {"type": "userMessage", "id": "item-1", "clientId": "prompt-1",
                "content": [{"type": "text", "text": "Go on"}]}}});
        let interrupted = json!({"method": "turn/completed", "params": {"threadId": "thread-1",
            "turn": {"id": "turn-1", "status": "interrupted"}}});
        let ends_with = |reads: bool| {
            let mut talk = Talk::open();
            let mut reader = Reader::default();
            let mut view = AgentView::new_for_session_file("/srv/shop".into());
            let opened = json!({"thread": "thread-1", "model": "gpt-example", "mode": "auto",
                "effort": null, "version": null});
            reader.read_opened(&mut view, &opened).unwrap();
            let mut hear = |talk: &mut Talk, view: &mut AgentView, line: &Value| {
                if let Received::Message(Message::Codex(message)) = talk.receive(line) {
                    reader.apply(view, *message, now);
                }
            };
            view.add_waiting_prompt(&prompt, WaitingState::Sent, now);
            talk.prompt("Go on");
            hear(
                &mut talk,
                &mut view,
                &json!({"id": 3, "result": started("turn-1")}),
            );
            if reads {
                hear(&mut talk, &mut view, &read);
            }
            hear(&mut talk, &mut view, &interrupted);
            let unsent = view.items().iter().any(|item| {
                matches!(&item.body, ItemBody::Notice { detail: Some(text), .. } if text == "Go on")
            });
            (view.is_busy(), unsent)
        };

        assert_eq!(ends_with(false), (false, true));
        assert_eq!(ends_with(true), (false, false));
    }

    /// Such as a compaction, whose turn Codex names by itself.
    #[test]
    fn a_turn_that_refuses_a_prompt_gets_no_more() {
        let mut talk = Talk::open();
        talk.turn("turn/started", "turn-1");
        talk.prompt("one");
        assert_eq!(talk.written(), ["turn/steer thread-1 turn-1 one"]);

        talk.refuse(3);
        talk.prompt("two");
        assert!(talk.written().is_empty());
        talk.turn("turn/completed", "turn-1");
        assert_eq!(talk.written(), ["turn/start thread-1 one"]);
        talk.answer(4, &started("turn-2"));

        assert_eq!(talk.written(), ["turn/steer thread-1 turn-2 two"]);
    }

    #[test]
    fn a_refused_prompt_reaches_the_reader() {
        let mut talk = Talk::open();
        talk.prompt("one");

        let refused = talk.refuse(3);
        talk.written();
        talk.prompt("two");

        assert!(matches!(
            refused,
            Received::Message(Message::Codex(message))
                if matches!(&*message, CodexMessage::TurnRefused { prompt: Some(prompt), .. }
                    if prompt == "one")
        ));
        assert_eq!(talk.written(), ["turn/start thread-1 two"]);
    }

    #[test]
    fn a_stop_finds_its_turn() {
        let mut talk = Talk::open();
        let idle = talk.request(HarnessRequest::Interrupt);
        talk.prompt("one");
        let starting = talk.request(HarnessRequest::Interrupt);
        talk.written();
        talk.answer(3, &started("turn-1"));
        let once_named = talk.written();
        let running = talk.request(HarnessRequest::Interrupt);

        assert!(matches!(idle, Requested::Answered(Ok(_))));
        assert!(matches!(starting, Requested::Answered(Ok(_))));
        assert_eq!(once_named, ["turn/interrupt thread-1 turn-1"]);
        let Requested::Waits(waits) = running else {
            panic!("a stop of a running turn waits for Codex");
        };
        assert!(matches!(
            talk.answer(5, &json!({})),
            Received::Answer { id, result: Ok(_) } if id == waits
        ));
    }

    #[test]
    fn a_stop_before_the_thread_opens_stops_the_first_turn() {
        let mut talk = Talk::new(None);
        talk.request(HarnessRequest::Open);
        talk.prompt("one");
        let stop = talk.request(HarnessRequest::Interrupt);
        talk.answer(1, &initialize_answer());
        talk.answer(2, &thread_answer());
        talk.written();
        talk.answer(3, &started("turn-1"));
        let stopped = talk.written();
        talk.turn("turn/completed", "turn-1");
        talk.prompt("two");
        talk.answer(5, &started("turn-2"));

        assert!(matches!(stop, Requested::Answered(Ok(_))));
        assert_eq!(stopped, ["turn/interrupt thread-1 turn-1"]);
        assert_eq!(talk.written(), ["turn/start thread-1 two"]);
    }

    /// The thread opens with the settings of the start, which the first turn changes.
    #[test]
    fn settings_changed_before_the_thread_opens_are_those_it_tells() {
        let mut talk = Talk::new(None);
        talk.request(HarnessRequest::Open);
        talk.request(HarnessRequest::SetMode(PermissionMode::BypassPermissions));
        talk.request(HarnessRequest::SetModel("gpt-other".to_owned()));
        talk.answer(1, &initialize_answer());

        let Received::Answer { result, .. } = talk.answer(2, &thread_answer()) else {
            panic!("the thread's answer ends the opening");
        };

        let opened: Opened = serde_json::from_value(result.unwrap()).unwrap();
        assert_eq!(opened.mode, PermissionMode::BypassPermissions);
        assert_eq!(opened.model, "gpt-other");
        // The one of the thread's own model.
        assert_eq!(opened.effort, None);
    }

    #[test]
    fn settings_go_with_the_next_turn_once() {
        let mut talk = Talk::open();
        talk.request(HarnessRequest::SetModel("gpt-other".to_owned()));
        talk.request(HarnessRequest::SetMode(PermissionMode::BypassPermissions));
        talk.wire
            .write(CodexLine::Effort(Effort::High), &mut talk.out);
        talk.wire
            .write(CodexLine::Rename("Cart".to_owned()), &mut talk.out);
        let plan = talk.request(HarnessRequest::SetMode(PermissionMode::Plan));
        talk.prompt("one");

        assert!(matches!(plan, Requested::Answered(Err(_))));
        assert_eq!(
            talk.written(),
            [
                "thread/name/set thread-1 Cart",
                "turn/start thread-1 one gpt-other high never"
            ]
        );
        talk.answer(4, &started("turn-1"));
        talk.turn("turn/completed", "turn-1");
        talk.prompt("two");
        assert_eq!(talk.written(), ["turn/start thread-1 two"]);
    }

    /// Codex took none of them, and the agent's page shows them all the same.
    #[test]
    fn settings_of_a_refused_turn_go_with_the_one_after() {
        let mut talk = Talk::open();
        talk.request(HarnessRequest::SetModel("gpt-other".to_owned()));
        talk.request(HarnessRequest::SetMode(PermissionMode::Default));
        talk.prompt("too long");
        talk.request(HarnessRequest::SetModel("gpt-newer".to_owned()));
        talk.written();

        talk.refuse(3);
        talk.prompt("two");

        assert_eq!(
            talk.written(),
            ["turn/start thread-1 two gpt-newer untrusted"]
        );
    }

    #[test]
    fn a_subagents_turns_are_not_the_agents() {
        let mut talk = Talk::open();
        talk.prompt("one");
        talk.answer(3, &started("turn-1"));
        talk.written();

        talk.receive(
            &json!({"method": "turn/completed", "params": {"threadId": "thread-2",
            "turn": {"id": "turn-7", "status": "completed"}}}),
        );
        talk.prompt("two");

        assert_eq!(talk.written(), ["turn/steer thread-1 turn-1 two"]);
    }

    fn new_thread() -> Value {
        json!({"thread": {"id": "thread-2"}, "model": "gpt-other", "reasoningEffort": "low"})
    }

    fn cleared(received: Received) -> Option<(String, String)> {
        match received {
            Received::Message(Message::Codex(message)) => match *message {
                CodexMessage::Cleared { thread, model } => {
                    Some((thread.as_str().to_owned(), model))
                }
                _ => None,
            },
            _ => None,
        }
    }

    #[test]
    fn a_clear_goes_on_in_a_new_thread_with_the_settings_in_force() {
        let mut talk = Talk::open();
        talk.request(HarnessRequest::SetModel("gpt-other".to_owned()));
        talk.request(HarnessRequest::SetMode(PermissionMode::BypassPermissions));
        for line in [
            CodexLine::Effort(Effort::High),
            CodexLine::Rename("Cart".to_owned()),
        ] {
            talk.wire.write(line, &mut talk.out);
        }
        talk.prompt("one");
        talk.answer(4, &started("turn-1"));
        talk.written();

        talk.prompt("/clear");
        talk.prompt("two");
        let during_the_turn = talk.written();
        talk.turn("turn/completed", "turn-1");
        let at_its_end = talk.written();
        let stop = talk.request(HarnessRequest::Interrupt);
        let goes_on = cleared(talk.answer(5, &new_thread()));

        assert!(during_the_turn.is_empty());
        assert_eq!(at_its_end, ["thread/start gpt-other never clear"]);
        assert!(matches!(stop, Requested::Answered(Ok(_))));
        let new = ("thread-2".to_owned(), "gpt-other".to_owned());
        assert_eq!(goes_on, Some(new));
        assert_eq!(
            talk.written(),
            [
                "thread/unsubscribe thread-1",
                "thread/name/set thread-2 Cart",
                "turn/start thread-2 two high"
            ]
        );
    }

    #[test]
    fn a_stop_before_the_new_thread_opens_stops_the_turn_that_waits_for_it() {
        let stops = |waits: bool, clears: bool| {
            let mut talk = Talk::open();
            talk.prompt("/clear");
            if waits {
                talk.prompt("one");
            }
            talk.request(HarnessRequest::Interrupt);
            if clears {
                talk.answer(3, &new_thread());
            } else {
                talk.refuse(3);
            }
            if !waits {
                talk.prompt("one");
            }
            // The clear of the old thread takes a request of its own.
            let start = if clears { 5 } else { 4 };
            talk.answer(start, &started("turn-1"));
            talk.written()
                .iter()
                .any(|line| line.starts_with("turn/interrupt"))
        };

        let mut talk = Talk::open();
        talk.prompt("/clear");
        talk.prompt("one");
        talk.turn("turn/started", "turn-1");
        talk.request(HarnessRequest::Interrupt);
        talk.written();
        talk.refuse(3);

        assert_eq!(
            talk.written(),
            [
                "turn/interrupt thread-1 turn-1",
                "turn/steer thread-1 turn-1 one"
            ]
        );
        assert!(stops(true, true));
        assert!(stops(true, false));
        assert!(!stops(false, true));
        assert!(!stops(false, false));
    }

    /// The steering of the prompt before it has no answer yet: the prompt may come back.
    #[test]
    fn a_clear_waits_for_the_prompts_before_it() {
        let mut talk = Talk::open();
        talk.prompt("one");
        talk.answer(3, &started("turn-1"));
        talk.prompt("late");
        talk.prompt("/clear");
        talk.written();

        talk.turn("turn/completed", "turn-1");
        let before_the_answer = talk.written();
        talk.refuse(4);
        let after = talk.written();
        talk.answer(5, &started("turn-2"));
        talk.turn("turn/completed", "turn-2");

        assert!(before_the_answer.is_empty());
        assert_eq!(after, ["turn/start thread-1 late"]);
        assert_eq!(
            talk.written(),
            ["thread/start gpt-example on-request clear"]
        );
    }

    #[test]
    fn a_subagent_stopped_before_its_turn_has_a_name_stops_once_it_has() {
        let mut talk = Talk::open();
        let stop = |talk: &mut Talk| {
            let task = BackgroundTaskId::new("child-1".to_owned());
            talk.request(HarnessRequest::StopTask(task))
        };
        let refused = |requested| matches!(requested, Requested::Answered(Err(_)));
        assert!(refused(stop(&mut talk)), "no such subagent");
        talk.spawns("child-1");

        assert!(matches!(stop(&mut talk), Requested::Answered(Ok(_))));
        assert!(talk.written().is_empty());
        talk.turn_in("child-1", "turn/started", "turn-of-child");
        assert_eq!(talk.written(), ["turn/interrupt child-1 turn-of-child"]);

        // It ended: a stop too late is not one of its next turn.
        talk.turn_in("child-1", "turn/completed", "turn-of-child");
        assert!(matches!(stop(&mut talk), Requested::Answered(Ok(_))));
        talk.turn_in("child-1", "turn/started", "next-turn");
        assert!(talk.written().is_empty());

        assert!(matches!(stop(&mut talk), Requested::Waits(_)));
        assert_eq!(talk.written(), ["turn/interrupt child-1 next-turn"]);
    }

    /// The old thread's subagents, and a turn Codex started there as the new thread opened.
    #[test]
    fn a_clear_stops_what_runs_in_the_old_thread_and_hears_no_more_of_it() {
        let mut talk = Talk::open();
        talk.prompt("one");
        talk.answer(3, &started("turn-1"));
        talk.spawns("child-1");
        talk.turn_in("child-1", "turn/started", "turn-of-child");
        talk.turn("turn/completed", "turn-1");
        talk.prompt("/clear");
        talk.turn("turn/started", "turn-2");
        talk.written();

        talk.answer(4, &new_thread());
        let at_the_clear = talk.written();
        let late = [
            talk.turn_in("thread-1", "turn/completed", "turn-2"),
            talk.turn_in("child-1", "turn/completed", "turn-of-child"),
            talk.receive(
                &json!({"id": 9, "method": "item/fileChange/requestApproval",
                "params": {"threadId": "child-1", "turnId": "turn-of-child", "itemId": "item-1",
                    "startedAtMs": 0}}),
            ),
            talk.receive(&json!({"method": "item/completed", "params": {
                "threadId": "child-1", "turnId": "turn-of-child", "completedAtMs": 0,
                "item": {"type": "collabAgentToolCall", "id": "spawn", "tool": "spawnAgent",
                    "status": "completed", "receiverThreadIds": ["child-2"]}}})),
            talk.turn_in("child-2", "turn/started", "turn-of-child-2"),
        ];
        let afterwards = talk.written();
        talk.prompt("two");

        assert_eq!(
            at_the_clear,
            [
                "turn/interrupt child-1 turn-of-child",
                "thread/unsubscribe child-1",
                "turn/interrupt thread-1 turn-2",
                "thread/unsubscribe thread-1"
            ]
        );
        for message in &late {
            assert!(matches!(message, Received::Ignored), "{message:?}");
        }
        assert_eq!(
            afterwards,
            [
                LEFT_THREAD,
                "thread/unsubscribe child-2",
                "turn/interrupt child-2 turn-of-child-2"
            ]
        );
        assert_eq!(talk.written(), ["turn/start thread-2 two"]);
    }

    #[test]
    fn a_refused_clear_leaves_the_thread_and_its_settings() {
        let mut talk = Talk::open();
        talk.request(HarnessRequest::SetModel("gpt-other".to_owned()));
        talk.prompt("/clear");
        talk.wire
            .write(CodexLine::Rename("Cart".to_owned()), &mut talk.out);
        talk.written();

        let refused = talk.refuse(3);
        talk.prompt("two");

        assert!(matches!(
            refused,
            Received::Message(Message::Codex(message))
                if matches!(&*message, CodexMessage::TurnRefused { error, prompt: None }
                    if error == "Codex did not start a new conversation: no")
        ));
        assert_eq!(
            talk.written(),
            [
                "thread/name/set thread-1 Cart",
                "turn/start thread-1 two gpt-other"
            ]
        );
    }

    #[test]
    fn a_thread_gets_the_agents_name_unless_it_has_it() {
        let names_sent = |thread: Value| {
            let mut talk = Talk::new(Some("thread-1"));
            talk.wire.opening.name = Some("Cart".to_owned());
            talk.opens(&json!({"thread": thread, "model": "gpt-example"}));
            // The hub gives a new agent its name too.
            talk.wire
                .write(CodexLine::Rename("Cart".to_owned()), &mut talk.out);
            let mut written = talk.written();
            written.retain(|line| line.starts_with("thread/name/set"));
            written
        };

        let unnamed = names_sent(json!({"id": "thread-1"}));
        let other = names_sent(json!({"id": "thread-1", "name": "Basket"}));
        let same = names_sent(json!({"id": "thread-1", "name": "Cart"}));

        assert_eq!(unnamed, ["thread/name/set thread-1 Cart"]);
        assert_eq!(other, ["thread/name/set thread-1 Cart"]);
        assert!(same.is_empty());
    }

    #[test]
    fn a_stop_as_the_turn_ends_is_done() {
        let mut talk = Talk::open();
        let stop = |talk: &mut Talk, id: i64, ended: bool, message: &str| {
            talk.turn("turn/started", "turn-1");
            talk.request(HarnessRequest::Interrupt);
            if ended {
                talk.turn("turn/completed", "turn-1");
            }
            let refusal = json!({"id": id, "error": {"code": -32600, "message": message}});
            let Received::Answer { result, .. } = talk.receive(&refusal) else {
                panic!("the hub waits for the answer");
            };
            talk.turn("turn/completed", "turn-1");
            result
        };

        let ended = stop(&mut talk, 3, true, "another reason");
        let ends = stop(&mut talk, 4, false, "no active turn to interrupt");
        let refused = stop(&mut talk, 5, false, "another reason");

        assert_eq!(ended, Ok(Value::Null));
        assert_eq!(ends, Ok(Value::Null));
        assert_eq!(refused, Err("another reason".to_owned()));
    }

    /// Opens a thread that began before the agent, up to the answers about its turns.
    fn opens_with_past() -> Talk {
        let mut talk = Talk::new(Some("thread-1"));
        talk.wire.opening.shows_past = true;
        talk.request(HarnessRequest::Open);
        talk.prompt("Go on");
        talk.answer(1, &initialize_answer());
        assert!(matches!(
            talk.answer(2, &thread_answer()),
            Received::Ignored
        ));
        talk
    }

    #[test]
    fn a_thread_from_before_opens_once_its_turns_are_read() {
        let mut talk = opens_with_past();
        let page = |turn: &str, next: Option<&str>| {
            json!({"data": [{"id": turn, "status": "completed", "items": [
                {"type": "agentMessage", "id": "item-1", "text": turn}]}], "nextCursor": next})
        };

        let first = talk.answer(3, &page("Later.", Some("1")));
        let before = talk.written();
        let Received::Answer { result, .. } = talk.answer(4, &page("Earlier.", None)) else {
            panic!("the last page ends the opening");
        };

        assert!(matches!(first, Received::Ignored));
        assert_eq!(
            before[2..],
            [
                "thread/resume thread-1",
                "skills/list",
                "thread/turns/list thread-1",
                "thread/turns/list thread-1"
            ]
        );
        assert_eq!(talk.written(), ["turn/start thread-1 Go on"]);
        let mut view = AgentView::new_for_session_file("/srv/shop".into());
        let mut reader = Reader::default();
        reader.read_opened(&mut view, &result.unwrap()).unwrap();
        let said: Vec<&str> = view
            .items()
            .iter()
            .filter_map(|item| match &item.body {
                ItemBody::AssistantText { markdown, .. } => Some(markdown.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(said, ["Earlier.", "Later."]);
    }

    #[test]
    fn a_thread_whose_turns_codex_does_not_give_opens_all_the_same() {
        let mut talk = opens_with_past();
        talk.written();

        // The turns then come one by one, as after a page too long for a line.
        talk.refuse(3);
        let Received::Answer { result, .. } = talk.refuse(4) else {
            panic!("the refusal ends the opening");
        };

        let opened: Opened = serde_json::from_value(result.unwrap()).unwrap();
        assert_eq!(
            opened.notice.as_deref(),
            Some("Codex did not give the conversation so far: no")
        );
        assert_eq!(
            talk.written(),
            ["thread/turns/list thread-1", "turn/start thread-1 Go on"]
        );
    }

    /// A line that answers the request `id`, too long to read.
    fn too_long(id: &str) -> String {
        format!(r#"{{"id":{id},"result":{{"data":[{{"#)
    }

    #[test]
    fn a_page_of_turns_too_long_comes_turn_by_turn_and_a_turn_too_long_ends_the_past() {
        let mut talk = opens_with_past();
        talk.written();
        let page = json!({"nextCursor": "1", "data": [{"id": "turn-2", "status": "completed",
            "items": [{"type": "agentMessage", "id": "item-1", "text": "Later."}]}]});

        let first = talk.wire.skipped(&too_long("3"), &mut talk.out);
        talk.answer(4, &page);
        let asked: Vec<Value> = talk
            .out
            .iter()
            .map(|line| serde_json::from_str(line.text.as_ref().unwrap()).unwrap())
            .collect();
        let last = talk.wire.skipped(&too_long("5"), &mut talk.out);

        assert!(matches!(first, Received::Ignored));
        let pages: Vec<(&Value, &Value)> = asked
            .iter()
            .map(|asked| (&asked["params"]["limit"], &asked["params"]["cursor"]))
            .collect();
        assert_eq!(pages, [(&json!(1), &Value::Null), (&json!(1), &json!("1"))]);
        let Received::Answer { result, .. } = last else {
            panic!("the turn too long ends the opening");
        };
        let mut view = AgentView::new_for_session_file("/srv/shop".into());
        Reader::default()
            .read_opened(&mut view, &result.unwrap())
            .unwrap();
        let ItemBody::Notice { text, .. } = &view.items()[0].body else {
            panic!("expected the notice of what is left out");
        };
        assert!(text.starts_with("Older messages"));
        assert!(matches!(
            view.items()[1].body,
            ItemBody::AssistantText { .. }
        ));
    }

    #[test]
    fn a_line_too_long_that_answers_nothing_changes_nothing() {
        let mut talk = opens_with_past();
        talk.written();

        for start in [
            r#"{"id":3,"method":"item/tool/call","#,
            r#"{"method":"item/completed","params":{"#,
            r#"{"id":99,"result":{"#,
            "",
        ] {
            let received = talk.wire.skipped(start, &mut talk.out);
            assert!(matches!(received, Received::Ignored), "{start}");
        }

        assert!(talk.written().is_empty());
    }

    #[test]
    fn the_agent_opens_without_the_turns_and_the_skills_that_never_come() {
        let mut talk = opens_with_past();
        talk.prompt("/review the cart");
        talk.written();

        // Codex was asked for the skills after the thread, and before its turns.
        let skills = talk.wire.expire(&mut talk.out);
        let past = talk.wire.expire(&mut talk.out);

        assert!(matches!(skills, Received::Message(_)));
        let Received::Answer { result, .. } = past else {
            panic!("the agent opens");
        };
        let opened: Opened = serde_json::from_value(result.unwrap()).unwrap();
        assert_eq!(
            opened.notice.as_deref(),
            Some("Codex did not give the conversation so far: it did not answer in time")
        );
        assert_eq!(talk.written(), ["turn/start thread-1 Go on"]);
        assert_eq!(talk.wire.deadline(), None);
        assert!(matches!(
            talk.answer(3, &json!({"data": [], "nextCursor": null})),
            Received::Ignored
        ));
    }

    #[test]
    fn a_prompt_goes_when_the_list_of_the_skills_is_too_long() {
        let mut talk = Talk::new(None);
        talk.opens(&thread_answer());
        talk.prompt("/review the cart");
        talk.written();

        talk.wire.skipped(&too_long("\"skills\""), &mut talk.out);

        assert_eq!(talk.written(), ["turn/start thread-1 /review the cart"]);
        assert_eq!(talk.wire.deadline(), None);
    }

    fn skills_answer(names: &[&str]) -> Value {
        let skills: Vec<Value> = names
            .iter()
            .map(|name| {
                json!({"name": name, "description": "", "enabled": true,
                    "path": format!("/skills/{name}/SKILL.md")})
            })
            .collect();
        json!({"id": SKILLS_ID, "result": {"data": [{"cwd": "/srv/shop", "skills": skills}]}})
    }

    /// The parts of the prompts written since the last look.
    fn prompts(talk: &mut Talk) -> Vec<Value> {
        let lines = talk.out.drain(..).map(|line| line.text.unwrap());
        lines
            .filter_map(|line| {
                let line: Value = serde_json::from_str(&line).unwrap();
                line.pointer("/params/input").cloned()
            })
            .collect()
    }

    #[test]
    fn a_prompt_that_names_a_skill_has_codex_load_it() {
        let skill = json!({"type": "skill", "name": "review", "path": "/skills/review/SKILL.md"});
        let mut talk = Talk::open();

        // Codex has not said yet which skills there are.
        talk.prompt("/review the cart");
        talk.prompt("and the till");
        let before = prompts(&mut talk);
        let listed = talk.receive(&skills_answer(&["review"]));
        let started_with = prompts(&mut talk);
        talk.answer(3, &started("turn-1"));
        talk.prompt("/review the tests");
        talk.prompt("/unknown");

        assert!(before.is_empty());
        assert!(matches!(
            listed,
            Received::Message(Message::Codex(message))
                if matches!(&*message, CodexMessage::Skills(_))
        ));
        let text = |text: &str| json!({"type": "text", "text": text});
        assert_eq!(started_with, [json!([text("/review the cart"), skill])]);
        assert_eq!(
            prompts(&mut talk),
            [
                json!([text("and the till")]),
                json!([text("/review the tests"), skill]),
                json!([text("/unknown")])
            ]
        );
    }

    #[test]
    fn a_codex_that_lists_no_skills_gets_the_prompt_as_text() {
        let mut talk = Talk::open();
        talk.prompt("/review");

        let refusal = json!({"id": SKILLS_ID, "error": {"code": -32601, "message": "no"}});
        let listed = talk.receive(&refusal);

        assert!(matches!(
            listed,
            Received::Message(Message::Codex(message))
                if matches!(&*message, CodexMessage::Skills(list) if list.folders.is_empty())
        ));
        assert_eq!(talk.written(), ["turn/start thread-1 /review"]);
        // A later refusal leaves the skills there are.
        talk.receive(&json!({"method": "skills/changed", "params": {}}));
        assert!(matches!(talk.receive(&refusal), Received::Ignored));
    }

    #[test]
    fn changed_skills_are_listed_again() {
        let mut talk = Talk::open();
        let changed = json!({"method": "skills/changed", "params": {}});
        let skill_of = |talk: &mut Talk, text: &str| {
            talk.prompt(text);
            let sent = prompts(talk);
            sent[0].pointer("/1/name").cloned()
        };

        // The first list is on its way still.
        assert!(matches!(talk.receive(&changed), Received::Ignored));
        assert!(talk.written().is_empty());
        talk.receive(&skills_answer(&["review"]));
        assert_eq!(talk.written(), ["skills/list"]);
        talk.receive(&skills_answer(&["review", "ship"]));
        assert!(talk.written().is_empty());
        let ship = skill_of(&mut talk, "/ship");
        talk.answer(3, &started("turn-1"));

        let Requested::Waits(asked) = talk.request(HarnessRequest::ReloadSkills) else {
            panic!("a reload waits for Codex");
        };
        let mut reloaded = skills_answer(&["tidy"]);
        let Received::Answer { id, result } = talk.answer(4, &reloaded["result"].take()) else {
            panic!("the hub waits for the answer");
        };

        assert_eq!(ship, Some(json!("ship")));
        assert_eq!(id, asked);
        assert!(result.is_ok());
        assert_eq!(skill_of(&mut talk, "/tidy"), Some(json!("tidy")));
        assert_eq!(skill_of(&mut talk, "/ship"), None);
    }

    #[test]
    fn the_status_of_the_mcp_servers_comes_page_by_page() {
        let mut talk = Talk::open();
        let Requested::Waits(asked) = talk.request(HarnessRequest::McpStatus) else {
            panic!("the status waits for Codex");
        };

        let first = json!({"data": [{"name": "tracker"}], "nextCursor": "1"});
        let last = json!({"data": [{"name": "wiki"}], "nextCursor": null});
        assert!(matches!(talk.answer(3, &first), Received::Ignored));
        let Received::Answer { id, result } = talk.answer(4, &last) else {
            panic!("the last page answers the hub");
        };

        assert_eq!(id, asked);
        assert_eq!(result, Ok(json!([first, last])));
        assert_eq!(
            talk.written(),
            [
                "mcpServerStatus/list thread-1",
                "mcpServerStatus/list thread-1"
            ]
        );
    }

    #[test]
    fn a_list_of_mcp_servers_without_an_end_is_cut() {
        let mut talk = Talk::open();
        talk.request(HarnessRequest::McpStatus);
        let page = json!({"data": [], "nextCursor": "again"});

        let answered = (3..).find_map(|id| match talk.answer(id, &page) {
            Received::Answer { result, .. } => Some(result),
            _ => None,
        });

        let pages = answered.unwrap().unwrap();
        assert_eq!(pages.as_array().unwrap().len(), MAX_MCP_PAGES);
        assert_eq!(talk.written().len(), MAX_MCP_PAGES);
    }

    #[test]
    fn a_server_that_starts_by_itself_has_the_hub_ask_once() {
        let mut talk = Talk::open();
        let starts = |talk: &mut Talk, thread: &str, status: &str| {
            let received = talk.receive(&json!({"method": "mcpServer/startupStatus/updated",
                "params": {"threadId": thread, "name": "tracker", "status": status}}));
            match received {
                Received::Message(Message::Codex(message)) => {
                    assert!(matches!(*message, CodexMessage::McpServersChanged));
                    true
                }
                _ => false,
            }
        };
        let empty = json!({"data": []});

        // The hub asks once the thread is open.
        assert!(!starts(&mut talk, "thread-1", "ready"));
        talk.request(HarnessRequest::McpStatus);
        assert!(!starts(&mut talk, "thread-1", "failed"));
        talk.answer(3, &empty);

        assert!(!starts(&mut talk, "thread-1", "starting"));
        assert!(!starts(&mut talk, "thread-2", "ready"));
        assert!(starts(&mut talk, "thread-1", "ready"));
        assert!(!starts(&mut talk, "thread-1", "failed"));
        talk.request(HarnessRequest::McpStatus);
        talk.answer(4, &empty);
        assert!(starts(&mut talk, "thread-1", "failed"));
    }

    #[test]
    fn a_reconnect_reads_the_settings_of_the_mcp_servers_again() {
        let reconnect = || HarnessRequest::McpReconnect {
            server: "tracker".to_owned(),
        };
        let mut talk = Talk::open();

        let Requested::Waits(asked) = talk.request(reconnect()) else {
            panic!("a reconnect waits for Codex");
        };
        let done = talk.answer(3, &json!({}));

        assert_eq!(talk.written(), ["config/mcpServer/reload"]);
        assert!(matches!(done, Received::Answer { id, result: Ok(_) } if id == asked));
    }

    /// The app may ask right after the agent starts.
    #[test]
    fn what_needs_the_thread_waits_until_it_opens() {
        let mut talk = Talk::new(None);
        talk.request(HarnessRequest::Open);
        let early = [
            HarnessRequest::McpStatus,
            HarnessRequest::McpReconnect {
                server: "tracker".to_owned(),
            },
            HarnessRequest::ReloadSkills,
        ];
        let asked = early.map(|request| match talk.request(request) {
            Requested::Waits(id) => id,
            Requested::Answered(answer) => panic!("answered before the thread opens: {answer:?}"),
        });
        assert_eq!(talk.written(), ["initialize"]);

        talk.answer(1, &initialize_answer());
        talk.written();
        // The requests that waited have the numbers from 2 on.
        talk.answer(5, &thread_answer());
        let written = talk.written();
        let page = json!({"data": [{"name": "tracker"}], "nextCursor": null});
        let mut skills = skills_answer(&["review"]);
        let answers = [
            talk.answer(2, &page),
            talk.answer(3, &json!({})),
            talk.answer(4, &skills["result"].take()),
        ];

        assert_eq!(
            written,
            [
                "mcpServerStatus/list thread-1",
                "config/mcpServer/reload",
                "skills/list"
            ]
        );
        for (answer, asked) in answers.into_iter().zip(asked) {
            assert!(matches!(answer, Received::Answer { id, result: Ok(_) } if id == asked));
        }
    }

    #[test]
    fn what_needs_a_thread_that_did_not_open_is_refused() {
        let mut talk = Talk::new(None);
        talk.request(HarnessRequest::Open);
        talk.refuse(1);

        let refused = talk.request(HarnessRequest::McpStatus);

        assert!(matches!(refused, Requested::Answered(Err(why)) if why == NOT_OPEN));
    }

    /// Its answer would show in the transcript and in the logs.
    #[test]
    fn a_question_for_a_secret_is_refused() {
        let mut talk = Talk::open();
        let question = |id: &str, secret: bool| json!({"id": id, "header": "H", "question": "?", "isSecret": secret});
        let mut ask = |questions: Value| {
            talk.receive(
                &json!({"id": 1, "method": "item/tool/requestUserInput", "params": {
                "threadId": "thread-1", "turnId": "turn-1", "itemId": "item-1",
                "isBlocking": true, "questions": questions}}),
            )
        };

        let secret = ask(json!([question("name", false), question("password", true)]));
        let plain = ask(json!([question("name", false)]));

        let codex = |received| match received {
            Received::Message(Message::Codex(message)) => *message,
            other => panic!("no message for the reader: {other:?}"),
        };
        assert!(matches!(
            codex(secret),
            CodexMessage::SecretRefused { thread } if thread.as_str() == "thread-1"
        ));
        assert!(matches!(codex(plain), CodexMessage::Request { .. }));
        assert_eq!(talk.written(), [NO_SECRETS]);
    }

    #[test]
    fn it_answers_what_no_user_has_to() {
        let mut talk = Talk::open();
        let elicitation = |id: i64, server: &str, meta: Value| {
            json!({"id": id, "method": "mcpServer/elicitation/request", "params": {
                "threadId": "thread-1", "serverName": server, "message": "?", "_meta": meta}})
        };
        let tool = json!({"tool_name": "list_terminals", "tool_params": {}});

        let own = talk.receive(&elicitation(1, MCP_SERVER_NAME, tool.clone()));
        let form = talk.receive(&elicitation(2, "tracker", Value::Null));
        let unknown = talk.receive(&json!({"id": 3, "method": "item/tool/call", "params": {}}));
        let malformed = talk
            .receive(&json!({"id": 4, "method": "item/fileChange/requestApproval", "params": {}}));
        let written = talk.written();
        let other = talk.receive(&elicitation(5, "tracker", tool));

        assert!(matches!(own, Received::Ignored));
        assert!(matches!(form, Received::Refused { .. }));
        assert!(matches!(unknown, Received::Refused { .. }));
        assert!(matches!(malformed, Received::Unreadable { .. }));
        assert_eq!(
            written,
            ["accept", "decline", UNHANDLED_REQUEST, UNHANDLED_REQUEST]
        );
        assert!(matches!(other, Received::Message(_)));
        assert!(talk.written().is_empty());
    }
}
