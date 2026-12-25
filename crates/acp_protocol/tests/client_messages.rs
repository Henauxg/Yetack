#![allow(
    clippy::panic,
    clippy::expect_used,
    clippy::unwrap_used,
    reason = "test code: a failure is a failed test"
)]

//! What the caller writes, compared with the fixtures.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use acp_protocol::{
    ChosenValue, ClientInfo, ClientMessage, ClientRequest, ConfigId, EnvVariable, FieldId,
    FieldValue, FormAnswer, InitializeParams, McpServer, ModeChoice, ModelChoice, OptionChoice,
    OptionId, PromptParams, PromptPart, RequestId, RpcError, SessionClose, SessionId,
    SessionListParams, SessionNew, SessionRef, SessionTitle, SwitchType,
};
use serde_json::Value;

fn fixtures() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/client")
}

fn fixture(name: &str) -> Value {
    let path = fixtures().join(name).with_extension("json");
    serde_json::from_str(&std::fs::read_to_string(path).expect("the fixture exists")).unwrap()
}

fn session() -> SessionId {
    SessionId::new("session-1".to_owned())
}

fn session_ref() -> SessionRef {
    SessionRef {
        session_id: session(),
        cwd: PathBuf::from("/srv/shop"),
        mcp_servers: Vec::new(),
    }
}

fn filled_form() -> FormAnswer {
    let choices = vec!["sat".to_owned(), "sun".to_owned()];
    let values = [
        ("again", FieldValue::Switch(true)),
        ("days", FieldValue::Choices(choices)),
        ("hours", FieldValue::Integer(3)),
        ("ratio", FieldValue::Number(0.5)),
        ("store", FieldValue::Text("sqlite".to_owned())),
    ];
    let content = values.map(|(field, value)| (FieldId::new(field.to_owned()), value));
    FormAnswer::Accept {
        content: BTreeMap::from(content),
    }
}

fn requests() -> Vec<(&'static str, ClientRequest)> {
    let info = ClientInfo {
        name: "yetack".to_owned(),
        title: "Yetack".to_owned(),
        version: "0.6.0".to_owned(),
    };
    let server = McpServer {
        name: "yetack".to_owned(),
        command: "/opt/yetack/bin/yetack".to_owned(),
        args: vec!["mcp".to_owned()],
        env: vec![EnvVariable {
            name: "YETACK_AGENT".to_owned(),
            value: "7".to_owned(),
        }],
    };
    let prompt = vec![
        PromptPart::Image {
            data: "iVBORw0KGgo=".to_owned(),
            mime_type: "image/png".to_owned(),
        },
        PromptPart::Text {
            text: "Fix the cart".to_owned(),
        },
    ];
    vec![
        (
            "initialize",
            ClientRequest::Initialize(InitializeParams::new(info)),
        ),
        (
            "session_new",
            ClientRequest::SessionNew(SessionNew {
                cwd: PathBuf::from("/srv/shop"),
                mcp_servers: vec![server],
            }),
        ),
        (
            "session_resume",
            ClientRequest::SessionResume(session_ref()),
        ),
        ("session_load", ClientRequest::SessionLoad(session_ref())),
        ("session_fork", ClientRequest::SessionFork(session_ref())),
        (
            "session_close",
            ClientRequest::SessionClose(SessionClose {
                session_id: SessionId::new("session-2".to_owned()),
            }),
        ),
        (
            "session_list",
            ClientRequest::SessionList(SessionListParams {
                cursor: Some("page-2".to_owned()),
            }),
        ),
        (
            "session_list_first",
            ClientRequest::SessionList(SessionListParams::default()),
        ),
        (
            "prompt",
            ClientRequest::Prompt(PromptParams {
                session_id: session(),
                prompt,
            }),
        ),
        (
            "set_option",
            ClientRequest::SetOption(OptionChoice {
                session_id: session(),
                option: ConfigId::new("model".to_owned()),
                value: ChosenValue::Value {
                    value: "local/example-coder".to_owned(),
                },
            }),
        ),
        (
            "set_switch",
            ClientRequest::SetOption(OptionChoice {
                session_id: session(),
                option: ConfigId::new("web".to_owned()),
                value: ChosenValue::Switch {
                    kind: SwitchType::Boolean,
                    value: false,
                },
            }),
        ),
        (
            "set_mode",
            ClientRequest::SetMode(ModeChoice {
                session_id: session(),
                mode: "plan".to_owned(),
            }),
        ),
        (
            "set_title",
            ClientRequest::SetTitle(SessionTitle {
                session_id: session(),
                title: "Cart".to_owned(),
            }),
        ),
        (
            "set_model",
            ClientRequest::SetModel(ModelChoice {
                session_id: session(),
                model: "example-pro".to_owned(),
            }),
        ),
    ]
}

#[test]
fn every_message_is_written_as_its_fixture() {
    let mut messages: Vec<(&str, ClientMessage)> = requests()
        .into_iter()
        .map(|(name, request)| (name, ClientMessage::request(RequestId::Number(1), request)))
        .collect();
    messages.extend([
        ("cancel", ClientMessage::cancel(session())),
        (
            "permission_selected",
            ClientMessage::permission(RequestId::Number(7), Some(OptionId::new("once".to_owned()))),
        ),
        (
            "permission_cancelled",
            ClientMessage::permission(RequestId::Text("request-8".to_owned()), None),
        ),
        (
            "form_accepted",
            ClientMessage::form(RequestId::Number(4), filled_form()),
        ),
        (
            "form_declined",
            ClientMessage::form(RequestId::Number(4), FormAnswer::Decline),
        ),
        (
            "form_cancelled",
            ClientMessage::form(RequestId::Number(4), FormAnswer::Cancel),
        ),
        (
            "refusal",
            ClientMessage::refusal(
                RequestId::Number(10),
                RpcError::new(
                    RpcError::METHOD_NOT_FOUND,
                    "Yetack does not serve fs/read_text_file".to_owned(),
                ),
            ),
        ),
    ]);

    let written: BTreeSet<String> = messages
        .iter()
        .map(|(name, _)| (*name).to_owned())
        .collect();
    let on_disk: BTreeSet<String> = std::fs::read_dir(fixtures())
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
    let prompt = ClientRequest::Prompt(PromptParams {
        session_id: session(),
        prompt: vec![PromptPart::Text {
            text: "first\nsecond".to_owned(),
        }],
    });

    let line = ClientMessage::request(RequestId::Number(1), prompt)
        .to_line()
        .unwrap();

    assert_eq!(line.matches('\n').count(), 1);
    assert!(line.ends_with('\n'));
}
