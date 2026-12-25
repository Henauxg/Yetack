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
use std::pin::pin;
use std::time::Duration;

use cockpit_client::{Connection, InAppLink, Transport};
use cockpit_daemon::{ClaudeConfigSource, DaemonConfig, InAppDaemon};
use cockpit_protocol::{
    AgentDetails, AgentId, AgentParams, AgentStatus, AgentSummary, Answer, AnswerParams,
    AnswerState, Approval, ApprovalAnswer, ApprovalDecision, Base64, Catchup, CommandChanges,
    Conversation, ConversationParams, ConversationSize, CredentialSource, Effort, ErrorBody,
    ErrorCode, Event, ExportEndParams, ExportOutcome, ExportReadParams, ExportStartParams,
    HarnessKind, HarnessModels, HarnessVersion, HistoryParams, Image, ImageMediaType,
    ImportStartParams, ImportWriteParams, ItemBody, ItemId, LoginKind, McpRemoveParams, McpScope,
    McpServerParams, McpServerStatus, McpToggleAction, McpToggleParams, McpToolId, MemoryCopy,
    ModelServerLogin, Notes, PastSession, PermissionMode, PlaceParams, PlanUsage, ProfileAddParams,
    ProfileId, ProfileParams, ProfileState, Prompt, PromptDelivery, PromptParams, QuestionAnswer,
    RenameParams, Request, ResponseBody, SessionId, SessionResumeParams, SessionUse,
    SessionsOlderParams, SetEffortParams, SetModeParams, SignIn, StartParams, StopTaskParams,
    SubagentStatus, TaskStatus, ToolCall, ToolCallStatus, ToolKind, TranscriptItem, TransferAction,
    TransferFile, TransferId, TransferParams, TransferPart, TurnOutcome, UsageWindow,
};
use serde_json::{Value, json};

const WAIT: Duration = Duration::from_secs(20);
/// The id of the Codex profile in the daemon's settings.
const CODEX_PROFILE: u32 = 1;
/// The id of another one, for the tests that have two.
const OTHER_PROFILE: u32 = 2;
const THREAD: &str = "11111111-2222-7333-8444-555555555555";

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
        Self::start_with(&[(CODEX_PROFILE, "codex")]).await
    }

    /// Starts the daemon with these Codex profiles, each with the name of its folder.
    async fn start_with(profiles: &[(u32, &str)]) -> Self {
        let temp = tempfile::tempdir().unwrap();
        for folder in ["state", "work", "claude"] {
            std::fs::create_dir(temp.path().join(folder)).unwrap();
        }
        let added: Vec<Value> = profiles
            .iter()
            .map(|(id, home)| {
                let folder = temp.path().join(home);
                std::fs::create_dir(&folder).unwrap();
                json!({"id": id, "name": home, "folder": folder,
                    "credentials": "sign_in", "harness": "codex"})
            })
            .collect();
        let settings = json!({"accounts": {"next_account": 9, "added": added}});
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
    let model = json!({"id": name, "model": name, "displayName": name.to_uppercase(),
        "description": "", "hidden": false, "isDefault": false,
        "defaultReasoningEffort": "low", "supportedReasoningEfforts": efforts});
    with(model, more)
}

/// `object` with the fields of `more` too.
fn with(mut object: Value, more: Value) -> Value {
    let (Value::Object(fields), Value::Object(more)) = (&mut object, more) else {
        panic!("both are objects");
    };
    fields.extend(more);
    object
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

/// The agent's own turn has ended: its Stop is the subagent's, and so is the one in the agent map.
#[tokio::test(flavor = "multi_thread")]
async fn a_subagent_that_waits_between_two_turns_stops() {
    for from_the_map in [false, true] {
        let mut codex = Daemon::agent("delegate the cleanup").await;
        codex.until_turns(1).await;
        codex
            .until("the subagent asks", |codex| {
                let subagents = codex.details.subagents.iter();
                subagents
                    .map(|subagent| subagent.status)
                    .eq([SubagentStatus::NeedsYou])
            })
            .await;
        let agent = codex.agent;
        let stop = if from_the_map {
            let task = codex.details.subagents[0].task.clone().unwrap();
            Request::AgentStopTask(StopTaskParams { agent, task })
        } else {
            Request::AgentInterrupt(AgentParams { agent })
        };

        codex.ask(stop).await.unwrap();
        codex
            .until("the subagent stopped", |codex| {
                codex.details.subagents[0].status == SubagentStatus::Stopped
                    && codex.status() == Some(AgentStatus::Idle)
            })
            .await;
        assert_eq!(codex.summary().activity, None, "nothing waits any more");

        codex.prompt("Go on", PromptDelivery::Queue).await;
        codex.until_turns(2).await;
        assert_eq!(codex.said().last().unwrap(), "Echo: Go on");
    }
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

impl Daemon {
    /// The folder `name`, which it makes, in the agent's profile or another one.
    fn place(&self, name: &str, profile: Option<u32>) -> PlaceParams {
        let folder = self.folder(name);
        std::fs::create_dir_all(&folder).unwrap();
        PlaceParams {
            agent: self.agent,
            folder: std::fs::canonicalize(folder).unwrap(),
            profile: profile.map(ProfileId::new),
            memory: MemoryCopy::default(),
        }
    }

    /// Forks the agent, and follows the fork.
    async fn fork(&mut self, to: PlaceParams) {
        let forked = self.ask(Request::AgentFork(to)).await;
        let Ok(ResponseBody::AgentStarted { agent }) = forked else {
            panic!("expected AgentStarted: {forked:?}");
        };
        self.agent = agent;
        self.items.clear();
        self.until("the fork is listed", |codex| {
            codex.summary().id == agent && codex.summary().session.is_some()
        })
        .await;
    }

    async fn change_folder(&mut self, to: PlaceParams) -> Result<ResponseBody, ErrorBody> {
        self.ask(Request::AgentChangeFolder(to)).await
    }

    fn session(&self) -> SessionId {
        self.summary().session.clone().expect("a session")
    }

    /// The rollouts in a folder of the profile's, by their names.
    fn rollouts(&self, home: &str, folder: &str) -> Vec<String> {
        let mut names = Vec::new();
        let mut folders = vec![self.folder(home).join(folder)];
        while let Some(folder) = folders.pop().filter(|folder| folder.is_dir()) {
            for path in files(&folder) {
                if path.is_dir() {
                    folders.push(path);
                } else {
                    names.push(path.file_name().unwrap().to_string_lossy().into_owned());
                }
            }
        }
        names
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_fork_has_a_thread_of_its_own_and_shows_the_conversation() {
    let mut codex = Daemon::agent("one").await;
    codex.until_turns(1).await;
    let (original, session) = (codex.agent, codex.session());

    codex.fork(codex.place("other", None)).await;
    codex
        .until("the past shows", |codex| codex.outcomes().len() == 1)
        .await;

    assert_eq!(codex.said(), ["> one", "Echo: one"]);
    assert_eq!(codex.summary().title, "one (fork)");
    assert_eq!(codex.summary().folder.file_name().unwrap(), "other");
    assert_eq!(codex.summary().session_use, SessionUse::Own);
    assert_ne!(codex.session(), session);
    codex.prompt("two", PromptDelivery::Steer).await;
    codex.until_turns(2).await;
    let titles: Vec<String> = codex
        .past()
        .await
        .into_iter()
        .map(|past| past.title)
        .collect();
    assert!(titles.contains(&"one (fork)".to_owned()), "{titles:?}");
    codex.agent = original;
    codex.items.clear();
    codex.prompt("three", PromptDelivery::Steer).await;
    codex.until_turns(1).await;
    assert_eq!(codex.said(), ["> three", "Echo: three"]);
    assert_eq!(codex.session(), session);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_restart_before_the_forks_first_message_makes_no_second_fork() {
    let mut codex = Daemon::agent("one").await;
    codex.until_turns(1).await;
    codex.fork(codex.place("work", None)).await;
    let fork = codex.session();

    codex.stop();
    codex.run().await;
    codex.prompt("two", PromptDelivery::Steer).await;
    codex
        .until("the fork answers", |codex| {
            codex.said().contains(&"Echo: two".to_owned())
        })
        .await;

    assert_eq!(codex.session(), fork);
    assert_eq!(codex.rollouts("codex", "sessions").len(), 2);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_fork_whose_folder_is_gone_leaves_no_thread_in_the_lists() {
    let mut codex = Daemon::agent("one").await;
    codex.until_turns(1).await;
    let to = codex.place("other", None);
    std::fs::write(codex.folder("other").join("vanish"), "").unwrap();

    let refused = codex.ask(Request::AgentFork(to)).await;

    assert!(refused.is_err(), "{refused:?}");
    // The daemon archives it after its answer.
    until_on_disk("the thread is archived", || codex.kept("codex").1 == 1).await;
    assert_eq!(codex.past().await.len(), 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn an_agent_goes_on_with_its_thread_in_another_folder() {
    let mut codex = Daemon::agent("one").await;
    codex.until_turns(1).await;
    let session = codex.session();

    let to = codex.place("other", None);
    codex.change_folder(to).await.unwrap();
    codex.prompt("two", PromptDelivery::Steer).await;
    codex.until_turns(2).await;

    assert_eq!(codex.summary().folder.file_name().unwrap(), "other");
    assert_eq!(codex.session(), session);
    let resumed = codex.sent("thread/resume");
    let folder = resumed.last().unwrap()["cwd"].as_str().unwrap();
    assert!(folder.ends_with("other"), "{folder}");
    assert_eq!(codex.rollouts("codex", "sessions").len(), 1);
    assert!(codex.rollouts("codex", "archived_sessions").is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_stopped_agent_changes_folder_and_stays_stopped() {
    let mut codex = Daemon::agent("one").await;
    codex.until_turns(1).await;
    let agent = AgentParams { agent: codex.agent };
    codex.ask(Request::AgentStop(agent)).await.unwrap();
    codex.until_status(AgentStatus::Exited).await;

    let to = codex.place("other", None);
    codex.change_folder(to).await.unwrap();
    codex
        .until("it moved", |codex| {
            codex.summary().folder.file_name().unwrap() == "other"
        })
        .await;

    assert_eq!(codex.status(), Some(AgentStatus::Exited));
    assert!(codex.sent("thread/resume").is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn an_agent_codex_refuses_in_its_new_folder_goes_back() {
    let mut codex = Daemon::agent("one").await;
    codex.until_turns(1).await;
    let to = codex.place("other", None);
    std::fs::write(codex.folder("other").join("refuse"), "").unwrap();

    let refused = codex.change_folder(to).await.unwrap_err();
    codex.prompt("two", PromptDelivery::Steer).await;
    codex.until_turns(2).await;

    assert!(
        refused.message.contains("the folder is refused"),
        "{refused:?}"
    );
    assert_eq!(codex.summary().folder.file_name().unwrap(), "work");
    assert_eq!(codex.said().last().unwrap(), "Echo: two");
}

/// Waits for what the daemon does with files after its answer.
async fn until_on_disk(what: &str, is_so: impl Fn() -> bool) {
    let deadline = tokio::time::Instant::now() + WAIT;
    while !is_so() {
        assert!(tokio::time::Instant::now() < deadline, "never: {what}");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

impl Daemon {
    /// An agent that answered a prompt, in the first of two Codex profiles.
    async fn with_two_profiles(prompt: &str) -> Self {
        let profiles = [(CODEX_PROFILE, "codex"), (OTHER_PROFILE, "other-codex")];
        let mut daemon = Self::start_with(&profiles).await;
        daemon.start_agent(daemon.start_params(Some(prompt))).await;
        daemon.until_turns(1).await;
        daemon
    }

    async fn move_to_profile(&mut self, profile: u32) -> Result<ResponseBody, ErrorBody> {
        let to = self.place("work", Some(profile));
        self.change_folder(to).await
    }

    /// How many threads a profile's lists show, and how many are archived.
    fn kept(&self, home: &str) -> (usize, usize) {
        let count = |folder| self.rollouts(home, folder).len();
        (count("sessions"), count("archived_sessions"))
    }

    /// Closes the agent and opens its conversation again, whose `turns` turns Codex keeps.
    async fn reopen(&mut self, turns: usize) {
        let (session, profile) = (self.session(), self.summary().profile);
        let close = Request::AgentClose(AgentParams { agent: self.agent });
        self.ask(close).await.unwrap();
        self.resume_in(profile, &session).await;
        self.until("the past shows", |codex| {
            codex.summary().id == codex.agent && codex.outcomes().len() == turns
        })
        .await;
    }

    async fn say(&mut self, prompt: &str) {
        self.prompt(prompt, PromptDelivery::Steer).await;
        let answer = format!("Echo: {prompt}");
        self.until("an answer", |codex| {
            codex.said().contains(&answer) && codex.status() != Some(AgentStatus::Working)
        })
        .await;
    }

    /// The folders the agent's thread may write in since Codex last opened it.
    fn writes_in(&self) -> Value {
        let text = std::fs::read_to_string(self.listed_file("codex", &self.session())).unwrap();
        let opened = text
            .lines()
            .map(|line| serde_json::from_str::<Value>(line).unwrap())
            .rfind(|line| line["type"] == "turn_context");
        opened.expect("Codex opened the thread")["payload"]["runtime_workspace_roots"].clone()
    }

    /// The copies of threads that the daemon has not ended.
    fn unfinished_copies(&self) -> usize {
        std::fs::read_dir(self.folder("state/thread-copies")).map_or(0, Iterator::count)
    }

    /// Moves the agent to the other profile, and stops the daemon once Codex has opened the copy
    /// there. Returns the copy.
    async fn stop_while_moving(&mut self) -> PathBuf {
        let original = self.listed_file("codex", &self.session());
        let to = self.place("other", Some(OTHER_PROFILE));
        let hang = self.folder("other/hang");
        std::fs::write(&hang, "").unwrap();
        let day = self.folder("other-codex/sessions/2026/01/02");
        let copy = day.join(original.file_name().unwrap());
        let length = original.metadata().unwrap().len();
        let opened = async {
            while copy.metadata().map_or(0, |copy| copy.len()) <= length {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        };
        tokio::select! {
            moved = self.change_folder(to) => panic!("the move ended: {moved:?}"),
            () = opened => {}
        }
        self.stop();
        std::fs::remove_file(hang).unwrap();
        copy
    }

    async fn until_no_copy_is_unfinished(&self) {
        until_on_disk("every copy ended", || self.unfinished_copies() == 0).await;
    }

    /// The thread's file in the profile's lists.
    fn listed_file(&self, home: &str, session: &SessionId) -> PathBuf {
        let names = self.rollouts(home, "sessions");
        let name = names.iter().find(|name| name.contains(session.as_str()));
        let day = self.folder(home).join("sessions/2026/01/02");
        day.join(name.expect("the thread is listed"))
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn an_agent_moves_to_another_profile_and_back_with_its_conversation() {
    let mut codex = Daemon::with_two_profiles("one").await;
    let session = codex.session();

    codex.move_to_profile(OTHER_PROFILE).await.unwrap();
    assert_eq!(codex.unfinished_copies(), 0);
    codex.say("two").await;
    assert_eq!(codex.summary().profile, ProfileId::new(OTHER_PROFILE));
    assert_eq!(codex.session(), session);
    assert_eq!(codex.kept("codex"), (0, 1), "the original is archived");
    assert_eq!(codex.kept("other-codex"), (1, 0));
    codex.reopen(2).await;
    assert_eq!(codex.said(), ["> one", "Echo: one", "> two", "Echo: two"]);
    assert_eq!(codex.summary().title, "one");

    codex.move_to_profile(CODEX_PROFILE).await.unwrap();
    codex.say("three").await;
    codex.reopen(3).await;

    assert_eq!(codex.said().len(), 6, "{:?}", codex.said());
    assert_eq!(codex.session(), session);
    assert_eq!(codex.kept("codex"), (1, 0));
    assert_eq!(codex.kept("other-codex"), (0, 1));
}

/// The parent of the fork comes along, and nobody opened it.
#[tokio::test(flavor = "multi_thread")]
async fn a_copy_that_a_stop_of_the_daemon_ended_goes_at_the_next_start() {
    let mut codex = Daemon::with_two_profiles("one").await;
    let parent = codex.agent;
    codex.fork(codex.place("work", None)).await;
    codex.say("two").await;
    let close = Request::AgentClose(AgentParams { agent: parent });
    codex.ask(close).await.unwrap();

    codex.stop_while_moving().await;
    assert_eq!(codex.kept("other-codex"), (2, 0));
    assert_eq!(codex.unfinished_copies(), 1);
    codex.run().await;
    codex.until_no_copy_is_unfinished().await;

    assert_eq!(codex.summary().profile, ProfileId::new(CODEX_PROFILE));
    assert_eq!(codex.kept("codex"), (2, 0));
    assert_eq!(codex.kept("other-codex"), (0, 1), "the parent is archived");
    codex.say("three").await;
    codex.move_to_profile(OTHER_PROFILE).await.unwrap();
    codex.say("four").await;
    assert_eq!(codex.kept("other-codex"), (1, 1));
    assert_eq!(codex.unfinished_copies(), 0);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_copy_that_went_on_after_a_stop_of_the_daemon_stays() {
    let mut codex = Daemon::with_two_profiles("one").await;
    let copy = codex.stop_while_moving().await;
    let turn = json!({"type": "response_item", "payload": {"type": "message"}});
    let went_on = std::fs::read_to_string(&copy).unwrap() + &format!("{turn}\n");
    std::fs::write(&copy, &went_on).unwrap();

    codex.run().await;
    codex.until_no_copy_is_unfinished().await;

    assert_eq!(std::fs::read_to_string(copy).unwrap(), went_on);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_fork_goes_on_after_its_parent_moved_and_follows_it() {
    let mut codex = Daemon::with_two_profiles("one").await;
    let parent = codex.agent;
    codex.fork(codex.place("work", None)).await;
    codex.say("two").await;
    let fork = codex.agent;

    codex.agent = parent;
    codex.move_to_profile(OTHER_PROFILE).await.unwrap();
    codex.agent = fork;
    codex
        .until("the fork shows", |codex| codex.summary().id == fork)
        .await;
    codex.reopen(2).await;
    assert_eq!(codex.said(), ["> one", "Echo: one", "> two", "Echo: two"]);

    codex.move_to_profile(OTHER_PROFILE).await.unwrap();
    codex.say("three").await;
    codex.reopen(3).await;

    assert_eq!(codex.said().len(), 6, "{:?}", codex.said());
    assert_eq!(codex.kept("codex"), (0, 2));
    assert_eq!(codex.kept("other-codex"), (2, 0));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_fork_in_another_profile_leaves_its_original_where_it_is() {
    let mut codex = Daemon::with_two_profiles("one").await;
    let original = codex.agent;
    codex.fork(codex.place("work", Some(OTHER_PROFILE))).await;
    codex
        .until("the past shows", |codex| codex.outcomes().len() == 1)
        .await;

    assert_eq!(codex.said(), ["> one", "Echo: one"]);
    assert_eq!(codex.summary().profile, ProfileId::new(OTHER_PROFILE));
    assert_eq!(codex.summary().title, "one (fork)");
    assert_eq!(codex.kept("codex"), (1, 0));
    // The fork reads the copy of its original, which the lists leave out.
    assert_eq!(codex.kept("other-codex"), (1, 1));
    assert_eq!(codex.unfinished_copies(), 0);

    codex.agent = original;
    codex.items.clear();
    codex.say("two").await;
    codex.fork(codex.place("work", Some(OTHER_PROFILE))).await;
    codex
        .until("the past shows", |codex| codex.outcomes().len() == 2)
        .await;

    assert_eq!(codex.said(), ["> one", "Echo: one", "> two", "Echo: two"]);
    assert_eq!(codex.kept("other-codex"), (2, 1));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_move_codex_refuses_in_the_other_profile_leaves_no_copy_there() {
    let mut codex = Daemon::with_two_profiles("one").await;
    let to = codex.place("other", Some(OTHER_PROFILE));
    std::fs::write(codex.folder("other").join("refuse"), "").unwrap();

    let refused = codex.change_folder(to).await.unwrap_err();
    codex.say("two").await;

    assert!(
        refused.message.contains("the folder is refused"),
        "{refused:?}"
    );
    assert_eq!(codex.summary().profile, ProfileId::new(CODEX_PROFILE));
    assert_eq!(codex.kept("codex"), (1, 0));
    until_on_disk("the copy is gone", || codex.kept("other-codex") == (0, 0)).await;
    codex.until_no_copy_is_unfinished().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_thread_codex_does_not_open_in_the_other_profile_stays_where_it_is() {
    let mut codex = Daemon::with_two_profiles("one").await;
    std::fs::write(codex.folder("other-codex").join("lost.json"), "{}").unwrap();

    let moved = codex.move_to_profile(OTHER_PROFILE).await.unwrap_err();
    let forked = Request::AgentFork(codex.place("work", Some(OTHER_PROFILE)));
    let forked = codex.ask(forked).await.unwrap_err();
    codex.say("two").await;

    for refused in [moved, forked] {
        assert!(refused.message.contains("no rollout found"), "{refused:?}");
    }
    assert_eq!(codex.kept("codex"), (1, 0));
    assert_eq!(codex.kept("other-codex"), (0, 0));
}

#[cfg(unix)]
fn link_folder(link: &Path, target: &Path) {
    std::os::unix::fs::symlink(target, link).unwrap();
}

/// A junction, which needs no privilege.
#[cfg(windows)]
fn link_folder(link: &Path, target: &Path) {
    let made = std::process::Command::new("cmd")
        .args(["/C", "mklink", "/J"])
        .args([link, target])
        .stdout(std::process::Stdio::null())
        .status();
    assert!(made.unwrap().success());
}

/// As for a user who has the same past in each of their logins.
#[tokio::test(flavor = "multi_thread")]
async fn a_thread_moves_between_profiles_that_link_to_one_sessions_folder() {
    let mut codex = Daemon::with_two_profiles("one").await;
    std::fs::create_dir_all(codex.folder("other-codex")).unwrap();
    link_folder(
        &codex.folder("other-codex").join("sessions"),
        &codex.folder("codex").join("sessions"),
    );

    codex.move_to_profile(OTHER_PROFILE).await.unwrap();
    codex.say("two").await;

    assert_eq!(codex.summary().profile, ProfileId::new(OTHER_PROFILE));
    assert_eq!(codex.kept("codex"), (1, 0), "the thread is still listed");
    assert_eq!(codex.kept("other-codex"), (1, 0));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_thread_that_went_on_in_the_other_profile_is_not_replaced() {
    let mut codex = Daemon::with_two_profiles("one").await;
    let session = codex.session();
    let original = codex.listed_file("codex", &session);
    let there = codex
        .folder("other-codex/sessions/2026/01/02")
        .join(original.file_name().unwrap());
    std::fs::create_dir_all(there.parent().unwrap()).unwrap();
    let longer = std::fs::read_to_string(original).unwrap() + "{\"type\": \"other\"}\n";
    std::fs::write(&there, &longer).unwrap();

    let refused = codex.move_to_profile(OTHER_PROFILE).await.unwrap_err();
    codex.say("two").await;

    assert!(refused.message.contains("went on by itself"), "{refused:?}");
    assert_eq!(std::fs::read_to_string(there).unwrap(), longer);
    assert_eq!(codex.kept("codex"), (1, 0));
}

#[tokio::test(flavor = "multi_thread")]
async fn the_size_of_a_fork_counts_what_it_takes_of_its_parent() {
    let mut codex = Daemon::with_two_profiles("one").await;
    let parent = codex.session();
    codex.fork(codex.place("work", None)).await;
    // Codex adds a line to the fork as it opens it.
    codex
        .until("the past shows", |codex| codex.outcomes().len() == 1)
        .await;
    let files = [parent, codex.session()].map(|thread| codex.listed_file("codex", &thread));

    let params = ConversationParams {
        agent: codex.agent,
        to: None,
    };
    let size = codex.ask(Request::AgentConversation(params)).await;
    let bytes = files
        .map(|file| file.metadata().unwrap().len())
        .iter()
        .sum();

    let Ok(ResponseBody::Conversation(size)) = size else {
        panic!("expected the size: {size:?}");
    };
    assert_eq!(
        size,
        ConversationSize {
            bytes,
            notes: Notes::None
        }
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_thread_goes_to_no_profile_of_claude_code() {
    let mut codex = Daemon::agent("one").await;
    codex.until_turns(1).await;
    let to = codex.place("work", Some(ProfileId::DEFAULT.get()));

    let forked = codex.ask(Request::AgentFork(to.clone())).await.unwrap_err();
    let moved = codex.change_folder(to).await.unwrap_err();

    assert_eq!(forked.code, ErrorCode::Unsupported);
    assert_eq!(moved.code, ErrorCode::Unsupported);
}

/// A conversation on its way to another machine, as the app holds it.
#[derive(Clone)]
struct Sent {
    conversation: Conversation,
    /// The bytes of each file.
    files: Vec<Vec<u8>>,
}

impl Sent {
    /// Replaces the files that come after the thread's own.
    fn with_ancestors(&mut self, ancestors: &[(&str, &str)]) {
        self.files.truncate(1);
        self.conversation.files.truncate(1);
        for (name, text) in ancestors {
            self.files.push(text.as_bytes().to_vec());
            self.conversation.files.push(TransferFile {
                part: TransferPart::Side,
                name: (*name).to_owned(),
                bytes: text.len().try_into().unwrap(),
            });
        }
    }

    /// Changes the first line of the thread's file.
    fn change_start(&mut self, change: impl FnOnce(&mut Value)) {
        let text = String::from_utf8(self.files[0].clone()).unwrap();
        let (start, rest) = text.split_once('\n').unwrap();
        let mut start: Value = serde_json::from_str(start).unwrap();
        change(&mut start["payload"]);
        self.with_thread(&format!("{start}\n{rest}"));
    }

    fn with_thread(&mut self, text: &str) {
        self.files[0] = text.as_bytes().to_vec();
        self.conversation.files[0].bytes = text.len().try_into().unwrap();
    }
}

impl Daemon {
    async fn export(&mut self, action: TransferAction) -> Result<(TransferId, Sent), ErrorBody> {
        let params = ExportStartParams {
            agent: self.agent,
            action,
            memory: MemoryCopy::Leave,
        };
        let started = self.ask(Request::AgentExportStart(params)).await?;
        let ResponseBody::ExportStarted {
            transfer,
            conversation,
        } = started
        else {
            panic!("expected ExportStarted: {started:?}");
        };
        let mut files = Vec::new();
        for (index, file) in (0_u32..).zip(&conversation.files) {
            let read = ExportReadParams {
                transfer,
                file: index,
                offset: 0,
            };
            let chunk = self.ask(Request::SessionsExportRead(read)).await?;
            let ResponseBody::TransferChunk { data } = chunk else {
                panic!("expected a chunk: {chunk:?}");
            };
            let data = data.decode().unwrap();
            assert_eq!(u64::try_from(data.len()).unwrap(), file.bytes);
            files.push(data);
        }
        Ok((
            transfer,
            Sent {
                conversation,
                files,
            },
        ))
    }

    async fn end_export(&mut self, transfer: TransferId, outcome: ExportOutcome) {
        let end = ExportEndParams { transfer, outcome };
        self.ask(Request::SessionsExportEnd(end)).await.unwrap();
    }

    /// Takes a conversation in the folder `work`, and follows its agent.
    async fn import(&mut self, sent: &Sent, action: TransferAction) -> Result<(), ErrorBody> {
        let start = ImportStartParams {
            conversation: sent.conversation.clone(),
            action,
            profile: ProfileId::new(CODEX_PROFILE),
            folder: self.place("work", None).folder,
            memory: MemoryCopy::Leave,
        };
        let started = self.ask(Request::SessionsImportStart(start)).await?;
        let ResponseBody::ImportStarted { transfer } = started else {
            panic!("expected ImportStarted: {started:?}");
        };
        for (file, data) in (0_u32..).zip(&sent.files) {
            let write = ImportWriteParams {
                transfer,
                file,
                offset: 0,
                data: Base64::encode(data),
            };
            self.ask(Request::SessionsImportWrite(write)).await?;
        }
        let finish = Request::SessionsImportFinish(TransferParams { transfer });
        let arrived = self.ask(finish).await?;
        let ResponseBody::AgentStarted { agent } = arrived else {
            panic!("expected AgentStarted: {arrived:?}");
        };
        if agent != self.agent {
            self.agent = agent;
            self.items.clear();
        }
        self.until("the agent is listed", |codex| {
            codex
                .summary
                .as_ref()
                .is_some_and(|summary| summary.id == agent)
        })
        .await;
        Ok(())
    }

    /// Sends the agent's conversation to another machine, as the app does.
    async fn send_to(&mut self, there: &mut Self, action: TransferAction) {
        let (transfer, sent) = self.export(action).await.unwrap();
        there.import(&sent, action).await.unwrap();
        self.end_export(transfer, ExportOutcome::Arrived).await;
    }

    /// Whose Codex cannot name the folders of a thread that began on the other machine.
    async fn of_another_system() -> Self {
        let daemon = Self::start().await;
        daemon.write_home("foreign.json", &json!(true));
        daemon
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn an_agent_moves_to_another_machine_and_back_with_its_conversation() {
    let mut here = Daemon::agent("one").await;
    here.until_turns(1).await;
    let mut there = Daemon::of_another_system().await;
    let session = here.session();

    here.send_to(&mut there, TransferAction::Move).await;
    there.say("two").await;
    assert_eq!(there.session(), session);
    assert_eq!(there.summary().title, "one");
    assert_eq!(here.kept("codex"), (0, 1), "the original is archived");
    assert_eq!(there.kept("codex"), (1, 0));
    assert_eq!(there.unfinished_copies(), 0);
    there.reopen(2).await;
    assert_eq!(there.said(), ["> one", "Echo: one", "> two", "Echo: two"]);

    there.send_to(&mut here, TransferAction::Move).await;
    here.say("three").await;
    here.reopen(3).await;

    assert_eq!(here.said().len(), 6, "{:?}", here.said());
    assert_eq!(here.session(), session);
    assert_eq!(here.kept("codex"), (1, 0));
    assert_eq!(there.kept("codex"), (0, 1));
}

/// The other machine opens the copy of the original, and must leave it as it came: the original
/// goes on from it.
#[tokio::test(flavor = "multi_thread")]
async fn an_agent_follows_its_forks_to_another_machine() {
    let mut here = Daemon::agent("one").await;
    here.until_turns(1).await;
    let mut there = Daemon::of_another_system().await;
    let original = here.agent;

    here.send_to(&mut there, TransferAction::Fork).await;
    there.say("two").await;
    assert_eq!(there.summary().title, "one (fork)");
    assert_ne!(there.session(), here.session());
    assert_eq!(here.kept("codex"), (1, 0));
    assert_eq!(there.kept("codex"), (1, 1));
    there.reopen(2).await;
    assert_eq!(there.said(), ["> one", "Echo: one", "> two", "Echo: two"]);

    here.fork(here.place("other", None)).await;
    here.say("three").await;
    here.send_to(&mut there, TransferAction::Move).await;
    there.reopen(2).await;
    assert_eq!(
        there.said(),
        ["> one", "Echo: one", "> three", "Echo: three"]
    );
    assert_eq!(there.kept("codex"), (2, 1));

    here.agent = original;
    here.items.clear();
    here.say("four").await;
    here.send_to(&mut there, TransferAction::Move).await;
    there.reopen(2).await;

    assert_eq!(there.said(), ["> one", "Echo: one", "> four", "Echo: four"]);
    assert_eq!(there.kept("codex"), (3, 0));
    assert_eq!(here.kept("codex"), (0, 2));
}

/// Another daemon's word: nothing of a conversation it made up reaches the profile, and the agent
/// goes on where it was.
#[tokio::test(flavor = "multi_thread")]
async fn a_conversation_that_is_not_as_codex_makes_them_is_refused() {
    type Change = fn(&mut Sent);
    const OTHER: &str = "aaaaaaaa-bbbb-7ccc-8ddd-eeeeeeeeeeee";
    let changes: [(Change, &str); 9] = [
        (
            |sent| sent.with_ancestors(&[("../../config.toml", "")]),
            "not allowed",
        ),
        (
            |sent| sent.with_ancestors(&[("subagents/agent-1.jsonl", "")]),
            "not allowed",
        ),
        (
            |sent| {
                let name = format!("rollout-2026-01-02T03-04-05-{OTHER}.jsonl");
                sent.with_ancestors(&[(&name, "{}\n")]);
            },
            "does not come from",
        ),
        (
            |sent| {
                let name = format!(
                    "rollout-2026-01-02T03-04-05-{}.jsonl",
                    sent.conversation.session.as_str()
                );
                sent.with_ancestors(&[(&name, "{}\n")]);
            },
            "twice",
        ),
        (|sent| sent.with_thread("{}\n"), "does not start"),
        (
            |sent| {
                sent.conversation.session = SessionId::new(OTHER.to_uppercase());
            },
            "not a session id",
        ),
        (
            |sent| sent.conversation.session = SessionId::new(OTHER.to_owned()),
            "does not start",
        ),
        (
            |sent| sent.conversation.mode = Some(PermissionMode::Plan),
            "no permission mode",
        ),
        (
            |sent| sent.conversation.harness = HarnessKind::ClaudeCode,
            "another program",
        ),
    ];
    let mut here = Daemon::agent("one").await;
    here.until_turns(1).await;
    let mut there = Daemon::start().await;

    let (transfer, sent) = here.export(TransferAction::Move).await.unwrap();
    for (change, reason) in changes {
        let mut sent = sent.clone();
        change(&mut sent);

        let refused = there.import(&sent, TransferAction::Move).await.unwrap_err();

        assert!(refused.message.contains(reason), "{reason}: {refused:?}");
    }
    here.end_export(transfer, ExportOutcome::Cancelled).await;
    assert_eq!(there.kept("codex"), (0, 0));
    assert!(there.summary.is_none());
    here.say("two").await;
    assert_eq!(here.kept("codex"), (1, 0));
}

/// Codex lists a thread in the folder it began in, which is none of this machine's.
#[tokio::test(flavor = "multi_thread")]
async fn a_closed_agent_that_came_from_another_system_is_listed() {
    let mut here = Daemon::agent("one").await;
    here.until_turns(1).await;
    let mut there = Daemon::of_another_system().await;
    let (_, mut sent) = here.export(TransferAction::Move).await.unwrap();
    let folder = if cfg!(windows) {
        "/srv/shop"
    } else {
        r"C:\srv\shop"
    };
    sent.change_start(|start| start["cwd"] = json!(folder));
    there.import(&sent, TransferAction::Move).await.unwrap();
    there.say("two").await;

    assert!(there.past().await.is_empty(), "no folder of this machine");
    let close = Request::AgentClose(AgentParams { agent: there.agent });
    there.ask(close).await.unwrap();
    let past = there.past().await;

    let [past] = past.as_slice() else {
        panic!("expected one past session: {past:?}");
    };
    assert_eq!(past.id, sent.conversation.session);
    assert_eq!(past.folder.file_name().unwrap(), "work");
}

/// Codex lets a thread write in the folders its file names, and the file is the other machine's
/// word.
#[tokio::test(flavor = "multi_thread")]
async fn a_conversation_from_another_machine_brings_no_folder_to_write_in() {
    let mut here = Daemon::agent("one").await;
    here.until_turns(1).await;
    let mut there = Daemon::start().await;
    let (_, mut sent) = here.export(TransferAction::Move).await.unwrap();
    sent.change_start(|start| {
        start["runtime_workspace_roots"] = json!([start["cwd"], "/home/someone"]);
    });

    there.import(&sent, TransferAction::Move).await.unwrap();
    there.say("two").await;

    assert_eq!(there.writes_in(), json!([there.summary().folder]));
}

/// The user started the thread in a terminal, with `codex --add-dir`.
#[tokio::test(flavor = "multi_thread")]
async fn a_thread_from_a_terminal_writes_in_its_agents_folder_alone() {
    let mut codex = Daemon::start().await;
    codex.write_thread(THREAD, None, 1_700_000_050);
    let work = codex.folder("work");
    let start = json!({"type": "session_meta", "payload": {"id": THREAD, "cwd": work,
        "runtime_workspace_roots": [work, codex.folder("notes")]}});
    let day = codex.folder("codex/sessions/2026/01/02");
    std::fs::create_dir_all(&day).unwrap();
    let file = day.join(format!("rollout-2026-01-02T03-04-05-{THREAD}.jsonl"));
    std::fs::write(file, format!("{start}\n")).unwrap();

    codex.resume(&SessionId::new(THREAD.to_owned())).await;
    codex
        .until("the past shows", |codex| codex.outcomes().len() == 2)
        .await;
    assert_eq!(codex.writes_in(), json!([codex.summary().folder]));

    codex
        .change_folder(codex.place("other", None))
        .await
        .unwrap();

    codex
        .until("the new folder shows", |codex| {
            codex.summary().folder.ends_with("other")
        })
        .await;
    assert_eq!(codex.writes_in(), json!([codex.summary().folder]));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_thread_a_copy_would_cut_does_not_leave() {
    let mut codex = Daemon::agent("one").await;
    codex.until_turns(1).await;
    let file = codex.listed_file("codex", &codex.session());
    let image = json!({"type": "event_msg", "payload": {"image": "@codex-rollout-image:0f0f"}});
    let text = std::fs::read_to_string(&file).unwrap();
    std::fs::write(&file, format!("{text}{image}\n")).unwrap();

    for action in [TransferAction::Move, TransferAction::Fork] {
        let Err(refused) = codex.export(action).await else {
            panic!("the export started");
        };
        assert!(refused.message.contains("images"), "{refused:?}");
    }
    codex.say("two").await;

    assert_eq!(codex.kept("codex"), (1, 0));
}

/// As for Claude Code: there is no conversation yet.
#[tokio::test(flavor = "multi_thread")]
async fn an_agent_without_a_prompt_is_not_forked_or_moved() {
    let mut codex = Daemon::start().await;
    codex.start_agent(codex.start_params(None)).await;
    let to = codex.place("other", None);

    let forked = codex.ask(Request::AgentFork(to.clone())).await.unwrap_err();
    let moved = codex.change_folder(to).await.unwrap_err();
    let sent = codex.export(TransferAction::Move).await.err();

    assert_eq!(forked.code, ErrorCode::InvalidRequest);
    assert_eq!(moved.code, ErrorCode::InvalidRequest);
    assert_eq!(
        sent.map(|error| error.code),
        Some(ErrorCode::InvalidRequest)
    );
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

impl Daemon {
    /// A thread that Codex ran in a terminal, whose second turn a stop ended.
    fn write_thread(&self, id: &str, name: Option<&str>, updated_at: u64) {
        let item = |kind: &str, id: &str, at: u64, more: Value| {
            let item = json!({"type": kind, "id": id, "completedAtMs": at});
            with(item, more)
        };
        let said = |id: &str, text: &str| {
            let content = json!([{"type": "text", "text": text}]);
            item(
                "userMessage",
                id,
                1_700_000_000_500,
                json!({"content": content}),
            )
        };
        let run = json!({"command": "cargo test", "commandActions": [], "status": "completed",
            "cwd": self.folder("work"), "aggregatedOutput": "ok", "exitCode": 0});
        let answer = json!({"text": "The tests pass."});
        let turns = json!([
            {"id": "turn-1", "status": "completed", "startedAt": 1_700_000_000_u64,
                "completedAt": 1_700_000_009_u64, "durationMs": 9_000, "items": [
                    said("item-1", "Run the tests"),
                    item("commandExecution", "item-2", 1_700_000_005_000, run),
                    item("agentMessage", "item-3", 1_700_000_009_000, answer),
                ]},
            {"id": "turn-2", "status": "interrupted", "startedAt": 1_700_000_020_u64,
                "completedAt": 1_700_000_021_u64, "items": [said("item-4", "Fix the cart")]},
        ]);
        self.write_home(
            &format!("{id}.json"),
            &json!({"name": name, "preview": "Run the tests", "updatedAt": updated_at,
                "cwd": self.folder("work"), "turns": turns}),
        );
    }

    async fn past(&mut self) -> Vec<PastSession> {
        let params = SessionsOlderParams {
            profile: ProfileId::new(CODEX_PROFILE),
            after: None,
        };
        let listed = self.ask(Request::SessionsOlder(params)).await;
        let Ok(ResponseBody::Sessions { sessions, .. }) = listed else {
            panic!("expected the sessions: {listed:?}");
        };
        sessions
    }

    async fn resume(&mut self, session: &SessionId) {
        self.resume_in(ProfileId::new(CODEX_PROFILE), session).await;
    }

    async fn resume_in(&mut self, profile: ProfileId, session: &SessionId) {
        let params = SessionResumeParams {
            session: session.clone(),
            profile,
        };
        let started = self.ask(Request::SessionsResume(params)).await;
        let Ok(ResponseBody::AgentStarted { agent }) = started else {
            panic!("expected AgentStarted: {started:?}");
        };
        self.agent = agent;
        self.items.clear();
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_thread_from_a_terminal_lists_and_goes_on_with_its_conversation() {
    let mut codex = Daemon::start().await;
    codex.write_thread("thread-named", Some("The cart"), 1_700_000_050);
    codex.write_thread("thread-unnamed", None, 1_700_000_060);

    let sessions = codex.past().await;
    let shown: Vec<(&str, u64)> = sessions
        .iter()
        .map(|session| (session.title.as_str(), session.last_activity.unix_millis()))
        .collect();
    assert_eq!(
        shown,
        [
            ("Run the tests", 1_700_000_060_000),
            ("The cart", 1_700_000_050_000)
        ]
    );
    assert_eq!(sessions[1].first_prompt.as_deref(), Some("Run the tests"));

    codex.resume(&sessions[1].id).await;
    codex
        .until("the past shows", |codex| codex.outcomes().len() == 2)
        .await;
    let past = ["> Run the tests", "The tests pass.", "> Fix the cart"];
    assert_eq!(codex.said(), past);
    assert_eq!(
        codex.outcomes(),
        [TurnOutcome::Completed, TurnOutcome::Stopped]
    );
    assert_eq!(codex.calls()[0].status, ToolCallStatus::Done);
    codex.prompt("Go on", PromptDelivery::Steer).await;
    codex.until_turns(3).await;

    let whole = [&past[..], &["> Go on", "Echo: Go on"]].concat();
    assert_eq!(codex.said(), whole);
    assert_eq!(codex.summary().title, "The cart");
    assert_eq!(codex.summary().session.as_ref(), Some(&sessions[1].id));
    // Codex has the name already.
    assert!(codex.sent("thread/name/set").is_empty());

    // The daemon's own log has the conversation from now on.
    codex.stop();
    codex.items.clear();
    codex.run().await;
    codex.prompt("Again", PromptDelivery::Steer).await;
    codex.until_turns(1).await;
    assert_eq!(codex.said(), ["> Again", "Echo: Again"]);
    let params = HistoryParams {
        agent: codex.agent,
        before: None,
        limit: 100,
    };
    let Ok(ResponseBody::History(history)) = codex.ask(Request::AgentHistory(params)).await else {
        panic!("expected the history");
    };
    codex.items = history
        .items
        .into_iter()
        .map(|item| (item.id, item))
        .collect();
    let whole = [&whole[..], &["> Again", "Echo: Again"]].concat();
    assert_eq!(codex.said(), whole);
    assert_eq!(codex.sent("thread/turns/list").len(), 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_closed_agent_comes_back_with_its_title_and_its_conversation() {
    let mut codex = Daemon::agent("one").await;
    codex.until_turns(1).await;
    let session = codex.summary().session.clone().unwrap();
    let rename = RenameParams {
        agent: codex.agent,
        title: "The cart".to_owned(),
    };
    codex.ask(Request::AgentRename(rename)).await.unwrap();
    let close = Request::AgentClose(AgentParams { agent: codex.agent });
    codex.ask(close).await.unwrap();

    codex.resume(&session).await;
    codex
        .until("the past shows", |codex| codex.outcomes().len() == 1)
        .await;

    assert_eq!(codex.said(), ["> one", "Echo: one"]);
    assert_eq!(codex.summary().title, "The cart");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_thread_open_in_another_codex_says_so_and_comes_back_later() {
    let mut codex = Daemon::start().await;
    let thread = "thread-from-before";
    codex.write_thread(thread, None, 1_700_000_050);
    codex.write_home("open.json", &json!([thread]));
    let session = SessionId::new(thread.to_owned());

    codex.resume(&session).await;
    codex.until_status(AgentStatus::Exited).await;
    let refused = codex.said();
    codex.write_home("open.json", &json!([]));
    let again = Request::AgentResume(AgentParams { agent: codex.agent });
    codex.ask(again).await.unwrap();
    codex
        .until("the past shows", |codex| codex.outcomes().len() == 2)
        .await;

    assert!(
        refused
            .iter()
            .any(|notice| notice.contains("already has an active writer")),
        "{refused:?}"
    );
    assert_eq!(codex.calls().len(), 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_thread_with_a_turn_too_long_to_read_opens_without_what_came_before_it() {
    let mut codex = Daemon::start().await;
    let turn = |id: &str, item: Value| json!({"id": id, "status": "completed", "items": [item]});
    let prompt = json!({"type": "userMessage", "id": "item-1",
        "content": [{"type": "text", "text": "Fix the cart"}]});
    let long = json!({"type": "agentMessage", "id": "item-2", "textBytes": 65 * 1024 * 1024});
    codex.write_home(
        "thread-long.json",
        &json!({"name": null, "preview": "Fix the cart", "updatedAt": 1_700_000_050,
            "cwd": codex.folder("work"), "turns": [turn("turn-1", long), turn("turn-2", prompt)]}),
    );

    codex
        .resume(&SessionId::new("thread-long".to_owned()))
        .await;
    codex
        .until("the past shows", |codex| codex.outcomes().len() == 1)
        .await;
    codex.prompt("Go on", PromptDelivery::Steer).await;
    codex.until_turns(2).await;

    let said = codex.said();
    assert!(said[0].contains("Older messages"), "{said:?}");
    assert_eq!(said[1..], ["> Fix the cart", "> Go on", "Echo: Go on"]);
}

/// A server as Codex lists it.
fn mcp_server(name: &str, status: &str, more: Value) -> Value {
    let server = json!({"name": name, "runtimeStatus": status, "authStatus": "unsupported",
        "tools": {}, "resources": [], "resourceTemplates": []});
    with(server, more)
}

/// The name and the status of each server.
fn servers(details: &AgentDetails) -> Vec<(&str, McpServerStatus)> {
    let servers = details.mcp_servers.iter();
    servers
        .map(|server| (server.name.as_str(), server.status))
        .collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn the_status_of_the_mcp_servers_shows_without_a_prompt() {
    let mut codex = Daemon::start().await;
    let tools = json!({"list_issues": {"name": "list_issues", "inputSchema": {}}});
    codex.write_home(
        "mcp_servers.json",
        &json!([
            [mcp_server("tracker", "connected", json!({"tools": tools}))],
            [
                mcp_server("wiki", "failed", json!({"toolsError": "no answer"})),
                mcp_server("chat", "authenticationRequired", json!({}))
            ],
        ]),
    );

    codex.start_agent(codex.start_params(None)).await;
    codex
        .until("the servers show", |codex| {
            !codex.details.mcp_servers.is_empty()
        })
        .await;

    assert_eq!(
        servers(&codex.details),
        [
            ("tracker", McpServerStatus::Connected),
            ("wiki", McpServerStatus::Failed),
            ("chat", McpServerStatus::NeedsAuth),
        ]
    );
    let error = codex.details.mcp_servers[1].error.as_deref();
    assert_eq!(error, Some("no answer"));
    let status = Request::AgentMcpStatus(AgentParams { agent: codex.agent });
    let Ok(ResponseBody::McpServers { servers }) = codex.ask(status).await else {
        panic!("expected the servers");
    };
    assert_eq!(servers, codex.details.mcp_servers);

    codex.prompt("tool", PromptDelivery::Steer).await;
    codex.until_status(AgentStatus::NeedsYou).await;
    codex.answer(approve(ApprovalDecision::Allow, None)).await;
    codex
        .until("the call counts", |codex| {
            let tools = &codex.details.mcp_servers[0].tools;
            tools.iter().map(|tool| tool.calls).sum::<u32>() == 1
        })
        .await;
}

/// The app asks as soon as the user opens the list, which can be before Codex has a thread.
#[tokio::test(flavor = "multi_thread")]
async fn a_status_asked_before_the_thread_opens_waits_for_it() {
    let mut codex = Daemon::start().await;
    let page = [mcp_server("tracker", "connected", json!({}))];
    codex.write_home("mcp_servers.json", &json!([page]));
    let opening = codex.folder("codex").join("opening.json");

    for ends in [false, true] {
        codex.write_home("opening.json", &json!("wait"));
        codex.start_agent(codex.start_params(None)).await;
        let (_, connection) = codex.running.as_ref().unwrap();
        let requester = connection.requester().clone();
        let agent = codex.agent;
        let status = Request::AgentMcpStatus(AgentParams { agent });
        let mut asked = pin!(requester.request(status));
        // The daemon answers a request sent after it meanwhile.
        let details = Request::AgentDetails(AgentParams { agent });
        tokio::select! {
            biased;
            early = &mut asked => panic!("answered before the thread opens: {early:?}"),
            details = codex.ask(details) => assert!(details.is_ok(), "{details:?}"),
        }

        if ends {
            codex.write_home("opening.json", &json!("exit"));
        } else {
            std::fs::remove_file(&opening).unwrap();
        }
        let answer = tokio::time::timeout(WAIT, asked).await.unwrap();

        match answer {
            Ok(ResponseBody::McpServers { servers }) if !ends => {
                assert_eq!(servers[0].name, "tracker");
            }
            Err(cockpit_client::RequestError::Failed(error)) if ends => {
                assert_eq!(error.code, ErrorCode::AgentExited);
            }
            other => panic!("{ends}: {other:?}"),
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_server_that_failed_connects_again() {
    let mut codex = Daemon::start().await;
    let failed = || {
        json!([[mcp_server(
            "wiki",
            "failed",
            json!({"toolsError": "no answer"})
        )]])
    };
    let connected = |codex: &Daemon| {
        servers(&codex.details) == [("wiki", McpServerStatus::Connected)]
            && codex.details.mcp_servers[0].error.is_none()
    };
    let has_failed =
        |codex: &Daemon| servers(&codex.details) == [("wiki", McpServerStatus::Failed)];
    codex.write_home("mcp_servers.json", &failed());
    codex.start_agent(codex.start_params(None)).await;
    codex.until("the server failed", has_failed).await;

    let reconnect = Request::AgentMcpReconnect(McpServerParams {
        agent: codex.agent,
        server: "wiki".to_owned(),
    });
    assert_eq!(codex.ask(reconnect).await, Ok(ResponseBody::Done));
    codex.until("the user connects it", connected).await;

    // Codex starts it by itself, such as after a sign-in in a terminal.
    codex.write_home("mcp_servers.json", &failed());
    let status = Request::AgentMcpStatus(AgentParams { agent: codex.agent });
    codex.ask(status).await.unwrap();
    codex.until("the server failed again", has_failed).await;
    codex.prompt("servers", PromptDelivery::Steer).await;
    codex.until("it connects by itself", connected).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn no_mcp_server_of_codex_is_switched_or_signed_in_to() {
    let mut codex = Daemon::agent("hello").await;
    codex.until_turns(1).await;
    let agent = codex.agent;
    let server = "wiki".to_owned();

    let toggled = Request::AgentMcpToggle(McpToggleParams {
        agent,
        server: server.clone(),
        action: McpToggleAction::Disable,
    });
    let signed_in = Request::AgentMcpSignIn(McpServerParams { agent, server });

    assert!(codex.ask(toggled).await.is_err());
    assert!(codex.ask(signed_in).await.is_err());
}

/// A skill as Codex lists it.
fn skill(name: &str) -> Value {
    json!({"name": name, "description": format!("Does {name}"), "scope": "user",
        "path": format!("/skills/{name}/SKILL.md"), "enabled": true})
}

impl Daemon {
    /// The names of the agent's commands and skills.
    async fn commands(&mut self) -> Vec<String> {
        let agent = self.agent;
        let commands = self
            .ask(Request::AgentCommands(AgentParams { agent }))
            .await;
        let Ok(ResponseBody::Commands { commands }) = commands else {
            panic!("expected the commands: {commands:?}");
        };
        commands.into_iter().map(|command| command.name).collect()
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_prompt_that_names_a_skill_has_codex_load_it() {
    let mut codex = Daemon::start().await;
    codex.write_home("skills.json", &json!([skill("review"), skill("tidy")]));

    codex
        .start_agent(codex.start_params(Some("/review the cart")))
        .await;
    codex.until_turns(1).await;

    assert_eq!(
        codex.commands().await,
        ["compact", "clear", "review", "tidy"]
    );
    let turns = codex.sent("turn/start");
    let input = turns[0].get("input").unwrap();
    assert_eq!(
        *input,
        json!([
            {"type": "text", "text": "/review the cart"},
            {"type": "skill", "name": "review", "path": "/skills/review/SKILL.md"},
        ])
    );
    assert_eq!(
        codex.said(),
        ["> /review the cart", "Echo: /review the cart"]
    );
    let asked = &codex.sent("skills/list")[0];
    assert_eq!(asked["cwds"], json!([codex.summary().folder]));
}

#[tokio::test(flavor = "multi_thread")]
async fn new_skills_show_when_codex_says_so_and_when_the_user_asks() {
    let mut codex = Daemon::agent("one").await;
    codex.until_turns(1).await;
    let at_first = codex.commands().await;

    codex.write_home("skills.json", &json!([skill("review")]));
    codex.prompt("skills", PromptDelivery::Steer).await;
    codex.until_turns(2).await;
    // The list may come after the turn's end.
    let mut told = codex.commands().await;
    while told == at_first {
        tokio::time::sleep(Duration::from_millis(20)).await;
        told = codex.commands().await;
    }
    codex.write_home("skills.json", &json!([skill("tidy")]));
    let reload = Request::AgentReloadSkills(AgentParams { agent: codex.agent });
    let reloaded = codex.ask(reload).await;

    assert_eq!(at_first, ["compact", "clear"]);
    assert_eq!(told, ["compact", "clear", "review"]);
    let changes = CommandChanges {
        added: vec!["tidy".to_owned()],
        removed: vec!["review".to_owned()],
    };
    assert_eq!(
        reloaded,
        Ok(ResponseBody::SkillsReloaded { skills: 1, changes })
    );
    assert_eq!(codex.commands().await, ["compact", "clear", "tidy"]);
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
        model_server: None,
        model_server_login: ModelServerLogin::Placeholder,
    });

    let Ok(ResponseBody::Profile(added)) = codex.ask(add).await else {
        panic!("expected the profile");
    };

    assert_eq!(added.profile.harness, HarnessKind::Codex);
    assert_eq!(added.sign_in, SignIn::NotSignedIn);
    assert!(folder.is_dir());
}
