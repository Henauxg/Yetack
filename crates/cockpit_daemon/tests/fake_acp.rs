//! The fake agent of the Agent Client Protocol, driven through `acp_protocol` as the daemon drives
//! a real one.
#![allow(
    clippy::panic,
    clippy::expect_used,
    clippy::unwrap_used,
    reason = "test code: a failure is a failed test"
)]

use std::io::{BufRead, BufReader, Write};
use std::path::PathBuf;
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::thread;
use std::time::Duration;

use acp_protocol::{
    AgentMessage, AgentNotification, AgentRequest, Answer, ChosenValue, ClientInfo, ClientMessage,
    ClientRequest, ConfigId, ConfigOptions, Content, InitializeAnswer, InitializeParams,
    ModeChoice, ModelChoice, OpenWord, OptionChoice, OptionKind, OptionValue, ParseError,
    PermissionRequest, PromptAnswer, PromptParams, PromptPart, RequestId, RpcError, SessionAnswer,
    SessionId, SessionNew, SessionRef, SessionUpdate, StopReason, ToolCallStatus,
};
use serde_json::Value;
use tempfile::TempDir;

/// How long a line may take on a loaded machine. Only a failing test waits that long.
const TIMEOUT: Duration = Duration::from_secs(30);

/// A fake agent and its folder.
struct Agent {
    child: Child,
    stdin: Option<ChildStdin>,
    lines: Receiver<Result<AgentMessage, ParseError>>,
    home: TempDir,
    last_request: i64,
}

impl Agent {
    fn start(home: TempDir, args: &[&str]) -> Self {
        let mut child = Command::new(env!("CARGO_BIN_EXE_fake-acp"))
            .arg("acp")
            .args(args)
            .env("FAKE_ACP_HOME", home.path())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let stdin = child.stdin.take();
        let stdout = BufReader::new(child.stdout.take().unwrap());
        let (sender, lines) = mpsc::channel();
        thread::spawn(move || {
            let lines = stdout.lines().map_while(Result::ok);
            for line in lines {
                if sender.send(line.parse()).is_err() {
                    break;
                }
            }
        });
        Self {
            child,
            stdin,
            lines,
            home,
            last_request: 0,
        }
    }

    /// Started with `args`, its handshake done and a session open.
    fn with_session(args: &[&str]) -> (Self, SessionId) {
        let mut agent = Self::start(tempfile::tempdir().unwrap(), args);
        agent.handshake();
        let opened = agent.open(new_session()).unwrap();
        (agent, opened.session_id.unwrap())
    }

    fn handshake(&mut self) -> InitializeAnswer {
        let info = ClientInfo {
            name: "test".to_owned(),
            title: "Test".to_owned(),
            version: "1".to_owned(),
        };
        let answer = self
            .ask(ClientRequest::Initialize(InitializeParams::new(info)))
            .unwrap();
        answer.try_into().unwrap()
    }

    /// Opens a session, and reads the commands that follow.
    fn open(&mut self, request: ClientRequest) -> Result<SessionAnswer, RpcError> {
        let answer = self.ask(request)?;
        assert!(matches!(self.update(), SessionUpdate::Commands(commands) if commands.len() == 1));
        Ok(answer.try_into().unwrap())
    }

    fn send(&mut self, message: &ClientMessage) {
        let line = message.to_line().unwrap();
        self.stdin
            .as_mut()
            .unwrap()
            .write_all(line.as_bytes())
            .unwrap();
    }

    fn message(&self) -> Result<AgentMessage, ParseError> {
        self.lines.recv_timeout(TIMEOUT).expect("a line in time")
    }

    fn request(&mut self, request: ClientRequest) -> RequestId {
        self.last_request += 1;
        let id = RequestId::Number(self.last_request);
        self.send(&ClientMessage::request(id.clone(), request));
        id
    }

    /// Sends a request, whose answer is the next line.
    fn ask(&mut self, request: ClientRequest) -> Result<Value, RpcError> {
        let asked = self.request(request);
        self.answer_to(&asked)
    }

    fn answer_to(&self, asked: &RequestId) -> Result<Value, RpcError> {
        match self.message().unwrap() {
            AgentMessage::Answer(Answer { id, result }) => {
                assert_eq!(id, *asked);
                result
            }
            other => panic!("expected an answer: {other:?}"),
        }
    }

    fn update(&self) -> SessionUpdate {
        match self.message().unwrap() {
            AgentMessage::Notification(AgentNotification::SessionUpdated(updated)) => {
                updated.update
            }
            other => panic!("expected an update: {other:?}"),
        }
    }

    fn prompt(&mut self, session: &SessionId, text: &str) -> RequestId {
        self.request(prompt(session, text))
    }

    /// What the agent says next.
    fn said(&self) -> String {
        let SessionUpdate::AgentMessage(chunk) = self.update() else {
            panic!("expected a message");
        };
        let Content::Text(text) = chunk.content else {
            panic!("expected text");
        };
        text
    }

    fn ended(&self, prompt: &RequestId) -> StopReason {
        let answer = PromptAnswer::try_from(self.answer_to(prompt).unwrap()).unwrap();
        match answer.stop_reason {
            Some(OpenWord::Known(reason)) => reason,
            other => panic!("unknown reason {other:?}"),
        }
    }

    /// The permission request that follows the call's start.
    fn permission(&self) -> (RequestId, PermissionRequest) {
        assert!(matches!(self.update(), SessionUpdate::ToolCall(_)));
        match self.message().unwrap() {
            AgentMessage::Request {
                id,
                request: AgentRequest::Permission(asked),
            } => (id, asked),
            other => panic!("expected a permission request: {other:?}"),
        }
    }
}

impl Drop for Agent {
    fn drop(&mut self) {
        // It may have ended already, and nothing is left to do when it cannot be killed.
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn new_session() -> ClientRequest {
    ClientRequest::SessionNew(SessionNew {
        cwd: PathBuf::from("/srv/shop"),
        mcp_servers: Vec::new(),
    })
}

fn session_ref(session: &SessionId) -> SessionRef {
    SessionRef {
        session_id: session.clone(),
        cwd: PathBuf::from("/srv/shop"),
        mcp_servers: Vec::new(),
    }
}

fn prompt(session: &SessionId, text: &str) -> ClientRequest {
    ClientRequest::Prompt(PromptParams {
        session_id: session.clone(),
        prompt: vec![PromptPart::Text {
            text: text.to_owned(),
        }],
    })
}

#[test]
fn it_refuses_a_session_before_the_handshake() {
    let mut agent = Agent::start(tempfile::tempdir().unwrap(), &[]);

    let refused = agent.ask(new_session());

    assert_eq!(refused.unwrap_err().message, "Not initialized");
}

#[test]
fn it_echoes_a_prompt_and_refuses_a_second_one_meanwhile() {
    let (mut agent, session) = Agent::with_session(&[]);
    let echo = agent.prompt(&session, "Hello there");
    assert_eq!(agent.said(), "Echo: Hello there");
    assert_eq!(agent.ended(&echo), StopReason::EndTurn);

    let slow = agent.prompt(&session, "slow");
    assert!(matches!(agent.update(), SessionUpdate::ToolCall(_)));
    let meanwhile = agent.ask(prompt(&session, "second"));
    agent.send(&ClientMessage::cancel(session));

    assert_eq!(meanwhile.unwrap_err().message, "a prompt already runs");
    assert_eq!(agent.ended(&slow), StopReason::Cancelled);
}

#[test]
fn it_asks_for_permission_and_takes_an_option_or_none() {
    let (mut agent, session) = Agent::with_session(&[]);
    for (kind, status, said) in [
        (
            Some(OptionKind::AllowOnce),
            ToolCallStatus::Completed,
            "Picked: once",
        ),
        (
            Some(OptionKind::RejectOnce),
            ToolCallStatus::Failed,
            "Picked: no",
        ),
        (None, ToolCallStatus::Failed, "Picked: none"),
    ] {
        let turn = agent.prompt(&session, "approve");
        let (id, asked) = agent.permission();
        let option = kind.map(|kind| asked.option(kind).unwrap().id.clone());
        agent.send(&ClientMessage::permission(id, option));

        let SessionUpdate::ToolCallUpdate(call) = agent.update() else {
            panic!("expected the call's end");
        };
        assert_eq!(call.id, asked.tool_call.id);
        assert_eq!(call.status, Some(OpenWord::Known(status)));
        assert_eq!(agent.said(), said);
        assert_eq!(agent.ended(&turn), StopReason::EndTurn);
    }
}

#[test]
fn it_takes_a_question_back() {
    let (mut agent, session) = Agent::with_session(&[]);

    let turn = agent.prompt(&session, "withdraw");
    let (id, _) = agent.permission();
    assert_eq!(
        agent.message().unwrap(),
        AgentMessage::Notification(AgentNotification::RequestCancelled(id.clone()))
    );
    agent.send(&ClientMessage::permission(id, None));

    assert!(matches!(agent.update(), SessionUpdate::ToolCallUpdate(_)));
    assert_eq!(agent.said(), "Picked: none");
    assert_eq!(agent.ended(&turn), StopReason::EndTurn);
}

#[test]
fn it_takes_up_a_session_that_had_a_prompt() {
    let (mut agent, session) = Agent::with_session(&[]);
    let unprompted = agent.ask(ClientRequest::SessionResume(session_ref(&session)));
    let turn = agent.prompt(&session, "Hello");
    agent.said();
    agent.ended(&turn);

    let resumed = agent.open(ClientRequest::SessionResume(session_ref(&session)));

    assert_eq!(unprompted.unwrap_err().message, "Resource not found");
    assert_eq!(resumed.unwrap().session_id, None);
}

#[test]
fn an_old_one_repeats_the_conversation_and_names_its_models() {
    let mut agent = Agent::start(tempfile::tempdir().unwrap(), &["--old"]);
    let told = agent.handshake().capabilities;
    let opened = agent.open(new_session()).unwrap();
    let session = opened.session_id.unwrap();
    std::fs::write(agent.home.path().join(session.as_str()), "").unwrap();

    let load = agent.request(ClientRequest::SessionLoad(session_ref(&session)));
    let repeated = [agent.update(), agent.update(), agent.update()];
    let said = agent.said();
    agent.answer_to(&load).unwrap();
    agent.update();
    let mode = agent.ask(ClientRequest::SetMode(ModeChoice {
        session_id: session.clone(),
        mode: "plan".to_owned(),
    }));
    let model = agent.ask(ClientRequest::SetModel(ModelChoice {
        session_id: session,
        model: "other-model".to_owned(),
    }));

    assert!(told.load_session && !told.session.resume && !told.prompt.image);
    assert_eq!(opened.models.unwrap().current, "fake-model");
    assert_eq!(opened.modes.unwrap().current, "ask");
    assert!(matches!(
        repeated,
        [
            SessionUpdate::UserMessage(_),
            SessionUpdate::ToolCall(_),
            SessionUpdate::ToolCallUpdate(_),
        ]
    ));
    assert_eq!(said, "An old answer.");
    mode.unwrap();
    model.unwrap();
}

#[test]
fn it_changes_its_model() {
    let (mut agent, session) = Agent::with_session(&[]);
    let choose = |value: &str| {
        ClientRequest::SetOption(OptionChoice {
            session_id: session.clone(),
            option: ConfigId::new("llm".to_owned()),
            value: ChosenValue::Value {
                value: value.to_owned(),
            },
        })
    };

    let changed = agent.ask(choose("other-model")).unwrap();
    let refused = agent.ask(choose("no-model"));

    let options = ConfigOptions::try_from(changed).unwrap();
    assert!(matches!(
        options.config_options.get(1).map(|option| &option.value),
        Some(OptionValue::Select { current, .. }) if current == "other-model"
    ));
    assert_eq!(refused.unwrap_err().message, "No such model");
}

#[test]
fn it_fails_as_an_agent_without_a_login() {
    let home = tempfile::tempdir().unwrap();
    std::fs::write(home.path().join("signed_out"), "").unwrap();
    let mut agent = Agent::start(home, &[]);
    agent.handshake();
    let closed = agent.ask(new_session());
    std::fs::remove_file(agent.home.path().join("signed_out")).unwrap();
    let session = agent.open(new_session()).unwrap().session_id.unwrap();

    let turn = agent.prompt(&session, "nologin");
    let failed = agent.answer_to(&turn);

    assert_eq!(closed.unwrap_err().code, RpcError::AUTH_REQUIRED);
    assert_eq!(failed.unwrap_err().code, RpcError::AUTH_REQUIRED);
}

#[test]
fn it_writes_garbage_and_asks_what_no_one_serves() {
    let (mut agent, session) = Agent::with_session(&[]);

    let garbage = agent.prompt(&session, "garbage");
    assert!(matches!(agent.message(), Err(ParseError::NotJson(_))));
    assert!(matches!(agent.update(), SessionUpdate::Unknown(_)));
    assert_eq!(agent.said(), "Done.");
    agent.ended(&garbage);
    let unknown = agent.prompt(&session, "unknown");
    let AgentMessage::Request {
        id,
        request: AgentRequest::Unknown { method, .. },
    } = agent.message().unwrap()
    else {
        panic!("expected a request no one knows");
    };
    let error = RpcError::new(RpcError::METHOD_NOT_FOUND, "no".to_owned());
    agent.send(&ClientMessage::refusal(id, error));

    assert_eq!(method, "fs/read_text_file");
    assert_eq!(agent.said(), "Refused.");
    assert_eq!(agent.ended(&unknown), StopReason::EndTurn);
}

#[test]
fn it_exits_when_its_stdin_closes() {
    let (mut agent, _) = Agent::with_session(&[]);

    agent.stdin = None;
    let closed = agent.lines.recv_timeout(TIMEOUT);

    assert!(matches!(closed, Err(RecvTimeoutError::Disconnected)));
    assert!(agent.child.wait().unwrap().success());
}

#[test]
fn it_forks_a_session_in_its_own_folder() {
    let (mut agent, session) = Agent::with_session(&["--fork"]);
    let turn = agent.prompt(&session, "Hello");
    agent.said();
    agent.ended(&turn);
    let mut elsewhere = session_ref(&session);
    elsewhere.cwd = elsewhere.cwd.join("other");

    let forked = agent.ask(ClientRequest::SessionFork(session_ref(&session)));
    let refused = agent.ask(ClientRequest::SessionFork(elsewhere));

    let forked = SessionAnswer::try_from(forked.unwrap()).unwrap();
    assert!(forked.session_id.is_some_and(|fork| fork != session));
    assert_eq!(
        refused.unwrap_err().message,
        "The session has another folder"
    );
}
