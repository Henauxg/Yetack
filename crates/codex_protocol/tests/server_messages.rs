#![allow(
    clippy::panic,
    clippy::expect_used,
    clippy::unwrap_used,
    reason = "test code: a failure is a failed test"
)]

//! What Codex writes, read from the fixtures.

use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use codex_protocol::{
    Account, AccountAnswer, ChangeKind, CollabTool, CommandAction, Config, ConfigAnswer,
    DeviceCodeLogin, ErrorKind, InitializeAnswer, ItemEvent, ItemId, ItemStatus, LoginId,
    McpAuthStatus, McpRuntimeStatus, McpServerList, McpStartupStatus, McpToolHints, ModelList,
    Notification, OpenWord, ParseError, PlanStepStatus, PromptTag, RateLimitsAnswer, RequestId,
    RpcError, ServerMessage, ServerRequest, SkillList, SteerAnswer, SubagentActivityKind,
    ThreadAnswer, ThreadId, ThreadItem, ThreadList, TurnAnswer, TurnId, TurnList, TurnStatus,
    UserContent, WebSearchAction,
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

fn message(name: &str) -> ServerMessage {
    text("server", name)
        .parse()
        .unwrap_or_else(|error| panic!("{name} does not parse: {error}"))
}

fn notification(name: &str) -> Notification {
    let ServerMessage::Notification(notification) = message(name) else {
        panic!("{name} is not a known notification");
    };
    notification
}

fn request(name: &str) -> (RequestId, ServerRequest) {
    let ServerMessage::Request { id, request } = message(name) else {
        panic!("{name} is not a request");
    };
    (id, request)
}

fn completed(name: &str) -> ItemEvent {
    let Notification::ItemCompleted(event) = notification(name) else {
        panic!("{name} is not a finished item");
    };
    event
}

fn answer(name: &str) -> Value {
    serde_json::from_str(&text("answers", name)).unwrap()
}

fn thread() -> ThreadId {
    ThreadId::new("thread-1".to_owned())
}

fn turn() -> TurnId {
    TurnId::new("turn-1".to_owned())
}

fn item(raw: &str) -> ItemId {
    ItemId::new(raw.to_owned())
}

fn at_seconds(seconds: u64) -> SystemTime {
    SystemTime::UNIX_EPOCH + Duration::from_secs(seconds)
}

#[test]
fn every_message_reads() {
    let folder = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/server");
    let mut unknown = Vec::new();
    for entry in std::fs::read_dir(folder).unwrap() {
        let path = entry.unwrap().path();
        let name = path.file_stem().unwrap().to_str().unwrap().to_owned();
        if matches!(message(&name), ServerMessage::Unknown(_)) {
            unknown.push(name);
        }
    }
    assert_eq!(unknown, ["unknown_notification"]);
}

#[test]
fn a_subagents_thread_names_its_parent() {
    let Notification::ThreadStarted(started) = notification("thread_started") else {
        panic!("not a thread's start");
    };
    assert_eq!(started.id, ThreadId::new("thread-2".to_owned()));
    assert_eq!(started.parent_thread_id, Some(thread()));
    assert_eq!(started.agent_nickname.as_deref(), Some("Heron"));
    assert_eq!(started.agent_role.as_deref(), Some("explorer"));
}

#[test]
fn a_thread_gets_a_name() {
    let Notification::ThreadNamed(named) = notification("thread_name_updated") else {
        panic!("not a name");
    };
    assert_eq!(named.thread_id, thread());
    assert_eq!(named.thread_name.as_deref(), Some("Cart totals"));
}

#[test]
fn token_counts() {
    let Notification::TokenUsage(usage) = notification("token_usage") else {
        panic!("not a token count");
    };
    let counts = usage.usage;
    assert_eq!((usage.thread_id, usage.turn_id), (thread(), turn()));
    assert_eq!(counts.last.input_tokens, 12_000);
    assert_eq!(counts.last.cached_input_tokens, 9_000);
    assert_eq!(counts.last.cache_write_input_tokens, 500);
    assert_eq!(counts.last.output_tokens, 300);
    assert_eq!(counts.last.total_tokens, 12_300);
    assert_eq!(counts.total.total_tokens, 40_900);
    assert_eq!(counts.model_context_window, Some(272_000));
}

#[test]
fn a_turn_starts_and_ends() {
    let Notification::TurnStarted { turn: started, .. } = notification("turn_started") else {
        panic!("not a turn's start");
    };
    let Notification::TurnCompleted {
        thread: of,
        turn: ended,
    } = notification("turn_completed")
    else {
        panic!("not a turn's end");
    };

    assert_eq!(started.status, OpenWord::Known(TurnStatus::InProgress));
    assert_eq!((of, ended.id), (thread(), turn()));
    assert_eq!(ended.status, OpenWord::Known(TurnStatus::Completed));
    assert_eq!(ended.duration, Some(Duration::from_millis(5_200)));
    assert_eq!(ended.error, None);
}

#[test]
fn a_failed_turn_says_why() {
    let Notification::TurnCompleted { turn, .. } = notification("turn_failed") else {
        panic!("not a turn's end");
    };
    let error = turn.error.unwrap();

    assert_eq!(turn.status, OpenWord::Known(TurnStatus::Failed));
    assert_eq!(error.message, "You are not signed in");
    assert_eq!(error.kind, Some(OpenWord::Known(ErrorKind::Unauthorized)));
}

/// Losing the end of a turn would leave the agent shown as working.
#[test]
fn a_turn_ends_whatever_its_details_hold() {
    let line = json!({"method": "turn/completed", "params": {"threadId": "thread-1", "turn": {
        "id": "turn-1", "status": "paused", "error": {"message": 5}, "durationMs": -1,
    }}});

    let ServerMessage::Notification(Notification::TurnCompleted { turn, .. }) =
        line.to_string().parse().unwrap()
    else {
        panic!("not a turn's end");
    };

    assert_eq!(turn.status, OpenWord::Unknown("paused".to_owned()));
    assert_eq!((turn.error, turn.duration), (None, None));
}

#[test]
fn a_task_list() {
    let Notification::PlanUpdated(plan) = notification("plan_updated") else {
        panic!("not a task list");
    };
    let steps: Vec<(&str, &OpenWord<PlanStepStatus>)> = plan
        .steps
        .iter()
        .map(|step| (step.step.as_str(), &step.status))
        .collect();
    assert_eq!(
        steps,
        [
            ("Read the cart", &OpenWord::Known(PlanStepStatus::Completed)),
            (
                "Fix the total",
                &OpenWord::Known(PlanStepStatus::InProgress)
            ),
            ("Run the tests", &OpenWord::Known(PlanStepStatus::Pending)),
        ]
    );
}

#[test]
fn a_prompt_comes_back_with_its_tag() {
    let event = completed("item_user_message");
    let ThreadItem::UserMessage(prompt) = event.item else {
        panic!("not a prompt");
    };

    assert_eq!((event.thread_id, event.turn_id), (thread(), turn()));
    assert_eq!(
        event.at,
        at_seconds(1_700_000_001) + Duration::from_millis(500)
    );
    assert_eq!(prompt.id, item("item-1"));
    assert_eq!(prompt.tag, Some(PromptTag::new("prompt-1".to_owned())));
    assert_eq!(
        prompt.content,
        [
            UserContent::Text {
                text: "Fix the cart".to_owned()
            },
            UserContent::Other,
        ]
    );
}

#[test]
fn what_the_agent_says_and_thinks() {
    let ThreadItem::AgentMessage(said) = completed("item_agent_message").item else {
        panic!("not a message");
    };
    let ThreadItem::Reasoning(thought) = completed("item_reasoning").item else {
        panic!("not a reasoning");
    };

    assert_eq!(said.text, "The total skips the **last** line.");
    assert_eq!(thought.summary, ["Looking at the total"]);
    assert!(thought.content.is_empty());
}

#[test]
fn a_command_from_its_start_to_its_end() {
    let Notification::ItemStarted(started) = notification("item_command_started") else {
        panic!("not an item's start");
    };
    let ThreadItem::CommandExecution(started) = started.item else {
        panic!("not a command");
    };
    let ThreadItem::CommandExecution(ended) = completed("item_command_completed").item else {
        panic!("not a command");
    };

    assert_eq!(started.id, ended.id);
    assert_eq!(started.status, OpenWord::Known(ItemStatus::InProgress));
    assert_eq!((started.exit_code, started.aggregated_output), (None, None));
    assert_eq!(ended.status, OpenWord::Known(ItemStatus::Completed));
    assert_eq!(ended.command, "cat src/cart.rs | rg total");
    assert_eq!(ended.cwd, PathBuf::from("/srv/shop"));
    assert_eq!(
        ended.command_actions,
        [
            CommandAction::Read {
                path: PathBuf::from("src/cart.rs")
            },
            CommandAction::Search,
        ]
    );
    assert_eq!(ended.exit_code, Some(0));
    assert_eq!(ended.aggregated_output.as_deref(), Some("fn total() {}\n"));
    assert_eq!(ended.duration, Some(Duration::from_millis(42)));
}

#[test]
fn a_change_of_several_files() {
    let ThreadItem::FileChange(changed) = completed("item_file_change").item else {
        panic!("not a change of files");
    };
    let changes: Vec<(&Path, &ChangeKind)> = changed
        .changes
        .iter()
        .map(|change| (change.path.as_path(), &change.kind))
        .collect();

    assert_eq!(
        changes,
        [
            (
                Path::new("/srv/shop/src/cart.rs"),
                &ChangeKind::Update {
                    move_path: Some(PathBuf::from("/srv/shop/src/basket.rs"))
                }
            ),
            (Path::new("/srv/shop/notes.md"), &ChangeKind::Add),
            (Path::new("/srv/shop/old.md"), &ChangeKind::Delete),
        ]
    );
    assert!(
        changed
            .changes
            .first()
            .unwrap()
            .diff
            .starts_with("@@ -1 +1 @@")
    );
}

#[test]
fn a_failed_mcp_call() {
    let ThreadItem::McpToolCall(call) = completed("item_mcp_call").item else {
        panic!("not an MCP call");
    };

    assert_eq!(
        (call.server.as_str(), call.tool.as_str()),
        ("tracker", "list_issues")
    );
    assert_eq!(call.arguments, json!({"open": true}));
    assert_eq!(call.status, OpenWord::Known(ItemStatus::Failed));
    assert_eq!(call.error.unwrap().message, "The tracker is down");
    assert_eq!(call.result, None);
}

#[test]
fn a_web_search() {
    let ThreadItem::WebSearch(search) = completed("item_web_search").item else {
        panic!("not a web search");
    };

    assert_eq!(search.query, "rust sum of prices");
    assert_eq!(
        search.action,
        Some(WebSearchAction::Search {
            query: Some("rust sum of prices".to_owned()),
            queries: Vec::new(),
        })
    );
}

#[test]
fn a_subagent_starts_and_ends() {
    let ThreadItem::CollabAgentToolCall(spawn) = completed("item_spawn_agent").item else {
        panic!("not a subagent's start");
    };
    let ThreadItem::SubAgentActivity(ended) = completed("item_subagent_activity").item else {
        panic!("not a subagent's activity");
    };

    assert_eq!(spawn.tool, OpenWord::Known(CollabTool::SpawnAgent));
    assert_eq!(spawn.prompt.as_deref(), Some("Find the callers of total"));
    assert_eq!(spawn.receiver_thread_ids, [ended.agent_thread_id]);
    assert_eq!(ended.kind, OpenWord::Known(SubagentActivityKind::Completed));
}

#[test]
fn other_items() {
    assert_eq!(
        completed("item_compaction").item,
        ThreadItem::ContextCompaction
    );
    assert_eq!(
        completed("item_unknown").item,
        ThreadItem::Unknown(json!({"type": "sleep", "id": "item-11", "durationMs": 1000}))
    );
}

#[test]
fn approvals() {
    let (command_id, ServerRequest::CommandApproval(command)) = request("command_approval") else {
        panic!("not a command's approval");
    };
    let (change_id, ServerRequest::FileChangeApproval(change)) = request("file_change_approval")
    else {
        panic!("not a change's approval");
    };

    assert_eq!(command_id, RequestId::Number(7));
    assert_eq!(command.item_id, item("item-4"));
    assert_eq!(command.command.as_deref(), Some("rm -rf target"));
    assert_eq!(command.cwd, Some(PathBuf::from("/srv/shop")));
    assert_eq!(command.reason.as_deref(), Some("It deletes files"));
    assert_eq!(change_id, RequestId::Text("request-8".to_owned()));
    assert_eq!((change.item_id, change.reason), (item("item-5"), None));
}

#[test]
fn questions() {
    let (_, ServerRequest::Questions(asked)) = request("questions") else {
        panic!("not questions");
    };
    let [database, password] = asked.questions.as_slice() else {
        panic!("expected two questions");
    };

    assert_eq!(database.id, "database");
    assert_eq!(database.question, "Which database?");
    assert_eq!(database.options.len(), 2);
    assert!(!database.is_secret);
    assert!(password.is_secret);
    assert!(password.options.is_empty());
}

#[test]
fn an_mcp_server_asks_or_waits_for_its_tools_approval() {
    let (_, ServerRequest::Elicitation(approval)) = request("tool_approval") else {
        panic!("not a tool's approval");
    };
    let (_, ServerRequest::Elicitation(form)) = request("elicitation") else {
        panic!("not a server's question");
    };
    let tool = approval.tool.unwrap();

    assert_eq!(approval.server_name, "tracker");
    assert_eq!(tool.name, "list_issues");
    assert_eq!(tool.arguments, json!({"open": true}));
    assert_eq!((form.tool, form.turn_id), (None, None));
    assert_eq!(form.message, "Which project?");
}

#[test]
fn an_unknown_request_keeps_its_id_to_be_refused() {
    let (id, ServerRequest::Unknown { method, params }) = request("unknown_request") else {
        panic!("a known request");
    };
    assert_eq!(id, RequestId::Number(10));
    assert_eq!(method, "item/tool/call");
    assert_eq!(params.get("callId"), Some(&json!("call-1")));
}

#[test]
fn a_malformed_request_keeps_its_id_to_be_refused() {
    let line = r#"{"id":7,"method":"item/fileChange/requestApproval","params":{"threadId":"t"}}"#;

    let error = line.parse::<ServerMessage>().unwrap_err();

    assert!(
        matches!(
            &error,
            ParseError::MalformedMessage {
                method: "item/fileChange/requestApproval",
                request_id: Some(RequestId::Number(7)),
                ..
            }
        ),
        "{error}"
    );
}

#[test]
fn a_known_item_that_does_not_read_is_an_error_that_names_it() {
    let line = json!({"method": "item/completed", "params": {
        "threadId": "thread-1", "turnId": "turn-1", "completedAtMs": 0,
        "item": {"type": "agentMessage", "id": "item-1"},
    }});

    let error = line.to_string().parse::<ServerMessage>().unwrap_err();

    let text = error.to_string();
    assert!(text.contains("`item/completed`"), "{text}");
    assert!(
        text.contains("`agentMessage` item: missing field `text`"),
        "{text}"
    );
}

#[test]
fn other_notifications() {
    let Notification::RequestResolved(resolved) = notification("request_resolved") else {
        panic!("not a resolved request");
    };
    let Notification::Error(error) = notification("error") else {
        panic!("not an error");
    };
    let Notification::Warning(warning) = notification("warning") else {
        panic!("not a warning");
    };
    let Notification::LoginCompleted(login) = notification("login_completed") else {
        panic!("not a sign-in's end");
    };

    assert_eq!(resolved.request_id, RequestId::Number(7));
    assert!(error.will_retry);
    assert_eq!(
        error.error.kind,
        Some(OpenWord::Unknown("responseStreamDisconnected".to_owned()))
    );
    assert_eq!(warning.thread_id, None);
    assert_eq!(login.login_id, Some(LoginId::new("login-1".to_owned())));
    assert!(!login.success);
    assert_eq!(login.error.as_deref(), Some("The code expired"));
    assert_eq!(
        notification("account_updated"),
        Notification::AccountUpdated
    );
}

#[test]
fn plan_limits() {
    let Notification::RateLimitsUpdated(updated) = notification("rate_limits_updated") else {
        panic!("not a plan's limits");
    };
    let read = RateLimitsAnswer::try_from(answer("rate_limits")).unwrap();
    let five_hours = read.rate_limits.primary.unwrap();
    let week = read.rate_limits.secondary.unwrap();

    assert_eq!(updated.primary.as_ref(), Some(&five_hours));
    assert_eq!(updated.secondary, None);
    assert_eq!(five_hours.used_percent, 42);
    assert_eq!(five_hours.window_minutes, Some(300));
    assert_eq!(five_hours.resets_at, Some(at_seconds(1_700_003_600)));
    assert_eq!((week.window_minutes, week.resets_at), (Some(10_080), None));
}

#[test]
fn answers_of_the_conversation() {
    let started = InitializeAnswer::try_from(answer("initialize")).unwrap();
    let opened = ThreadAnswer::try_from(answer("thread")).unwrap();
    let begun = TurnAnswer::try_from(answer("turn")).unwrap();
    let steered = SteerAnswer::try_from(answer("steer")).unwrap();

    assert!(started.user_agent.contains("0.171.0"));
    assert_eq!(started.codex_home, PathBuf::from("/home/sam/.codex"));
    assert_eq!(opened.thread.id, thread());
    assert_eq!(opened.thread.name.as_deref(), Some("Cart totals"));
    assert_eq!(opened.thread.parent_thread_id, None);
    assert_eq!(opened.model, "gpt-example");
    assert_eq!(opened.reasoning_effort.unwrap().as_str(), "medium");
    assert_eq!(begun.turn.id, turn());
    assert_eq!(steered.turn_id, turn());
}

#[test]
fn the_models() {
    let list = ModelList::try_from(answer("model_list")).unwrap();
    let [model] = list.models.as_slice() else {
        panic!("expected one model");
    };
    let efforts: Vec<&str> = model
        .supported_reasoning_efforts
        .iter()
        .map(|option| option.reasoning_effort.as_str())
        .collect();

    assert_eq!(model.display_name, "GPT Example");
    assert!(model.is_default);
    assert!(!model.hidden);
    assert_eq!(model.default_reasoning_effort.as_str(), "medium");
    assert_eq!(efforts, ["minimal", "medium"]);
    assert_eq!(list.next_cursor, None);
}

#[test]
fn the_threads_codex_keeps() {
    let mut listed = answer("thread_list");
    let threads = listed["data"].as_array_mut().unwrap();
    // One that Codex should not list, which hides none of the others.
    threads.insert(1, json!({"id": "thread-odd", "cwd": null}));

    let list = ThreadList::try_from(listed).unwrap();
    let [named, unnamed] = list.threads.as_slice() else {
        panic!("expected two threads");
    };

    assert_eq!(named.id, thread());
    assert_eq!(named.name.as_deref(), Some("Cart totals"));
    assert_eq!(named.cwd, PathBuf::from("/srv/shop"));
    assert_eq!(named.updated_at, Some(at_seconds(1_700_003_600)));
    assert_eq!(unnamed.name, None);
    assert_eq!(unnamed.preview, "Read the notes\nand sum them up");
    assert_eq!(list.unreadable, 1);
    assert_eq!(list.next_cursor.as_deref(), Some("page-2"));
}

#[test]
fn a_past_turn_reads_whatever_one_of_its_items_holds() {
    let list = TurnList::try_from(answer("turn_list")).unwrap();
    let [past] = list.turns.as_slice() else {
        panic!("expected one turn");
    };
    let [prompt, command, said] = past.items.as_slice() else {
        panic!("expected three items");
    };

    assert_eq!(past.turn.id, turn());
    assert_eq!(past.turn.status, OpenWord::Known(TurnStatus::Completed));
    assert_eq!(past.turn.duration, Some(Duration::from_millis(5_200)));
    assert_eq!(past.started_at, Some(at_seconds(1_700_000_001)));
    assert_eq!(past.completed_at, Some(at_seconds(1_700_000_007)));
    assert!(matches!(prompt.item, ThreadItem::UserMessage(_)));
    assert_eq!(
        prompt.completed_at,
        Some(at_seconds(1_700_000_001) + Duration::from_millis(500))
    );
    assert!(matches!(command.item, ThreadItem::Unknown(_)));
    assert!(matches!(said.item, ThreadItem::AgentMessage(_)));
    assert_eq!(said.completed_at, None);
    assert_eq!(list.next_cursor, None);
}

#[test]
fn the_skills_of_a_folder() {
    let list = SkillList::try_from(answer("skill_list")).unwrap();
    let [folder] = list.folders.as_slice() else {
        panic!("expected one folder");
    };
    let skills: Vec<(&str, &str, bool)> = folder
        .skills
        .iter()
        .map(|skill| {
            (
                skill.name.as_str(),
                skill.description.as_str(),
                skill.enabled,
            )
        })
        .collect();

    assert_eq!(
        skills,
        [
            ("tidy", "Tidies the code", true),
            ("release", "Writes the release notes", false),
        ]
    );
    assert_eq!(notification("skills_changed"), Notification::SkillsChanged);
}

#[test]
fn the_mcp_servers_of_a_thread() {
    let list = McpServerList::try_from(answer("mcp_server_list")).unwrap();
    let [tracker, notes, wiki] = list.servers.as_slice() else {
        panic!("expected three servers");
    };
    let list_issues = tracker.tools.get("list_issues").unwrap();
    let close_issue = tracker.tools.get("close_issue").unwrap();

    assert_eq!(
        tracker.runtime_status,
        Some(OpenWord::Known(McpRuntimeStatus::Connected))
    );
    assert_eq!(
        tracker.auth_status,
        Some(OpenWord::Known(McpAuthStatus::OAuth))
    );
    assert_eq!(
        tracker.http_url.as_deref(),
        Some("https://tracker.example.com/mcp")
    );
    assert_eq!(tracker.server_info.as_ref().unwrap().version, "1.4.0");
    assert_eq!(list_issues.description.as_deref(), Some("Lists the issues"));
    assert_eq!(
        list_issues.annotations,
        McpToolHints {
            read_only_hint: Some(true),
            destructive_hint: None,
            open_world_hint: Some(false),
        }
    );
    assert_eq!(close_issue.annotations, McpToolHints::default());
    assert_eq!(
        notes.runtime_status,
        Some(OpenWord::Known(McpRuntimeStatus::Failed))
    );
    assert_eq!(notes.http_url, None);
    assert_eq!(
        notes.tools_error.as_deref(),
        Some("MCP startup failed: program not found")
    );
    assert_eq!(wiki.runtime_status, None);
    assert_eq!(
        wiki.auth_status,
        Some(OpenWord::Unknown("waiting".to_owned()))
    );
    assert_eq!(list.next_cursor.as_deref(), Some("page-2"));
}

#[test]
fn an_mcp_server_that_does_not_start() {
    let Notification::McpStartup(startup) = notification("mcp_startup") else {
        panic!("not a server's start");
    };

    assert_eq!(startup.thread_id, Some(thread()));
    assert_eq!(startup.name, "notes");
    assert_eq!(startup.status, OpenWord::Known(McpStartupStatus::Failed));
}

#[test]
fn the_settings_in_force() {
    let config = ConfigAnswer::try_from(answer("config")).unwrap().config;
    let unset = ConfigAnswer::try_from(json!({"config": {}, "origins": {}})).unwrap();

    assert_eq!(config.model.as_deref(), Some("gpt-example"));
    assert_eq!(config.model_reasoning_effort.unwrap().as_str(), "high");
    assert_eq!(unset.config, Config::default());
}

#[test]
fn accounts() {
    let read = |name: &str| AccountAnswer::try_from(answer(name)).unwrap();
    let Some(Account::Chatgpt(chatgpt)) = read("account_chatgpt").account else {
        panic!("not a ChatGPT account");
    };
    let login = DeviceCodeLogin::try_from(answer("device_code")).unwrap();

    assert_eq!(chatgpt.email.as_deref(), Some("sam@example.com"));
    assert_eq!(chatgpt.plan_type, "plus");
    assert_eq!(read("account_api_key").account, Some(Account::ApiKey));
    assert_eq!(read("account_other").account, Some(Account::Other));
    assert!(!read("account_other").requires_openai_auth);
    assert_eq!(read("account_signed_out").account, None);
    assert_eq!(login.login_id, LoginId::new("login-1".to_owned()));
    assert_eq!(login.verification_url, "https://example.com/device");
    assert_eq!(login.user_code, "ABCD-1234");
}

#[test]
fn an_answer_holds_its_result_or_its_error() {
    let read = |line: &str| {
        let ServerMessage::Answer(answer) = line.parse().unwrap() else {
            panic!("{line} is not an answer");
        };
        answer
    };

    let done = read(r#"{"id":3,"result":{"turnId":"turn-1"}}"#);
    let empty = read(r#"{"id":4,"result":null}"#);
    let refused = read(r#"{"id":5,"error":{"code":-32600,"message":"no active turn"}}"#);

    assert_eq!(done.id, RequestId::Number(3));
    assert_eq!(done.result, Ok(json!({"turnId": "turn-1"})));
    assert_eq!(empty.result, Ok(Value::Null));
    assert_eq!(
        refused.result,
        Err(RpcError {
            code: -32600,
            message: "no active turn".to_owned()
        })
    );
}

#[test]
fn an_answer_that_does_not_read_names_its_request() {
    let error = TurnAnswer::try_from(json!({})).unwrap_err();
    assert_eq!(
        error.to_string(),
        "malformed answer to `turn/start`: missing field `turn`"
    );
}

#[test]
fn lines_that_are_no_message() {
    assert!(matches!(
        "codex: starting".parse::<ServerMessage>(),
        Err(ParseError::NotJson(_))
    ));
    for line in ["[]", "{}", r#"{"method":5}"#] {
        assert!(
            matches!(line.parse::<ServerMessage>(), Ok(ServerMessage::Unknown(_))),
            "{line}"
        );
    }
}
