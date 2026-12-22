//! Codex agents in a daemon, against the fake `codex`, on Windows as on Unix.

#![allow(
    clippy::panic,
    clippy::expect_used,
    clippy::unwrap_used,
    clippy::indexing_slicing,
    reason = "test code: a failure is a failed test"
)]

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::Duration;

use cockpit_client::{Connection, InAppLink, Transport};
use cockpit_daemon::{ClaudeConfigSource, DaemonConfig, InAppDaemon};
use cockpit_protocol::{
    AgentDetails, AgentId, AgentParams, AgentStatus, AgentSummary, Answer, AnswerParams,
    AnswerState, Approval, ApprovalAnswer, ApprovalDecision, Base64, Catchup, CredentialSource,
    Effort, ErrorBody, ErrorCode, Event, ExportStartParams, HarnessKind, HarnessModels,
    HarnessVersion, Image, ImageMediaType, ItemBody, ItemId, LoginKind, McpRemoveParams, McpScope,
    McpToolId, MemoryCopy, PermissionMode, PlaceParams, PlanUsage, ProfileAddParams, ProfileId,
    ProfileParams, ProfileState, Prompt, PromptDelivery, PromptParams, QuestionAnswer,
    RenameParams, Request, ResponseBody, SetEffortParams, SetModeParams, SignIn, StartParams,
    SubagentStatus, TaskStatus, ToolCall, ToolCallStatus, ToolKind, TranscriptItem, TransferAction,
    TurnOutcome, UsageWindow,
};
use serde_json::{Value, json};

const WAIT: Duration = Duration::from_secs(20);
/// The id of the Codex profile in the daemon's settings.
const CODEX_PROFILE: u32 = 1;

/// A daemon in the app with a Codex profile, and the agent a test follows.
struct Daemon {
    temp: tempfile::TempDir,
    /// `None` while it is stopped.
    running: Option<(InAppDaemon, Connection)>,
    agent: AgentId,
    summary: Option<AgentSummary>,
    details: AgentDetails,
    items: BTreeMap<ItemId, TranscriptItem>,
    /// How each sign-in ended.
    sign_ins: Vec<Option<String>>,
    /// The usage of the Codex profile's plan.
    usage: PlanUsage,
    /// How often the daemon told its clients to list the profiles again.
    profiles_changed: usize,
}

impl Daemon {
    async fn start() -> Self {
        let temp = tempfile::tempdir().unwrap();
        for folder in ["state", "work", "claude", "codex"] {
            std::fs::create_dir(temp.path().join(folder)).unwrap();
        }
        let settings = json!({"accounts": {"next_account": 2, "added": [{
            "id": CODEX_PROFILE, "name": "Codex", "folder": temp.path().join("codex"),
            "credentials": "sign_in", "harness": "codex",
        }]}});
        std::fs::write(
            temp.path().join("state/settings.json"),
            settings.to_string(),
        )
        .unwrap();
        let mut daemon = Self {
            temp,
            running: None,
            agent: AgentId::new(1),
            summary: None,
            details: AgentDetails::default(),
            items: BTreeMap::new(),
            sign_ins: Vec::new(),
            usage: PlanUsage::default(),
            profiles_changed: 0,
        };
        daemon.run().await;
        daemon
    }

    fn folder(&self, name: &str) -> PathBuf {
        self.temp.path().join(name)
    }

    /// Runs the daemon, and takes the agent as the snapshot shows it.
    async fn run(&mut self) {
        let config = DaemonConfig {
            state_dir: self.folder("state"),
            claude_program: self.folder("no-claude"),
            codex_program: env!("CARGO_BIN_EXE_fake-codex").into(),
            claude_config_dir: self.folder("claude"),
            claude_config_source: ClaudeConfigSource::Home,
        };
        let (link, connections) = InAppLink::new();
        let daemon = InAppDaemon::start(config, connections).await.unwrap();
        let transport = Transport::InApp(link);
        let connect = Connection::connect(&transport, None);
        let (connection, welcome) = tokio::time::timeout(WAIT, connect).await.unwrap().unwrap();
        if let Catchup::Snapshot(snapshot) = welcome.catchup {
            self.summary = snapshot.agents.into_iter().next();
        }
        self.running = Some((daemon, connection));
    }

    /// Stops the daemon as the app does as it closes, from a thread outside any runtime.
    fn stop(&mut self) {
        if let Some((daemon, _)) = self.running.take() {
            std::thread::spawn(move || daemon.shutdown(WAIT))
                .join()
                .unwrap();
        }
    }

    async fn ask(&mut self, request: Request) -> Result<ResponseBody, ErrorBody> {
        let (_, connection) = self.running.as_mut().expect("the daemon runs");
        match tokio::time::timeout(WAIT, connection.request(request))
            .await
            .expect("an answer in time")
        {
            Ok(body) => Ok(body),
            Err(cockpit_client::RequestError::Failed(error)) => Err(error),
            Err(error) => panic!("no answer: {error}"),
        }
    }

    fn start_params(&self, prompt: Option<&str>) -> StartParams {
        StartParams {
            folder: self.folder("work"),
            title: None,
            model: None,
            effort: None,
            mode: None,
            prompt: prompt.map(text),
            profile: ProfileId::new(CODEX_PROFILE),
        }
    }

    /// Starts an agent with a first prompt.
    async fn agent(prompt: &str) -> Self {
        let mut daemon = Self::start().await;
        daemon.start_agent(daemon.start_params(Some(prompt))).await;
        daemon
    }

    async fn start_agent(&mut self, params: StartParams) {
        let start = Request::AgentStart(params);
        let Ok(ResponseBody::AgentStarted { agent }) = self.ask(start).await else {
            panic!("expected AgentStarted");
        };
        self.agent = agent;
    }

    async fn prompt(&mut self, prompt: &str, delivery: PromptDelivery) {
        let params = PromptParams {
            agent: self.agent,
            prompt: text(prompt),
            delivery,
        };
        self.ask(Request::AgentPrompt(params)).await.unwrap();
    }

    async fn answer(&mut self, answer: Answer) {
        let pending = self.waiting();
        let params = AnswerParams {
            agent: self.agent,
            pending,
            answer,
        };
        self.ask(Request::AgentAnswer(params)).await.unwrap();
    }

    fn waiting(&self) -> cockpit_protocol::PendingId {
        self.items
            .values()
            .find_map(|item| match &item.body {
                ItemBody::Approval(approval) if approval.answer == AnswerState::Waiting => {
                    Some(approval.pending.clone())
                }
                ItemBody::Question(question) if question.answer == AnswerState::Waiting => {
                    Some(question.pending.clone())
                }
                _ => None,
            })
            .expect("an item waits for an answer")
    }

    /// Follows the agent's events until `reached`.
    async fn until(&mut self, what: &str, reached: impl Fn(&Self) -> bool) {
        while !reached(self) {
            let (_, connection) = self.running.as_mut().expect("the daemon runs");
            let Ok(record) = tokio::time::timeout(WAIT, connection.next_event()).await else {
                panic!("never {what}: {:?} {:#?}", self.summary, self.items);
            };
            match record.expect("the connection is open").event {
                Event::AgentAdded(summary) | Event::AgentUpdated(summary)
                    if summary.id == self.agent =>
                {
                    self.summary = Some(summary);
                }
                Event::TranscriptAppended { agent, item }
                | Event::TranscriptChanged { agent, item }
                    if agent == self.agent =>
                {
                    self.items.insert(item.id, item);
                }
                Event::DetailsChanged { details, .. } => self.details = details,
                Event::DetailsUpdated { changes, .. } => {
                    for change in changes {
                        self.details.apply(change);
                    }
                }
                Event::ProfileSignInEnded { error, .. } => self.sign_ins.push(error),
                Event::ProfilesChanged { .. } => self.profiles_changed += 1,
                Event::ProfilePlanUsageChanged(changed) => self.usage = changed.usage,
                _ => {}
            }
        }
    }

    /// The Codex profile as the daemon lists it.
    async fn profile(&mut self) -> ProfileState {
        let listed = self.ask(Request::ProfilesList).await;
        let Ok(ResponseBody::Profiles { profiles, .. }) = listed else {
            panic!("expected the profiles: {listed:?}");
        };
        profiles
            .into_iter()
            .find(|state| state.profile.harness == HarnessKind::Codex)
            .expect("the Codex profile")
    }

    /// Signs the profile in as Codex does, with a file for the daemon and one for the fake.
    fn write_login(&self) {
        self.write_login_file();
        let account = r#"{"type": "chatgpt", "email": null, "planType": "plus"}"#;
        std::fs::write(self.folder("codex").join("account.json"), account).unwrap();
    }

    /// The daemon's file alone, once: the fake finds no account yet.
    fn write_login_file(&self) {
        let file = self.folder("codex").join("auth.json");
        if !file.exists() {
            std::fs::write(file, r#"{"made": "up, and long enough"}"#).unwrap();
        }
    }

    /// Writes a file that the fake Codex reads.
    fn write_home(&self, name: &str, content: &Value) {
        std::fs::write(self.folder("codex").join(name), content.to_string()).unwrap();
    }

    async fn models(&mut self) -> Result<HarnessModels, ErrorBody> {
        let models = self.ask(models_of(ProfileId::new(CODEX_PROFILE))).await?;
        let ResponseBody::Models(models) = models else {
            panic!("expected the models: {models:?}");
        };
        Ok(models)
    }

    async fn sign_in(&mut self) -> Result<ResponseBody, ErrorBody> {
        let profile = ProfileId::new(CODEX_PROFILE);
        self.ask(Request::ProfilesSignIn(ProfileParams { profile }))
            .await
    }

    async fn until_status(&mut self, status: AgentStatus) {
        self.until(&format!("{status:?}"), |daemon| {
            daemon.status() == Some(status)
        })
        .await;
    }

    /// Until `turns` turns ended, and the agent rests.
    async fn until_turns(&mut self, turns: usize) {
        self.until(&format!("{turns} turns ended"), |daemon| {
            daemon.outcomes().len() == turns && daemon.status() != Some(AgentStatus::Working)
        })
        .await;
    }

    fn status(&self) -> Option<AgentStatus> {
        self.summary.as_ref().map(|summary| summary.status)
    }

    fn summary(&self) -> &AgentSummary {
        self.summary.as_ref().expect("the agent is listed")
    }

    fn outcomes(&self) -> Vec<TurnOutcome> {
        self.items
            .values()
            .filter_map(|item| match &item.body {
                ItemBody::TurnEnd(end) => Some(end.outcome),
                _ => None,
            })
            .collect()
    }

    /// What was said, in order: the user's messages after `> `, and the notices after `! `.
    fn said(&self) -> Vec<String> {
        self.items
            .values()
            .filter(|item| item.parent.is_none())
            .filter_map(|item| match &item.body {
                ItemBody::UserMessage(message) => Some(format!("> {}", message.text)),
                ItemBody::AssistantText { markdown, .. } => Some(markdown.clone()),
                ItemBody::Notice { text, .. } => Some(format!("! {text}")),
                _ => None,
            })
            .collect()
    }

    fn calls(&self) -> Vec<&ToolCall> {
        self.items
            .values()
            .filter_map(|item| match &item.body {
                ItemBody::ToolCall(call) | ItemBody::Subagent(call) => Some(call),
                _ => None,
            })
            .collect()
    }

    fn approval(&self) -> &Approval {
        self.items
            .values()
            .find_map(|item| match &item.body {
                ItemBody::Approval(approval) => Some(approval),
                _ => None,
            })
            .expect("an approval")
    }

    /// The parameters of each `method` the daemon sent to Codex, from the raw log.
    fn sent(&self, method: &str) -> Vec<Value> {
        fn requests(value: &Value, method: &str, found: &mut Vec<Value>) {
            match value {
                Value::Object(fields) => {
                    if fields.get("method").and_then(Value::as_str) == Some(method) {
                        found.push(fields.get("params").cloned().unwrap_or_default());
                    }
                    for value in fields.values() {
                        requests(value, method, found);
                    }
                }
                // A line the log keeps as text.
                Value::String(text) => {
                    if let Ok(inner @ Value::Object(_)) = serde_json::from_str(text) {
                        requests(&inner, method, found);
                    }
                }
                _ => {}
            }
        }
        let mut found = Vec::new();
        for file in files(&self.folder("state/raw")) {
            for line in std::fs::read_to_string(file).unwrap().lines() {
                let line: Value = serde_json::from_str(line).unwrap();
                requests(&line, method, &mut found);
            }
        }
        found
    }
}

impl Drop for Daemon {
    fn drop(&mut self) {
        self.stop();
    }
}

fn files(folder: &Path) -> Vec<PathBuf> {
    std::fs::read_dir(folder)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .collect()
}

fn models_of(profile: ProfileId) -> Request {
    Request::ProfilesModels(ProfileParams { profile })
}

/// A model as Codex lists it.
fn model(name: &str, efforts: &[&str], more: Value) -> Value {
    let efforts: Vec<Value> = efforts
        .iter()
        .map(|effort| json!({"reasoningEffort": effort, "description": ""}))
        .collect();
    let mut model = json!({"id": name, "model": name, "displayName": name.to_uppercase(),
        "description": "", "hidden": false, "isDefault": false,
        "defaultReasoningEffort": "low", "supportedReasoningEfforts": efforts});
    let (Value::Object(fields), Value::Object(more)) = (&mut model, more) else {
        panic!("a model is an object");
    };
    fields.extend(more);
    model
}

fn text(text: &str) -> Prompt {
    Prompt {
        text: text.to_owned(),
        images: Vec::new(),
    }
}

fn approve(decision: ApprovalDecision, message: Option<&str>) -> Answer {
    Answer::Approval(ApprovalAnswer {
        decision,
        message: message.map(str::to_owned),
        always: None,
    })
}

#[tokio::test(flavor = "multi_thread")]
async fn it_answers_a_prompt_in_the_default_mode() {
    let mut codex = Daemon::agent("Hello there").await;

    codex.until_turns(1).await;
    codex
        .until("its effort", |codex| codex.summary().effort.is_some())
        .await;

    let summary = codex.summary();
    assert_eq!(codex.said(), ["> Hello there", "Echo: Hello there"]);
    assert_eq!(codex.outcomes(), [TurnOutcome::Completed]);
    assert_eq!(summary.status, AgentStatus::Idle);
    assert_eq!(summary.harness, HarnessKind::Codex);
    assert!(summary.session.is_some());
    assert_eq!(summary.model.as_deref(), Some("fake-model"));
    assert_eq!(summary.effort, Some(Effort::Medium));
    assert_eq!(summary.mode, PermissionMode::Auto);
    assert_eq!(summary.context_percent, Some(10));
    let version = summary.harness_version.as_ref();
    assert_eq!(version.map(HarnessVersion::as_str), Some("9.9.9"));
    let started = &codex.sent("thread/start")[0];
    assert_eq!(started["approvalPolicy"], "on-request");
    assert_eq!(started["approvalsReviewer"], "auto_review");
    assert_eq!(started["sandbox"], "workspace-write");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_command_runs_once_allowed() {
    let mut codex = Daemon::agent("approve").await;
    codex.until_status(AgentStatus::NeedsYou).await;
    let approval = codex.approval().clone();

    codex.answer(approve(ApprovalDecision::Allow, None)).await;
    codex.until_turns(1).await;

    assert_eq!(approval.summary, "rm -rf target");
    assert_eq!(approval.reason.as_deref(), Some("It deletes files"));
    let calls = codex.calls();
    let [call] = calls.as_slice() else {
        panic!("expected one call: {calls:?}");
    };
    assert_eq!(call.status, ToolCallStatus::Done);
    assert_eq!(call.kind, Some(ToolKind::Command));
    assert_eq!(codex.said(), ["> approve", "Allowed."]);
}

/// Codex's answer has no place for the message, which goes as a prompt.
#[tokio::test(flavor = "multi_thread")]
async fn a_denial_with_a_message_tells_codex_what_to_do() {
    let mut codex = Daemon::agent("approve").await;
    codex.until_status(AgentStatus::NeedsYou).await;

    let denial = approve(ApprovalDecision::Deny, Some("Only delete the cache"));
    codex.answer(denial).await;
    codex
        .until("the message read", |codex| {
            codex
                .said()
                .contains(&"Echo: Only delete the cache".to_owned())
                && codex.status() == Some(AgentStatus::Idle)
        })
        .await;

    assert_eq!(codex.calls()[0].status, ToolCallStatus::Failed);
    let said = codex.said();
    assert!(said.contains(&"Denied.".to_owned()), "{said:?}");
    let messages = said
        .iter()
        .filter(|line| *line == "> Only delete the cache")
        .count();
    assert_eq!(messages, 1, "{said:?}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_change_shows_its_file_before_and_after_the_approval() {
    let mut codex = Daemon::agent("change notes.md").await;
    codex.until_status(AgentStatus::NeedsYou).await;
    let approval = codex.approval().clone();

    codex.answer(approve(ApprovalDecision::Allow, None)).await;
    codex.until_turns(1).await;
    codex
        .until("a changed file", |codex| {
            !codex.details.changed_files.is_empty()
        })
        .await;

    let edit = approval.edit.unwrap();
    assert_eq!(approval.summary, "notes.md");
    assert_eq!(
        (edit.old_text.as_str(), edit.new_text.as_str()),
        ("", "Done\n")
    );
    let changed = &codex.details.changed_files[0];
    assert!(changed.path.ends_with("notes.md"));
    assert_eq!((changed.lines_added, changed.lines_removed), (1, 0));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_tool_of_an_mcp_server_waits_for_its_approval() {
    let mut codex = Daemon::agent("tool").await;
    codex.until_status(AgentStatus::NeedsYou).await;
    let approval = codex.approval().clone();

    codex.answer(approve(ApprovalDecision::Deny, None)).await;
    codex.until_turns(1).await;

    assert_eq!(approval.tool, "mcp__tracker__list_issues");
    assert_eq!(approval.input, json!({"open": true}));
    assert!(approval.tool_call.is_some());
    let call = codex.calls()[0];
    let tool = McpToolId {
        server: "tracker".to_owned(),
        tool: "list_issues".to_owned(),
    };
    assert_eq!(call.kind, Some(ToolKind::Mcp(tool)));
    assert_eq!(call.status, ToolCallStatus::Failed);
    assert_eq!(codex.said(), ["> tool", "Denied."]);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_question_gets_its_answer() {
    let mut codex = Daemon::agent("question").await;
    codex.until_status(AgentStatus::NeedsYou).await;

    let answers = vec![QuestionAnswer {
        selected: vec!["SQLite".to_owned()],
        other: None,
    }];
    codex.answer(Answer::Question { answers }).await;
    codex.until_turns(1).await;

    assert_eq!(codex.said(), ["> question", r#"Answered: ["SQLite"]"#]);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_message_joins_the_turn_and_a_stop_ends_it() {
    let mut codex = Daemon::agent("slow").await;
    codex.until_status(AgentStatus::Working).await;

    codex.prompt("Use cents", PromptDelivery::Steer).await;
    codex
        .until("the message read", |codex| {
            codex.said() == ["> slow", "> Use cents"]
        })
        .await;
    codex.prompt("Later", PromptDelivery::Queue).await;
    let agent = AgentParams { agent: codex.agent };
    codex.ask(Request::AgentInterrupt(agent)).await.unwrap();
    codex.until_turns(2).await;

    assert_eq!(
        codex.outcomes(),
        [TurnOutcome::Stopped, TurnOutcome::Completed]
    );
    assert_eq!(
        codex.said(),
        ["> slow", "> Use cents", "> Later", "Echo: Later"]
    );
    assert_eq!(codex.sent("turn/steer").len(), 1);
    assert_eq!(codex.sent("turn/start").len(), 2);
}

/// Codex says nothing of the command a stop ends.
#[tokio::test(flavor = "multi_thread")]
async fn a_stop_ends_what_waited_for_an_approval() {
    let mut codex = Daemon::agent("approve").await;
    codex.until_status(AgentStatus::NeedsYou).await;

    let agent = AgentParams { agent: codex.agent };
    codex.ask(Request::AgentInterrupt(agent)).await.unwrap();
    codex.until_turns(1).await;

    assert_eq!(codex.status(), Some(AgentStatus::Idle));
    assert_eq!(codex.approval().answer, AnswerState::Cancelled);
    assert_eq!(codex.calls()[0].status, ToolCallStatus::Failed);
    assert_eq!(codex.outcomes(), [TurnOutcome::Stopped]);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_subagents_items_show_under_its_call() {
    let mut codex = Daemon::agent("subagent count to two").await;

    codex.until_turns(1).await;
    codex
        .until("the subagent done", |codex| {
            codex
                .details
                .subagents
                .iter()
                .any(|subagent| subagent.status == SubagentStatus::Done)
        })
        .await;

    let (call, item) = codex
        .items
        .values()
        .find_map(|item| match &item.body {
            ItemBody::Subagent(call) => Some((call, item.id)),
            _ => None,
        })
        .expect("the subagent's call");
    assert_eq!(call.summary, "count to two");
    assert_eq!(call.status, ToolCallStatus::Done);
    assert_eq!(call.output.as_deref(), Some("Did: count to two"));
    let inside: Vec<&ItemBody> = codex
        .items
        .values()
        .filter(|inside| inside.parent == Some(item))
        .map(|inside| &inside.body)
        .collect();
    assert!(
        matches!(inside.as_slice(), [ItemBody::UserMessage(task), ItemBody::AssistantText { .. }]
            if task.text == "count to two"),
        "{inside:?}"
    );
    assert_eq!(codex.said(), ["> subagent count to two", "Subagent done."]);
}

/// It runs on after the turn that started it. Nothing else would send the queued prompt.
#[tokio::test(flavor = "multi_thread")]
async fn a_subagent_waits_for_its_answer_between_the_agents_turns() {
    let mut codex = Daemon::agent("delegate the cleanup").await;
    codex.until_turns(1).await;
    codex.until_status(AgentStatus::NeedsYou).await;

    codex.prompt("Later", PromptDelivery::Queue).await;
    codex.answer(approve(ApprovalDecision::Allow, None)).await;
    codex.until_turns(2).await;

    assert_eq!(
        codex.said(),
        [
            "> delegate the cleanup",
            "Started.",
            "> Later",
            "Echo: Later"
        ]
    );
    codex
        .until("the subagent's end", |codex| {
            codex.details.subagents[0].status == SubagentStatus::Done
        })
        .await;
    let statuses: Vec<ToolCallStatus> = codex.calls().iter().map(|call| call.status).collect();
    assert_eq!(statuses, [ToolCallStatus::Done, ToolCallStatus::Done]);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_task_list_shows_in_the_details() {
    let mut codex = Daemon::agent("plan").await;

    codex
        .until("two tasks", |codex| codex.details.tasks.len() == 2)
        .await;

    let statuses: Vec<TaskStatus> = codex.details.tasks.iter().map(|task| task.status).collect();
    assert_eq!(statuses, [TaskStatus::Completed, TaskStatus::InProgress]);
}

#[tokio::test(flavor = "multi_thread")]
async fn lines_codex_should_not_write_are_skipped() {
    let mut codex = Daemon::agent("garbage").await;
    codex.until_turns(1).await;
    codex.prompt("unknown", PromptDelivery::Steer).await;
    codex.until_turns(2).await;

    assert_eq!(
        codex.said(),
        [
            "> garbage",
            "After the garbage.",
            "> unknown",
            "Refused: Yetack does not handle this request"
        ]
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_missing_login_says_how_to_sign_in_to_codex() {
    let mut codex = Daemon::agent("nologin").await;

    codex.until_turns(1).await;
    codex
        .until("a notice", |codex| codex.said().len() == 2)
        .await;

    assert_eq!(codex.outcomes(), [TurnOutcome::NotSignedIn]);
    assert_eq!(codex.status(), Some(AgentStatus::NeedsYou));
    let notice = &codex.said()[1];
    assert!(notice.contains("signed in to Codex"), "{notice}");
    assert!(notice.contains("login --device-auth"), "{notice}");
    assert!(notice.contains("CODEX_HOME"), "{notice}");
}

#[tokio::test(flavor = "multi_thread")]
async fn changed_settings_go_with_the_next_prompt() {
    let mut codex = Daemon::agent("one").await;
    codex.until_turns(1).await;
    let agent = codex.agent;

    let set_mode = |mode| Request::AgentSetMode(SetModeParams { agent, mode });
    let plan = codex.ask(set_mode(PermissionMode::Plan)).await;
    codex
        .ask(set_mode(PermissionMode::BypassPermissions))
        .await
        .unwrap();
    let effort = SetEffortParams {
        agent,
        effort: Effort::High,
    };
    codex.ask(Request::AgentSetEffort(effort)).await.unwrap();
    let rename = RenameParams {
        agent,
        title: "Cart totals".to_owned(),
    };
    codex.ask(Request::AgentRename(rename)).await.unwrap();
    codex.prompt("two", PromptDelivery::Steer).await;
    codex.until_turns(2).await;

    assert!(plan.is_err());
    let second = &codex.sent("turn/start")[1];
    assert_eq!(second["approvalPolicy"], "never");
    assert_eq!(second["sandboxPolicy"]["type"], "dangerFullAccess");
    assert_eq!(second["effort"], "high");
    assert_eq!(codex.sent("thread/name/set")[0]["name"], "Cart totals");
    assert_eq!(codex.summary().title, "Cart totals");
    assert_eq!(codex.summary().mode, PermissionMode::BypassPermissions);
}

#[tokio::test(flavor = "multi_thread")]
async fn the_effort_an_agent_starts_with_goes_with_its_first_prompt() {
    let mut codex = Daemon::start().await;
    let params = StartParams {
        effort: Some(Effort::Ultra),
        ..codex.start_params(Some("one"))
    };
    codex.start_agent(params).await;
    codex.until_turns(1).await;

    codex.stop();
    codex.run().await;
    codex.prompt("two", PromptDelivery::Steer).await;
    codex.until_turns(2).await;

    assert_eq!(codex.summary().effort, Some(Effort::Ultra));
    let turns = codex.sent("turn/start");
    let efforts: Vec<&Value> = turns.iter().map(|turn| &turn["effort"]).collect();
    assert_eq!(efforts, ["ultra", "ultra"]);
}

#[tokio::test(flavor = "multi_thread")]
async fn an_effort_claude_code_lacks_starts_no_agent() {
    let mut codex = Daemon::start().await;
    let params = StartParams {
        effort: Some(Effort::Ultra),
        profile: ProfileId::DEFAULT,
        ..codex.start_params(None)
    };

    let refused = codex.ask(Request::AgentStart(params)).await.unwrap_err();

    assert!(refused.message.contains("effort"), "{}", refused.message);
}

#[tokio::test(flavor = "multi_thread")]
async fn compact_shortens_the_thread_in_a_turn_of_its_own() {
    let mut codex = Daemon::agent("one").await;
    codex.until_turns(1).await;

    codex.prompt("/compact", PromptDelivery::Steer).await;
    codex.prompt("two", PromptDelivery::Steer).await;
    codex.until_turns(3).await;

    let said = codex.said();
    assert_eq!(codex.sent("thread/compact/start").len(), 1);
    assert_eq!(codex.sent("turn/start").len(), 2);
    assert!(
        said.contains(&"! Conversation compacted".to_owned()),
        "{said:?}"
    );
    assert_eq!(said.last().unwrap(), "Echo: two");
    assert_eq!(codex.summary().status, AgentStatus::Idle);
}

#[tokio::test(flavor = "multi_thread")]
async fn clear_starts_a_new_conversation_in_the_same_agent() {
    let mut codex = Daemon::agent("plan").await;
    codex.until_turns(1).await;
    codex.prompt("leave count", PromptDelivery::Steer).await;
    codex.until_turns(2).await;
    codex
        .until("two tasks and a subagent", |codex| {
            codex.details.tasks.len() == 2 && codex.details.subagents.len() == 1
        })
        .await;
    let old = codex.summary().session.clone().unwrap();
    let agent = codex.agent;
    let set_mode = SetModeParams {
        agent,
        mode: PermissionMode::BypassPermissions,
    };
    codex.ask(Request::AgentSetMode(set_mode)).await.unwrap();

    codex.prompt("/clear", PromptDelivery::Steer).await;
    codex
        .until("a fresh start", |codex| {
            codex
                .said()
                .last()
                .is_some_and(|line| line == "! Conversation cleared")
                && codex.status() == Some(AgentStatus::Idle)
                && codex.details.tasks.is_empty()
        })
        .await;
    let cleared = codex.summary().clone();
    let subagent = codex.details.subagents[0].status;
    let context = codex.details.context.clone();
    codex.prompt("two", PromptDelivery::Steer).await;
    codex.until_turns(3).await;

    assert_eq!((cleared.session, cleared.context_percent), (None, None));
    assert_eq!((subagent, context), (SubagentStatus::Stopped, None));
    let said = codex.said();
    assert_eq!(
        said[said.len() - 4..],
        ["> /clear", "! Conversation cleared", "> two", "Echo: two"]
    );
    let new = codex.summary().session.clone().unwrap();
    assert_ne!(new, old);
    let started = &codex.sent("thread/start")[1];
    assert_eq!(started["sessionStartSource"], "clear");
    assert_eq!(started["model"], "fake-model");
    assert_eq!(started["sandbox"], "danger-full-access");
    assert_eq!(codex.sent("turn/start")[2]["threadId"], new.as_str());
    assert_eq!(codex.sent("turn/interrupt").len(), 1);
}

/// The clients and the hub take a text for a command only when it starts with the slash.
#[tokio::test(flavor = "multi_thread")]
async fn a_command_after_a_space_is_text_of_the_turn() {
    let mut codex = Daemon::agent("slow").await;
    codex.until_status(AgentStatus::Working).await;

    codex.prompt(" /clear", PromptDelivery::Steer).await;
    codex
        .until("the message read", |codex| {
            codex.said() == ["> slow", ">  /clear"]
        })
        .await;
    let agent = AgentParams { agent: codex.agent };
    codex.ask(Request::AgentInterrupt(agent)).await.unwrap();
    codex.until_turns(1).await;

    assert_eq!(codex.status(), Some(AgentStatus::Idle));
    assert_eq!(codex.sent("thread/start").len(), 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_command_with_an_image_shows_once_as_the_text_it_is() {
    let mut codex = Daemon::agent("one").await;
    codex.until_turns(1).await;
    let image = Image {
        media_type: ImageMediaType::Png,
        data: Base64::new("iVBORw0KGgo=".to_owned()),
    };
    let params = PromptParams {
        agent: codex.agent,
        prompt: Prompt {
            text: "/clear".to_owned(),
            images: vec![image],
        },
        delivery: PromptDelivery::Steer,
    };

    codex.ask(Request::AgentPrompt(params)).await.unwrap();
    codex.until_turns(2).await;

    let mut said = codex.said();
    said.retain(|line| line.starts_with('>'));
    assert_eq!(said, ["> one", "> /clear"]);
}

/// Codex keeps no thread without a prompt, and the old one is not the agent's any more.
#[tokio::test(flavor = "multi_thread")]
async fn a_cleared_agent_without_a_prompt_starts_afresh_after_a_restart() {
    let mut codex = Daemon::agent("one").await;
    codex.until_turns(1).await;
    let rename = RenameParams {
        agent: codex.agent,
        title: "Cart totals".to_owned(),
    };
    codex.ask(Request::AgentRename(rename)).await.unwrap();
    codex.prompt("/clear", PromptDelivery::Steer).await;
    codex
        .until("no session", |codex| codex.summary().session.is_none())
        .await;

    codex.stop();
    codex.run().await;
    codex.prompt("two", PromptDelivery::Steer).await;
    codex.until_turns(2).await;

    assert_eq!(codex.said().last().unwrap(), "Echo: two");
    assert!(codex.sent("thread/resume").is_empty());
    assert_eq!(codex.sent("thread/start").len(), 3);
    // Each thread gets the agent's name.
    assert_eq!(codex.sent("thread/name/set").len(), 3);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_clear_codex_refuses_says_why_and_keeps_the_conversation() {
    let mut codex = Daemon::agent("one").await;
    codex.until_turns(1).await;
    let thread = codex.summary().session.clone();
    codex.write_home("full.json", &json!({}));

    codex.prompt("/clear", PromptDelivery::Steer).await;
    codex.until_turns(2).await;
    codex.prompt("two", PromptDelivery::Steer).await;
    codex.until_turns(3).await;

    let errors: Vec<&str> = codex
        .items
        .values()
        .filter_map(|item| match &item.body {
            ItemBody::TurnEnd(end) => end.error.as_deref(),
            _ => None,
        })
        .collect();
    assert_eq!(
        errors,
        ["Codex did not start a new conversation: no room for a thread"]
    );
    assert_eq!(codex.said().last().unwrap(), "Echo: two");
    assert_eq!(codex.summary().session, thread);
}

/// Neither the transcript nor a log ever holds the answer: nobody can give it.
#[tokio::test(flavor = "multi_thread")]
async fn a_secret_codex_asks_for_is_refused() {
    let mut codex = Daemon::agent("secret").await;

    codex.until_turns(1).await;

    assert_eq!(
        codex.said(),
        [
            "> secret",
            "! Codex asked for a secret, and Yetack does not pass secrets to Codex",
            "Refused: Yetack does not pass secrets"
        ]
    );
    assert_eq!(codex.outcomes(), [TurnOutcome::Completed]);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_rename_of_a_stopped_agent_reaches_its_thread_at_the_next_start() {
    let mut codex = Daemon::agent("one").await;
    codex.until_turns(1).await;
    let agent = codex.agent;
    let params = || AgentParams { agent };
    codex.ask(Request::AgentStop(params())).await.unwrap();
    codex.until_status(AgentStatus::Exited).await;

    let rename = RenameParams {
        agent,
        title: "Cart totals".to_owned(),
    };
    codex.ask(Request::AgentRename(rename)).await.unwrap();
    codex.ask(Request::AgentResume(params())).await.unwrap();
    codex.prompt("two", PromptDelivery::Steer).await;
    codex.until_turns(2).await;
    let renamed = codex.sent("thread/name/set");
    codex.stop();
    codex.run().await;
    codex.prompt("three", PromptDelivery::Steer).await;
    codex.until_turns(3).await;

    let [renamed] = renamed.as_slice() else {
        panic!("expected one rename: {renamed:?}");
    };
    assert_eq!(renamed["name"], "Cart totals");
    let names = codex.sent("thread/name/set").len();
    assert_eq!(names, 1, "the thread kept its name");
}

/// Its conversation is no file the daemon knows how to copy.
#[tokio::test(flavor = "multi_thread")]
async fn an_agent_is_not_forked_or_moved() {
    let mut codex = Daemon::agent("one").await;
    codex.until_turns(1).await;
    let agent = codex.agent;
    let place = |profile| PlaceParams {
        agent,
        folder: codex.folder("work"),
        profile,
        memory: MemoryCopy::default(),
    };
    let leave = |action| {
        Request::AgentExportStart(ExportStartParams {
            agent,
            action,
            memory: MemoryCopy::default(),
        })
    };
    let requests = [
        Request::AgentFork(place(None)),
        Request::AgentFork(place(Some(ProfileId::DEFAULT))),
        Request::AgentChangeFolder(place(Some(ProfileId::DEFAULT))),
        leave(TransferAction::Fork),
        leave(TransferAction::Move),
    ];

    for request in requests {
        let refused = codex.ask(request.clone()).await.unwrap_err();
        assert_eq!(refused.code, ErrorCode::Unsupported, "{request:?}");
    }
    codex.prompt("two", PromptDelivery::Steer).await;
    codex.until_turns(2).await;

    assert_eq!(codex.said().last().unwrap(), "Echo: two");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_mode_codex_lacks_starts_no_agent() {
    let mut codex = Daemon::start().await;
    let params = StartParams {
        mode: Some(PermissionMode::Plan),
        ..codex.start_params(None)
    };

    let refused = codex.ask(Request::AgentStart(params)).await.unwrap_err();

    assert!(refused.message.contains("Codex"), "{}", refused.message);
}

#[tokio::test(flavor = "multi_thread")]
async fn an_agent_goes_on_with_its_thread_after_a_restart() {
    let mut codex = Daemon::agent("one").await;
    codex.until_turns(1).await;
    let thread = codex.summary().session.clone().unwrap();

    codex.stop();
    codex.run().await;
    codex.prompt("two", PromptDelivery::Steer).await;
    codex.until_turns(2).await;

    assert_eq!(codex.summary().session.as_ref(), Some(&thread));
    assert_eq!(codex.sent("thread/resume")[0]["threadId"], thread.as_str());
    assert_eq!(codex.said().last().unwrap(), "Echo: two");
}

/// Codex keeps no thread without a prompt.
#[tokio::test(flavor = "multi_thread")]
async fn an_agent_without_a_prompt_starts_again() {
    let mut codex = Daemon::start().await;
    codex.start_agent(codex.start_params(None)).await;
    codex
        .until("the thread open", |codex| {
            codex
                .summary
                .as_ref()
                .is_some_and(|summary| summary.harness_version.is_some())
        })
        .await;

    codex.stop();
    codex.run().await;
    codex.prompt("one", PromptDelivery::Steer).await;
    codex.until_turns(1).await;

    assert_eq!(codex.said().last().unwrap(), "Echo: one");
    assert!(codex.sent("thread/resume").is_empty());
}

/// Its next start would fail.
#[tokio::test(flavor = "multi_thread")]
async fn a_stopped_agent_takes_no_mode_codex_lacks() {
    let mut codex = Daemon::agent("one").await;
    codex.until_turns(1).await;
    let agent = codex.agent;
    codex
        .ask(Request::AgentStop(AgentParams { agent }))
        .await
        .unwrap();
    codex.until_status(AgentStatus::Exited).await;

    let set_mode = |mode| Request::AgentSetMode(SetModeParams { agent, mode });
    let refused = codex.ask(set_mode(PermissionMode::Plan)).await;
    codex
        .ask(set_mode(PermissionMode::AcceptEdits))
        .await
        .unwrap();
    codex
        .ask(Request::AgentResume(AgentParams { agent }))
        .await
        .unwrap();
    codex.prompt("two", PromptDelivery::Steer).await;
    codex.until_turns(2).await;

    assert!(refused.is_err());
    assert!(
        codex.said().contains(&"! codex exited".to_owned()),
        "{:?}",
        codex.said()
    );
    let resumed = &codex.sent("thread/resume")[0];
    assert_eq!(resumed["approvalsReviewer"], "user");
}

/// The machine has no `claude`, which a restart of Codex does not need.
#[tokio::test(flavor = "multi_thread")]
async fn an_idle_agent_restarts() {
    let mut codex = Daemon::agent("one").await;
    codex.until_turns(1).await;

    let agent = AgentParams { agent: codex.agent };
    codex.ask(Request::AgentRestart(agent)).await.unwrap();
    codex.prompt("two", PromptDelivery::Steer).await;
    codex.until_turns(2).await;

    assert_eq!(
        codex.said(),
        [
            "> one",
            "Echo: one",
            "! Codex restarted",
            "> two",
            "Echo: two"
        ]
    );
    assert_eq!(codex.sent("thread/resume").len(), 1);
}

/// `claude` would write its own files in Codex's folder.
#[tokio::test(flavor = "multi_thread")]
async fn no_claude_removes_an_mcp_server_of_codex() {
    let mut codex = Daemon::agent("one").await;
    codex.until_turns(1).await;
    let remove = Request::McpRemove(McpRemoveParams {
        agent: codex.agent,
        server: "tracker".to_owned(),
        scope: McpScope::User,
    });

    let refused = codex.ask(remove).await.unwrap_err();

    assert_eq!(refused.code, ErrorCode::Unsupported);
}

#[tokio::test(flavor = "multi_thread")]
async fn an_agent_whose_thread_is_lost_stops_and_says_so() {
    let mut codex = Daemon::agent("one").await;
    codex.until_turns(1).await;
    codex.stop();
    std::fs::write(codex.folder("codex").join("lost.json"), "{}").unwrap();

    codex.run().await;
    codex.until_status(AgentStatus::Exited).await;

    let said = codex.said();
    assert!(
        said.iter()
            .any(|line| line.contains("no rollout found for the thread")),
        "{said:?}"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_profile_signs_in_by_a_code() {
    let mut codex = Daemon::start().await;
    let before = codex.profile().await;

    let answer = codex.sign_in().await.unwrap();
    codex.write_login();
    codex
        .until("the sign-in's end", |codex| !codex.sign_ins.is_empty())
        .await;
    let after = codex.profile().await;

    assert_eq!((before.sign_in, before.login), (SignIn::NotSignedIn, None));
    assert!(before.sign_in_command.contains("login --device-auth"));
    assert_eq!(before.console_sign_in_command, None);
    assert!(
        matches!(&answer, ResponseBody::CodeSignIn { url, code }
            if url == "https://example.com/device" && code == "ABCD-1234"),
        "{answer:?}"
    );
    assert_eq!(codex.sign_ins, [None]);
    assert_eq!(after.sign_in, SignIn::SignedIn);
    assert_eq!(after.login, Some(LoginKind::Subscription));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_sign_in_given_up_or_replaced_tells_nothing_and_a_failed_one_says_why() {
    let mut codex = Daemon::start().await;
    let profile = ProfileId::new(CODEX_PROFILE);

    codex.sign_in().await.unwrap();
    let cancel = Request::ProfilesSignInCancel(ProfileParams { profile });
    codex.ask(cancel).await.unwrap();
    codex.sign_in().await.unwrap();
    codex.sign_in().await.unwrap();
    std::fs::write(codex.folder("codex").join("refused.json"), "{}").unwrap();
    codex
        .until("the sign-in's end", |codex| !codex.sign_ins.is_empty())
        .await;
    // Any other end would have come by the time of another answer.
    codex.profile().await;

    assert_eq!(codex.sign_ins, [Some("The code expired".to_owned())]);
}

/// The daemon's check may see the login while Codex writes it.
#[tokio::test(flavor = "multi_thread")]
async fn a_sign_in_ends_the_wait_of_the_profiles_agents() {
    let mut codex = Daemon::agent("nologin").await;
    codex.until_status(AgentStatus::NeedsYou).await;

    codex.sign_in().await.unwrap();
    codex.write_login_file();
    let half_written = codex.profile().await.sign_in;
    codex.write_login();
    codex.until_status(AgentStatus::Idle).await;
    codex
        .until("a call to list the profiles again", |codex| {
            codex.profiles_changed > 0
        })
        .await;

    assert_eq!(half_written, SignIn::NotSignedIn);
    assert_eq!(codex.profile().await.sign_in, SignIn::SignedIn);
    assert_eq!(codex.outcomes(), [TurnOutcome::NotSignedIn]);
}

/// The fake reads the login as it starts alone. `codex login` in a terminal tells the daemon
/// nothing: its check finds the login.
#[tokio::test(flavor = "multi_thread")]
async fn a_sign_in_restarts_the_agents_that_wait_for_it() {
    for in_the_app in [true, false] {
        let mut codex = Daemon::agent("nologin").await;
        codex.until_status(AgentStatus::NeedsYou).await;
        let thread = codex.summary().session.clone().unwrap();
        // Another one, which waits for no sign-in.
        let other = Request::AgentStart(codex.start_params(Some("one")));
        codex.ask(other).await.unwrap();

        if in_the_app {
            codex.sign_in().await.unwrap();
        }
        codex.write_login();
        let notice = "! Signed in: Codex restarted with the new login";
        codex
            .until("the restart", |codex| {
                codex.said().last().is_some_and(|line| line == notice)
                    && codex.status() == Some(AgentStatus::Idle)
            })
            .await;
        codex.prompt("nologin", PromptDelivery::Queue).await;
        codex
            .until("an answer", |codex| {
                codex.said().contains(&"Echo: nologin".to_owned())
            })
            .await;

        let resumed = codex.sent("thread/resume");
        assert_eq!(resumed.len(), 1, "one agent waited");
        assert_eq!(resumed[0]["threadId"], thread.as_str());
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn the_plans_limits_are_read_when_asked() {
    let mut codex = Daemon::start().await;
    let profile = ProfileId::new(CODEX_PROFILE);
    let refresh = || Request::ProfilesRefreshUsage(ProfileParams { profile });

    let signed_out = codex.ask(refresh()).await.unwrap_err();
    codex.write_login();
    let limits = r#"{"limitId": "codex",
        "primary": {"usedPercent": 42, "windowDurationMins": 300, "resetsAt": 1800000000},
        "secondary": {"usedPercent": 7, "windowDurationMins": 10080}}"#;
    std::fs::write(codex.folder("codex").join("rate_limits.json"), limits).unwrap();
    codex.ask(refresh()).await.unwrap();
    codex
        .until("the usage", |codex| codex.usage.windows.len() == 2)
        .await;

    assert_eq!(signed_out.code, ErrorCode::Unsupported);
    let used = |window| codex.usage.windows[&window].utilization;
    assert_eq!(used(UsageWindow::FiveHour), Some(0.42));
    assert_eq!(used(UsageWindow::SevenDay), Some(0.07));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_profiles_models_come_with_the_defaults_of_its_settings() {
    let mut codex = Daemon::start().await;
    let first = json!([
        model(
            "large",
            &["low", "minimal", "ultra"],
            json!({"isDefault": true})
        ),
        model("old", &["low"], json!({"hidden": true})),
    ]);
    let second = json!([model(
        "small",
        &[],
        json!({"defaultReasoningEffort": "none"})
    )]);
    codex.write_home("models.json", &json!([first, second]));

    let unset = codex.models().await.unwrap();
    let config = json!({"model": "small", "model_reasoning_effort": "high"});
    codex.write_home("config.json", &config);
    let set = codex.models().await.unwrap();
    codex.write_home("config.json", &json!({"model_reasoning_effort": "minimal"}));
    let unknown_effort = codex.models().await.unwrap();
    let claude = codex.ask(models_of(ProfileId::DEFAULT)).await.unwrap_err();

    let [large, small] = unset.models.as_slice() else {
        panic!("expected two models: {unset:?}");
    };
    assert_eq!(
        (large.model.as_str(), large.name.as_str()),
        ("large", "LARGE")
    );
    assert_eq!(large.efforts, [Effort::Low, Effort::Ultra]);
    assert_eq!(large.default_effort, Some(Effort::Low));
    assert_eq!(small.model, "small");
    assert!(small.efforts.is_empty());
    assert_eq!(small.default_effort, None);
    assert_eq!(unset.default_model.as_deref(), Some("large"));
    assert_eq!(unset.default_effort, None);
    assert_eq!(set.default_model.as_deref(), Some("small"));
    assert_eq!(set.default_effort, Some(Effort::High));
    assert_eq!(set.models, unset.models);
    assert_eq!(unknown_effort.default_effort, None);
    assert_eq!(claude.code, ErrorCode::Unsupported);
}

#[tokio::test(flavor = "multi_thread")]
async fn the_daemon_goes_on_while_codex_lists_its_models() {
    let mut codex = Daemon::start().await;
    codex.write_home("busy.json", &json!({}));
    let (_, connection) = codex.running.as_ref().unwrap();
    let requester = connection.requester().clone();
    let request = models_of(ProfileId::new(CODEX_PROFILE));
    let models = tokio::spawn(async move { requester.request(request).await });

    codex.start_agent(codex.start_params(Some("one"))).await;
    codex.until_turns(1).await;
    let listed_early = models.is_finished();
    std::fs::remove_file(codex.folder("codex").join("busy.json")).unwrap();
    let models = tokio::time::timeout(WAIT, models).await.unwrap().unwrap();

    assert!(!listed_early);
    assert!(matches!(models, Ok(ResponseBody::Models(_))), "{models:?}");
}

/// A cursor could lead on for ever.
#[tokio::test(flavor = "multi_thread")]
async fn the_daemon_reads_so_many_pages_of_models_and_no_more() {
    let mut codex = Daemon::start().await;
    let pages: Vec<Value> = (0..30)
        .map(|page| json!([model(&format!("model-{page}"), &["low"], json!({}))]))
        .collect();
    codex.write_home("models.json", &json!(pages));

    let read = codex.models().await.unwrap();

    assert_eq!(read.models.len(), 10);
    assert_eq!(read.default_model, None);
}

/// A Codex that fails says nothing of the login.
#[tokio::test(flavor = "multi_thread")]
async fn a_codex_that_does_not_answer_fails_the_read_of_the_limits() {
    let mut codex = Daemon::start().await;
    std::fs::write(codex.folder("codex").join("account.json"), "not JSON").unwrap();

    let profile = ProfileId::new(CODEX_PROFILE);
    let refresh = Request::ProfilesRefreshUsage(ProfileParams { profile });
    let failed = codex.ask(refresh).await.unwrap_err();

    assert_eq!(failed.code, ErrorCode::HarnessFailed);
    assert_eq!(failed.message, "codex exited before it answered");
}

/// Codex refuses to run without its folder, which its sign-in command names.
#[tokio::test(flavor = "multi_thread")]
async fn a_codex_profile_added_from_the_app_gets_its_folder() {
    let mut codex = Daemon::start().await;
    let folder = codex.folder("codex-work");
    let add = Request::ProfilesAdd(ProfileAddParams {
        name: "Work".to_owned(),
        folder: Some(folder.clone()),
        credentials: CredentialSource::SignIn,
        harness: HarnessKind::Codex,
        program: None,
    });

    let Ok(ResponseBody::Profile(added)) = codex.ask(add).await else {
        panic!("expected the profile");
    };

    assert_eq!(added.profile.harness, HarnessKind::Codex);
    assert_eq!(added.sign_in, SignIn::NotSignedIn);
    assert!(folder.is_dir());
}
