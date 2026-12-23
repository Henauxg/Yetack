#![allow(
    clippy::panic,
    clippy::expect_used,
    clippy::unwrap_used,
    reason = "test code: a failure is a failed test"
)]

//! What an agent writes, read from the fixtures.

use std::path::{Path, PathBuf};

use acp_protocol::{
    AgentCapabilities, AgentMessage, AgentNotification, AgentRequest, Chunk, ConfigOptions,
    ConfigValue, Content, FieldKind, FieldOption, FormRequest, InitializeAnswer, Location,
    MessageId, OpenWord, OptionCategory, OptionKind, OptionValue, ParseError, PlanStatus,
    PromptAnswer, RequestId, RpcError, SessionAnswer, SessionList, SessionUpdate, StopReason,
    TokenCounts, ToolCall, ToolCallContent, ToolCallStatus, ToolKind,
};
use serde_json::{Value, json};

fn text(folder: &str, name: &str) -> String {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures")
        .join(folder)
        .join(name)
        .with_extension("json");
    std::fs::read_to_string(path).expect("the fixture exists")
}

fn message(name: &str) -> AgentMessage {
    text("agent", name)
        .parse()
        .unwrap_or_else(|error| panic!("{name} does not parse: {error}"))
}

/// The update a line carries, which names the session of every fixture.
fn read_update(line: &str) -> Result<SessionUpdate, ParseError> {
    let AgentMessage::Notification(AgentNotification::SessionUpdated(updated)) = line.parse()?
    else {
        panic!("not an update: {line}");
    };
    assert_eq!(updated.session_id.as_str(), "session-1");
    Ok(updated.update)
}

fn update(name: &str) -> SessionUpdate {
    read_update(&text("agent", name)).unwrap()
}

/// An update with these fields.
fn made(fields: &Value) -> Result<SessionUpdate, ParseError> {
    let line = json!({"jsonrpc": "2.0", "method": "session/update",
        "params": {"sessionId": "session-1", "update": fields}});
    read_update(&line.to_string())
}

fn answer(name: &str) -> Value {
    serde_json::from_str(&text("answers", name)).unwrap()
}

fn call(update: SessionUpdate) -> ToolCall {
    match update {
        SessionUpdate::ToolCall(call) | SessionUpdate::ToolCallUpdate(call) => call,
        other => panic!("not a tool call: {other:?}"),
    }
}

#[test]
fn every_message_reads() {
    let folder = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/agent");
    let mut unknown = Vec::new();
    for entry in std::fs::read_dir(folder).unwrap() {
        let path = entry.unwrap().path();
        let name = path.file_stem().unwrap().to_str().unwrap().to_owned();
        if matches!(message(&name), AgentMessage::Unknown(_)) {
            unknown.push(name);
        }
    }
    assert_eq!(unknown, ["unknown_notification"]);
}

#[test]
fn the_pieces_of_messages() {
    assert_eq!(
        update("user_message"),
        SessionUpdate::UserMessage(Chunk {
            content: Content::Text("Fix the cart".to_owned()),
            message_id: None,
        })
    );
    assert_eq!(
        update("agent_message"),
        SessionUpdate::AgentMessage(Chunk {
            content: Content::Text("The total is ".to_owned()),
            message_id: Some(MessageId::new("message-1".to_owned())),
        })
    );
    assert!(matches!(
        update("agent_thought"),
        SessionUpdate::AgentThought(_)
    ));
    let content = |name| match update(name) {
        SessionUpdate::AgentMessage(chunk) => chunk.content,
        other => panic!("not a message: {other:?}"),
    };
    assert_eq!(
        content("message_link"),
        Content::Link {
            name: "cart.rs".to_owned(),
            uri: "file:///srv/shop/src/cart.rs".to_owned(),
        }
    );
    assert_eq!(
        content("message_resource"),
        Content::Resource {
            uri: "file:///srv/shop/notes.md".to_owned(),
            text: "# Notes".to_owned(),
        }
    );
    assert_eq!(content("message_image"), Content::Other("image".to_owned()));
}

#[test]
fn a_tool_call_starts_and_ends() {
    let started = call(update("tool_call"));
    let bare = call(update("tool_call_bare"));
    let done = call(update("tool_call_done"));

    assert_eq!(started.id.as_str(), "call-1");
    assert_eq!(started.title.as_deref(), Some("cargo test"));
    assert_eq!(started.name.as_deref(), Some("shell"));
    assert_eq!(started.kind, Some(OpenWord::Known(ToolKind::Execute)));
    assert_eq!(
        started.status,
        Some(OpenWord::Known(ToolCallStatus::InProgress))
    );
    assert_eq!(started.raw_input, json!({"command": "cargo test"}));
    assert_eq!(
        started.locations,
        Some(vec![Location {
            path: PathBuf::from("/srv/shop")
        }])
    );
    assert_eq!((bare.kind, bare.status, bare.content), (None, None, None));
    assert_eq!(done.title, None);
    assert_eq!(
        done.content,
        Some(vec![ToolCallContent::Content(Content::Text(
            "12 passed".to_owned()
        ))])
    );
}

#[test]
fn a_tool_call_changes_files() {
    let edit = call(update("tool_call_edit"));
    let terminal = call(update("tool_call_terminal"));

    assert_eq!(
        edit.content,
        Some(vec![
            ToolCallContent::Diff {
                path: PathBuf::from("/srv/shop/src/cart.rs"),
                old_text: Some("let tax = 2;\n".to_owned()),
                new_text: "let tax = 1;\n".to_owned(),
            },
            ToolCallContent::Diff {
                path: PathBuf::from("/srv/shop/src/tax.rs"),
                old_text: None,
                new_text: "pub const TAX: u32 = 1;\n".to_owned(),
            }
        ])
    );
    assert_eq!(
        terminal.content,
        Some(vec![ToolCallContent::Other("terminal".to_owned())])
    );
}

#[test]
fn a_plan_commands_and_usage() {
    let SessionUpdate::Plan(entries) = update("plan") else {
        panic!("not a plan");
    };
    let SessionUpdate::Commands(commands) = update("commands") else {
        panic!("not commands");
    };
    let SessionUpdate::Usage(usage) = update("usage") else {
        panic!("not a usage");
    };

    let statuses: Vec<_> = entries.iter().map(|entry| entry.status.clone()).collect();
    assert_eq!(
        statuses,
        [
            PlanStatus::Completed,
            PlanStatus::InProgress,
            PlanStatus::Pending
        ]
        .map(|status| Some(OpenWord::Known(status)))
    );
    let names: Vec<&str> = commands
        .iter()
        .map(|command| command.name.as_str())
        .collect();
    assert_eq!(names, ["compact", "review"]);
    assert_eq!((usage.used, usage.size), (1540, 200_000));
    let cost = usage.cost.unwrap();
    assert!((cost.amount - 0.012).abs() < f64::EPSILON);
    assert_eq!(cost.currency, "USD");
}

#[test]
fn a_permission_request_and_its_end() {
    let AgentMessage::Request {
        id,
        request: AgentRequest::Permission(asked),
    } = message("permission")
    else {
        panic!("not a permission request");
    };

    assert_eq!(id, RequestId::Number(0));
    let option = |kind| asked.option(kind).map(|option| option.id.as_str());
    assert_eq!(option(OptionKind::AllowOnce), Some("once"));
    assert_eq!(option(OptionKind::AllowAlways), Some("always"));
    assert_eq!(option(OptionKind::RejectOnce), Some("reject"));
    assert_eq!(option(OptionKind::RejectAlways), None);
    assert_eq!(asked.tool_call.id.as_str(), "call-3");
    assert_eq!(
        message("cancel_request"),
        AgentMessage::Notification(AgentNotification::RequestCancelled(RequestId::Number(0)))
    );
}

fn form(name: &str) -> FormRequest {
    let AgentMessage::Request {
        request: AgentRequest::Form(form),
        ..
    } = message(name)
    else {
        panic!("not a form");
    };
    form
}

#[test]
fn a_form_keeps_its_fields_in_their_order() {
    let asked = form("form");
    let option = |value: &str, title: &str, description: Option<&str>| FieldOption {
        value: value.to_owned(),
        title: title.to_owned(),
        description: description.map(str::to_owned),
    };
    let bare = |value: &str| option(value, value, None);

    let fields: Vec<(&str, &FieldKind)> = asked
        .fields
        .iter()
        .map(|field| (field.id.as_str(), &field.kind))
        .collect();

    assert_eq!(asked.message, "Questions");
    assert_eq!(asked.tool_call.unwrap().as_str(), "call-1");
    assert_eq!(
        fields,
        [
            (
                "store",
                &FieldKind::Choice(vec![
                    option("sqlite", "SQLite", Some("One file")),
                    option("redis", "Redis", None),
                ])
            ),
            ("store_custom", &FieldKind::Text),
            (
                "days",
                &FieldKind::Choices(vec![
                    option("sat", "Saturday", None),
                    option("sun", "Sunday", None),
                ])
            ),
            (
                "colors",
                &FieldKind::Choices(vec![bare("red"), bare("blue")])
            ),
            (
                "size",
                &FieldKind::Choice(vec![bare("small"), bare("large")])
            ),
            ("hours", &FieldKind::Integer),
            ("ratio", &FieldKind::Number),
            ("again", &FieldKind::Switch),
        ]
    );
    assert_eq!(asked.fields[0].title.as_deref(), Some("Store"));
    assert_eq!(
        asked.fields[0].description.as_deref(),
        Some("Where do the rates go?")
    );
    assert_eq!(form("form_empty").fields, []);
    let required = asked.fields.iter().filter(|field| field.required);
    let required: Vec<&str> = required.map(|field| field.id.as_str()).collect();
    assert_eq!(required, ["store"]);
}

#[test]
fn a_required_name_that_does_not_read_leaves_the_others_required() {
    let line = json!({"jsonrpc": "2.0", "id": 4, "method": "elicitation/create",
        "params": {"mode": "form", "sessionId": "session-1", "message": "Where?",
            "requestedSchema": {"type": "object", "properties": {"city": {"type": "string"}},
                "required": [null, "city"]}}});

    let AgentMessage::Request {
        request: AgentRequest::Form(asked),
        ..
    } = line.to_string().parse().unwrap()
    else {
        panic!("not a form");
    };

    assert!(asked.fields[0].required);
}

/// The caller must refuse what it cannot show, or the agent waits forever.
#[test]
fn a_question_that_is_no_form_does_not_read() {
    let ask = |params: Value| {
        let line = json!({"jsonrpc": "2.0", "id": 4, "method": "elicitation/create",
            "params": params});
        line.to_string().parse::<AgentMessage>()
    };

    let address = ask(
        json!({"mode": "url", "sessionId": "session-1", "message": "Sign in",
        "elicitationId": "e1", "url": "https://example.com/connect"}),
    );
    let new_kind = ask(
        json!({"mode": "form", "sessionId": "session-1", "message": "Where?",
        "requestedSchema": {"type": "object", "properties": {"place": {"type": "map"}}}}),
    );

    for read in [address, new_kind] {
        assert!(matches!(
            read,
            Err(ParseError::MalformedMessage {
                request_id: Some(RequestId::Number(4)),
                ..
            })
        ));
    }
}

#[test]
fn the_answer_to_initialize() {
    let told = InitializeAnswer::try_from(answer("initialize")).unwrap();
    let bare = InitializeAnswer::try_from(answer("initialize_bare")).unwrap();

    assert_eq!(told.protocol_version, 1);
    let agent = told.agent.unwrap();
    assert_eq!(agent.title.as_deref(), Some("Example Agent"));
    assert_eq!(agent.version.as_deref(), Some("2.6.0"));
    assert!(told.capabilities.load_session);
    assert!(told.capabilities.session.resume);
    assert!(told.capabilities.session.list);
    assert!(!told.capabilities.session.title);
    assert!(told.capabilities.prompt.image);
    assert_eq!(told.auth_methods[0].name, "Log in with Example");
    assert_eq!(bare.agent, None);
    assert_eq!(bare.capabilities, AgentCapabilities::default());
}

#[test]
fn the_options_of_a_session() {
    let session = SessionAnswer::try_from(answer("session_new")).unwrap();
    let changed = ConfigOptions::try_from(answer("set_option")).unwrap();

    assert_eq!(session.session_id.unwrap().as_str(), "session-1");
    let [model, mode, web] = session.config_options.as_slice() else {
        panic!("expected three options");
    };
    assert_eq!(model.category, Some(OpenWord::Known(OptionCategory::Model)));
    assert_eq!(
        model.value,
        OptionValue::Select {
            current: "local/example-coder".to_owned(),
            values: vec![
                ConfigValue {
                    value: "local/example-coder".to_owned(),
                    name: "Local / Example Coder".to_owned(),
                    description: None,
                    group: None,
                },
                ConfigValue {
                    value: "cloud/example-pro".to_owned(),
                    name: "Cloud / Example Pro".to_owned(),
                    description: Some("Slower".to_owned()),
                    group: None,
                }
            ],
        }
    );
    let OptionValue::Select { values, .. } = &mode.value else {
        panic!("the mode is a choice");
    };
    let groups: Vec<_> = values.iter().map(|value| value.group.as_deref()).collect();
    assert_eq!(groups, [Some("Own"), Some("Own")]);
    assert_eq!(web.value, OptionValue::Switch(true));
    assert_eq!(changed.config_options.len(), 1);
    assert_eq!(
        update("options_changed"),
        SessionUpdate::ConfigOptions(changed)
    );
}

/// An option of a newer type, or of a category no one knows.
#[test]
fn an_unknown_option_does_not_hide_the_others() {
    let options = json!([
        {"id": "a", "name": "Level", "type": "slider", "currentValue": 3},
        {"id": "b", "name": "Tone", "type": "select", "category": "tone", "currentValue": "dry",
            "options": [{"value": "dry", "name": "Dry"}]},
        {"id": "c", "type": "select"},
    ]);
    let answer = json!({"sessionId": "session-1", "configOptions": options});

    let read = SessionAnswer::try_from(answer).unwrap().config_options;

    let [level, tone] = read.as_slice() else {
        panic!("the option without a name goes: {read:?}");
    };
    assert_eq!(level.value, OptionValue::Other);
    assert_eq!(tone.category, Some(OpenWord::Unknown("tone".to_owned())));
}

#[test]
fn a_session_without_an_id_or_with_models_the_old_way() {
    let old = SessionAnswer::try_from(answer("session_new_old_models")).unwrap();
    let resumed = SessionAnswer::try_from(answer("session_resume")).unwrap();

    let modes = old.modes.unwrap();
    assert_eq!((modes.current.as_str(), modes.modes.len()), ("default", 1));
    assert_eq!(
        update("mode_changed"),
        SessionUpdate::CurrentMode("plan".to_owned())
    );
    let models = old.models.unwrap();
    assert_eq!(models.current, "example-pro");
    assert_eq!(models.models[1].id, "example-flash");
    assert!(old.config_options.is_empty());
    assert_eq!(resumed.session_id, None);
    assert_eq!(
        SessionAnswer::try_from(Value::Null).unwrap(),
        SessionAnswer::default()
    );
}

/// A session without a folder cannot be taken up.
#[test]
fn a_page_of_sessions() {
    let page = SessionList::try_from(answer("session_list")).unwrap();
    let empty = SessionList::try_from(json!({"sessions": []})).unwrap();

    let [cart, docs] = page.sessions.as_slice() else {
        panic!("expected two sessions: {page:?}");
    };
    assert_eq!(cart.session_id.as_str(), "session-2");
    assert_eq!(cart.cwd, Path::new("/srv/shop"));
    assert_eq!(cart.title.as_deref(), Some("Fix the cart"));
    assert_eq!(cart.updated_at.as_deref(), Some("2026-03-04T10:00:00.250Z"));
    assert_eq!((&docs.title, &docs.updated_at), (&None, &None));
    assert_eq!(page.next_cursor.as_deref(), Some("page-2"));
    assert_eq!(empty, SessionList::default());
}

#[test]
fn a_turn_ends() {
    let ended = PromptAnswer::try_from(answer("prompt")).unwrap();
    let with_usage = PromptAnswer::try_from(answer("prompt_with_usage")).unwrap();

    assert_eq!(
        ended.stop_reason,
        Some(OpenWord::Known(StopReason::EndTurn))
    );
    assert_eq!(ended.usage, None);
    assert_eq!(
        with_usage.stop_reason,
        Some(OpenWord::Known(StopReason::MaxTokens))
    );
    assert_eq!(
        with_usage.usage,
        Some(TokenCounts {
            input_tokens: 1200,
            output_tokens: 340,
            cached_read_tokens: 900,
            cached_write_tokens: 0,
        })
    );
}

#[test]
fn words_of_a_newer_agent_keep_their_text() {
    let unknown = call(
        made(
            &json!({"sessionUpdate": "tool_call", "toolCallId": "call-1", "title": "Browse",
            "kind": "browse", "status": "queued", "content": [{"type": "chart"}]}),
        )
        .unwrap(),
    );
    let ended = PromptAnswer::try_from(json!({"stopReason": "paused"})).unwrap();

    assert_eq!(unknown.kind, Some(OpenWord::Unknown("browse".to_owned())));
    assert_eq!(unknown.status, Some(OpenWord::Unknown("queued".to_owned())));
    assert_eq!(
        unknown.content,
        Some(vec![ToolCallContent::Other("chart".to_owned())])
    );
    assert_eq!(
        ended.stop_reason,
        Some(OpenWord::Unknown("paused".to_owned()))
    );
}

/// One option no one knows must not cost the user the others.
#[test]
fn an_option_of_a_new_kind_leaves_the_others() {
    let line = json!({"jsonrpc": "2.0", "id": "ask", "method": "session/request_permission",
    "params": {"sessionId": "session-1", "toolCall": {"toolCallId": "call-1"}, "options": [
        {"optionId": "session", "name": "This session", "kind": "allow_session"},
        {"name": "No id"},
        {"optionId": "once", "name": "Once", "kind": "allow_once"},
    ]}});

    let AgentMessage::Request {
        request: AgentRequest::Permission(asked),
        ..
    } = line.to_string().parse().unwrap()
    else {
        panic!("not a permission request");
    };

    assert_eq!(asked.options.len(), 2);
    assert!(asked.option(OptionKind::AllowOnce).is_some());
}

#[test]
fn a_field_of_another_shape_reads_as_missing() {
    let odd = call(
        made(
            &json!({"sessionUpdate": "tool_call_update", "toolCallId": "call-1",
            "title": 3, "status": null, "content": "text", "locations": [{"file": "a"}]}),
        )
        .unwrap(),
    );

    assert_eq!((odd.title, odd.status, odd.content), (None, None, None));
    assert_eq!(odd.locations, Some(Vec::new()));
}

#[test]
fn a_line_without_what_it_needs_is_an_error() {
    let no_id = made(&json!({"sessionUpdate": "tool_call", "title": "Browse"}));
    let request = json!({"jsonrpc": "2.0", "id": 4, "method": "session/request_permission",
        "params": {"sessionId": "session-1"}});
    let garbage = "Checking for updates...".parse::<AgentMessage>();

    let error = no_id.unwrap_err().to_string();
    assert!(error.contains("`tool_call` update"), "{error}");
    assert!(matches!(
        request.to_string().parse::<AgentMessage>(),
        Err(ParseError::MalformedMessage {
            request_id: Some(RequestId::Number(4)),
            ..
        })
    ));
    assert!(matches!(garbage, Err(ParseError::NotJson(_))));
}

#[test]
fn an_answer_and_a_failure() {
    let read = |line: Value| line.to_string().parse::<AgentMessage>().unwrap();

    let AgentMessage::Answer(empty) = read(json!({"jsonrpc": "2.0", "id": 3, "result": null}))
    else {
        panic!("not an answer");
    };
    let AgentMessage::Answer(failed) = read(json!({"jsonrpc": "2.0", "id": 3, "error": {
        "code": -32000, "message": "Authentication required", "data": {"why": "no key"}}}))
    else {
        panic!("not an answer");
    };
    let AgentMessage::Answer(odd) =
        read(json!({"jsonrpc": "2.0", "id": 3, "error": {"code": "E1"}}))
    else {
        panic!("a failure of another shape still answers");
    };

    assert_eq!(empty.result, Ok(Value::Null));
    let failure = failed.result.unwrap_err();
    assert_eq!(failure.code, RpcError::AUTH_REQUIRED);
    assert_eq!(failure.data, json!({"why": "no key"}));
    assert!(odd.result.is_err());

    // The turn of a prompt ends with its answer, whatever its shape.
    for error in [json!("no key"), json!(["no key"])] {
        let AgentMessage::Answer(bare) = read(json!({"jsonrpc": "2.0", "id": 3, "error": error}))
        else {
            panic!("a failure that is no object still answers");
        };
        let failure = bare.result.unwrap_err();
        assert!(failure.message == "no key" || failure.data == error);
    }
}

#[test]
fn an_unknown_request_keeps_its_method() {
    let AgentMessage::Request {
        id,
        request: AgentRequest::Unknown { method, .. },
    } = message("unknown_request")
    else {
        panic!("not an unknown request");
    };

    assert_eq!(id, RequestId::Number(5));
    assert_eq!(method, "fs/read_text_file");
}
