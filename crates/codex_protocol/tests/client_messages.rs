#![allow(
    clippy::panic,
    clippy::expect_used,
    clippy::unwrap_used,
    reason = "test code: a failure is a failed test"
)]

//! What the caller writes, compared with the fixtures.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use codex_protocol::{
    ApprovalDecision, ApprovalPolicy, ApprovalsReviewer, ClientInfo, ClientMessage, ClientRequest,
    InitializeParams, LoginCancel, LoginId, LoginStart, McpServerListParams, ModelListParams,
    PromptTag, QuestionAnswer, ReasoningEffort, RequestId, RpcError, SandboxMode, SandboxPolicy,
    ServerMessage, ServerRequest, SkillListParams, ThreadFork, ThreadId, ThreadListParams,
    ThreadName, ThreadOptions, ThreadRef, ThreadResume, ThreadStart, TurnId, TurnInterrupt,
    TurnListParams, TurnStart, TurnSteer, UserInput,
};
use serde_json::{Value, json};
use strum::VariantArray;

fn fixtures() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures")
}

fn fixture(name: &str) -> Value {
    let path = fixtures().join("client").join(name).with_extension("json");
    serde_json::from_str(&std::fs::read_to_string(path).expect("the fixture exists")).unwrap()
}

fn thread() -> ThreadId {
    ThreadId::new("thread-1".to_owned())
}

fn turn() -> TurnId {
    TurnId::new("turn-1".to_owned())
}

fn text(text: &str) -> UserInput {
    UserInput::Text {
        text: text.to_owned(),
    }
}

fn options() -> ThreadOptions {
    ThreadOptions {
        cwd: Some(PathBuf::from("/srv/shop")),
        model: Some("gpt-example".to_owned()),
        approval_policy: Some(ApprovalPolicy::OnRequest),
        approvals_reviewer: Some(ApprovalsReviewer::AutoReview),
        sandbox: Some(SandboxMode::WorkspaceWrite),
    }
}

/// The questions of the server's fixture, answered.
fn answers() -> QuestionAnswer {
    let line = std::fs::read_to_string(fixtures().join("server/questions.json")).unwrap();
    let ServerMessage::Request {
        request: ServerRequest::Questions(asked),
        ..
    } = line.parse().unwrap()
    else {
        panic!("not questions");
    };
    let [database, password] = asked.questions.as_slice() else {
        panic!("expected two questions");
    };
    QuestionAnswer::default()
        .with(database, vec!["SQLite".to_owned()])
        .with(password, vec!["made up".to_owned()])
}

#[test]
fn every_message_is_written_as_its_fixture() {
    let info = ClientInfo {
        name: "yetack".to_owned(),
        version: "0.6.0".to_owned(),
    };
    let requests = [
        (
            "initialize",
            ClientRequest::Initialize(InitializeParams::new(info)),
        ),
        (
            "thread_start",
            ClientRequest::ThreadStart(ThreadStart::new(options())),
        ),
        (
            "thread_start_after_clear",
            ClientRequest::ThreadStart(ThreadStart::after_clear(options())),
        ),
        (
            "thread_start_with_defaults",
            ClientRequest::ThreadStart(ThreadStart::new(ThreadOptions::default())),
        ),
        (
            "thread_resume",
            ClientRequest::ThreadResume(ThreadResume::new(thread(), options())),
        ),
        (
            "thread_fork",
            ClientRequest::ThreadFork(ThreadFork::new(thread(), ThreadOptions::default())),
        ),
        (
            "thread_fork_ephemeral",
            ClientRequest::ThreadFork(ThreadFork::ephemeral(thread(), ThreadOptions::default())),
        ),
        (
            "thread_name",
            ClientRequest::ThreadName(ThreadName {
                thread_id: thread(),
                name: "Cart totals".to_owned(),
            }),
        ),
        (
            "thread_compact",
            ClientRequest::ThreadCompact(ThreadRef {
                thread_id: thread(),
            }),
        ),
        (
            "thread_archive",
            ClientRequest::ThreadArchive(ThreadRef {
                thread_id: thread(),
            }),
        ),
        (
            "thread_unarchive",
            ClientRequest::ThreadUnarchive(ThreadRef {
                thread_id: thread(),
            }),
        ),
        (
            "thread_unsubscribe",
            ClientRequest::ThreadUnsubscribe(ThreadRef {
                thread_id: thread(),
            }),
        ),
        (
            "turn_start",
            ClientRequest::TurnStart(TurnStart {
                thread_id: thread(),
                input: vec![
                    text("Fix the cart"),
                    UserInput::Image {
                        url: "data:image/png;base64,iVBORw0KGgo=".to_owned(),
                    },
                    UserInput::LocalImage {
                        path: PathBuf::from("/tmp/cart.png"),
                    },
                ],
                tag: PromptTag::new("prompt-1".to_owned()),
                model: Some("gpt-example".to_owned()),
                effort: Some(ReasoningEffort::new("minimal".to_owned())),
                approval_policy: Some(ApprovalPolicy::Never),
                approvals_reviewer: Some(ApprovalsReviewer::User),
                sandbox_policy: Some(SandboxMode::DangerFullAccess.into()),
            }),
        ),
        (
            "turn_start_with_skill",
            ClientRequest::TurnStart(TurnStart {
                thread_id: thread(),
                input: vec![
                    text("/tidy the cart"),
                    UserInput::Skill {
                        name: "tidy".to_owned(),
                        path: PathBuf::from("/srv/shop/.agents/skills/tidy/SKILL.md"),
                    },
                ],
                tag: PromptTag::new("prompt-1".to_owned()),
                model: None,
                effort: None,
                approval_policy: None,
                approvals_reviewer: None,
                sandbox_policy: None,
            }),
        ),
        (
            "turn_steer",
            ClientRequest::TurnSteer(TurnSteer {
                thread_id: thread(),
                expected_turn_id: turn(),
                input: vec![text("Use cents")],
                tag: PromptTag::new("prompt-2".to_owned()),
            }),
        ),
        (
            "turn_interrupt",
            ClientRequest::TurnInterrupt(TurnInterrupt {
                thread_id: thread(),
                turn_id: turn(),
            }),
        ),
        (
            "model_list",
            ClientRequest::ModelList(ModelListParams::default()),
        ),
        (
            "model_list_next_page",
            ClientRequest::ModelList(ModelListParams {
                cursor: Some("page-2".to_owned()),
            }),
        ),
        (
            "thread_list",
            ClientRequest::ThreadList(ThreadListParams::new(None, 50)),
        ),
        (
            "thread_list_next_page",
            ClientRequest::ThreadList(ThreadListParams::new(Some("page-2".to_owned()), 50)),
        ),
        (
            "turn_list",
            ClientRequest::TurnList(TurnListParams::new(thread(), None, 20)),
        ),
        (
            "turn_list_next_page",
            ClientRequest::TurnList(TurnListParams::new(thread(), Some("page-2".to_owned()), 20)),
        ),
        (
            "skill_list",
            ClientRequest::SkillList(SkillListParams {
                folders: vec![PathBuf::from("/srv/shop")],
                force_reload: true,
            }),
        ),
        (
            "mcp_server_list",
            ClientRequest::McpServerList(McpServerListParams::new(thread(), None)),
        ),
        (
            "mcp_server_list_next_page",
            ClientRequest::McpServerList(McpServerListParams::new(
                thread(),
                Some("page-2".to_owned()),
            )),
        ),
        ("mcp_server_reload", ClientRequest::McpServerReload),
        ("config_read", ClientRequest::ConfigRead {}),
        ("account_read", ClientRequest::AccountRead {}),
        (
            "login_start",
            ClientRequest::LoginStart(LoginStart::ChatgptDeviceCode),
        ),
        (
            "login_cancel",
            ClientRequest::LoginCancel(LoginCancel {
                login_id: LoginId::new("login-1".to_owned()),
            }),
        ),
        ("rate_limits_read", ClientRequest::RateLimitsRead),
    ];
    let mut messages: Vec<(&str, ClientMessage)> = requests
        .into_iter()
        .map(|(name, request)| (name, ClientMessage::request(RequestId::Number(1), request)))
        .collect();
    messages.extend([
        ("initialized", ClientMessage::initialized()),
        (
            "approval_command",
            ClientMessage::approval(RequestId::Number(7), ApprovalDecision::Accept),
        ),
        (
            "approval_file_change",
            ClientMessage::approval(
                RequestId::Text("request-8".to_owned()),
                ApprovalDecision::Decline,
            ),
        ),
        (
            "tool_approval",
            ClientMessage::tool_approval(RequestId::Number(11), ApprovalDecision::Accept),
        ),
        (
            "tool_denial",
            ClientMessage::tool_approval(RequestId::Number(11), ApprovalDecision::Decline),
        ),
        (
            "questions",
            ClientMessage::questions(RequestId::Number(9), answers()),
        ),
        (
            "refusal",
            ClientMessage::refusal(
                RequestId::Number(10),
                RpcError {
                    code: RpcError::METHOD_NOT_FOUND,
                    message: "Yetack does not serve item/tool/call".to_owned(),
                },
            ),
        ),
    ]);

    let written: BTreeSet<String> = messages
        .iter()
        .map(|(name, _)| (*name).to_owned())
        .collect();
    let on_disk: BTreeSet<String> = std::fs::read_dir(fixtures().join("client"))
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .map(|path| path.file_stem().unwrap().to_str().unwrap().to_owned())
        .collect();
    assert_eq!(written, on_disk);
    for (name, message) in messages {
        let line = message.to_line().unwrap();
        let value: Value = serde_json::from_str(&line).unwrap();
        assert_eq!(value, fixture(name), "{name}");
    }
}

#[test]
fn a_line_is_one_line_of_json() {
    let steer = ClientRequest::TurnSteer(TurnSteer {
        thread_id: thread(),
        expected_turn_id: turn(),
        input: vec![text("first\nsecond")],
        tag: PromptTag::new("prompt-1".to_owned()),
    });

    let line = ClientMessage::request(RequestId::Number(1), steer)
        .to_line()
        .unwrap();

    assert_eq!(line.matches('\n').count(), 1);
    assert!(line.ends_with('\n'));
}

#[test]
fn words_are_pinned() {
    fn words<W: VariantArray + serde::Serialize>() -> Vec<Value> {
        W::VARIANTS
            .iter()
            .map(|word| serde_json::to_value(word).unwrap())
            .collect()
    }
    let policies = [
        SandboxPolicy::ReadOnly,
        SandboxPolicy::WorkspaceWrite,
        SandboxPolicy::DangerFullAccess,
    ];

    assert_eq!(words::<ApprovalDecision>(), ["accept", "decline", "cancel"]);
    assert_eq!(
        words::<ApprovalPolicy>(),
        ["untrusted", "on-request", "never"]
    );
    assert_eq!(words::<ApprovalsReviewer>(), ["user", "auto_review"]);
    assert_eq!(
        words::<SandboxMode>(),
        ["read-only", "workspace-write", "danger-full-access"]
    );
    assert_eq!(
        serde_json::to_value(policies).unwrap(),
        json!([{"type": "readOnly"}, {"type": "workspaceWrite"}, {"type": "dangerFullAccess"}])
    );
}
