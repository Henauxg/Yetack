//! The fake `codex`, driven through `codex_protocol` as the daemon drives the real one.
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

use codex_protocol::{
    Account, AccountAnswer, Answer, ApprovalDecision, ClientInfo, ClientMessage, ClientRequest,
    DeviceCodeLogin, ErrorKind, InitializeParams, ItemStatus, LoginStart, McpRuntimeStatus,
    McpServerList, McpServerListParams, McpStartupStatus, ModelList, ModelListParams, Notification,
    OpenWord, ParseError, PromptTag, QuestionAnswer, RateLimitsAnswer, RequestId, RpcError,
    ServerMessage, ServerRequest, SkillList, SkillListParams, ThreadAnswer, ThreadId, ThreadItem,
    ThreadList, ThreadListParams, ThreadOptions, ThreadRef, ThreadResume, ThreadStart, TurnAnswer,
    TurnId, TurnInterrupt, TurnList, TurnListParams, TurnStart, TurnStatus, TurnSteer, UserContent,
    UserInput,
};
use serde_json::Value;

/// How long a line may take on a loaded machine. Only a failing test waits that long.
const TIMEOUT: Duration = Duration::from_secs(30);

/// A fake `codex` and its config folder.
struct Codex {
    child: Child,
    stdin: Option<ChildStdin>,
    lines: Receiver<Result<ServerMessage, ParseError>>,
    home: tempfile::TempDir,
    last_request: i64,
}

impl Codex {
    fn start() -> Self {
        let home = tempfile::tempdir().unwrap();
        let mut child = Command::new(env!("CARGO_BIN_EXE_fake-codex"))
            .arg("app-server")
            .env("CODEX_HOME", home.path())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let stdin = child.stdin.take();
        let stdout = BufReader::new(child.stdout.take().unwrap());
        let (sender, lines) = mpsc::channel();
        thread::spawn(move || {
            for line in stdout.lines().map_while(Result::ok) {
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

    /// Started, with its handshake done and a thread open.
    fn with_thread() -> (Self, ThreadId) {
        let mut codex = Self::start();
        codex.handshake();
        let options = ThreadOptions {
            cwd: Some(PathBuf::from("/srv/shop")),
            ..ThreadOptions::default()
        };
        let answer = codex
            .ask(ClientRequest::ThreadStart(ThreadStart::new(options)))
            .unwrap();
        let thread = ThreadAnswer::try_from(answer).unwrap().thread.id;
        assert!(matches!(
            codex.notification(),
            Notification::ThreadStarted(started) if started.id == thread
        ));
        (codex, thread)
    }

    fn handshake(&mut self) {
        let info = ClientInfo {
            name: "test".to_owned(),
            version: "1".to_owned(),
        };
        self.ask(ClientRequest::Initialize(InitializeParams::new(info)))
            .unwrap();
        self.send(&ClientMessage::initialized());
    }

    fn send(&mut self, message: &ClientMessage) {
        let line = message.to_line().unwrap();
        self.stdin
            .as_mut()
            .unwrap()
            .write_all(line.as_bytes())
            .unwrap();
    }

    fn message(&self) -> Result<ServerMessage, ParseError> {
        self.lines.recv_timeout(TIMEOUT).expect("a line in time")
    }

    /// Sends a request, whose answer is the next line.
    fn ask(&mut self, request: ClientRequest) -> Result<Value, RpcError> {
        self.last_request += 1;
        let id = RequestId::Number(self.last_request);
        self.send(&ClientMessage::request(id.clone(), request));
        match self.message().unwrap() {
            ServerMessage::Answer(Answer { id: of, result }) => {
                assert_eq!(of, id);
                result
            }
            other => panic!("expected an answer: {other:?}"),
        }
    }

    fn notification(&self) -> Notification {
        match self.message().unwrap() {
            ServerMessage::Notification(notification) => notification,
            other => panic!("expected a notification: {other:?}"),
        }
    }

    fn request(&self) -> (RequestId, ServerRequest) {
        match self.message().unwrap() {
            ServerMessage::Request { id, request } => (id, request),
            other => panic!("expected a request: {other:?}"),
        }
    }

    /// Sends a prompt, and reads up to its item.
    fn prompt(&mut self, thread: &ThreadId, text: &str) -> TurnId {
        let tag = PromptTag::new("prompt-1".to_owned());
        let answer = self
            .ask(ClientRequest::TurnStart(TurnStart {
                thread_id: thread.clone(),
                input: input(text),
                tag: tag.clone(),
                model: None,
                effort: None,
                approval_policy: None,
                approvals_reviewer: None,
                sandbox_policy: None,
            }))
            .unwrap();
        let turn = TurnAnswer::try_from(answer).unwrap().turn.id;
        assert!(matches!(
            self.notification(),
            Notification::TurnStarted { turn: started, .. } if started.id == turn
        ));
        let ThreadItem::UserMessage(echo) = self.item() else {
            panic!("expected the prompt");
        };
        assert_eq!(echo.tag, Some(tag));
        turn
    }

    /// The next item that ends. Skips the starts.
    fn item(&self) -> ThreadItem {
        loop {
            match self.notification() {
                Notification::ItemStarted(_) => {}
                Notification::ItemCompleted(event) => return event.item,
                other => panic!("expected an item: {other:?}"),
            }
        }
    }

    /// What the agent says, then how the turn ends.
    fn said(&self) -> String {
        let ThreadItem::AgentMessage(message) = self.item() else {
            panic!("expected a message");
        };
        assert!(matches!(self.notification(), Notification::TokenUsage(_)));
        assert_eq!(self.ended(), TurnStatus::Completed);
        message.text
    }

    fn ended(&self) -> TurnStatus {
        match self.notification() {
            Notification::TurnCompleted { turn, .. } => match turn.status {
                OpenWord::Known(status) => status,
                OpenWord::Unknown(word) => panic!("unknown status {word}"),
            },
            other => panic!("expected the turn's end: {other:?}"),
        }
    }

    fn resolved(&self, id: &RequestId) {
        assert!(matches!(
            self.notification(),
            Notification::RequestResolved(resolved) if resolved.request_id == *id
        ));
    }
}

impl Drop for Codex {
    fn drop(&mut self) {
        // It may have ended already, and nothing is left to do when it cannot be killed.
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn input(text: &str) -> Vec<UserInput> {
    vec![UserInput::Text {
        text: text.to_owned(),
    }]
}

#[test]
fn it_refuses_a_request_before_the_handshake() {
    let mut codex = Codex::start();

    let early = codex.ask(ClientRequest::AccountRead {});
    codex.handshake();
    let after = codex.ask(ClientRequest::AccountRead {});

    assert_eq!(early.unwrap_err().message, "Not initialized");
    assert!(after.is_ok());
}

#[test]
fn it_answers_a_prompt() {
    let (mut codex, thread) = Codex::with_thread();

    codex.prompt(&thread, "Hello there");

    assert_eq!(codex.said(), "Echo: Hello there");
}

#[test]
fn it_ends_when_its_input_closes() {
    let (mut codex, _) = Codex::with_thread();

    codex.stdin = None;
    let closed = codex.lines.recv_timeout(TIMEOUT);

    assert!(matches!(closed, Err(RecvTimeoutError::Disconnected)));
    assert!(codex.child.wait().unwrap().success());
}

#[test]
fn a_command_waits_for_its_approval() {
    for (decision, status, said) in [
        (ApprovalDecision::Accept, ItemStatus::Completed, "Allowed."),
        (ApprovalDecision::Decline, ItemStatus::Declined, "Denied."),
    ] {
        let (mut codex, thread) = Codex::with_thread();
        codex.prompt(&thread, "approve");
        let Notification::ItemStarted(started) = codex.notification() else {
            panic!("expected the command");
        };
        let ThreadItem::CommandExecution(command) = started.item else {
            panic!("expected a command");
        };
        let (id, ServerRequest::CommandApproval(asked)) = codex.request() else {
            panic!("expected an approval");
        };

        codex.send(&ClientMessage::approval(id.clone(), decision));

        assert_eq!(asked.item_id, command.id);
        codex.resolved(&id);
        let ThreadItem::CommandExecution(ended) = codex.item() else {
            panic!("expected the command");
        };
        assert_eq!(ended.status, OpenWord::Known(status));
        assert_eq!(codex.said(), said);
    }
}

#[test]
fn a_cancelled_change_ends_the_turn() {
    let (mut codex, thread) = Codex::with_thread();
    codex.prompt(&thread, "change notes.md");
    let Notification::ItemStarted(started) = codex.notification() else {
        panic!("expected the change");
    };
    let ThreadItem::FileChange(change) = started.item else {
        panic!("expected a change of files");
    };
    let (id, ServerRequest::FileChangeApproval(asked)) = codex.request() else {
        panic!("expected an approval");
    };

    codex.send(&ClientMessage::approval(
        id.clone(),
        ApprovalDecision::Cancel,
    ));

    assert_eq!(asked.item_id, change.id);
    assert!(change.changes.first().unwrap().path.ends_with("notes.md"));
    codex.resolved(&id);
    assert_eq!(codex.ended(), TurnStatus::Interrupted);
}

#[test]
fn a_tool_of_an_mcp_server_waits_for_its_approval() {
    for (decision, status, said) in [
        (ApprovalDecision::Accept, ItemStatus::Completed, "Allowed."),
        (ApprovalDecision::Decline, ItemStatus::Failed, "Denied."),
    ] {
        let (mut codex, thread) = Codex::with_thread();
        codex.prompt(&thread, "tool");
        assert!(matches!(codex.notification(), Notification::ItemStarted(_)));
        let (id, ServerRequest::Elicitation(asked)) = codex.request() else {
            panic!("expected an elicitation");
        };

        codex.send(&ClientMessage::tool_approval(id.clone(), decision));

        assert_eq!(asked.server_name, "tracker");
        assert_eq!(asked.tool.unwrap().name, "list_issues");
        codex.resolved(&id);
        let ThreadItem::McpToolCall(call) = codex.item() else {
            panic!("expected the call");
        };
        assert_eq!(call.status, OpenWord::Known(status));
        assert_eq!(codex.said(), said);
    }
}

/// Its items and its turn come under its own thread, between the calls of its parent.
#[test]
fn a_subagent_works_in_its_own_thread() {
    let (mut codex, thread) = Codex::with_thread();
    codex.prompt(&thread, "subagent count to two");
    let ThreadItem::CollabAgentToolCall(spawn) = codex.item() else {
        panic!("expected the subagent's start");
    };
    let child = spawn.receiver_thread_ids.first().unwrap();

    let mut of_child = Vec::new();
    loop {
        match codex.notification() {
            Notification::ItemCompleted(event) if event.thread_id == *child => {
                of_child.push(event.item);
            }
            Notification::TurnCompleted { thread, .. } => {
                assert_eq!(thread, *child);
                break;
            }
            _ => {}
        }
    }

    assert!(matches!(
        of_child.as_slice(),
        [ThreadItem::UserMessage(task), ThreadItem::AgentMessage(answer)]
            if task.tag.is_none() && answer.text == "Did: count to two"
    ));
    assert!(matches!(codex.item(), ThreadItem::CollabAgentToolCall(_)));
    assert_eq!(codex.said(), "Subagent done.");
}

#[test]
fn a_question_gets_its_answer() {
    let (mut codex, thread) = Codex::with_thread();
    codex.prompt(&thread, "question");
    let (id, ServerRequest::Questions(asked)) = codex.request() else {
        panic!("expected a question");
    };

    let picked = asked.questions.first().unwrap();
    let answers = QuestionAnswer::default().with(picked, vec!["SQLite".to_owned()]);
    codex.send(&ClientMessage::questions(id.clone(), answers));

    codex.resolved(&id);
    assert_eq!(codex.said(), r#"Answered: ["SQLite"]"#);
}

#[test]
fn a_request_no_client_serves_is_refused() {
    let (mut codex, thread) = Codex::with_thread();
    codex.prompt(&thread, "unknown");
    let (id, ServerRequest::Unknown { method, .. }) = codex.request() else {
        panic!("expected an unknown request");
    };

    let error = RpcError {
        code: RpcError::METHOD_NOT_FOUND,
        message: "not served".to_owned(),
    };
    codex.send(&ClientMessage::refusal(id.clone(), error));

    assert_eq!(method, "item/tool/call");
    codex.resolved(&id);
    assert_eq!(codex.said(), "Refused: not served");
}

#[test]
fn a_slow_turn_takes_a_prompt_and_an_interrupt() {
    let (mut codex, thread) = Codex::with_thread();
    let turn = codex.prompt(&thread, "slow");
    let steer = |expected: TurnId| {
        ClientRequest::TurnSteer(TurnSteer {
            thread_id: thread.clone(),
            expected_turn_id: expected,
            input: input("And use cents"),
            tag: PromptTag::new("prompt-2".to_owned()),
        })
    };
    let interrupt = || {
        ClientRequest::TurnInterrupt(TurnInterrupt {
            thread_id: thread.clone(),
            turn_id: turn.clone(),
        })
    };

    let stale = codex.ask(steer(TurnId::new("turn-99".to_owned())));
    codex.ask(steer(turn.clone())).unwrap();
    let steered = codex.item();
    codex.ask(interrupt()).unwrap();
    let ended = codex.ended();
    let idle = codex.ask(interrupt());

    assert!(stale.is_err());
    assert!(matches!(
        steered,
        ThreadItem::UserMessage(prompt) if prompt.tag == Some(PromptTag::new("prompt-2".to_owned()))
    ));
    assert_eq!(ended, TurnStatus::Interrupted);
    assert_eq!(idle.unwrap_err().message, "no active turn to interrupt");
}

#[test]
fn an_interrupt_withdraws_an_approval() {
    let (mut codex, thread) = Codex::with_thread();
    let turn = codex.prompt(&thread, "approve");
    codex.notification();
    let (id, _) = codex.request();

    codex
        .ask(ClientRequest::TurnInterrupt(TurnInterrupt {
            thread_id: thread,
            turn_id: turn,
        }))
        .unwrap();

    codex.resolved(&id);
    assert_eq!(codex.ended(), TurnStatus::Interrupted);
}

#[test]
fn a_task_list_and_garbage() {
    let (mut codex, thread) = Codex::with_thread();

    codex.prompt(&thread, "plan");
    let Notification::PlanUpdated(plan) = codex.notification() else {
        panic!("expected a task list");
    };
    let planned = codex.said();
    codex.prompt(&thread, "garbage");
    let not_json = codex.message();
    let unheard_of = codex.message();

    assert_eq!(plan.steps.len(), 2);
    assert_eq!(planned, "Planned.");
    assert!(matches!(not_json, Err(ParseError::NotJson(_))));
    assert!(matches!(unheard_of, Ok(ServerMessage::Unknown(_))));
    assert_eq!(codex.said(), "After the garbage.");
}

#[test]
fn a_turn_without_a_login_fails() {
    let (mut codex, thread) = Codex::with_thread();
    codex.prompt(&thread, "nologin");

    let Notification::TurnCompleted { turn, .. } = codex.notification() else {
        panic!("expected the turn's end");
    };

    assert_eq!(turn.status, OpenWord::Known(TurnStatus::Failed));
    let kind = turn.error.unwrap().kind;
    assert_eq!(kind, Some(OpenWord::Known(ErrorKind::Unauthorized)));
}

#[test]
fn a_thread_is_resumed_and_compacted() {
    let mut codex = Codex::start();
    codex.handshake();
    let thread = ThreadId::new("thread-from-before".to_owned());
    let resume = || {
        let resume = ThreadResume::new(thread.clone(), ThreadOptions::default());
        ClientRequest::ThreadResume(resume)
    };

    let unknown = codex.ask(resume());
    std::fs::write(codex.home.path().join("thread-from-before.json"), "{}").unwrap();
    let answer = codex.ask(resume()).unwrap();
    codex
        .ask(ClientRequest::ThreadCompact(ThreadRef {
            thread_id: thread.clone(),
        }))
        .unwrap();
    let started = codex.notification();

    assert!(unknown.is_err());
    assert_eq!(ThreadAnswer::try_from(answer).unwrap().thread.id, thread);
    assert!(matches!(started, Notification::TurnStarted { .. }));
    assert_eq!(codex.item(), ThreadItem::ContextCompaction);
    assert_eq!(codex.ended(), TurnStatus::Completed);
}

#[test]
fn a_sign_in_ends_once_the_account_exists() {
    let mut codex = Codex::start();
    codex.handshake();
    let account = |codex: &mut Codex| {
        let answer = codex.ask(ClientRequest::AccountRead {}).unwrap();
        AccountAnswer::try_from(answer).unwrap().account
    };

    let before = account(&mut codex);
    let answer = codex
        .ask(ClientRequest::LoginStart(LoginStart::ChatgptDeviceCode))
        .unwrap();
    let login = DeviceCodeLogin::try_from(answer).unwrap();
    std::fs::write(
        codex.home.path().join("account.json"),
        r#"{"type": "chatgpt", "email": "sam@example.com", "planType": "plus"}"#,
    )
    .unwrap();
    let Notification::LoginCompleted(completed) = codex.notification() else {
        panic!("expected the sign-in's end");
    };
    let changed = codex.notification();
    let after = account(&mut codex);

    assert_eq!(before, None);
    assert_eq!(login.user_code, "ABCD-1234");
    assert_eq!(completed.login_id, Some(login.login_id));
    assert!(completed.success);
    assert_eq!(changed, Notification::AccountUpdated);
    assert!(matches!(after, Some(Account::Chatgpt(chatgpt)) if chatgpt.plan_type == "plus"));
}

#[test]
fn it_lists_its_mcp_servers_and_starts_those_that_failed() {
    let (mut codex, thread) = Codex::with_thread();
    let list = |codex: &mut Codex, cursor: Option<String>| {
        let params = McpServerListParams::new(thread.clone(), cursor);
        let answer = codex.ask(ClientRequest::McpServerList(params)).unwrap();
        McpServerList::try_from(answer).unwrap()
    };
    let none = list(&mut codex, None);
    std::fs::write(
        codex.home.path().join("mcp_servers.json"),
        r#"[[{"name": "tracker", "runtimeStatus": "connected"}],
            [{"name": "wiki", "runtimeStatus": "failed", "toolsError": "no answer"}]]"#,
    )
    .unwrap();

    let first = list(&mut codex, None);
    let failed = list(&mut codex, first.next_cursor.clone());
    codex.ask(ClientRequest::McpServerReload).unwrap();
    let told = [codex.notification(), codex.notification()];
    let connected = list(&mut codex, first.next_cursor.clone());

    assert_eq!((none.servers.len(), none.next_cursor), (0, None));
    assert_eq!(first.servers.len(), 1);
    let status = |list: &McpServerList| {
        list.servers
            .first()
            .and_then(|server| server.runtime_status.clone())
    };
    let word = |status: McpRuntimeStatus| Some(OpenWord::Known(status));
    assert_eq!(status(&failed), word(McpRuntimeStatus::Failed));
    assert_eq!(status(&connected), word(McpRuntimeStatus::Connected));
    let words = told.map(|notification| match notification {
        Notification::McpStartup(startup) => (startup.name, startup.status),
        other => panic!("expected a server's start: {other:?}"),
    });
    assert_eq!(
        words,
        [McpStartupStatus::Starting, McpStartupStatus::Ready]
            .map(|status| ("wiki".to_owned(), OpenWord::Known(status)))
    );
}

#[test]
fn it_lists_its_skills_and_says_that_they_changed() {
    let (mut codex, thread) = Codex::with_thread();
    let list = |codex: &mut Codex| {
        let params = SkillListParams {
            folders: vec![PathBuf::from("/srv/shop")],
            force_reload: false,
        };
        let answer = codex.ask(ClientRequest::SkillList(params)).unwrap();
        let folders = SkillList::try_from(answer).unwrap().folders;
        let skills = folders.into_iter().flat_map(|folder| folder.skills);
        skills.map(|skill| skill.name).collect::<Vec<String>>()
    };
    let none = list(&mut codex);
    std::fs::write(
        codex.home.path().join("skills.json"),
        r#"[{"name": "review", "description": "Reviews the changes",
            "path": "/skills/review/SKILL.md", "scope": "user", "enabled": true}]"#,
    )
    .unwrap();

    codex.prompt(&thread, "skills");
    let told = codex.notification();
    let said = codex.said();

    assert!(none.is_empty());
    assert_eq!(list(&mut codex), ["review"]);
    assert!(matches!(told, Notification::SkillsChanged));
    assert_eq!(said, "Changed them.");
}

#[test]
fn it_keeps_the_turns_of_a_thread() {
    let (mut codex, thread) = Codex::with_thread();
    for (prompt, answer) in [("One", "Echo: One"), ("Two", "Echo: Two")] {
        codex.prompt(&thread, prompt);
        assert_eq!(codex.said(), answer);
    }

    let list = ClientRequest::ThreadList(ThreadListParams::new(None, 25));
    let listed = ThreadList::try_from(codex.ask(list).unwrap()).unwrap();
    let mut turns = |cursor: Option<String>| {
        let params = TurnListParams::new(thread.clone(), cursor, 1);
        let answer = codex.ask(ClientRequest::TurnList(params)).unwrap();
        TurnList::try_from(answer).unwrap()
    };
    let last = turns(None);
    let first = turns(last.next_cursor.clone());

    let previews: Vec<&str> = listed
        .threads
        .iter()
        .map(|thread| thread.preview.as_str())
        .collect();
    assert_eq!((previews, listed.next_cursor), (vec!["One"], None));
    assert_eq!(first.next_cursor, None);
    let prompts = |list: &TurnList| {
        let items = list.turns.iter().flat_map(|turn| &turn.items);
        items
            .filter_map(|item| match &item.item {
                ThreadItem::UserMessage(message) => Some(message.content.clone()),
                _ => None,
            })
            .collect::<Vec<Vec<UserContent>>>()
    };
    let said = |text: &str| {
        vec![vec![UserContent::Text {
            text: text.to_owned(),
        }]]
    };
    assert_eq!(prompts(&last), said("Two"));
    assert_eq!(prompts(&first), said("One"));
}

#[test]
fn it_refuses_a_thread_another_codex_has_open() {
    let mut codex = Codex::start();
    codex.handshake();
    for (name, content) in [
        ("thread-from-before.json", "{}"),
        ("open.json", r#"["thread-from-before"]"#),
    ] {
        std::fs::write(codex.home.path().join(name), content).unwrap();
    }

    let resume = ThreadResume::new(
        ThreadId::new("thread-from-before".to_owned()),
        ThreadOptions::default(),
    );
    let refused = codex.ask(ClientRequest::ThreadResume(resume)).unwrap_err();

    assert!(refused.message.contains("already has an active writer"));
}

#[test]
fn it_lists_a_model_and_the_plans_limits() {
    let mut codex = Codex::start();
    codex.handshake();

    let models = codex
        .ask(ClientRequest::ModelList(ModelListParams::default()))
        .unwrap();
    let signed_out = codex.ask(ClientRequest::RateLimitsRead);
    std::fs::write(
        codex.home.path().join("rate_limits.json"),
        r#"{"primary": {"usedPercent": 42, "windowDurationMins": 300}}"#,
    )
    .unwrap();
    let limits = codex.ask(ClientRequest::RateLimitsRead).unwrap();

    assert_eq!(ModelList::try_from(models).unwrap().models.len(), 1);
    assert!(signed_out.is_err());
    let primary = RateLimitsAnswer::try_from(limits)
        .unwrap()
        .rate_limits
        .primary;
    assert_eq!(primary.unwrap().used_percent, 42);
}
