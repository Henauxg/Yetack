#![cfg(test)]

use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use claude_protocol::{
    ContentBlock, ContextUsage, ControlRequestId, ControlResponse, HookOutcome, ImageSource,
    IncomingRequest, InitializeResponse, McpScope, McpServerState, McpStatus, McpTransport,
    MessageOrigin, OpenWord, OriginKind, OutputLine, ParseError, PermissionBehavior,
    PermissionDestination, PermissionMode, PermissionUpdate, RateLimitStatus, RateLimitType,
    ReloadPluginsResponse, ReloadSkillsResponse, ResetTrigger, ResultMessage, ResultSubtype,
    SessionId, SessionState, SettingsAnswer, SlashCommand, SystemEvent, TaskId,
    TaskNotificationText, TaskStatus, TerminalReason, ToolInput, ToolUseId, Usage, UsageAnswer,
    UsageLimit, UserMessage,
};
use serde_json::{Value, json};

fn fixture_path(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures")
        .join(name)
}

fn fixture(name: &str) -> OutputLine {
    let text = std::fs::read_to_string(fixture_path(name)).expect("the fixture exists");
    text.parse()
        .unwrap_or_else(|error| panic!("{name} does not parse: {error}"))
}

fn tool_use_id(raw: &str) -> ToolUseId {
    ToolUseId::new(raw.to_owned())
}

fn system_event(name: &str) -> SystemEvent {
    let OutputLine::System(event) = fixture(name) else {
        panic!("{name} is not a system line");
    };
    event
}

fn success_body(name: &str) -> Value {
    let OutputLine::ControlResponse(ControlResponse::Success(success)) = fixture(name) else {
        panic!("{name} is not a successful control response");
    };
    success.response
}

#[test]
fn system_init() {
    let SystemEvent::Init(init) = system_event("system_init.json") else {
        panic!("not an init event");
    };
    assert_eq!(
        init.session_id,
        SessionId::new("00000000-0000-4000-8000-000000000001".to_owned())
    );
    assert_eq!(init.cwd.as_deref(), Some(Path::new("/home/user/project")));
    assert_eq!(init.model.as_deref(), Some("claude-test-model"));
    assert_eq!(
        init.permission_mode,
        Some(OpenWord::Known(PermissionMode::AcceptEdits))
    );
    assert_eq!(init.tools, ["Bash", "Edit", "Read", "TodoWrite"]);
    assert_eq!(init.slash_commands, ["compact", "review-notes"]);
    assert_eq!(init.skills, ["review-notes"]);
    assert_eq!(init.agents, ["general-purpose"]);
    assert_eq!(init.claude_code_version.as_deref(), Some("9.9.9"));
    let statuses: Vec<_> = init
        .mcp_servers
        .iter()
        .map(|server| server.status.clone())
        .collect();
    assert_eq!(
        statuses,
        [
            Some(OpenWord::Known(McpServerState::Connected)),
            Some(OpenWord::Known(McpServerState::NeedsAuth)),
        ]
    );
}

#[test]
fn system_api_retry() {
    let SystemEvent::ApiRetry(retry) = system_event("system_api_retry.json") else {
        panic!("not an api_retry event");
    };
    assert_eq!(retry.attempt, Some(2));
    assert_eq!(retry.max_retries, Some(10));
    assert_eq!(retry.retry_delay, Some(Duration::from_millis(1500)));
    assert_eq!(retry.error_status, Some(529));
    assert_eq!(retry.error.as_deref(), Some("server_error"));
}

#[test]
fn system_task_started() {
    let SystemEvent::TaskStarted(task) = system_event("system_task_started.json") else {
        panic!("not a task_started event");
    };
    assert_eq!(task.task_id, TaskId::new("task-0001".to_owned()));
    assert_eq!(task.description, "Survey the test folder");
    assert_eq!(task.task_type.as_deref(), Some("local_agent"));
    assert_eq!(
        task.tool_use_id,
        Some(tool_use_id("toolu_00000000000000000000000001"))
    );
}

#[test]
fn system_task_progress() {
    let SystemEvent::TaskProgress(task) = system_event("system_task_progress.json") else {
        panic!("not a task_progress event");
    };
    let usage = task.usage.expect("the progress has a usage");
    assert_eq!(usage.total_tokens, 12000);
    assert_eq!(usage.tool_uses, 3);
    assert_eq!(usage.duration, Some(Duration::from_millis(4200)));
    assert_eq!(task.last_tool_name.as_deref(), Some("Read"));
}

#[test]
fn system_task_notification() {
    let SystemEvent::TaskNotification(task) = system_event("system_task_notification.json") else {
        panic!("not a task_notification event");
    };
    assert_eq!(task.task_id, TaskId::new("task-0001".to_owned()));
    assert_eq!(task.status, Some(OpenWord::Known(TaskStatus::Completed)));
    assert_eq!(task.summary, "Found 12 test files");
    assert_eq!(
        task.output_file.as_deref(),
        Some(Path::new("/home/user/.cache/task-0001.output"))
    );
    assert_eq!(
        task.usage.and_then(|usage| usage.duration),
        Some(Duration::from_secs(9))
    );
}

#[test]
fn system_task_updated() {
    let SystemEvent::TaskUpdated(task) = system_event("system_task_updated.json") else {
        panic!("not a task_updated event");
    };
    assert_eq!(task.task_id, TaskId::new("task-0002".to_owned()));
    assert_eq!(task.patch.status, Some(OpenWord::Known(TaskStatus::Killed)));
}

#[test]
fn task_statuses_tell_which_end_a_task() {
    let terminal: Vec<TaskStatus> = [
        TaskStatus::Pending,
        TaskStatus::Running,
        TaskStatus::Paused,
        TaskStatus::Completed,
        TaskStatus::Failed,
        TaskStatus::Stopped,
        TaskStatus::Killed,
    ]
    .into_iter()
    .filter(|status| status.is_terminal())
    .collect();
    assert_eq!(
        terminal,
        [
            TaskStatus::Completed,
            TaskStatus::Failed,
            TaskStatus::Stopped,
            TaskStatus::Killed
        ]
    );
}

#[test]
fn system_session_state_changed() {
    let SystemEvent::SessionStateChanged(change) =
        system_event("system_session_state_changed.json")
    else {
        panic!("not a session_state_changed event");
    };
    assert_eq!(change.state, OpenWord::Known(SessionState::RequiresAction));
}

#[test]
fn system_thinking_tokens() {
    let SystemEvent::ThinkingTokens(thinking) = system_event("system_thinking_tokens.json") else {
        panic!("not a thinking_tokens event");
    };
    assert_eq!(thinking.estimated_tokens, 250);
}

#[test]
fn system_hook_started() {
    let SystemEvent::HookStarted(hook) = system_event("system_hook_started.json") else {
        panic!("not a hook_started event");
    };
    assert_eq!(
        hook.hook_id.as_str(),
        "00000000-0000-4000-8000-000000000301"
    );
    assert_eq!(hook.hook_name, "SessionStart:startup");
    assert_eq!(hook.hook_event, "SessionStart");
    assert_eq!(hook.outcome, None);
}

#[test]
fn system_hook_progress() {
    let SystemEvent::HookProgress(hook) = system_event("system_hook_progress.json") else {
        panic!("not a hook_progress event");
    };
    assert_eq!(hook.stdout, "loading notes\n");
}

#[test]
fn system_hook_response() {
    let SystemEvent::HookResponse(hook) = system_event("system_hook_response.json") else {
        panic!("not a hook_response event");
    };
    assert_eq!(hook.exit_code, Some(1));
    assert_eq!(hook.outcome, Some(OpenWord::Known(HookOutcome::Error)));
    assert_eq!(hook.stderr, "notes folder missing\n");
}

#[test]
fn system_unknown_subtype_keeps_the_raw_json() {
    let SystemEvent::Other(raw) = system_event("system_unknown_subtype.json") else {
        panic!("an unknown subtype is not Other");
    };
    assert_eq!(raw["sky"], "clear");
}

#[test]
fn assistant_text() {
    let OutputLine::Assistant(assistant) = fixture("assistant_text.json") else {
        panic!("not an assistant line");
    };
    assert_eq!(assistant.parent_tool_use_id, None);
    assert_eq!(
        assistant.uuid.as_ref().map(|uuid| uuid.as_str()),
        Some("00000000-0000-4000-8000-000000000201")
    );
    assert_eq!(
        assistant.message.model.as_deref(),
        Some("claude-test-model")
    );
    assert_eq!(assistant.message.stop_reason.as_deref(), Some("end_turn"));
    assert_eq!(
        assistant.timestamp.as_deref(),
        Some("2030-01-01T00:00:00.000Z")
    );
    assert_eq!(
        assistant.message.usage,
        Some(Usage {
            input_tokens: 3,
            output_tokens: 12,
            cache_creation_input_tokens: 200,
            cache_read_input_tokens: 30000,
        })
    );
    let [ContentBlock::Text(text)] = assistant.message.content.as_slice() else {
        panic!("not one text block");
    };
    assert_eq!(text.text, "I added the changelog entry.");
}

#[test]
fn assistant_thinking() {
    let OutputLine::Assistant(assistant) = fixture("assistant_thinking.json") else {
        panic!("not an assistant line");
    };
    let [ContentBlock::Thinking(thinking)] = assistant.message.content.as_slice() else {
        panic!("not one thinking block");
    };
    assert_eq!(thinking.thinking, "The changelog needs one line.");
}

#[test]
fn assistant_tool_use_in_a_subagent() {
    let OutputLine::Assistant(assistant) = fixture("assistant_tool_use_in_subagent.json") else {
        panic!("not an assistant line");
    };
    assert_eq!(
        assistant.parent_tool_use_id,
        Some(tool_use_id("toolu_00000000000000000000000001"))
    );
    let [
        ContentBlock::ToolUse(tool_use),
        ContentBlock::Unknown(server_tool_use),
    ] = assistant.message.content.as_slice()
    else {
        panic!("not a tool use then an unknown block");
    };
    assert_eq!(tool_use.id, tool_use_id("toolu_00000000000000000000000002"));
    assert_eq!(tool_use.name, "Edit");
    assert_eq!(
        tool_use.input["file_path"],
        "/home/user/project/src/main.rs"
    );
    assert_eq!(server_tool_use["type"], "server_tool_use");
}

/// The subagent's call, its task and its own lines share one tool call id: the task events name
/// it as `tool_use_id`, the subagent's lines as `parent_tool_use_id`.
#[test]
fn assistant_agent_tool_use() {
    let OutputLine::Assistant(assistant) = fixture("assistant_agent_tool_use.json") else {
        panic!("not an assistant line");
    };
    assert_eq!(assistant.parent_tool_use_id, None);
    let [ContentBlock::ToolUse(tool_use)] = assistant.message.content.as_slice() else {
        panic!("not one tool use");
    };
    let ToolInput::Agent(input) = ToolInput::parse(&tool_use.name, &tool_use.input).unwrap() else {
        panic!("not an Agent input");
    };
    assert_eq!(input.description, "Survey the test folder");
    assert_eq!(input.subagent_type.as_deref(), Some("Explore"));
    assert!(!input.run_in_background);

    let SystemEvent::TaskStarted(task) = system_event("system_task_started.json") else {
        panic!("not a task_started event");
    };
    let OutputLine::Assistant(nested) = fixture("assistant_tool_use_in_subagent.json") else {
        panic!("not an assistant line");
    };
    assert_eq!(task.tool_use_id.as_ref(), Some(&tool_use.id));
    assert_eq!(nested.parent_tool_use_id.as_ref(), Some(&tool_use.id));
}

#[test]
fn user_replayed_prompt() {
    let OutputLine::User(user) = fixture("user_replayed_prompt.json") else {
        panic!("not a user line");
    };
    assert!(user.is_replay);
    assert_eq!(user.origin, None);
    assert!(!user.is_synthetic);
    let [ContentBlock::Text(text)] = user.message.content.as_slice() else {
        panic!("string content is not one text block");
    };
    assert_eq!(text.text, "Add a changelog entry for the parser");
}

#[test]
fn user_skill_instructions() {
    let OutputLine::User(user) = fixture("user_skill_instructions.json") else {
        panic!("not a user line");
    };
    assert!(user.is_synthetic);
    assert!(!user.is_replay);
    let [ContentBlock::Text(text)] = user.message.content.as_slice() else {
        panic!("not one text block");
    };
    assert!(text.text.starts_with("# /greet"), "{}", text.text);
}

#[test]
fn a_synthetic_mark_that_does_not_read_reads_as_false() {
    let line = |synthetic: &str| {
        let line = format!(
            r#"{{"type":"user","message":{{"role":"user","content":"Hello"}},"isSynthetic":{synthetic}}}"#
        );
        match line.parse::<OutputLine>() {
            Ok(OutputLine::User(user)) => user.is_synthetic,
            other => panic!("{line} gave {other:?}"),
        }
    };

    let marks: Vec<bool> = ["true", "false", "null", r#""yes""#, "1"]
        .into_iter()
        .map(line)
        .collect();

    assert_eq!(marks, [true, false, false, false, false]);
}

#[test]
fn a_user_time_that_is_no_string_reads_as_none() {
    let line =
        r#"{"type":"user","message":{"role":"user","content":"Hi"},"timestamp":1893456000000}"#;

    let parsed = line.parse::<OutputLine>();

    match parsed {
        Ok(OutputLine::User(user)) => assert_eq!(user.timestamp, None),
        other => panic!("{line} gave {other:?}"),
    }
}

#[test]
fn an_assistant_time_that_is_no_string_reads_as_none() {
    let line = |time: &str| {
        let line = format!(
            r#"{{"type":"assistant","message":{{"content":[{{"type":"text","text":"Done."}}]}},"timestamp":{time}}}"#
        );
        match line.parse::<OutputLine>() {
            Ok(OutputLine::Assistant(assistant)) => assistant.timestamp,
            other => panic!("{line} gave {other:?}"),
        }
    };

    let times: Vec<Option<String>> = [r#""2030-01-01T00:00:00.000Z""#, "null", "1893456000000"]
        .into_iter()
        .map(line)
        .collect();

    assert_eq!(
        times,
        [Some("2030-01-01T00:00:00.000Z".to_owned()), None, None]
    );
}

#[test]
fn conversation_reset() {
    let OutputLine::ConversationReset(reset) = fixture("conversation_reset.json") else {
        panic!("not a conversation_reset line");
    };
    assert_eq!(reset.trigger, Some(OpenWord::Known(ResetTrigger::Clear)));
    assert_eq!(
        reset.session_id,
        Some(SessionId::new(
            "00000000-0000-4000-8000-000000000001".to_owned()
        ))
    );
}

#[test]
fn user_task_notification() {
    let OutputLine::User(user) = fixture("user_task_notification.json") else {
        panic!("not a user line");
    };
    assert!(user.is_replay);
    let origin = user.origin.expect("the line has an origin");
    assert_eq!(origin.kind, OpenWord::Known(OriginKind::TaskNotification));
    assert!(!origin.is_human());
    let [ContentBlock::Text(text)] = user.message.content.as_slice() else {
        panic!("string content is not one text block");
    };
    assert_eq!(
        TaskNotificationText::parse_all(&text.text),
        [TaskNotificationText {
            task_id: Some(TaskId::new("b7k2q".to_owned())),
            status: Some(OpenWord::Known(TaskStatus::Killed)),
            summary: Some(
                "Task \"Wait 60 seconds, then print finished\" was stopped by the user or by the app connected to this session"
                    .to_owned()
            ),
            tool_use_id: Some(tool_use_id("toolu_01Example")),
            result: None,
        }]
    );
}

fn user_line(origin: &str) -> UserMessage {
    let line = format!(
        r#"{{"type":"user","message":{{"role":"user","content":"Hello"}},"origin":{origin}}}"#
    );
    match line.parse::<OutputLine>() {
        Ok(OutputLine::User(user)) => user,
        other => panic!("{line} gave {other:?}"),
    }
}

#[test]
fn the_origin_of_a_subagents_report_names_its_task_and_holds_the_report() {
    let user = user_line(
        r#"{"kind":"peer","from":"a1b2c3","senderTaskId":"a1b2c3","handback":true,"handbackReportText":"The total misses the tax."}"#,
    );
    let odd = user_line(r#"{"kind":"peer","senderTaskId":3,"handbackReportText":{}}"#);

    assert_eq!(
        user.origin,
        Some(MessageOrigin {
            kind: OpenWord::Known(OriginKind::Peer),
            sender_task_id: Some(TaskId::new("a1b2c3".to_owned())),
            handback_report_text: Some("The total misses the tax.".to_owned()),
        })
    );
    assert_eq!(
        odd.origin,
        Some(MessageOrigin {
            kind: OpenWord::Known(OriginKind::Peer),
            sender_task_id: None,
            handback_report_text: None,
        })
    );
}

#[test]
fn only_a_queued_command_gives_the_origin_of_a_queued_message() {
    let attachment = |kind: &str| {
        json!({"type": "attachment", "attachment": {
            "type": kind, "prompt": "Hello", "origin": {"kind": "peer"},
        }})
    };

    let queued = MessageOrigin::from_queued_message(&attachment("queued_command"));

    assert_eq!(
        queued.map(|origin| origin.kind),
        Some(OpenWord::Known(OriginKind::Peer))
    );
    assert_eq!(
        MessageOrigin::from_queued_message(&attachment("prompt_snapshot")),
        None
    );
    assert_eq!(
        MessageOrigin::from_queued_message(&json!({"type": "summary"})),
        None
    );
}

#[test]
fn an_origin_that_does_not_read_reads_as_none() {
    let human = user_line(r#"{"kind":"human"}"#);
    let new_kind = user_line(r#"{"kind":"scheduler","producer":"cron"}"#);

    assert!(human.origin.as_ref().is_some_and(MessageOrigin::is_human));
    assert_eq!(
        new_kind.origin.map(|origin| origin.kind),
        Some(OpenWord::Unknown("scheduler".to_owned()))
    );
    for odd in ["null", r#""human""#, "{}", r#"{"kind":3}"#, "[]"] {
        assert_eq!(user_line(odd).origin, None, "{odd}");
    }
}

#[test]
fn a_session_file_names_the_tool_result_record_in_camel_case() {
    let line = r#"{"type":"user","isSidechain":false,"message":{"role":"user","content":[{"type":"tool_result","tool_use_id":"toolu_01","content":"ok"}]},"toolUseResult":{"type":"create","filePath":"/srv/notes.md"}}"#;
    let value: Value = serde_json::from_str(line).unwrap();

    let Ok(OutputLine::User(user)) = OutputLine::try_from(value) else {
        panic!("not a user line");
    };

    assert_eq!(
        user.tool_use_result,
        Some(json!({"type": "create", "filePath": "/srv/notes.md"}))
    );
}

#[test]
fn user_tool_results() {
    let OutputLine::User(user) = fixture("user_tool_results.json") else {
        panic!("not a user line");
    };
    assert!(!user.is_replay);
    assert_eq!(
        user.tool_use_result,
        Some(json!("Error: Not now, ask again after the review."))
    );
    let [
        ContentBlock::ToolResult(denied),
        ContentBlock::ToolResult(screenshot),
    ] = user.message.content.as_slice()
    else {
        panic!("not two tool results");
    };

    assert_eq!(
        denied.tool_use_id,
        tool_use_id("toolu_00000000000000000000000003")
    );
    assert!(denied.is_error);
    let [ContentBlock::Text(reason)] = denied.content.as_slice() else {
        panic!("string content is not one text block");
    };
    assert_eq!(reason.text, "Not now, ask again after the review.");

    assert!(!screenshot.is_error);
    let [
        ContentBlock::Text(caption),
        ContentBlock::Image(image),
        ContentBlock::Unknown(document),
    ] = screenshot.content.as_slice()
    else {
        panic!("not a text, an image and an unknown block");
    };
    assert_eq!(caption.text, "Screenshot attached");
    let ImageSource::Base64(source) = &image.source else {
        panic!("not a base64 image");
    };
    assert_eq!(source.media_type, "image/png");
    assert_eq!(source.data, "iVBORw0KGgo=");
    assert_eq!(document["title"], "notes.pdf");
}

#[test]
fn result_success() {
    let OutputLine::Result(result) = fixture("result_success.json") else {
        panic!("not a result line");
    };
    assert_eq!(result.subtype, OpenWord::Known(ResultSubtype::Success));
    assert!(!result.is_error);
    assert_eq!(
        result.terminal_reason,
        Some(OpenWord::Known(TerminalReason::Completed))
    );
    assert_eq!(
        result.result.as_deref(),
        Some("I added the changelog entry.")
    );
    assert_eq!(result.duration, Some(Duration::from_millis(2900)));
    assert_eq!(result.api_duration, Some(Duration::from_millis(3300)));
    assert_eq!(result.num_turns, 2);
    assert_eq!(result.total_cost_usd, Some(0.0075));
    assert_eq!(result.api_error_status, None);
    assert_eq!(result.usage.map(|usage| usage.output_tokens), Some(185));
    let model = &result.model_usage["claude-test-model"];
    assert_eq!(model.context_window, Some(200000));
    assert_eq!(model.max_output_tokens, Some(64000));
    assert_eq!(model.cost_usd, 0.0075);
    assert_eq!(model.cache_read_input_tokens, 34000);
    let [denial] = result.permission_denials.as_slice() else {
        panic!("not one denial");
    };
    assert_eq!(denial.tool_name, "Bash");
    assert_eq!(denial.tool_input["command"], "rm -r build");
}

#[test]
fn result_interrupted() {
    let OutputLine::Result(result) = fixture("result_interrupted.json") else {
        panic!("not a result line");
    };
    assert_eq!(
        result.subtype,
        OpenWord::Known(ResultSubtype::ErrorDuringExecution)
    );
    assert!(result.is_error);
    assert_eq!(
        result.terminal_reason,
        Some(OpenWord::Known(TerminalReason::AbortedStreaming))
    );
    assert_eq!(result.errors, ["the turn was interrupted"]);
    assert!(result.model_usage.is_empty());
}

fn result_line(line: &str) -> ResultMessage {
    match line.parse::<OutputLine>() {
        Ok(OutputLine::Result(result)) => result,
        other => panic!("{line} gave {other:?}"),
    }
}

#[test]
fn a_result_line_reads_a_malformed_optional_field_as_absent() {
    let status = result_line(
        r#"{"type":"result","subtype":"success","is_error":true,"api_error_status":"529","num_turns":3,"session_id":"00000000-0000-4000-8000-000000000001"}"#,
    );
    let duration = result_line(
        r#"{"type":"result","subtype":"success","duration_ms":-5,"duration_api_ms":1200,"session_id":"00000000-0000-4000-8000-000000000001"}"#,
    );
    let errors = result_line(
        r#"{"type":"result","subtype":"error_during_execution","errors":null,"terminal_reason":"aborted_tools","session_id":"00000000-0000-4000-8000-000000000001"}"#,
    );

    assert_eq!(status.api_error_status, None);
    assert!(status.is_error);
    assert_eq!(status.num_turns, 3);
    assert_eq!(duration.duration, None);
    assert_eq!(duration.api_duration, Some(Duration::from_millis(1200)));
    assert!(errors.errors.is_empty());
    assert_eq!(
        errors.terminal_reason,
        Some(OpenWord::Known(TerminalReason::AbortedTools))
    );
    assert_eq!(
        errors.session_id,
        Some(SessionId::new(
            "00000000-0000-4000-8000-000000000001".to_owned()
        ))
    );
}

#[test]
fn a_result_line_reads_a_bad_value_inside_a_field_as_no_field() {
    let result = result_line(
        r#"{"type":"result","subtype":"success","usage":{"output_tokens":"many"},"modelUsage":null,"permission_denials":[{"tool_name":"Bash"}],"total_cost_usd":0.5}"#,
    );

    assert_eq!(result.usage, None);
    assert!(result.model_usage.is_empty());
    assert!(result.permission_denials.is_empty());
    assert_eq!(result.total_cost_usd, Some(0.5));
}

#[test]
fn a_result_line_with_a_malformed_subtype_or_session_id_is_an_error() {
    for line in [
        r#"{"type":"result","subtype":7,"session_id":"00000000-0000-4000-8000-000000000001"}"#,
        r#"{"type":"result","subtype":"success","session_id":42}"#,
    ] {
        match line.parse::<OutputLine>() {
            Err(ParseError::MalformedLine { kind, .. }) => assert_eq!(kind, "result", "{line}"),
            other => panic!("{line} gave {other:?}"),
        }
    }
}

#[test]
fn stream_event() {
    let OutputLine::StreamEvent(stream) = fixture("stream_event.json") else {
        panic!("not a stream_event line");
    };
    assert_eq!(stream.event["delta"]["text"], "Hel");
    assert_eq!(stream.parent_tool_use_id, None);
}

#[test]
fn rate_limit_event() {
    let OutputLine::RateLimitEvent(event) = fixture("rate_limit_event.json") else {
        panic!("not a rate_limit_event line");
    };
    let info = event.rate_limit_info;
    let reset = SystemTime::UNIX_EPOCH + Duration::from_secs(1_900_000_000);
    assert_eq!(
        info.status,
        OpenWord::Known(RateLimitStatus::AllowedWarning)
    );
    assert_eq!(
        info.rate_limit_type,
        Some(OpenWord::Known(RateLimitType::SevenDay))
    );
    assert_eq!(info.resets_at, Some(reset));
    assert_eq!(info.utilization, None);
    assert_eq!(
        info.overage_status,
        Some(OpenWord::Known(RateLimitStatus::Rejected))
    );
    assert_eq!(
        info.overage_disabled_reason.as_deref(),
        Some("org_level_disabled")
    );

    let seven_day = &info.unified_windows[&OpenWord::Known(RateLimitType::SevenDay)];
    assert_eq!(seven_day.utilization, Some(0.82));
    assert_eq!(seven_day.resets_at, Some(reset));
    assert_eq!(
        seven_day.status,
        Some(OpenWord::Known(RateLimitStatus::AllowedWarning))
    );
    let five_hour = &info.unified_windows[&OpenWord::Known(RateLimitType::FiveHour)];
    assert_eq!(
        five_hour.resets_at,
        Some(SystemTime::UNIX_EPOCH + Duration::from_millis(1_800_000_000_500))
    );
    let future_window = &info.unified_windows[&OpenWord::Unknown("ten_year".to_owned())];
    assert_eq!(future_window.utilization, Some(0.01));
}

#[test]
fn control_request_can_use_tool() {
    let OutputLine::ControlRequest(request) = fixture("control_request_can_use_tool.json") else {
        panic!("not a control_request line");
    };
    assert_eq!(
        request.request_id,
        ControlRequestId::new("00000000-0000-4000-8000-000000000401".to_owned())
    );
    let IncomingRequest::CanUseTool(can_use_tool) = request.request else {
        panic!("not a can_use_tool request");
    };
    assert_eq!(can_use_tool.tool_name, "Bash");
    assert_eq!(can_use_tool.display_name.as_deref(), Some("Run command"));
    assert_eq!(
        can_use_tool.input["command"],
        "rm /home/user/other/notes.txt"
    );
    assert_eq!(
        can_use_tool.tool_use_id,
        tool_use_id("toolu_00000000000000000000000005")
    );
    assert_eq!(
        can_use_tool.title.as_deref(),
        Some("Claude wants to run rm /home/user/other/notes.txt")
    );
    assert_eq!(
        can_use_tool.description.as_deref(),
        Some("Delete the notes")
    );
    assert_eq!(
        can_use_tool.decision_reason.as_deref(),
        Some("The command writes outside the project")
    );
    assert_eq!(
        can_use_tool.blocked_path.as_deref(),
        Some(Path::new("/home/user/other/notes.txt"))
    );

    let [
        PermissionUpdate::AddRules(rules),
        PermissionUpdate::AddDirectories(directories),
        PermissionUpdate::SetMode(mode),
        PermissionUpdate::Unknown(future),
    ] = can_use_tool.permission_suggestions.as_slice()
    else {
        panic!("not the four suggestions");
    };
    let [rule] = rules.rules.as_slice() else {
        panic!("not one rule");
    };
    assert_eq!(rule.tool_name, "Bash");
    assert_eq!(
        rule.rule_content.as_deref(),
        Some("rm /home/user/other/notes.txt")
    );
    assert_eq!(
        rules.behavior,
        Some(OpenWord::Known(PermissionBehavior::Allow))
    );
    assert_eq!(
        rules.destination,
        Some(OpenWord::Known(PermissionDestination::LocalSettings))
    );
    assert_eq!(directories.directories, [Path::new("/home/user/other")]);
    assert_eq!(
        directories.destination,
        Some(OpenWord::Known(PermissionDestination::Session))
    );
    assert_eq!(
        mode.mode,
        Some(OpenWord::Known(PermissionMode::AcceptEdits))
    );
    assert_eq!(future["type"], "grantEverything");
}

#[test]
fn suggestions_echo_back_as_claude_code_wrote_them() {
    let path = fixture_path("control_request_can_use_tool.json");
    let raw: Value = serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
    let OutputLine::ControlRequest(request) = fixture("control_request_can_use_tool.json") else {
        panic!("not a control_request line");
    };
    let IncomingRequest::CanUseTool(can_use_tool) = request.request else {
        panic!("not a can_use_tool request");
    };
    let echoed = serde_json::to_value(&can_use_tool.permission_suggestions).unwrap();
    assert_eq!(echoed, raw["request"]["permission_suggestions"]);
}

#[test]
fn control_request_with_null_suggestions() {
    let OutputLine::ControlRequest(request) = fixture("control_request_ask_user_question.json")
    else {
        panic!("not a control_request line");
    };
    let IncomingRequest::CanUseTool(can_use_tool) = request.request else {
        panic!("not a can_use_tool request");
    };
    assert_eq!(can_use_tool.tool_name, "AskUserQuestion");
    assert!(can_use_tool.permission_suggestions.is_empty());
    assert_eq!(can_use_tool.blocked_path, None);
    assert_eq!(can_use_tool.title, None);
}

#[test]
fn control_request_unknown_subtype_keeps_the_raw_request() {
    let OutputLine::ControlRequest(request) = fixture("control_request_unknown_subtype.json")
    else {
        panic!("not a control_request line");
    };
    assert_eq!(
        request.request_id.as_str(),
        "00000000-0000-4000-8000-000000000403"
    );
    let IncomingRequest::Other(raw) = request.request else {
        panic!("an unknown subtype is not Other");
    };
    assert_eq!(raw["callback_id"], "hook_0");
}

#[test]
fn control_response_initialize() {
    let body = success_body("control_response_initialize.json");
    let initialize = InitializeResponse::try_from(&body).unwrap();
    let commands: Vec<(&str, &str, &str)> = initialize
        .commands
        .iter()
        .map(|command| {
            (
                command.name.as_str(),
                command.description.as_str(),
                command.argument_hint.as_str(),
            )
        })
        .collect();
    assert_eq!(
        commands,
        [
            ("compact", "Summarize the conversation", "<instructions>"),
            ("review-notes", "Review the notes folder", ""),
            ("plain", "", ""),
        ]
    );
}

#[test]
fn control_response_get_settings() {
    let body = success_body("control_response_get_settings.json");

    let answer = SettingsAnswer::try_from(&body).unwrap();

    assert_eq!(answer.applied.model.as_deref(), Some("claude-test-model"));
    assert_eq!(answer.applied.effort.as_deref(), Some("medium"));
}

#[test]
fn settings_without_an_applied_effort() {
    let without_effort = json!({"applied": {"model": "claude-test-model", "effort": null}});
    let without_applied = json!({"effective": {}});

    let answers = [without_effort, without_applied].map(|body| {
        SettingsAnswer::try_from(&body)
            .map(|answer| answer.applied.effort)
            .unwrap()
    });

    assert_eq!(answers, [None, None]);
}

/// The windows read, a null one and one that does not read are `None`, and the keys the daemon
/// does not know are ignored.
#[test]
fn control_response_get_usage() {
    let body = success_body("control_response_get_usage.json");

    let answer = UsageAnswer::try_from(&body).unwrap();

    let limits = answer.rate_limits.unwrap();
    let reset = SystemTime::UNIX_EPOCH + Duration::from_secs(1_797_897_600);
    assert!(answer.rate_limits_available);
    assert_eq!(limits.five_hour, None);
    assert_eq!(
        limits.seven_day,
        Some(UsageLimit {
            utilization: Some(42.0),
            utilization_precise: Some(41.5),
            resets_at: Some(reset),
        })
    );
    assert_eq!(limits.seven_day.unwrap().fraction(), Some(0.415));
    assert_eq!(limits.seven_day_opus.unwrap().fraction(), Some(0.07));
    assert_eq!(limits.seven_day_opus.unwrap().resets_at, Some(reset));
    assert_eq!(
        limits.seven_day_sonnet,
        Some(UsageLimit {
            utilization: None,
            utilization_precise: None,
            resets_at: None,
        })
    );
}

#[test]
fn usage_of_a_login_without_plan_usage() {
    let body = json!({
        "subscription_type": null, "rate_limits_available": false, "rate_limits": null,
        "session": {"total_cost_usd": 0.25}
    });

    let answer = UsageAnswer::try_from(&body).unwrap();

    assert!(!answer.rate_limits_available);
    assert_eq!(answer.rate_limits, None);
}

#[test]
fn control_response_context_usage() {
    let body = success_body("control_response_context_usage.json");
    let usage = ContextUsage::try_from(&body).unwrap();
    assert_eq!(usage.total_tokens, 35400);
    assert_eq!(usage.max_tokens, 167000);
    assert_eq!(usage.raw_max_tokens, Some(200000));
    assert_eq!(usage.percentage, Some(17.7));
    assert_eq!(usage.model.as_deref(), Some("claude-test-model"));
    assert!(usage.is_auto_compact_enabled);
    assert_eq!(usage.auto_compact_threshold, Some(160000));
    let categories: Vec<(&str, u32, bool)> = usage
        .categories
        .iter()
        .map(|category| {
            (
                category.name.as_str(),
                category.tokens,
                category.is_deferred,
            )
        })
        .collect();
    assert_eq!(
        categories,
        [
            ("System prompt", 3500, false),
            ("MCP tools", 900, true),
            ("Messages", 31000, false)
        ]
    );
}

#[test]
fn control_response_mcp_status() {
    let body = success_body("control_response_mcp_status.json");
    let status = McpStatus::try_from(&body).unwrap();
    let [notes, tickets, legacy] = status.mcp_servers.as_slice() else {
        panic!("not three servers");
    };

    assert_eq!(notes.name, "notes");
    assert_eq!(notes.status, OpenWord::Known(McpServerState::Connected));
    assert_eq!(notes.scope, Some(OpenWord::Known(McpScope::User)));
    let info = notes
        .server_info
        .as_ref()
        .expect("a connected server has its info");
    assert_eq!(
        (info.name.as_str(), info.version.as_str()),
        ("notes-server", "1.2.0")
    );
    let config = notes.config.as_ref().expect("the server has a config");
    assert_eq!(config.transport, Some(OpenWord::Known(McpTransport::Stdio)));
    assert_eq!(config.command.as_deref(), Some("notes-mcp"));
    assert_eq!(config.args, ["--root", "/home/user/notes"]);
    let [read_note, delete_note, list_notes] = notes.tools.as_slice() else {
        panic!("not three tools");
    };
    assert_eq!(read_note.description.as_deref(), Some("Reads a note"));
    assert_eq!(read_note.annotations.read_only, Some(true));
    assert_eq!(read_note.annotations.open_world, Some(false));
    assert_eq!(read_note.annotations.destructive, None);
    assert_eq!(delete_note.annotations.destructive, Some(true));
    assert_eq!(list_notes.annotations.read_only, None);

    assert_eq!(tickets.status, OpenWord::Known(McpServerState::Failed));
    assert_eq!(tickets.error.as_deref(), Some("connection refused"));
    assert_eq!(tickets.scope, Some(OpenWord::Known(McpScope::Project)));
    let config = tickets.config.as_ref().expect("the server has a config");
    assert_eq!(config.transport, Some(OpenWord::Known(McpTransport::Http)));
    assert_eq!(
        config.url.as_deref(),
        Some("https://tickets.example.com/mcp")
    );
    assert!(tickets.tools.is_empty());

    assert_eq!(legacy.status, OpenWord::Unknown("hibernating".to_owned()));
    assert_eq!(legacy.scope, Some(OpenWord::Unknown("galaxy".to_owned())));
    assert_eq!(
        legacy
            .config
            .as_ref()
            .and_then(|config| config.transport.clone()),
        None
    );
}

fn command_names(commands: &[SlashCommand]) -> Vec<(&str, &str)> {
    commands
        .iter()
        .map(|command| (command.name.as_str(), command.description.as_str()))
        .collect()
}

#[test]
fn control_response_reload_skills() {
    let body = success_body("control_response_reload_skills.json");

    let reloaded = ReloadSkillsResponse::try_from(&body).unwrap();

    assert_eq!(
        command_names(&reloaded.skills),
        [
            ("review-notes", "Review the notes folder"),
            ("ship-check", "Check the branch before it ships"),
            ("plain", ""),
        ]
    );
    assert_eq!(reloaded.skills[1].argument_hint, "[branch]");
}

#[test]
fn control_response_reload_plugins() {
    let body = success_body("control_response_reload_plugins.json");

    let reloaded = ReloadPluginsResponse::try_from(&body).unwrap();

    assert_eq!(
        command_names(&reloaded.commands),
        [
            ("compact", "Summarize the conversation"),
            ("review-notes", "Review the notes folder"),
            ("notes:search", "Search the notes"),
        ]
    );
    let plugins: Vec<(&str, Option<&str>, Option<&str>)> = reloaded
        .plugins
        .iter()
        .map(|plugin| {
            (
                plugin.name.as_str(),
                plugin.source.as_deref(),
                plugin.version.as_deref(),
            )
        })
        .collect();
    assert_eq!(
        plugins,
        [
            ("notes", Some("notes@team-tools"), Some("1.4.0")),
            ("local-tools", None, None),
        ]
    );
    assert_eq!(
        reloaded.plugins[1].path,
        Path::new("/work/app/plugins/local-tools")
    );
    assert_eq!(reloaded.error_count, 1);
}

#[test]
fn a_reload_answer_without_its_commands_is_an_error() {
    let empty = json!({});
    let commands_alone = json!({"commands": []});

    let plugins = ReloadPluginsResponse::try_from(&commands_alone).unwrap();

    assert!(ReloadSkillsResponse::try_from(&empty).is_err());
    assert!(ReloadPluginsResponse::try_from(&empty).is_err());
    assert!(plugins.plugins.is_empty());
    assert_eq!(plugins.error_count, 0);
}

#[test]
fn a_reload_answer_with_a_bad_list_is_an_error() {
    let body = json!({"skills": "review-notes"});

    let error = ReloadSkillsResponse::try_from(&body).unwrap_err();

    assert!(matches!(
        error,
        ParseError::MalformedResponse {
            body: "reload_skills",
            ..
        }
    ));
}

#[test]
fn control_response_interrupt() {
    let OutputLine::ControlResponse(response) = fixture("control_response_interrupt.json") else {
        panic!("not a control_response line");
    };
    assert_eq!(
        response.request_id().map(ControlRequestId::as_str),
        Some("cockpit-5")
    );
    let ControlResponse::Success(success) = response else {
        panic!("not a success");
    };
    assert_eq!(success.response, json!({ "still_queued": [] }));
}

#[test]
fn control_response_error() {
    let OutputLine::ControlResponse(ControlResponse::Error(error)) =
        fixture("control_response_error.json")
    else {
        panic!("not an error control response");
    };
    assert_eq!(error.request_id.as_str(), "cockpit-4");
    assert_eq!(error.error, "Server 'tickets' not found");
}

#[test]
fn control_response_unknown_subtype_keeps_the_raw_response() {
    let line =
        r#"{"type":"control_response","response":{"subtype":"partial","request_id":"cockpit-6"}}"#;
    let Ok(OutputLine::ControlResponse(ControlResponse::Unknown(raw))) = line.parse() else {
        panic!("an unknown subtype is not Unknown");
    };
    assert_eq!(raw["request_id"], "cockpit-6");
}

#[test]
fn control_cancel_request() {
    let OutputLine::ControlCancelRequest(cancel) = fixture("control_cancel_request.json") else {
        panic!("not a control_cancel_request line");
    };
    assert_eq!(
        cancel.request_id.as_str(),
        "00000000-0000-4000-8000-000000000401"
    );
}

#[test]
fn unknown_type_keeps_the_raw_json() {
    let OutputLine::Unknown(raw) = fixture("unknown_type.json") else {
        panic!("an unknown type is not Unknown");
    };
    assert_eq!(raw["type"], "keep_alive");
}

#[test]
fn json_without_a_type_is_unknown() {
    for line in ["[1, 2]", "42", r#"{"subtype":"init"}"#, r#"{"type":7}"#] {
        let parsed: OutputLine = line.parse().unwrap();
        assert!(
            matches!(parsed, OutputLine::Unknown(_)),
            "{line} is not Unknown"
        );
    }
}

#[test]
fn a_line_that_is_not_json_is_an_error() {
    let error = "exit 1".parse::<OutputLine>().unwrap_err();
    assert!(matches!(error, ParseError::NotJson(_)), "{error}");
}

#[test]
fn a_known_type_with_a_malformed_required_field_is_an_error() {
    let cases = [
        (r#"{"type":"assistant"}"#, "assistant"),
        (
            r#"{"type":"assistant","message":{"content":"text"}}"#,
            "assistant",
        ),
        (
            r#"{"type":"user","message":{"content":[{"type":"tool_result"}]}}"#,
            "user",
        ),
        (
            r#"{"type":"system","subtype":"init","model":"claude-test-model"}"#,
            "init",
        ),
        (
            r#"{"type":"system","subtype":"thinking_tokens","estimated_tokens":"many"}"#,
            "thinking_tokens",
        ),
        (r#"{"type":"result","is_error":false}"#, "result"),
        (
            r#"{"type":"rate_limit_event","rate_limit_info":{}}"#,
            "rate_limit_event",
        ),
        (
            r#"{"type":"control_request","request":{"subtype":"interrupt"}}"#,
            "control_request",
        ),
        (
            r#"{"type":"control_request","request_id":"r1","request":{"subtype":"can_use_tool","tool_name":"Bash"}}"#,
            "can_use_tool",
        ),
        (
            r#"{"type":"control_response","response":{"subtype":"success"}}"#,
            "control_response",
        ),
    ];
    for (line, expected_kind) in cases {
        match line.parse::<OutputLine>() {
            Err(ParseError::MalformedLine { kind, .. }) => {
                assert_eq!(kind, expected_kind, "{line}")
            }
            other => panic!("{line} gave {other:?}"),
        }
    }
}

#[test]
fn a_malformed_control_request_keeps_its_id() {
    // Claude Code waits for an answer, so the caller answers this id with an error.
    let line = r#"{"type":"control_request","request_id":"r7","request":{"subtype":"can_use_tool","tool_name":"Bash"}}"#;

    let error = line.parse::<OutputLine>().unwrap_err();

    let ParseError::MalformedLine {
        kind, request_id, ..
    } = error
    else {
        panic!("{line} gave {error:?}");
    };
    assert_eq!(kind, "can_use_tool");
    assert_eq!(request_id, Some(ControlRequestId::new("r7".to_owned())));
}

#[test]
fn another_malformed_line_has_no_request_id() {
    let error = r#"{"type":"assistant"}"#.parse::<OutputLine>().unwrap_err();

    assert!(
        matches!(
            error,
            ParseError::MalformedLine {
                request_id: None,
                ..
            }
        ),
        "{error:?}"
    );
}

#[test]
fn a_parse_error_says_what_is_wrong() {
    let error = r#"{"type":"assistant"}"#.parse::<OutputLine>().unwrap_err();
    assert_eq!(
        error.to_string(),
        "malformed `assistant` line: missing field `message`"
    );
}

#[test]
fn a_malformed_response_body_is_an_error() {
    let error = ContextUsage::try_from(&json!({ "totalTokens": "a lot" })).unwrap_err();
    assert!(
        matches!(
            error,
            ParseError::MalformedResponse {
                body: "context usage",
                ..
            }
        ),
        "{error}"
    );
}
