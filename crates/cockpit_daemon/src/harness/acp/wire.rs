//! The Agent Client Protocol with one process. An agent takes one prompt at a time, for an open
//! session, and its answer to a prompt ends the turn. This state opens the session, keeps prompts
//! back until the agent can take them, and answers what no user has to.

use std::collections::{HashMap, HashSet, VecDeque};

use acp_protocol::{
    AgentCapabilities, AgentMessage, AgentNotification, AgentRequest, Answer, ChildEvent,
    ChildUpdate, ClientInfo, ClientMessage, ClientRequest, ConfigOptions, FormAnswer,
    InitializeAnswer, InitializeParams, PROTOCOL_VERSION, ParseError, PromptAnswer, PromptParams,
    RequestId as AcpRequestId, RpcError, SessionAnswer, SessionClose, SessionId, SessionNew,
    SessionRef, SessionTitle, SessionUpdate, SessionUpdated,
};
use cockpit_protocol::{AgentOptionValue, BackgroundTaskId, PermissionMode};
use serde_json::Value;

use crate::harness::acp::session_options::{ModelInForce, SessionOptions};
use crate::harness::acp::subagents::{MAX_SUBAGENTS, StopWay, ToldSubagent};
use crate::harness::acp::{
    AcpLine, AcpMessage, AcpPrompt, Interrupted, Opened, Opening, TurnEnd, helper, subagents,
};
use crate::harness::{
    ChosenOption, HarnessRequest, Outgoing, Received, RequestId, Requested, UNHANDLED_REQUEST,
};

/// The one mode of an ACP agent: the user answers whatever the program asks. What it asks is a
/// setting of its own.
pub(crate) const DEFAULT_MODE: PermissionMode = PermissionMode::Default;
/// The id of [`HarnessRequest::Open`], which takes several of the agent's requests.
const OPEN_ID: &str = "open";
const CLIENT_NAME: &str = "yetack";
const CLIENT_TITLE: &str = "Yetack";
const NOT_FOR_ACP: &str = "ACP agents do not have this yet";
const NO_SUCH_MODE: &str = "the agent's own settings choose its permission mode";
const NO_ID: &str = "it gave the session no id";
const NO_MODEL: &str = "the agent offers no choice of model";
const NO_OPTION: &str = "the agent has no such option";
const NO_SUBAGENT_STOP: &str = "the agent has no way to stop this subagent";
const NOT_OPEN: &str = "the agent did not open the conversation";
const NOT_CLEARED: &str = "the agent did not start a new conversation";
const NO_PAST: &str =
    "The agent does not repeat this conversation: its earlier messages do not show";
const NO_RESUME: &str =
    "it cannot take up a conversation once its program stopped. Start a new agent instead";

/// Past this many left sessions, the subagents they still start are not noted any more.
const MAX_LEFT: usize = 4 * MAX_SUBAGENTS;

#[derive(Debug)]
enum Phase {
    /// The agent answered `initialize` once it is set.
    Opening(Option<InitializeAnswer>),
    Open(SessionId),
    Failed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Turn {
    None,
    Running,
    /// The agent was told to stop, and has not answered its prompt yet.
    Stopping,
}

/// What one of the daemon's requests to the agent is for.
#[derive(Debug)]
enum Purpose {
    Initialize,
    OpenSession,
    /// Makes a choice of the start, before the first prompt.
    StartChoice(ChosenOption),
    /// Makes a choice the hub waits for.
    Choice(ChosenOption),
    /// Its answer ends the turn.
    Prompt,
    /// Closes the session of a subagent. The hub waits for the answer.
    StopSubagent(SessionId),
    /// No one waits for the answer.
    Quiet,
}

/// What the user has to answer.
#[derive(Debug, Clone, Copy)]
enum Question {
    Permission,
    Form,
}

impl Question {
    /// The answer to the request `id` when the user gives none.
    fn unanswered(self, id: AcpRequestId) -> ClientMessage {
        match self {
            Self::Permission => ClientMessage::permission(id, None),
            Self::Form => ClientMessage::form(id, FormAnswer::Cancel),
        }
    }
}

/// A request the agent waits on.
#[derive(Debug)]
struct Asked {
    question: Question,
    /// The session the request came in.
    session: SessionId,
    /// The session whose work waits: a subagent can ask in the session of its parent.
    asker: SessionId,
}

impl Asked {
    /// Whether the agent asks for its own work, not for that of one of its `subagents`.
    fn is_own(&self, subagents: &HashMap<SessionId, Subagent>) -> bool {
        !subagents.contains_key(&self.asker)
    }
}

/// What the program told of a subagent.
#[derive(Debug, Clone, Copy, Default)]
struct Subagent {
    /// How it stops alone, if it does.
    stop: Option<StopWay>,
    /// It ended, and does not work again yet.
    has_ended: bool,
}

/// The conversation a `/clear` leaves, until the new one is open.
#[derive(Debug)]
struct Clearing {
    session: SessionId,
    options: SessionOptions,
    /// Why the agent stays in it, once it refused a new one.
    refused: Option<TurnEnd>,
}

#[derive(Debug)]
pub(crate) struct Wire {
    opening: Opening,
    phase: Phase,
    clearing: Option<Clearing>,
    /// The sessions a `/clear` left. The reader hears nothing more of them.
    left: HashSet<SessionId>,
    capabilities: AgentCapabilities,
    options: SessionOptions,
    notices: Vec<String>,
    turn: Turn,
    /// The agent did something since its last turn, such as going on with what a subagent
    /// reported.
    works_alone: bool,
    held: VecDeque<AcpPrompt>,
    /// The title to give the session once it opened.
    title: Option<String>,
    /// The user stopped the first turn before the session opened.
    stops_first_turn: bool,
    /// The agent's subagents, by their sessions.
    subagents: HashMap<SessionId, Subagent>,
    /// Those that were told to stop, until they end or a second turn of the agent starts: the next
    /// one can start at once, with a prompt that waited. Each says whether a turn started since.
    stopping: HashMap<SessionId, bool>,
    asked: HashMap<AcpRequestId, Asked>,
    purposes: HashMap<i64, Purpose>,
    requests: i64,
}

impl Wire {
    pub(crate) fn new(opening: Opening) -> Self {
        Self {
            title: opening.title.clone(),
            opening,
            phase: Phase::Opening(None),
            clearing: None,
            left: HashSet::new(),
            capabilities: AgentCapabilities::default(),
            options: SessionOptions::default(),
            notices: Vec::new(),
            turn: Turn::None,
            works_alone: false,
            held: VecDeque::new(),
            stops_first_turn: false,
            subagents: HashMap::new(),
            stopping: HashMap::new(),
            asked: HashMap::new(),
            purposes: HashMap::new(),
            requests: 0,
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
                self.ask(initialize(), Purpose::Initialize, out);
                Requested::Waits(RequestId::new(OPEN_ID.to_owned()))
            }
            HarnessRequest::Interrupt => {
                let interrupted = serde_json::to_value(self.interrupt(out));
                Requested::Answered(interrupted.map_err(|error| error.to_string()))
            }
            HarnessRequest::StopTask(task) => self.stop_subagent(&task, out),
            HarnessRequest::SetMode(DEFAULT_MODE) => done(),
            HarnessRequest::SetMode(_) => refused(NO_SUCH_MODE),
            HarnessRequest::SetModel(model) => match &self.phase {
                Phase::Opening(_) => {
                    self.opening.model = Some(model);
                    done()
                }
                Phase::Open(session) => match self.options.model() {
                    Some(ModelInForce { option, .. }) => {
                        let value = AgentOptionValue::Choice(model);
                        self.choose(session.clone(), ChosenOption { option, value }, out)
                    }
                    None => refused(NO_MODEL),
                },
                Phase::Failed => refused(NOT_OPEN),
            },
            HarnessRequest::SetOption(choice) => match &self.phase {
                Phase::Opening(_) => {
                    self.choose_at_start(choice);
                    done()
                }
                Phase::Open(session) => self.choose(session.clone(), choice, out),
                Phase::Failed => refused(NOT_OPEN),
            },
            // The agent has no effort the cockpit knows a level for.
            HarnessRequest::AppliedSettings => done(),
            // An agent tells its context by itself.
            HarnessRequest::ContextUsage
            | HarnessRequest::PlanUsage
            | HarnessRequest::McpStatus
            | HarnessRequest::McpReconnect { .. }
            | HarnessRequest::McpToggle { .. }
            | HarnessRequest::McpSignIn { .. }
            | HarnessRequest::McpSignInCallback { .. }
            | HarnessRequest::ReloadSkills
            | HarnessRequest::ReloadPlugins => refused(NOT_FOR_ACP),
        }
    }

    /// Makes `choice` before the first prompt of the session that opens. The last one of an option
    /// counts.
    fn choose_at_start(&mut self, choice: ChosenOption) {
        let options = &mut self.opening.options;
        options.retain(|earlier| earlier.option != choice.option);
        options.push(choice);
    }

    fn choose(
        &mut self,
        session: SessionId,
        choice: ChosenOption,
        out: &mut Vec<Outgoing>,
    ) -> Requested {
        match self.options.request(session, &choice) {
            Some(request) => {
                let number = self.ask(request, Purpose::Choice(choice), out);
                Requested::Waits(request_id(number))
            }
            None => Requested::Answered(Err(NO_OPTION.to_owned())),
        }
    }

    pub(crate) fn write(&mut self, line: AcpLine, out: &mut Vec<Outgoing>) {
        match line {
            AcpLine::Prompt(prompt) => {
                self.held.push_back(prompt);
                self.send_held(out);
            }
            AcpLine::Rename(title) => {
                self.opening.title = Some(title.clone());
                self.title = Some(title);
                self.send_title(out);
            }
            // A stop or the agent itself may have ended the question meanwhile.
            AcpLine::Permission { id, option } => {
                if self.asked.remove(&id).is_some() {
                    out.push(outgoing(&ClientMessage::permission(id, option)));
                }
            }
            AcpLine::Form { id, answer } => {
                if self.asked.remove(&id).is_some() {
                    out.push(outgoing(&ClientMessage::form(id, answer)));
                }
            }
        }
    }

    /// Names the session, for an agent that takes a title.
    fn send_title(&mut self, out: &mut Vec<Outgoing>) {
        let Phase::Open(session) = &self.phase else {
            return;
        };
        let session_id = session.clone();
        if let Some(title) = self.title.take()
            && self.capabilities.session.title
        {
            let title = SessionTitle { session_id, title };
            self.ask(ClientRequest::SetTitle(title), Purpose::Quiet, out);
        }
    }

    /// The agent answers its prompt once it stopped. It also waits for an answer to each of its
    /// questions, which no one gives any more. What a subagent asked waits on until the subagent
    /// stops too. No answer tells that the work between two turns stopped.
    fn interrupt(&mut self, out: &mut Vec<Outgoing>) -> Interrupted {
        let Phase::Open(session) = &self.phase else {
            self.stops_first_turn = !self.held.is_empty();
            return Interrupted {
                between_turns: false,
            };
        };
        let between_turns = self.turn == Turn::None;
        let mut asked = self.asked.values();
        if between_turns && !self.works_alone && !asked.any(|asked| asked.is_own(&self.subagents)) {
            return Interrupted {
                between_turns: false,
            };
        }
        out.push(outgoing(&ClientMessage::cancel(session.clone())));
        if !between_turns {
            self.turn = Turn::Stopping;
        }
        self.drop_own_questions(out);
        Interrupted { between_turns }
    }

    /// Stops one subagent, whose task is its session. After a cancel, the agent waits for the
    /// answers to what the subagent asked, and to what it still asks. One that ended has nothing to
    /// stop, and can still ask once it works again.
    fn stop_subagent(&mut self, task: &BackgroundTaskId, out: &mut Vec<Outgoing>) -> Requested {
        let session = SessionId::new(task.as_str().to_owned());
        let Subagent { stop, has_ended } =
            self.subagents.get(&session).copied().unwrap_or_default();
        match stop {
            Some(_) if has_ended => {
                drop_questions(&mut self.asked, |asked| asked.asker == session, out);
                Requested::Answered(Ok(Value::Null))
            }
            Some(StopWay::Cancel) => {
                out.push(outgoing(&ClientMessage::cancel(session.clone())));
                drop_questions(&mut self.asked, |asked| asked.asker == session, out);
                self.stopping.insert(session, /* turn_started */ false);
                Requested::Answered(Ok(Value::Null))
            }
            Some(StopWay::Close) => {
                let close = ClientRequest::SessionClose(SessionClose {
                    session_id: session.clone(),
                });
                let number = self.ask(close, Purpose::StopSubagent(session), out);
                Requested::Waits(request_id(number))
            }
            None => Requested::Answered(Err(NO_SUBAGENT_STOP.to_owned())),
        }
    }

    /// Answers what no subagent asked.
    fn drop_own_questions(&mut self, out: &mut Vec<Outgoing>) {
        let subagents = &self.subagents;
        drop_questions(&mut self.asked, |asked| asked.is_own(subagents), out);
    }

    pub(crate) fn receive(&mut self, line: &str, out: &mut Vec<Outgoing>) -> Received {
        let message: AgentMessage = match line.parse() {
            Ok(message) => message,
            Err(error) => {
                if let ParseError::MalformedMessage {
                    request_id: Some(id),
                    ..
                } = &error
                {
                    out.push(refusal(id.clone(), RpcError::INVALID_PARAMS));
                }
                return Received::Unreadable {
                    error: error.to_string(),
                };
            }
        };
        match message {
            AgentMessage::Answer(answer) => self.answered(answer, out),
            AgentMessage::Notification(AgentNotification::SessionUpdated(updated)) => {
                self.updated(*updated, out)
            }
            AgentMessage::Notification(AgentNotification::OpencodeChild(update)) => {
                self.opencode_child(*update, out)
            }
            AgentMessage::Notification(AgentNotification::RequestCancelled(id)) => {
                let Some(asked) = self.asked.remove(&id) else {
                    return Received::Ignored;
                };
                out.push(outgoing(&asked.question.unanswered(id.clone())));
                Received::Message(AcpMessage::Withdrawn(id).into())
            }
            AgentMessage::Request {
                id,
                request: AgentRequest::Permission(asked),
            } => {
                let asker =
                    subagents::asker(&asked, |session| self.subagents.contains_key(session))
                        .clone();
                let waits = Asked {
                    question: Question::Permission,
                    session: asked.session_id.clone(),
                    asker,
                };
                if !self.asks(&id, waits, out) {
                    return Received::Ignored;
                }
                Received::Message(AcpMessage::Permission { id, asked }.into())
            }
            AgentMessage::Request {
                id,
                request: AgentRequest::Form(asked),
            } => {
                let waits = Asked {
                    question: Question::Form,
                    session: asked.session_id.clone(),
                    asker: asked.session_id.clone(),
                };
                if !self.asks(&id, waits, out) {
                    return Received::Ignored;
                }
                Received::Message(AcpMessage::Form { id, asked }.into())
            }
            AgentMessage::Request {
                id,
                request: AgentRequest::Unknown { method, .. },
            } => {
                out.push(refusal(id, RpcError::METHOD_NOT_FOUND));
                Received::Refused { what: method }
            }
            AgentMessage::Unknown(_) => Received::Ignored,
        }
    }

    /// Whether `asked` goes to the user. One of a turn or a subagent that stops, or of a session a
    /// `/clear` left, is answered at once.
    fn asks(&mut self, id: &AcpRequestId, asked: Asked, out: &mut Vec<Outgoing>) -> bool {
        let stops = if asked.is_own(&self.subagents) {
            self.turn == Turn::Stopping
        } else {
            self.stopping.contains_key(&asked.asker)
        };
        let asks = !stops && !self.left.contains(&asked.session);
        if asks {
            self.asked.insert(id.clone(), asked);
        } else {
            out.push(outgoing(&asked.question.unanswered(id.clone())));
        }
        asks
    }

    /// The daemon has its own transcript, so what an agent repeats of a session it loads goes,
    /// unless the daemon asked for it.
    fn updated(&mut self, updated: SessionUpdated, out: &mut Vec<Outgoing>) -> Received {
        let repeats = matches!(self.phase, Phase::Opening(_))
            && self.clearing.is_none()
            && self.opening.shows_past
            && (self.opening.session.as_ref() == Some(&updated.session_id)
                || self.subagents.contains_key(&updated.session_id))
            && is_work(&updated.update);
        if repeats {
            if let SessionUpdate::Subagent(told) = &updated.update {
                self.know_subagent(told.session_id.clone());
            }
            return Received::Message(AcpMessage::Repeated(updated).into());
        }
        let of_subagent = self.subagents.contains_key(&updated.session_id);
        let kept = match &self.phase {
            Phase::Open(_) | Phase::Opening(_) if of_subagent => is_work(&updated.update),
            Phase::Open(own) => updated.session_id == *own,
            // What a `/clear` leaves goes on until the new session is open.
            Phase::Opening(_) if self.own_session() == Some(&updated.session_id) => {
                matches!(updated.update, SessionUpdate::Subagent(_))
            }
            Phase::Opening(_) => {
                !self.left.contains(&updated.session_id)
                    && matches!(
                        updated.update,
                        SessionUpdate::Commands(_)
                            | SessionUpdate::ConfigOptions(_)
                            | SessionUpdate::CurrentMode(_)
                            | SessionUpdate::Usage(_)
                    )
            }
            Phase::Failed => false,
        };
        if !kept {
            if let SessionUpdate::Subagent(told) = updated.update
                && self.left.contains(&updated.session_id)
            {
                self.leave_subagent(told.session_id);
            }
            return Received::Ignored;
        }
        match updated.update {
            SessionUpdate::Unknown(_) => return Received::Ignored,
            SessionUpdate::ConfigOptions(options) => {
                self.options.replace(options.config_options);
            }
            SessionUpdate::CurrentMode(mode) => self.options.enter_mode(mode),
            SessionUpdate::Subagent(told) => {
                return self.subagent_told(ToldSubagent::new(updated.session_id, told), out);
            }
            update => {
                let session_id = updated.session_id;
                self.works_alone |=
                    !of_subagent && self.turn == Turn::None && shows_agent_at_work(&update);
                let updated = SessionUpdated { session_id, update };
                return Received::Message(AcpMessage::Updated(updated).into());
            }
        }
        match self.phase {
            Phase::Open(_) => Received::Message(AcpMessage::Options(self.options.shown()).into()),
            // The end of the opening tells them.
            Phase::Opening(_) | Phase::Failed => Received::Ignored,
        }
    }

    /// The session the agent works in: the one a `/clear` leaves, until the new one is open.
    fn own_session(&self) -> Option<&SessionId> {
        match &self.phase {
            Phase::Open(own) => Some(own),
            Phase::Opening(_) => self.clearing.as_ref().map(|clearing| &clearing.session),
            Phase::Failed => None,
        }
    }

    /// Whether `session` is the one the agent works in, or the one it is to take up.
    fn is_own_session(&self, session: &SessionId) -> bool {
        self.opening.session.as_ref() == Some(session) || self.own_session() == Some(session)
    }

    /// opencode tells of a subagent of the agent's session, or of a subagent of that one.
    fn opencode_child(&mut self, update: ChildUpdate, out: &mut Vec<Outgoing>) -> Received {
        let ChildUpdate { child, event } = update;
        let is_ours = self
            .own_session()
            .is_some_and(|own| child.parent == *own || self.subagents.contains_key(&child.parent));
        if !is_ours {
            return Received::Ignored;
        }
        match event {
            ChildEvent::Status { status, error } => {
                let closes = self.capabilities.session.close;
                let told = ToldSubagent::of_opencode(child, closes, &status, error);
                self.subagent_told(told, out)
            }
            ChildEvent::Update(update) if self.subagents.contains_key(&child.id) => {
                let session_id = child.id;
                self.updated(SessionUpdated { session_id, update }, out)
            }
            ChildEvent::Update(_) | ChildEvent::Unknown => Received::Ignored,
        }
    }

    /// The first word on a subagent makes its session known. The questions of one that stopped or
    /// failed get their answers: its work does not wait for them any more.
    fn subagent_told(&mut self, told: ToldSubagent, out: &mut Vec<Outgoing>) -> Received {
        if !self.know_subagent(told.session.clone()) {
            return Received::Ignored;
        }
        if let Some(known) = self.subagents.get_mut(&told.session) {
            told.stop.clone().apply(&mut known.stop);
            known.has_ended = told.has_ended() || (known.has_ended && !told.works());
        }
        if told.has_ended() {
            self.stopping.remove(&told.session);
        }
        if told.drops_questions() {
            let is_its = |asked: &Asked| asked.asker == told.session;
            drop_questions(&mut self.asked, is_its, out);
        }
        Received::Message(AcpMessage::Subagent(told).into())
    }

    /// False for a session that is no subagent's, and once there are too many.
    fn know_subagent(&mut self, session: SessionId) -> bool {
        if self.is_own_session(&session) || self.left.contains(&session) {
            return false;
        }
        if self.subagents.len() >= MAX_SUBAGENTS {
            return self.subagents.contains_key(&session);
        }
        self.subagents.entry(session).or_default();
        true
    }

    /// A session a `/clear` left tells of the subagent `session`, which is left too. One that is
    /// in use stays so, whatever a left one says.
    fn leave_subagent(&mut self, session: SessionId) {
        let is_used = self.subagents.contains_key(&session) || self.is_own_session(&session);
        if !is_used && self.left.len() < MAX_LEFT {
            self.left.insert(session);
        }
    }

    fn answered(&mut self, answer: Answer, out: &mut Vec<Outgoing>) -> Received {
        let AcpRequestId::Number(number) = answer.id else {
            return Received::Ignored;
        };
        let Some(purpose) = self.purposes.remove(&number) else {
            return Received::Ignored;
        };
        match purpose {
            Purpose::Initialize => self.initialized(answer.result, out),
            Purpose::OpenSession => match answer.result {
                Ok(body) => match SessionAnswer::try_from(body) {
                    Ok(session) => self.session_opened(session, out),
                    Err(error) => self.session_refused(&error.to_string(), out),
                },
                Err(error) if error.code == RpcError::AUTH_REQUIRED && self.clearing.is_some() => {
                    self.stay(TurnEnd::SignedOut(told(&error)), out)
                }
                Err(error) if error.code == RpcError::AUTH_REQUIRED => {
                    let sign_in = self.opening.sign_in.clone();
                    self.fail_opening(sign_in)
                }
                Err(error) => self.session_refused(&told(&error), out),
            },
            Purpose::StartChoice(choice) => {
                match answer.result {
                    Ok(body) => self.chosen(choice, body),
                    Err(error) => self.start_choice_refused(&choice, &told(&error)),
                }
                self.choose_next(out)
            }
            Purpose::Choice(choice) => Received::Answer {
                id: request_id(number),
                result: match answer.result {
                    // A `/clear` overtook it, and makes the choice again in the new session.
                    Ok(_) if matches!(self.phase, Phase::Opening(_)) => Ok(Value::Null),
                    Ok(body) => {
                        self.chosen(choice, body);
                        serde_json::to_value(self.options.shown())
                            .map_err(|error| error.to_string())
                    }
                    Err(error) => Err(told(&error)),
                },
            },
            Purpose::Prompt => self.turn_ended(answer.result, out),
            Purpose::StopSubagent(session) => {
                if answer.result.is_ok() {
                    drop_questions(&mut self.asked, |asked| asked.asker == session, out);
                }
                Received::Answer {
                    id: request_id(number),
                    result: answer.result.map_err(|error| told(&error)),
                }
            }
            Purpose::Quiet => {
                if let Err(error) = answer.result {
                    tracing::debug!(%error, "the agent refused a request");
                }
                Received::Ignored
            }
        }
    }

    fn initialized(
        &mut self,
        result: Result<Value, RpcError>,
        out: &mut Vec<Outgoing>,
    ) -> Received {
        let answer = match read_initialize(result) {
            Ok(answer) => answer,
            Err(error) => return self.open_failed(&error),
        };
        self.capabilities = answer.capabilities;
        self.phase = Phase::Opening(Some(answer));
        let cwd = self.opening.folder.clone();
        let mcp_servers = self.opening.mcp_servers.clone();
        let request = match self.opening.session.clone() {
            None => ClientRequest::SessionNew(SessionNew { cwd, mcp_servers }),
            Some(session_id) => {
                let session = SessionRef {
                    session_id,
                    cwd,
                    mcp_servers,
                };
                let loads = self.capabilities.load_session;
                if self.opening.shows_past && !loads {
                    self.notices.push(NO_PAST.to_owned());
                }
                if self.capabilities.session.resume && !(self.opening.shows_past && loads) {
                    ClientRequest::SessionResume(session)
                } else if loads {
                    ClientRequest::SessionLoad(session)
                } else {
                    return self.open_failed(NO_RESUME);
                }
            }
        };
        self.ask(request, Purpose::OpenSession, out);
        Received::Ignored
    }

    fn session_opened(&mut self, answer: SessionAnswer, out: &mut Vec<Outgoing>) -> Received {
        let Some(session) = answer.session_id.or_else(|| self.opening.session.clone()) else {
            return self.session_refused(NO_ID, out);
        };
        self.options
            .opened(answer.config_options, answer.modes, answer.models);
        self.opening.session = Some(session);
        self.choose_next(out)
    }

    /// Makes the next choice of the start that the session does not have yet, the model first: a
    /// model can bring its own options. Ends the opening once there is none.
    fn choose_next(&mut self, out: &mut Vec<Outgoing>) -> Received {
        let Some(session) = self.opening.session.clone() else {
            return self.open_failed(NO_ID);
        };
        while let Some(choice) = self.next_start_choice() {
            let is_set = self
                .options
                .shown()
                .iter()
                .any(|option| option.id == choice.option && option.current == choice.value);
            if is_set {
                continue;
            }
            // A program that lost an option since runs on without it.
            if let Some(request) = self.options.request(session.clone(), &choice) {
                self.ask(request, Purpose::StartChoice(choice), out);
                return Received::Ignored;
            }
        }
        self.opened(out)
    }

    fn next_start_choice(&mut self) -> Option<ChosenOption> {
        if let Some(model) = self.opening.model.take() {
            match self.options.model() {
                Some(ModelInForce { option, .. }) => {
                    let value = AgentOptionValue::Choice(model);
                    return Some(ChosenOption { option, value });
                }
                None => self
                    .notices
                    .push(format!("The model {model} was not set: {NO_MODEL}.")),
            }
        }
        let options = &mut self.opening.options;
        (!options.is_empty()).then(|| options.remove(0))
    }

    fn start_choice_refused(&mut self, choice: &ChosenOption, why: &str) {
        let model = self.options.model();
        let notice = match (&choice.value, model) {
            (AgentOptionValue::Choice(wanted), Some(in_force))
                if in_force.option == choice.option =>
            {
                // The user chose another one meanwhile.
                if self.opening.model.is_some() {
                    return;
                }
                let own = in_force.model;
                format!("The agent did not take the model {wanted}, and runs on {own}: {why}")
            }
            _ => {
                let mut later = self.opening.options.iter();
                if later.any(|later| later.option == choice.option) {
                    return;
                }
                let shown = self.options.shown();
                let named = shown.iter().find(|option| option.id == choice.option);
                let name = named.map_or(choice.option.as_str(), |option| option.name.as_str());
                format!("The agent did not take what you chose for {name}: {why}")
            }
        };
        self.notices.push(notice);
    }

    /// The agent took `choice`: most answer with all their options, since one can change another.
    fn chosen(&mut self, choice: ChosenOption, body: Value) {
        let told = ConfigOptions::try_from(body).unwrap_or_default();
        if !self.options.replace(told.config_options) {
            self.options.chosen(choice);
        }
    }

    /// The choices the agent has not answered yet, in their order.
    fn unanswered_choices(&self) -> Vec<ChosenOption> {
        let mut choices: Vec<(i64, ChosenOption)> = self
            .purposes
            .iter()
            .filter_map(|(number, purpose)| match purpose {
                Purpose::Choice(choice) => Some((*number, choice.clone())),
                _ => None,
            })
            .collect();
        choices.sort_by_key(|(number, _)| *number);
        choices.into_iter().map(|(_, choice)| choice).collect()
    }

    /// Opens the session that takes this one's place, with the settings in force and those the
    /// agent has yet to take.
    fn clear(&mut self, session: SessionId, out: &mut Vec<Outgoing>) {
        let model = self.options.model();
        let model_option = model.as_ref().map(|in_force| in_force.option.clone());
        let others = self.options.shown().into_iter();
        self.opening.options = others
            .filter(|option| Some(&option.id) != model_option.as_ref())
            .map(|option| ChosenOption {
                option: option.id,
                value: option.current,
            })
            .collect();
        self.opening.model = model.map(|in_force| in_force.model);
        for choice in self.unanswered_choices() {
            match choice.value {
                AgentOptionValue::Choice(model)
                    if Some(&choice.option) == model_option.as_ref() =>
                {
                    self.opening.model = Some(model);
                }
                value => self.choose_at_start(ChosenOption { value, ..choice }),
            }
        }
        self.opening.session = None;
        self.title.clone_from(&self.opening.title);
        self.clearing = Some(Clearing {
            session,
            options: self.options.clone(),
            refused: None,
        });
        self.phase = Phase::Opening(None);
        let new = SessionNew {
            cwd: self.opening.folder.clone(),
            mcp_servers: self.opening.mcp_servers.clone(),
        };
        self.ask(ClientRequest::SessionNew(new), Purpose::OpenSession, out);
    }

    fn session_refused(&mut self, error: &str, out: &mut Vec<Outgoing>) -> Received {
        if self.clearing.is_none() {
            return self.open_failed(error);
        }
        self.stay(TurnEnd::Failed(format!("{NOT_CLEARED}: {error}")), out)
    }

    /// The agent stays in the session a `/clear` was to leave. What the user chose meanwhile goes
    /// to it.
    fn stay(&mut self, why: TurnEnd, out: &mut Vec<Outgoing>) -> Received {
        if let Some(clearing) = &mut self.clearing {
            clearing.refused = Some(why);
            self.options = clearing.options.clone();
            self.opening.session = Some(clearing.session.clone());
        }
        self.choose_next(out)
    }

    /// Ends the opening: the prompts that waited can go.
    fn opened(&mut self, out: &mut Vec<Outgoing>) -> Received {
        let Some(session) = self.opening.session.clone() else {
            return self.open_failed(NO_ID);
        };
        let agent = match std::mem::replace(&mut self.phase, Phase::Open(session.clone())) {
            Phase::Opening(answer) => answer.and_then(|answer| answer.agent),
            Phase::Open(_) | Phase::Failed => None,
        };
        let takes_images = self.capabilities.prompt.image;
        let clearing = self.clearing.take();
        if let Some(clearing) = &clearing {
            if clearing.refused.is_none() {
                self.left.insert(clearing.session.clone());
                self.left
                    .extend(self.subagents.drain().map(|(session, _)| session));
                self.left.remove(&session);
                self.stopping.clear();
                self.works_alone = false;
            }
            self.drop_own_questions(out);
        } else {
            // Those of the past do not work any more.
            self.subagents.clear();
        }
        let next = self.held.front().map(|prompt| prompt.text().to_owned());
        self.send_title(out);
        self.send_held(out);
        if std::mem::take(&mut self.stops_first_turn) {
            self.interrupt(out);
        }
        let options = self.options.shown();
        let notices = std::mem::take(&mut self.notices);
        if let Some(clearing) = clearing {
            let message = match clearing.refused {
                Some(end) => AcpMessage::TurnEnded {
                    end,
                    next,
                    dropped: Vec::new(),
                },
                None => AcpMessage::Cleared {
                    session,
                    options,
                    notices,
                    next,
                },
            };
            return Received::Message(message.into());
        }
        let opened = Opened {
            session,
            options,
            version: agent.and_then(|agent| agent.version),
            takes_images,
            fork_support: helper::fork_support(self.capabilities),
            notices,
        };
        Received::Answer {
            id: RequestId::new(OPEN_ID.to_owned()),
            result: serde_json::to_value(opened).map_err(|error| error.to_string()),
        }
    }

    fn open_failed(&mut self, error: &str) -> Received {
        self.fail_opening(format!("{NOT_OPEN}: {error}"))
    }

    fn fail_opening(&mut self, why: String) -> Received {
        self.phase = Phase::Failed;
        self.held.clear();
        Received::Answer {
            id: RequestId::new(OPEN_ID.to_owned()),
            result: Err(why),
        }
    }

    fn turn_ended(&mut self, result: Result<Value, RpcError>, out: &mut Vec<Outgoing>) -> Received {
        let stopped = self.turn == Turn::Stopping;
        self.turn = Turn::None;
        let end = match result {
            // An answer of another shape still ends the turn.
            Ok(body) => TurnEnd::Answered(PromptAnswer::try_from(body).unwrap_or_default()),
            // An agent that was stopped may tell its own abort as an error.
            Err(_) if stopped => TurnEnd::Stopped,
            Err(error) if error.code == RpcError::AUTH_REQUIRED => TurnEnd::SignedOut(told(&error)),
            Err(error) => TurnEnd::Failed(told(&error)),
        };
        if !end.is_complete() {
            self.drop_own_questions(out);
        }
        let dropped = if stopped {
            self.held
                .drain(..)
                .map(|prompt| prompt.text().to_owned())
                .collect()
        } else {
            Vec::new()
        };
        let next = self.held.front().map(|prompt| prompt.text().to_owned());
        self.send_held(out);
        Received::Message(AcpMessage::TurnEnded { end, next, dropped }.into())
    }

    /// Sends the first prompt held back, once a session is open and no turn runs.
    fn send_held(&mut self, out: &mut Vec<Outgoing>) {
        let Phase::Open(session) = &self.phase else {
            return;
        };
        if self.turn != Turn::None {
            return;
        }
        let session = session.clone();
        let Some(prompt) = self.held.pop_front() else {
            return;
        };
        if prompt.clears() {
            self.clear(session, out);
            return;
        }
        self.turn = Turn::Running;
        self.works_alone = false;
        self.stopping
            .retain(|_, turn_started| !std::mem::replace(turn_started, true));
        let prompt = PromptParams {
            session_id: session,
            prompt: prompt.into_parts(self.capabilities.prompt.image),
        };
        self.ask(ClientRequest::Prompt(prompt), Purpose::Prompt, out);
    }

    fn ask(&mut self, request: ClientRequest, purpose: Purpose, out: &mut Vec<Outgoing>) -> i64 {
        self.requests = self.requests.saturating_add(1);
        let id = AcpRequestId::Number(self.requests);
        out.push(outgoing(&ClientMessage::request(id, request)));
        self.purposes.insert(self.requests, purpose);
        self.requests
    }
}

/// Answers the questions that `is_over` picks: the user does not answer them any more.
fn drop_questions(
    asked: &mut HashMap<AcpRequestId, Asked>,
    is_over: impl Fn(&Asked) -> bool,
    out: &mut Vec<Outgoing>,
) {
    for (id, asked) in asked.extract_if(|_, asked| is_over(asked)) {
        out.push(outgoing(&asked.question.unanswered(id)));
    }
}

/// Whether `update` tells that the agent itself is at work.
fn shows_agent_at_work(update: &SessionUpdate) -> bool {
    matches!(
        update,
        SessionUpdate::AgentMessage(_)
            | SessionUpdate::AgentThought(_)
            | SessionUpdate::ToolCall(_)
            | SessionUpdate::ToolCallUpdate(_)
            | SessionUpdate::Compaction(_)
    )
}

/// Whether `update` tells what a session says and does, as opposed to its settings and its use of
/// tokens.
fn is_work(update: &SessionUpdate) -> bool {
    match update {
        SessionUpdate::UserMessage(_)
        | SessionUpdate::AgentMessage(_)
        | SessionUpdate::AgentThought(_)
        | SessionUpdate::ToolCall(_)
        | SessionUpdate::ToolCallUpdate(_)
        | SessionUpdate::Compaction(_)
        | SessionUpdate::CompactionSummary(_)
        | SessionUpdate::Subagent(_)
        | SessionUpdate::SessionMessage(_)
        | SessionUpdate::SessionMessageChunk(_) => true,
        SessionUpdate::Plan(_)
        | SessionUpdate::Commands(_)
        | SessionUpdate::ConfigOptions(_)
        | SessionUpdate::CurrentMode(_)
        | SessionUpdate::Usage(_)
        | SessionUpdate::Unknown(_) => false,
    }
}

/// The first request to any agent.
pub(super) fn initialize() -> ClientRequest {
    ClientRequest::Initialize(InitializeParams::new(ClientInfo {
        name: CLIENT_NAME.to_owned(),
        title: CLIENT_TITLE.to_owned(),
        version: cockpit_protocol::RELEASE_VERSION.to_owned(),
    }))
}

/// Reads the answer to [`initialize`], or says why the agent cannot be used.
pub(super) fn read_initialize(result: Result<Value, RpcError>) -> Result<InitializeAnswer, String> {
    let body = result.map_err(|error| told(&error))?;
    let answer = InitializeAnswer::try_from(body).map_err(|error| error.to_string())?;
    if answer.protocol_version != PROTOCOL_VERSION {
        return Err(format!(
            "it speaks version {} of the Agent Client Protocol, and Yetack speaks version {PROTOCOL_VERSION}",
            answer.protocol_version
        ));
    }
    Ok(answer)
}

/// Why the agent failed, with the detail some give beside a message such as "Internal error".
pub(super) fn told(error: &RpcError) -> String {
    let detail = match &error.data {
        Value::String(text) => Some(text.as_str()),
        data => ["details", "message", "error"]
            .iter()
            .find_map(|key| data.get(key)?.as_str()),
    };
    match (error.message.as_str(), detail) {
        ("", None) => "the agent gave no reason".to_owned(),
        (message, None) => message.to_owned(),
        ("", Some(detail)) => detail.to_owned(),
        (message, Some(detail)) if message.contains(detail) => message.to_owned(),
        (message, Some(detail)) => format!("{message}: {detail}"),
    }
}

fn refusal(id: AcpRequestId, code: i64) -> Outgoing {
    let error = RpcError::new(code, UNHANDLED_REQUEST.to_owned());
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
    use std::path::PathBuf;

    use acp_protocol::OptionId;
    use cockpit_protocol::{AgentOptionId, Base64, ForkSupport, Image, ImageMediaType, Prompt};
    use serde_json::json;

    use super::*;
    use crate::harness::Message;
    use crate::harness::acp::prompt_line;

    /// A wire, and what it wrote since the last look.
    struct Talk {
        wire: Wire,
        out: Vec<Outgoing>,
    }

    impl Talk {
        fn new(session: Option<&str>, model: Option<&str>) -> Self {
            Self {
                wire: Wire::new(Opening {
                    session: session.map(|session| SessionId::new(session.to_owned())),
                    shows_past: false,
                    folder: PathBuf::from("/srv/shop"),
                    mcp_servers: Vec::new(),
                    model: model.map(str::to_owned),
                    options: Vec::new(),
                    title: None,
                    sign_in: "Sign in first.".to_owned(),
                }),
                out: Vec::new(),
            }
        }

        /// With its session open, as `s1`.
        fn open() -> Self {
            let mut talk = Self::new(None, None);
            talk.start(&json!({"promptCapabilities": {"image": true}}));
            talk.answer(2, &json!({"sessionId": "s1"}));
            talk.written();
            talk
        }

        /// Asks to open, and answers `initialize`.
        fn start(&mut self, capabilities: &Value) -> Received {
            assert!(matches!(
                self.request(HarnessRequest::Open),
                Requested::Waits(_)
            ));
            self.answer(
                1,
                &json!({"protocolVersion": 1, "agentCapabilities": capabilities,
                "agentInfo": {"name": "example", "version": "2.6.0"}}),
            )
        }

        fn request(&mut self, request: HarnessRequest) -> Requested {
            self.wire.request(request, &mut self.out)
        }

        fn prompt(&mut self, text: &str) {
            let line = AcpLine::Prompt(AcpPrompt::of_text(text.to_owned()));
            self.wire.write(line, &mut self.out);
        }

        fn receive(&mut self, line: &Value) -> Received {
            self.wire.receive(&line.to_string(), &mut self.out)
        }

        fn answer(&mut self, id: i64, result: &Value) -> Received {
            self.receive(&json!({"jsonrpc": "2.0", "id": id, "result": result}))
        }

        fn fail(&mut self, id: i64, code: i64, message: &str) -> Received {
            self.receive(&json!({"jsonrpc": "2.0", "id": id,
                "error": {"code": code, "message": message}}))
        }

        fn update(&mut self, session: &str, update: &Value) -> Received {
            self.receive(&json!({"jsonrpc": "2.0", "method": "session/update",
                "params": {"sessionId": session, "update": update}}))
        }

        fn ask_permission(&mut self, id: i64) -> Received {
            self.receive(
                &json!({"jsonrpc": "2.0", "id": id, "method": "session/request_permission",
                "params": {"sessionId": "s1", "toolCall": {"toolCallId": "c1"}, "options": []}}),
            )
        }

        /// The method and the telling parts of each message written.
        fn written(&mut self) -> Vec<String> {
            self.out
                .drain(..)
                .map(|line| {
                    let value: Value = serde_json::from_str(&line.text.unwrap()).unwrap();
                    let part = |pointer: &str| value.pointer(pointer).and_then(Value::as_str);
                    [
                        part("/method"),
                        part("/params/sessionId"),
                        part("/params/prompt/0/text"),
                        part("/params/configId"),
                        part("/params/value"),
                        part("/params/modelId"),
                        part("/params/title"),
                        part("/result/outcome/outcome"),
                        part("/result/outcome/optionId"),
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

    fn opened(received: Received) -> Result<Opened, String> {
        let Received::Answer { id, result } = received else {
            panic!("not the end of the opening: {received:?}");
        };
        assert_eq!(id, RequestId::new(OPEN_ID.to_owned()));
        result.map(|body| serde_json::from_value(body).unwrap())
    }

    fn message(received: Received) -> AcpMessage {
        match received {
            Received::Message(Message::Acp(message)) => *message,
            other => panic!("nothing for the reader: {other:?}"),
        }
    }

    fn ended(received: Received) -> (TurnEnd, Option<String>, Vec<String>) {
        match message(received) {
            AcpMessage::TurnEnded { end, next, dropped } => (end, next, dropped),
            other => panic!("the turn did not end: {other:?}"),
        }
    }

    fn model(opened: &Opened) -> Option<&str> {
        match &opened.options.first()?.current {
            AgentOptionValue::Choice(model) => Some(model),
            AgentOptionValue::Switch(_) => None,
        }
    }

    fn model_option(current: &str) -> Value {
        json!([{"id": "llm", "name": "Model", "category": "model", "type": "select",
            "currentValue": current, "options": []}])
    }

    #[test]
    fn it_opens_a_session_and_then_sends_what_waited() {
        let mut talk = Talk::new(None, None);
        talk.prompt("first");
        talk.start(&json!({}));
        assert_eq!(talk.written(), ["initialize", "session/new"]);

        let options = model_option("small");
        let open = opened(talk.answer(2, &json!({"sessionId": "s1", "configOptions": options})));

        assert_eq!(
            open.unwrap(),
            Opened {
                session: SessionId::new("s1".to_owned()),
                options: talk.wire.options.shown(),
                version: Some("2.6.0".to_owned()),
                takes_images: false,
                fork_support: ForkSupport::Unsupported,
                notices: Vec::new(),
            }
        );
        assert_eq!(talk.written(), ["session/prompt s1 first"]);
    }

    #[test]
    fn it_takes_up_a_session_the_way_the_agent_can() {
        for (capabilities, method) in [
            (
                json!({"loadSession": true, "sessionCapabilities": {"resume": {}}}),
                "session/resume s9",
            ),
            (json!({"loadSession": true}), "session/load s9"),
        ] {
            let mut talk = Talk::new(Some("s9"), None);
            talk.start(&capabilities);
            assert_eq!(talk.written(), ["initialize", method]);
            let open = opened(talk.answer(2, &Value::Null)).unwrap();
            assert_eq!(open.session.as_str(), "s9");
        }

        let mut talk = Talk::new(Some("s9"), None);
        talk.prompt("never sent");
        let failed = opened(talk.start(&json!({})));
        assert!(failed.unwrap_err().contains("Start a new agent instead"));
        assert_eq!(talk.written(), ["initialize"]);
    }

    /// The daemon's transcript has it already.
    #[test]
    fn what_an_agent_repeats_as_it_loads_a_session_goes() {
        let mut talk = Talk::new(Some("s9"), None);
        talk.start(&json!({"loadSession": true}));
        let said = json!({"sessionUpdate": "agent_message_chunk",
            "content": {"type": "text", "text": "old"}});

        let repeated = talk.update("s9", &said);
        let commands = talk.update(
            "s9",
            &json!({"sessionUpdate": "available_commands_update", "availableCommands": []}),
        );
        talk.answer(2, &json!({}));
        let new = talk.update("s9", &said);
        let other = talk.update("s10", &said);

        assert!(matches!(repeated, Received::Ignored));
        assert!(matches!(commands, Received::Message(_)));
        assert!(matches!(new, Received::Message(_)));
        assert!(matches!(other, Received::Ignored));
    }

    fn started(session: &str) -> Value {
        json!({"sessionUpdate": "subagent_update", "sessionId": session, "title": "Count"})
    }

    fn said() -> Value {
        json!({"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": "Two"}})
    }

    impl Talk {
        fn ask_in(&mut self, session: &str, id: i64) -> Received {
            self.receive(
                &json!({"jsonrpc": "2.0", "id": id, "method": "session/request_permission",
                "params": {"sessionId": session, "toolCall": {"toolCallId": "c1"}, "options": []}}),
            )
        }

        /// opencode asks for the subagent `s2` in the session of the parent, and names it.
        fn ask_for_child(&mut self, id: i64) -> Received {
            let meta = json!({"opencode/child-session": {"id": "s2", "parentID": "s1"}});
            self.receive(
                &json!({"jsonrpc": "2.0", "id": id, "method": "session/request_permission",
                "params": {"sessionId": "s1", "options": [],
                    "toolCall": {"toolCallId": "s2:c1", "_meta": meta}}}),
            )
        }

        /// opencode's own word on the subagent `s2`.
        fn child(&mut self, parent: &str, event: &Value) -> Received {
            let mut params = json!({"rootSessionId": "s1", "parentSessionId": parent,
                "childSessionId": "s2", "depth": 1, "title": "Count"});
            let event = event.as_object().unwrap().clone();
            params.as_object_mut().unwrap().extend(event);
            self.receive(
                &json!({"jsonrpc": "2.0", "method": "opencode/session/child_update",
                "params": params}),
            )
        }
    }

    #[test]
    fn a_subagent_is_heard_once_its_parent_told_of_it() {
        let mut talk = Talk::open();
        let ignored = |received: Received| matches!(received, Received::Ignored);

        assert!(ignored(talk.update("s2", &said())));
        assert!(
            ignored(talk.update("s3", &started("s2"))),
            "no session of ours"
        );
        assert!(
            ignored(talk.update("s1", &started("s1"))),
            "its own subagent"
        );
        let told = message(talk.update("s1", &started("s2")));
        assert!(matches!(told, AcpMessage::Subagent(_)));
        assert!(matches!(
            message(talk.update("s2", &started("s3"))),
            AcpMessage::Subagent(_)
        ));
        for session in ["s2", "s3"] {
            let heard = message(talk.update(session, &said()));
            assert!(
                matches!(&heard, AcpMessage::Updated(told) if told.session_id.as_str() == session)
            );
        }
        // Its settings and its tokens are not the agent's.
        let usage = json!({"sessionUpdate": "usage_update", "used": 1, "size": 2});
        let options = json!({"sessionUpdate": "config_option_update",
            "configOptions": model_option("large")});
        assert!(ignored(talk.update("s2", &usage)));
        assert!(ignored(talk.update("s2", &options)));
        assert!(talk.wire.options.shown().is_empty());
    }

    #[test]
    fn opencodes_own_form_tells_the_same() {
        let mut talk = Talk::open();
        let created = json!({"type": "status", "status": "created"});
        let wrote = json!({"type": "update", "update": said()});

        assert!(matches!(talk.child("s1", &wrote), Received::Ignored));
        assert!(matches!(talk.child("s9", &created), Received::Ignored));
        assert!(matches!(
            message(talk.child("s1", &created)),
            AcpMessage::Subagent(_)
        ));
        let heard = message(talk.child("s1", &wrote));
        assert!(matches!(&heard, AcpMessage::Updated(told) if told.session_id.as_str() == "s2"));
        assert!(matches!(
            talk.child("s1", &json!({"type": "news"})),
            Received::Ignored
        ));
    }

    /// A stop is of the agent's own session: a subagent asks on until it stops too.
    #[test]
    fn the_question_of_a_subagent_waits_until_the_subagent_ends() {
        let mut talk = Talk::open();
        talk.update("s1", &started("s2"));
        talk.prompt("first");
        talk.ask_in("s1", 7);
        talk.ask_in("s2", 8);
        talk.written();

        talk.request(HarnessRequest::Interrupt);
        assert_eq!(talk.written(), ["session/cancel s1", "cancelled"]);
        assert!(matches!(talk.ask_in("s2", 9), Received::Message(_)));
        talk.answer(3, &json!({"stopReason": "cancelled"}));
        assert!(talk.written().is_empty());

        let idle = json!({"sessionUpdate": "subagent_update", "sessionId": "s2",
            "state": {"state": "idle", "stopReason": "cancelled"}});
        talk.update("s1", &idle);

        assert_eq!(talk.written(), ["cancelled", "cancelled"]);
    }

    #[test]
    fn a_subagent_stops_alone_the_way_its_program_can() {
        let mut talk = Talk::open();
        let stop = |talk: &mut Talk| {
            let task = BackgroundTaskId::new("s2".to_owned());
            talk.request(HarnessRequest::StopTask(task))
        };
        let refused = |requested| matches!(requested, Requested::Answered(Err(_)));
        assert!(refused(stop(&mut talk)), "no such subagent");
        talk.update("s1", &started("s2"));
        assert!(refused(stop(&mut talk)), "it did not say that it can");
        let can = |capabilities: Value| {
            json!({"sessionUpdate": "subagent_update", "sessionId": "s2",
                "capabilities": capabilities})
        };
        talk.update("s1", &can(json!({"cancel": {}})));
        talk.ask_in("s1", 7);
        talk.ask_in("s2", 8);
        talk.written();

        assert!(matches!(stop(&mut talk), Requested::Answered(Ok(_))));
        assert_eq!(talk.written(), ["session/cancel s2", "cancelled"]);
        assert_eq!(
            talk.wire.asked.len(),
            1,
            "the agent's own question waits on"
        );

        talk.update("s1", &can(Value::Null));
        assert!(refused(stop(&mut talk)), "it cannot any more");
    }

    /// The subagent asked before it read the stop, and waits for the answer to end.
    #[test]
    fn what_a_subagent_that_stops_still_asks_is_answered_at_once() {
        let mut talk = Talk::open();
        let running = json!({"sessionUpdate": "subagent_update", "sessionId": "s2",
            "capabilities": {"cancel": {}}, "state": {"state": "running"}});
        talk.update("s1", &running);
        let task = BackgroundTaskId::new("s2".to_owned());
        talk.request(HarnessRequest::StopTask(task));
        talk.written();

        assert!(matches!(talk.ask_in("s2", 7), Received::Ignored));
        assert_eq!(talk.written(), ["cancelled"]);
        assert!(matches!(talk.ask_in("s1", 8), Received::Message(_)));

        // Once it ended, it can work again, and ask.
        let idle = json!({"sessionUpdate": "subagent_update", "sessionId": "s2",
            "state": {"state": "idle"}});
        talk.update("s1", &idle);
        talk.update("s1", &running);
        assert!(matches!(talk.ask_in("s2", 9), Received::Message(_)));
        assert!(talk.written().is_empty());
    }

    #[test]
    fn a_subagent_that_stops_asks_nobody_while_a_prompt_that_waited_goes() {
        let mut talk = Talk::open();
        let running = json!({"sessionUpdate": "subagent_update", "sessionId": "s2",
            "capabilities": {"cancel": {}}, "state": {"state": "running"}});
        talk.update("s1", &running);
        let task = BackgroundTaskId::new("s2".to_owned());
        talk.request(HarnessRequest::StopTask(task));
        talk.prompt("Go on");
        talk.written();

        assert!(matches!(talk.ask_in("s2", 7), Received::Ignored));
        assert_eq!(talk.written(), ["cancelled"]);

        // A program that never told its end does not keep it silent for good.
        talk.answer(talk.wire.requests, &json!({"stopReason": "end_turn"}));
        talk.prompt("Count again");
        assert!(matches!(talk.ask_in("s2", 8), Received::Message(_)));
    }

    /// It ended while the stop was on its way.
    #[test]
    fn a_stop_too_late_is_not_one_of_the_subagents_next_work() {
        let mut talk = Talk::open();
        let tell = |talk: &mut Talk, state: &str| {
            let told = json!({"sessionUpdate": "subagent_update", "sessionId": "s2",
                "capabilities": {"cancel": {}}, "state": {"state": state}});
            talk.update("s1", &told);
        };
        tell(&mut talk, "running");
        tell(&mut talk, "idle");
        talk.written();

        let task = BackgroundTaskId::new("s2".to_owned());
        let stopped = talk.request(HarnessRequest::StopTask(task.clone()));
        assert!(matches!(stopped, Requested::Answered(Ok(_))));
        assert!(talk.written().is_empty());

        tell(&mut talk, "running");
        assert!(matches!(talk.ask_in("s2", 7), Received::Message(_)));
        talk.request(HarnessRequest::StopTask(task));
        assert_eq!(talk.written(), ["session/cancel s2", "cancelled"]);
    }

    /// opencode takes no cancel of a subagent.
    #[test]
    fn a_subagent_of_opencode_stops_as_its_session_closes() {
        for closes in [true, false] {
            let mut talk = Talk::open();
            talk.wire.capabilities.session.close = closes;
            talk.child("s1", &json!({"type": "status", "status": "running"}));
            talk.written();

            let task = BackgroundTaskId::new("s2".to_owned());
            let requested = talk.request(HarnessRequest::StopTask(task));

            if !closes {
                assert!(matches!(requested, Requested::Answered(Err(_))));
                assert!(talk.written().is_empty());
                continue;
            }
            assert_eq!(talk.written(), ["session/close s2"]);
            let Requested::Waits(waits) = requested else {
                panic!("it waits for the answer");
            };
            let number = talk.wire.requests;
            talk.ask_for_child(7);
            let answered = talk.answer(number, &json!({}));
            assert!(matches!(answered, Received::Answer { id, result: Ok(_) } if id == waits));
            assert_eq!(talk.written(), ["cancelled"], "nobody answers it any more");
        }
    }

    #[test]
    fn a_question_that_opencode_asks_for_a_subagent_ends_with_it() {
        let mut talk = Talk::open();
        talk.child("s1", &json!({"type": "status", "status": "created"}));
        assert!(matches!(talk.ask_for_child(7), Received::Message(_)));

        talk.child("s1", &json!({"type": "status", "status": "interrupted"}));

        assert_eq!(talk.written(), ["cancelled"]);
    }

    /// It would show as the agent's own question, in the new conversation.
    #[test]
    fn a_subagent_that_a_left_one_starts_is_left_too() {
        let mut talk = Talk::open();
        talk.update("s1", &started("s2"));
        talk.prompt("/clear");
        talk.answer(3, &json!({"sessionId": "s9"}));
        talk.written();

        talk.update("s2", &started("s3"));
        talk.update("s3", &started("s4"));
        // No session can put the agent's own aside.
        talk.update("s2", &started("s9"));

        assert!(matches!(talk.ask_in("s4", 7), Received::Ignored));
        assert_eq!(talk.written(), ["cancelled"]);
        assert!(matches!(talk.ask_in("s9", 8), Received::Message(_)));
    }

    /// Its questions would all be refused otherwise.
    #[test]
    fn a_new_session_with_the_id_of_the_old_one_is_not_left() {
        let mut talk = Talk::open();
        talk.prompt("/clear");
        talk.answer(3, &json!({"sessionId": "s1"}));

        assert!(matches!(talk.ask_in("s1", 7), Received::Message(_)));
    }

    /// The subagent runs on, and the program does not need the answer to stop its turn.
    #[test]
    fn what_opencode_asks_for_a_subagent_waits_when_the_turn_stops() {
        let mut talk = Talk::open();
        talk.child("s1", &json!({"type": "status", "status": "running"}));
        talk.prompt("first");
        talk.ask_for_child(7);
        talk.ask_permission(8);
        talk.written();

        talk.request(HarnessRequest::Interrupt);
        assert_eq!(talk.written(), ["session/cancel s1", "cancelled"]);
        assert!(matches!(talk.ask_for_child(9), Received::Message(_)));
        talk.answer(3, &json!({"stopReason": "cancelled"}));
        assert!(talk.written().is_empty());

        for id in [7, 9] {
            let id = AcpRequestId::Number(id);
            let option = Some(OptionId::new("once".to_owned()));
            talk.wire
                .write(AcpLine::Permission { id, option }, &mut talk.out);
        }
        assert_eq!(talk.written(), ["selected once", "selected once"]);
    }

    /// The agent may stay in its session, where its subagents worked on meanwhile.
    #[test]
    fn a_subagent_is_heard_while_a_clear_waits() {
        for form in ["protocol", "opencode"] {
            let mut talk = Talk::new(Some("s1"), None);
            talk.wire.opening.shows_past = true;
            talk.start(&json!({"loadSession": true}));
            talk.answer(2, &json!({}));
            talk.update("s1", &started("s2"));
            talk.prompt("/clear");

            let (said, ended) = if form == "protocol" {
                let idle = json!({"sessionUpdate": "subagent_update", "sessionId": "s2",
                    "state": {"state": "idle"}});
                (talk.update("s2", &said()), talk.update("s1", &idle))
            } else {
                let wrote = json!({"type": "update", "update": said()});
                let completed = json!({"type": "status", "status": "completed"});
                (talk.child("s1", &wrote), talk.child("s1", &completed))
            };

            assert!(matches!(message(said), AcpMessage::Updated(_)), "{form}");
            assert!(matches!(message(ended), AcpMessage::Subagent(_)), "{form}");
            assert!(matches!(
                talk.update("s1", &started("s1")),
                Received::Ignored
            ));
        }
    }

    /// They would stand for the agent's own.
    #[test]
    fn the_settings_of_a_repeated_subagent_are_left_out() {
        let mut talk = Talk::new(Some("s9"), None);
        talk.wire.opening.shows_past = true;
        talk.start(&json!({"loadSession": true}));
        talk.update("s9", &started("s2"));
        let usage = json!({"sessionUpdate": "usage_update", "used": 1, "size": 2});
        let commands = json!({"sessionUpdate": "available_commands_update",
            "availableCommands": [{"name": "review"}]});

        for update in [&usage, &commands] {
            assert!(matches!(talk.update("s2", update), Received::Ignored));
            assert!(matches!(talk.update("s9", update), Received::Message(_)));
        }
    }

    #[test]
    fn a_clear_leaves_the_subagents_behind() {
        let mut talk = Talk::open();
        talk.update("s1", &started("s2"));
        talk.ask_in("s2", 7);
        talk.prompt("/clear");
        talk.written();

        talk.answer(3, &json!({"sessionId": "s9"}));

        assert_eq!(talk.written(), ["cancelled"]);
        assert!(matches!(talk.update("s2", &said()), Received::Ignored));
        assert!(matches!(talk.ask_in("s2", 8), Received::Ignored));
        assert_eq!(talk.written(), ["cancelled"]);
    }

    #[test]
    fn a_session_from_elsewhere_shows_what_the_agent_repeats() {
        let both = json!({"loadSession": true, "sessionCapabilities": {"resume": {}}});
        let said = json!({"sessionUpdate": "user_message_chunk",
            "content": {"type": "text", "text": "old"}});
        let mut talk = Talk::new(Some("s9"), None);
        talk.wire.opening.shows_past = true;
        talk.start(&both);
        assert_eq!(talk.written(), ["initialize", "session/load s9"]);

        let repeated = talk.update("s9", &said);
        let other = talk.update("s10", &said);
        let subagent = talk.update("s9", &started("s2"));
        let its = talk.update("s2", &said);
        let open = opened(talk.answer(2, &json!({}))).unwrap();
        let after = talk.update("s2", &said);

        for repeated in [repeated, subagent, its] {
            assert!(matches!(message(repeated), AcpMessage::Repeated(_)));
        }
        assert!(matches!(other, Received::Ignored));
        assert!(matches!(after, Received::Ignored));
        assert!(open.notices.is_empty());

        let mut silent = Talk::new(Some("s9"), None);
        silent.wire.opening.shows_past = true;
        silent.start(&json!({"sessionCapabilities": {"resume": {}}}));
        assert_eq!(silent.written(), ["initialize", "session/resume s9"]);
        let open = opened(silent.answer(2, &json!({}))).unwrap();
        assert_eq!(open.notices, [NO_PAST]);
    }

    /// A fork starts as an agent that takes a session up.
    #[test]
    fn it_tells_whether_a_fork_can_be_made() {
        let forks = |capabilities: Value| {
            let mut talk = Talk::new(None, None);
            talk.start(&capabilities);
            opened(talk.answer(2, &json!({"sessionId": "s1"})))
                .unwrap()
                .fork_support
        };

        for (capabilities, support) in [
            (
                json!({"sessionCapabilities": {"fork": {}, "resume": {}}}),
                ForkSupport::Supported,
            ),
            (
                json!({"loadSession": true, "sessionCapabilities": {"fork": {}}}),
                ForkSupport::Supported,
            ),
            (
                json!({"sessionCapabilities": {"fork": {}}}),
                ForkSupport::Unsupported,
            ),
            (json!({"loadSession": true}), ForkSupport::Unsupported),
        ] {
            assert_eq!(forks(capabilities), support);
        }
    }

    #[test]
    fn it_says_why_no_session_opens() {
        let mut version = Talk::new(None, None);
        version.request(HarnessRequest::Open);
        let version = opened(version.answer(1, &json!({"protocolVersion": 2})));
        let mut signed_out = Talk::new(None, None);
        signed_out.start(&json!({}));
        let signed_out = opened(signed_out.fail(2, -32000, "Authentication required"));
        let mut lost = Talk::new(Some("s9"), None);
        lost.start(&json!({"loadSession": true}));
        let lost = opened(lost.fail(2, -32002, "Resource not found"));

        assert!(version.unwrap_err().contains("speaks version 2"));
        assert_eq!(signed_out.unwrap_err(), "Sign in first.");
        assert_eq!(
            lost.unwrap_err(),
            "the agent did not open the conversation: Resource not found"
        );
    }

    #[test]
    fn it_sets_the_model_of_the_start_before_the_first_prompt() {
        let mut talk = Talk::new(None, Some("large"));
        talk.prompt("first");
        talk.start(&json!({}));
        talk.written();
        let options = model_option("small");
        talk.answer(2, &json!({"sessionId": "s1", "configOptions": options}));
        assert_eq!(talk.written(), ["session/set_config_option s1 llm large"]);

        let open = opened(talk.answer(3, &json!({"configOptions": model_option("large")})));

        assert_eq!(model(&open.unwrap()), Some("large"));
        assert_eq!(talk.written(), ["session/prompt s1 first"]);
    }

    #[test]
    fn the_last_model_chosen_during_the_opening_counts() {
        let mut talk = Talk::new(None, Some("large"));
        talk.start(&json!({}));
        let options = model_option("small");
        talk.answer(2, &json!({"sessionId": "s1", "configOptions": options}));
        talk.request(HarnessRequest::SetModel("huge".to_owned()));
        talk.written();

        talk.answer(3, &json!({}));
        assert_eq!(talk.written(), ["session/set_config_option s1 llm huge"]);
        let open = opened(talk.answer(4, &json!({})));

        assert_eq!(model(&open.unwrap()), Some("huge"));
    }

    #[test]
    fn a_model_the_agent_does_not_take_is_told() {
        let mut refused = Talk::new(None, Some("large"));
        refused.start(&json!({}));
        refused.answer(
            2,
            &json!({"sessionId": "s1", "models": {"currentModelId": "small"}}),
        );
        let written = refused.written();
        let refused = opened(refused.fail(3, -32602, "No such model")).unwrap();
        let mut none = Talk::new(None, Some("large"));
        none.start(&json!({}));
        let none = opened(none.answer(2, &json!({"sessionId": "s1"}))).unwrap();

        assert_eq!(written.last().unwrap(), "session/set_model s1 large");
        assert_eq!(model(&refused), Some("small"));
        assert!(refused.notices[0].contains("runs on small: No such model"));
        assert_eq!(none.notices.len(), 1);
    }

    fn tone(value: &str) -> ChosenOption {
        ChosenOption {
            option: AgentOptionId::new("tone".to_owned()),
            value: AgentOptionValue::Choice(value.to_owned()),
        }
    }

    fn told_options(model: &str, tone: &str) -> Value {
        let select = |id: &str, category: &str, current: &str| {
            json!({"id": id, "name": id.to_uppercase(), "category": category, "type": "select",
                "currentValue": current, "options": []})
        };
        json!([select("tone", "mood", tone), select("llm", "model", model)])
    }

    #[test]
    fn the_choices_of_the_start_follow_its_model() {
        let mut talk = Talk::new(None, Some("large"));
        let gone = ChosenOption {
            option: AgentOptionId::new("gone".to_owned()),
            ..tone("dry")
        };
        talk.wire.opening.options = vec![gone, tone("dry")];
        talk.prompt("first");
        talk.start(&json!({}));
        talk.written();

        // It has the tone already, and the model puts it back.
        let options = told_options("small", "dry");
        talk.answer(2, &json!({"sessionId": "s1", "configOptions": options}));
        assert_eq!(talk.written(), ["session/set_config_option s1 llm large"]);
        talk.answer(3, &json!({"configOptions": told_options("large", "plain")}));
        assert_eq!(talk.written(), ["session/set_config_option s1 tone dry"]);
        let options = told_options("large", "dry");
        let open = opened(talk.answer(4, &json!({"configOptions": options}))).unwrap();

        assert_eq!(open.options, talk.wire.options.shown());
        assert_eq!(
            open.options[0].current,
            AgentOptionValue::Choice("dry".to_owned())
        );
        assert!(open.notices.is_empty());
        assert_eq!(talk.written(), ["session/prompt s1 first"]);
    }

    #[test]
    fn a_choice_the_agent_does_not_take_is_told_unless_another_follows() {
        let refused = |meanwhile: Option<ChosenOption>| {
            let mut talk = Talk::new(None, None);
            talk.wire.opening.options = vec![tone("dry")];
            talk.start(&json!({}));
            let options = told_options("small", "plain");
            talk.answer(2, &json!({"sessionId": "s1", "configOptions": options}));
            let again = meanwhile.is_some();
            if let Some(choice) = meanwhile {
                talk.request(HarnessRequest::SetOption(choice));
            }
            let refused = talk.fail(3, -32602, "No such value");
            opened(if again {
                talk.answer(4, &json!({}))
            } else {
                refused
            })
            .unwrap()
        };

        let told = refused(None);
        let replaced = refused(Some(tone("warm")));

        assert_eq!(
            told.notices,
            ["The agent did not take what you chose for TONE: No such value"]
        );
        assert!(replaced.notices.is_empty());
        assert_eq!(
            replaced.options[0].current,
            AgentOptionValue::Choice("warm".to_owned())
        );
    }

    #[test]
    fn a_change_of_an_option_shows_them_all() {
        let mut talk = Talk::new(None, None);
        talk.start(&json!({}));
        // An agent may tell its options before the answer that opens the session.
        let early = talk.update(
            "s1",
            &json!({"sessionUpdate": "config_option_update",
                "configOptions": told_options("small", "plain")}),
        );
        talk.answer(2, &json!({"sessionId": "s1"}));
        let asked = talk.request(HarnessRequest::SetOption(tone("dry")));
        let answer = talk.answer(3, &json!({"configOptions": told_options("large", "dry")}));
        let own = talk.update(
            "s1",
            &json!({"sessionUpdate": "config_option_update",
                "configOptions": told_options("small", "dry")}),
        );
        let gone = talk.request(HarnessRequest::SetOption(ChosenOption {
            option: AgentOptionId::new("gone".to_owned()),
            ..tone("dry")
        }));

        assert!(matches!(early, Received::Ignored));
        assert!(matches!(asked, Requested::Waits(_)));
        let Received::Answer {
            result: Ok(shown), ..
        } = answer
        else {
            panic!("the hub waits for the options: {answer:?}");
        };
        assert_eq!(shown[0]["current"], "dry");
        assert_eq!(shown[1]["current"], "large");
        assert_eq!(message(own), AcpMessage::Options(talk.wire.options.shown()));
        assert!(matches!(gone, Requested::Answered(Err(_))));
    }

    #[test]
    fn a_prompt_waits_for_the_turns_end() {
        let mut talk = Talk::open();
        talk.prompt("one");
        talk.prompt("two");
        assert_eq!(talk.written(), ["session/prompt s1 one"]);

        let first = ended(talk.answer(3, &json!({"stopReason": "end_turn"})));
        assert_eq!(first.1.as_deref(), Some("two"));
        assert_eq!(talk.written(), ["session/prompt s1 two"]);
        let second = ended(talk.answer(4, &json!({"stopReason": "end_turn"})));

        assert_eq!(second.1, None);
        assert!(talk.written().is_empty());
    }

    #[test]
    fn a_stop_ends_the_questions_and_drops_what_waited() {
        let mut talk = Talk::open();
        talk.prompt("one");
        talk.ask_permission(7);
        talk.prompt("two");
        talk.written();

        talk.request(HarnessRequest::Interrupt);
        let late = talk.ask_permission(8);
        assert!(matches!(late, Received::Ignored));
        // The user answered while the stop was on its way.
        let answer = AcpLine::Permission {
            id: AcpRequestId::Number(7),
            option: Some(OptionId::new("once".to_owned())),
        };
        talk.wire.write(answer, &mut talk.out);
        assert_eq!(
            talk.written(),
            ["session/cancel s1", "cancelled", "cancelled"]
        );

        // An agent may tell its own abort as an error.
        let (end, next, dropped) = ended(talk.fail(3, -32603, "aborted"));
        assert_eq!(end, TurnEnd::Stopped);
        assert_eq!((next, dropped), (None, vec!["two".to_owned()]));
        assert!(talk.written().is_empty());
    }

    /// Work the agent left running may still ask, but not after a turn that failed.
    #[test]
    fn a_question_outlives_only_a_turn_that_completed() {
        for (reason, written) in [("end_turn", 0), ("max_tokens", 1)] {
            let mut talk = Talk::open();
            talk.prompt("one");
            talk.ask_permission(7);
            talk.written();
            talk.answer(3, &json!({"stopReason": reason}));
            assert_eq!(talk.written().len(), written, "{reason}");
        }
    }

    impl Talk {
        fn stop(&mut self) -> bool {
            let Requested::Answered(Ok(body)) = self.request(HarnessRequest::Interrupt) else {
                panic!("a stop is answered at once");
            };
            serde_json::from_value::<Interrupted>(body)
                .unwrap()
                .between_turns
        }
    }

    /// The agent goes on by itself once a subagent reports, and no prompt's answer tells the end.
    #[test]
    fn a_stop_between_two_turns_cancels_what_the_agent_does_by_itself() {
        let mut talk = Talk::open();
        talk.prompt("one");
        talk.update("s1", &started("s2"));
        talk.answer(3, &json!({"stopReason": "end_turn"}));
        talk.ask_in("s2", 7);
        talk.written();
        // A subagent's work is none of the agent's.
        talk.update("s2", &said());
        assert!(!talk.stop());
        assert!(talk.written().is_empty());

        talk.update("s1", &said());
        talk.ask_in("s1", 8);
        assert!(talk.stop());
        assert_eq!(talk.written(), ["session/cancel s1", "cancelled"]);

        // An agent that goes on is heard, and can be stopped again.
        assert!(matches!(
            message(talk.update("s1", &said())),
            AcpMessage::Updated(_)
        ));
        assert!(matches!(talk.ask_in("s1", 9), Received::Message(_)));
        assert!(talk.stop());
        assert_eq!(talk.written(), ["session/cancel s1", "cancelled"]);

        // The next prompt goes at once, and starts a turn like any other.
        talk.prompt("two");
        assert!(!talk.stop());
        assert_eq!(
            talk.written(),
            ["session/prompt s1 two", "session/cancel s1"]
        );
        ended(talk.answer(4, &json!({"stopReason": "cancelled"})));
        assert!(!talk.stop());
        assert!(talk.written().is_empty());
    }

    /// Work left running can ask after the turn, and tell nothing else.
    #[test]
    fn a_stop_between_two_turns_ends_the_agents_question() {
        let mut talk = Talk::open();
        talk.prompt("one");
        talk.ask_permission(7);
        talk.answer(3, &json!({"stopReason": "end_turn"}));
        talk.written();

        assert!(talk.stop());

        assert_eq!(talk.written(), ["session/cancel s1", "cancelled"]);
    }

    #[test]
    fn a_stop_before_the_session_opens_stops_the_first_turn() {
        let mut talk = Talk::new(None, None);
        talk.prompt("one");
        talk.request(HarnessRequest::Interrupt);
        talk.start(&json!({}));
        talk.written();
        talk.answer(2, &json!({"sessionId": "s1"}));

        assert_eq!(
            talk.written(),
            ["session/prompt s1 one", "session/cancel s1"]
        );
        // Between turns a stop has nothing to stop.
        ended(talk.answer(3, &json!({"stopReason": "cancelled"})));
        talk.request(HarnessRequest::Interrupt);
        assert!(talk.written().is_empty());
    }

    #[test]
    fn a_turn_ends_however_the_agent_answers() {
        let end = |result: Result<Value, (i64, &str)>| {
            let mut talk = Talk::open();
            talk.prompt("one");
            let received = match result {
                Ok(body) => talk.answer(3, &body),
                Err((code, message)) => talk.fail(3, code, message),
            };
            ended(received).0
        };

        assert_eq!(
            end(Ok(json!("done"))),
            TurnEnd::Answered(PromptAnswer::default())
        );
        assert_eq!(
            end(Err((-32000, "Log in"))),
            TurnEnd::SignedOut("Log in".to_owned())
        );
        assert_eq!(
            end(Err((429, "Too many requests"))),
            TurnEnd::Failed("Too many requests".to_owned())
        );
    }

    #[test]
    fn a_failure_shows_its_detail() {
        let error = |data: Value| {
            told(&RpcError {
                data,
                ..RpcError::new(-32603, "Internal error".to_owned())
            })
        };

        assert_eq!(error(Value::Null), "Internal error");
        assert_eq!(error(json!("no key")), "Internal error: no key");
        assert_eq!(
            error(json!({"details": "no key"})),
            "Internal error: no key"
        );
        assert_eq!(error(json!({"code": 3})), "Internal error");
    }

    #[test]
    fn it_answers_what_no_user_has_to() {
        let mut talk = Talk::open();
        let file = talk.receive(
            &json!({"jsonrpc": "2.0", "id": 1, "method": "fs/read_text_file",
            "params": {"sessionId": "s1", "path": "/etc/passwd"}}),
        );
        let malformed = talk.receive(
            &json!({"jsonrpc": "2.0", "id": 2, "method": "session/request_permission",
            "params": {}}),
        );
        talk.ask_permission(3);
        let withdrawn = talk.receive(&json!({"jsonrpc": "2.0", "method": "$/cancel_request",
            "params": {"requestId": 3}}));
        let unknown = talk.receive(&json!({"jsonrpc": "2.0", "method": "$/cancel_request",
            "params": {"requestId": 9}}));

        assert!(matches!(file, Received::Refused { what } if what == "fs/read_text_file"));
        assert!(matches!(malformed, Received::Unreadable { .. }));
        assert_eq!(
            message(withdrawn),
            AcpMessage::Withdrawn(AcpRequestId::Number(3))
        );
        assert!(matches!(unknown, Received::Ignored));
        assert_eq!(
            talk.written(),
            [UNHANDLED_REQUEST, UNHANDLED_REQUEST, "cancelled"]
        );
    }

    #[test]
    fn it_changes_the_model_and_refuses_what_it_has_no_word_for() {
        let mut talk = Talk::open();
        let none = talk.request(HarnessRequest::SetModel("large".to_owned()));
        let mode = talk.request(HarnessRequest::SetMode(PermissionMode::BypassPermissions));
        let ask = talk.request(HarnessRequest::SetMode(PermissionMode::Default));
        let mut old = Talk::new(None, None);
        old.start(&json!({}));
        old.answer(
            2,
            &json!({"sessionId": "s1", "models": {"currentModelId": "small"}}),
        );
        old.written();
        let Requested::Waits(waits) = old.request(HarnessRequest::SetModel("large".to_owned()))
        else {
            panic!("the agent answers");
        };

        assert!(matches!(none, Requested::Answered(Err(_))));
        assert!(matches!(mode, Requested::Answered(Err(_))));
        assert!(matches!(ask, Requested::Answered(Ok(_))));
        assert_eq!(old.written(), ["session/set_model s1 large"]);
        assert!(matches!(
            old.answer(3, &json!({})),
            Received::Answer { id, result: Ok(_) } if id == waits
        ));
    }

    #[test]
    fn a_title_goes_to_an_agent_that_takes_one() {
        let mut plain = Talk::open();
        plain
            .wire
            .write(AcpLine::Rename("Cart".to_owned()), &mut plain.out);
        let mut early = Talk::new(None, None);
        early
            .wire
            .write(AcpLine::Rename("Cart".to_owned()), &mut early.out);
        early.start(&json!({"sessionCapabilities": {"title": {}}}));
        early.written();
        early.answer(2, &json!({"sessionId": "s1"}));
        let mut titled = Talk::new(None, None);
        titled.start(&json!({"sessionCapabilities": {"title": {}}}));
        titled.answer(2, &json!({"sessionId": "s1"}));
        titled.written();
        titled
            .wire
            .write(AcpLine::Rename("Cart".to_owned()), &mut titled.out);

        assert!(plain.written().is_empty());
        assert_eq!(early.written(), ["session/set_title s1 Cart"]);
        assert_eq!(titled.written(), ["session/set_title s1 Cart"]);
    }

    #[test]
    fn an_image_goes_only_to_an_agent_that_takes_them() {
        let prompt = Prompt {
            text: "Look".to_owned(),
            images: vec![Image {
                media_type: ImageMediaType::Png,
                data: Base64::new("iVBORw0KGgo=".to_owned()),
            }],
        };
        let first = |image: bool| {
            let mut talk = Talk::new(None, None);
            talk.wire
                .write(prompt_line(&prompt).unwrap(), &mut talk.out);
            talk.start(&json!({"promptCapabilities": {"image": image}}));
            talk.out.clear();
            talk.answer(2, &json!({"sessionId": "s1"}));
            let line = talk.out.pop().unwrap().text.unwrap();
            let line: Value = serde_json::from_str(&line).unwrap();
            line.pointer("/params/prompt/0/type").cloned().unwrap()
        };

        assert_eq!(first(true), json!("image"));
        assert_eq!(first(false), json!("text"));
    }

    #[test]
    fn a_clear_goes_on_in_a_new_session_with_the_settings_in_force() {
        let mut talk = Talk::new(None, None);
        talk.wire.opening.title = Some("Cart".to_owned());
        talk.start(&json!({"sessionCapabilities": {"title": {}}}));
        talk.answer(
            2,
            &json!({"sessionId": "s1", "configOptions": model_option("large")}),
        );
        talk.written();

        talk.prompt("/clear");
        assert_eq!(talk.written(), ["session/new"]);
        let late = talk.update(
            "s1",
            &json!({"sessionUpdate": "config_option_update",
            "configOptions": model_option("late")}),
        );
        assert!(matches!(late, Received::Ignored));
        talk.answer(
            3,
            &json!({"sessionId": "s2", "configOptions": model_option("small")}),
        );
        assert_eq!(talk.written(), ["session/set_config_option s2 llm large"]);
        talk.prompt("then this");
        let cleared = talk.answer(4, &json!({"configOptions": model_option("large")}));

        let AcpMessage::Cleared {
            session,
            options,
            next,
            ..
        } = message(cleared)
        else {
            panic!("the agent did not go on in a new session");
        };
        assert_eq!(session.as_str(), "s2");
        assert_eq!(options, talk.wire.options.shown());
        assert_eq!(next.as_deref(), Some("then this"));
        assert_eq!(
            talk.written(),
            ["session/set_title s2 Cart", "session/prompt s2 then this"]
        );
        // Work it left running in the old session gets no answer from the user.
        assert!(matches!(talk.ask_permission(9), Received::Ignored));
        assert_eq!(talk.written(), ["cancelled"]);
    }

    /// The next one has its own settings.
    #[test]
    fn a_session_left_earlier_says_nothing_to_the_next_ones() {
        let mut talk = Talk::open();
        talk.prompt("/clear");
        talk.answer(3, &json!({"sessionId": "s2"}));
        talk.prompt("/clear");

        let late = talk.update(
            "s1",
            &json!({"sessionUpdate": "available_commands_update", "availableCommands": []}),
        );

        assert!(matches!(late, Received::Ignored));
    }

    #[test]
    fn a_choice_a_clear_overtakes_goes_to_the_new_session() {
        let mut talk = Talk::new(None, None);
        talk.start(&json!({}));
        let session =
            |id: &str| json!({"sessionId": id, "configOptions": told_options("small", "plain")});
        talk.answer(2, &session("s1"));
        talk.request(HarnessRequest::SetOption(tone("dry")));
        talk.request(HarnessRequest::SetModel("large".to_owned()));
        talk.prompt("/clear");
        talk.written();

        let answer = talk.answer(3, &json!({"configOptions": told_options("small", "dry")}));
        talk.answer(4, &json!({"configOptions": told_options("large", "dry")}));
        talk.answer(5, &session("s2"));
        talk.answer(6, &json!({"configOptions": told_options("large", "plain")}));
        let cleared = talk.answer(7, &json!({"configOptions": told_options("large", "dry")}));

        assert!(matches!(answer, Received::Answer { result: Ok(_), .. }));
        assert!(matches!(message(cleared), AcpMessage::Cleared { .. }));
        assert_eq!(
            talk.written(),
            [
                "session/set_config_option s2 llm large",
                "session/set_config_option s2 tone dry"
            ]
        );
    }

    #[test]
    fn a_choice_made_during_a_clear_beats_the_one_it_overtook() {
        let mut talk = Talk::new(None, None);
        talk.start(&json!({}));
        let session =
            |id: &str| json!({"sessionId": id, "configOptions": told_options("small", "plain")});
        talk.answer(2, &session("s1"));
        talk.request(HarnessRequest::SetOption(tone("dry")));
        talk.prompt("/clear");
        talk.request(HarnessRequest::SetOption(tone("plain")));
        talk.written();

        talk.answer(3, &json!({"configOptions": told_options("small", "dry")}));
        let cleared = talk.answer(4, &session("s2"));

        assert!(matches!(message(cleared), AcpMessage::Cleared { .. }));
        assert_eq!(talk.written(), Vec::<String>::new());
    }

    /// The card of a question that outlived its turn goes, whether the clear works or not.
    #[test]
    fn a_clear_that_fails_ends_the_questions_too() {
        let mut talk = Talk::open();
        talk.prompt("one");
        talk.ask_permission(7);
        talk.prompt("/clear");
        talk.answer(3, &json!({"stopReason": "end_turn"}));
        talk.written();

        ended(talk.fail(4, -32603, "No room"));

        assert_eq!(talk.written(), ["cancelled"]);
    }

    #[test]
    fn an_agent_that_refuses_a_new_session_stays_in_its_own() {
        let mut talk = Talk::open();
        talk.prompt("/clear ");
        talk.written();

        let (end, next, _) = ended(talk.fail(3, -32603, "No room"));
        talk.prompt("go on");

        let TurnEnd::Failed(why) = end else {
            panic!("the clear worked: {end:?}");
        };
        assert_eq!(why, format!("{NOT_CLEARED}: No room"));
        assert_eq!(next, None);
        assert_eq!(talk.written(), ["session/prompt s1 go on"]);
    }
}
