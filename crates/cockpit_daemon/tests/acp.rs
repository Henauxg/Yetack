//! Agents of the Agent Client Protocol in a daemon, against the fake one, on Windows as on Unix.

#![allow(
    clippy::panic,
    clippy::expect_used,
    clippy::unwrap_used,
    clippy::indexing_slicing,
    reason = "test code: a failure is a failed test"
)]

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::time::Duration;

use cockpit_client::{Connection, InAppLink, RequestError, Transport};
use cockpit_daemon::{ClaudeConfigSource, DaemonConfig, InAppDaemon};
use cockpit_protocol::{
    AcpProgram, AgentDetails, AgentId, AgentOptionCategory, AgentOptionId, AgentOptionValue,
    AgentParams, AgentStatus, AgentSummary, Answer, AnswerParams, AnswerState, Approval,
    ApprovalAnswer, ApprovalDecision, Base64, Catchup, CredentialSource, Decline, Effort,
    ErrorBody, ErrorCode, Event, ExportStartParams, ForkSupport, HarnessKind, HarnessVersion,
    HistoryParams, Image, ImageMediaType, ItemBody, ItemId, MemoryCopy, ModelServerLogin,
    PastSession, PendingId, PermissionMode, PlaceParams, ProfileAddParams, ProfileChangeParams,
    ProfileId, Prompt, PromptDelivery, PromptParams, Question, QuestionAnswer, QueuedPromptParams,
    RenameParams, Request, ResponseBody, SessionCursor, SessionId, SessionResumeParams,
    SessionsOlderParams, SetEffortParams, SetModeParams, SetModelParams, SetOptionParams, SignIn,
    StartParams, StopTaskParams, SubagentStatus, TaskStatus, ToolCall, ToolCallStatus,
    TranscriptItem, TransferAction, TurnEnd, TurnOutcome, WaitingState,
};
use serde_json::json;
use tempfile::TempDir;

const WAIT: Duration = Duration::from_secs(20);
/// The id of the ACP profile in the daemon's settings.
const PROFILE: u32 = 1;

/// A daemon in the app with an ACP profile, and the agent a test follows.
struct Daemon {
    temp: TempDir,
    /// `None` while it is stopped.
    running: Option<(InAppDaemon, Connection)>,
    agent: AgentId,
    summary: Option<AgentSummary>,
    details: AgentDetails,
    items: BTreeMap<ItemId, TranscriptItem>,
}

impl Daemon {
    /// With a profile that runs the fake agent with `args` after `acp`.
    async fn start(args: &str) -> Self {
        let temp = tempfile::tempdir().unwrap();
        for folder in ["state", "work", "claude"] {
            std::fs::create_dir(temp.path().join(folder)).unwrap();
        }
        let settings = json!({"accounts": {"next_account": 2, "added": [{
            "id": PROFILE, "name": "Local", "folder": temp.path().join("home"),
            "credentials": "sign_in", "harness": "acp", "program": program(args),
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
            codex_program: self.folder("no-codex"),
            claude_config_dir: self.folder("claude"),
            claude_config_source: ClaudeConfigSource::Home,
        };
        let (link, connections) = InAppLink::new();
        let daemon = InAppDaemon::start(config, connections).await.unwrap();
        let transport = Transport::InApp(link);
        let connect = Connection::connect(&transport, None);
        let (connection, welcome) = tokio::time::timeout(WAIT, connect).await.unwrap().unwrap();
        if let Catchup::Snapshot(snapshot) = welcome.catchup {
            let mut agents = snapshot.agents.into_iter();
            self.summary = agents.find(|summary| summary.id == self.agent);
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

    async fn request(&self, request: Request) -> Result<ResponseBody, RequestError> {
        let (_, connection) = self.running.as_ref().expect("the daemon runs");
        tokio::time::timeout(WAIT, connection.request(request))
            .await
            .expect("an answer in time")
    }

    async fn ask(&mut self, request: Request) -> Result<ResponseBody, ErrorBody> {
        match self.request(request).await {
            Ok(body) => Ok(body),
            Err(RequestError::Failed(error)) => Err(error),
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
            profile: ProfileId::new(PROFILE),
        }
    }

    /// Starts an agent with a first prompt.
    async fn agent(prompt: &str) -> Self {
        let mut daemon = Self::start("").await;
        daemon.start_agent(daemon.start_params(Some(prompt))).await;
        daemon
    }

    async fn start_agent(&mut self, params: StartParams) {
        let Ok(ResponseBody::AgentStarted { agent }) = self.ask(Request::AgentStart(params)).await
        else {
            panic!("expected AgentStarted");
        };
        self.agent = agent;
    }

    async fn send(&mut self, prompt: Prompt) -> Result<ResponseBody, ErrorBody> {
        let params = PromptParams {
            agent: self.agent,
            prompt,
            delivery: PromptDelivery::Steer,
        };
        self.ask(Request::AgentPrompt(params)).await
    }

    async fn prompt(&mut self, prompt: &str) {
        self.send(text(prompt)).await.unwrap();
    }

    async fn answer(
        &mut self,
        decision: ApprovalDecision,
        message: Option<&str>,
    ) -> Result<ResponseBody, ErrorBody> {
        self.answer_with(ApprovalAnswer {
            decision,
            message: message.map(str::to_owned),
            always: None,
        })
        .await
    }

    async fn answer_with(&mut self, answer: ApprovalAnswer) -> Result<ResponseBody, ErrorBody> {
        let params = AnswerParams {
            agent: self.agent,
            pending: self.approval().pending.clone(),
            answer: Answer::Approval(answer),
        };
        self.ask(Request::AgentAnswer(params)).await
    }

    /// Answers the last question.
    async fn fill_in(&mut self, answers: Vec<QuestionAnswer>) -> Result<ResponseBody, ErrorBody> {
        let params = AnswerParams {
            agent: self.agent,
            pending: self.question().pending.clone(),
            answer: Answer::Question { answers },
        };
        self.ask(Request::AgentAnswer(params)).await
    }

    async fn interrupt(&mut self) {
        let agent = self.agent;
        self.ask(Request::AgentInterrupt(AgentParams { agent }))
            .await
            .unwrap();
    }

    async fn choose(
        &mut self,
        option: &str,
        value: AgentOptionValue,
    ) -> Result<ResponseBody, ErrorBody> {
        let params = SetOptionParams {
            agent: self.agent,
            option: AgentOptionId::new(option.to_owned()),
            value,
        };
        self.ask(Request::AgentSetOption(params)).await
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
                Event::DetailsChanged { agent, details } if agent == self.agent => {
                    self.details = details;
                }
                Event::DetailsUpdated { agent, changes } if agent == self.agent => {
                    for change in changes {
                        self.details.apply(change);
                    }
                }
                _ => {}
            }
        }
    }

    async fn until_option(&mut self, option: &str, value: &AgentOptionValue) {
        self.until(&format!("{option} is {value:?}"), |daemon| {
            daemon.option(option).as_ref() == Some(value)
        })
        .await;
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
            daemon.turns().len() == turns && daemon.status() != Some(AgentStatus::Working)
        })
        .await;
    }

    /// The first page of the profile's past sessions, or the one after a session, and how many
    /// there are.
    async fn past(
        &mut self,
        after: Option<&PastSession>,
    ) -> Result<(Vec<PastSession>, u32), ErrorBody> {
        let params = SessionsOlderParams {
            profile: ProfileId::new(PROFILE),
            after: after.map(|session| SessionCursor {
                last_activity: session.last_activity,
                id: session.id.clone(),
            }),
        };
        match self.ask(Request::SessionsOlder(params)).await? {
            ResponseBody::Sessions {
                sessions,
                totals: Some(totals),
            } => Ok((sessions, totals[0].sessions)),
            other => panic!("expected the sessions: {other:?}"),
        }
    }

    async fn resume(&mut self, session: &SessionId) -> Result<(), ErrorBody> {
        let params = SessionResumeParams {
            session: session.clone(),
            profile: ProfileId::new(PROFILE),
        };
        let started = self.ask(Request::SessionsResume(params)).await?;
        let ResponseBody::AgentStarted { agent } = started else {
            panic!("expected AgentStarted: {started:?}");
        };
        self.agent = agent;
        self.items.clear();
        Ok(())
    }

    /// Forks the agent into `folder` of the test's own, and follows the fork.
    async fn fork(&mut self, folder: &str, profile: u32) -> Result<(), ErrorBody> {
        let params = self.place(folder, profile);
        let started = self.ask(Request::AgentFork(params)).await?;
        let ResponseBody::AgentStarted { agent } = started else {
            panic!("expected AgentStarted: {started:?}");
        };
        self.agent = agent;
        self.summary = None;
        self.items.clear();
        Ok(())
    }

    fn place(&self, folder: &str, profile: u32) -> PlaceParams {
        PlaceParams {
            agent: self.agent,
            folder: self.folder(folder),
            profile: Some(ProfileId::new(profile)),
            memory: MemoryCopy::Leave,
        }
    }

    async fn history(&self) -> Result<ResponseBody, RequestError> {
        let params = HistoryParams {
            agent: self.agent,
            before: None,
            limit: 100,
        };
        self.request(Request::AgentHistory(params)).await
    }

    /// The history, asked before `then` runs. The hub takes the requests of a connection in their
    /// order, so it holds this one once it answered the next.
    async fn history_held_until(&self, then: impl FnOnce()) -> Result<ResponseBody, RequestError> {
        let agent = self.agent;
        let (history, ()) = tokio::join!(self.history(), async {
            let next = Request::AgentDetails(AgentParams { agent });
            self.request(next).await.unwrap();
            then();
        });
        history
    }

    /// Takes a page of the history for the agent's items.
    fn take_history(&mut self, answered: Result<ResponseBody, RequestError>) {
        let Ok(ResponseBody::History(page)) = answered else {
            panic!("expected the history: {answered:?}");
        };
        self.items = page.items.into_iter().map(|item| (item.id, item)).collect();
    }

    async fn close(&mut self) {
        let agent = self.agent;
        self.ask(Request::AgentClose(AgentParams { agent }))
            .await
            .unwrap();
    }

    fn status(&self) -> Option<AgentStatus> {
        self.summary.as_ref().map(|summary| summary.status)
    }

    fn summary(&self) -> &AgentSummary {
        self.summary.as_ref().expect("the agent is listed")
    }

    fn turns(&self) -> Vec<&TurnEnd> {
        self.items
            .values()
            .filter_map(|item| match &item.body {
                ItemBody::TurnEnd(end) => Some(end),
                _ => None,
            })
            .collect()
    }

    fn outcomes(&self) -> Vec<TurnOutcome> {
        self.turns().iter().map(|end| end.outcome).collect()
    }

    /// What was said, in order: the user's messages after `> `, thoughts after `~ `, calls after
    /// `$ ` and notices after `! `.
    fn said(&self) -> Vec<String> {
        self.items
            .values()
            .filter_map(|item| match &item.body {
                ItemBody::UserMessage(message) => Some(format!("> {}", message.text)),
                ItemBody::AssistantText { markdown, .. } => Some(markdown.clone()),
                ItemBody::Thinking { text } => Some(format!("~ {text}")),
                ItemBody::ToolCall(call) => Some(format!("$ {}", call.summary)),
                ItemBody::Notice { text, .. } => Some(format!("! {text}")),
                _ => None,
            })
            .collect()
    }

    fn calls(&self) -> Vec<&ToolCall> {
        self.items
            .values()
            .filter_map(|item| match &item.body {
                ItemBody::ToolCall(call) => Some(call),
                _ => None,
            })
            .collect()
    }

    /// The newest approval.
    fn approval(&self) -> &Approval {
        let mut items = self.items.values().rev();
        items
            .find_map(|item| match &item.body {
                ItemBody::Approval(approval) => Some(approval),
                _ => None,
            })
            .expect("an approval")
    }

    /// The newest question.
    fn question(&self) -> &Question {
        let mut items = self.items.values().rev();
        items
            .find_map(|item| match &item.body {
                ItemBody::Question(question) => Some(question),
                _ => None,
            })
            .expect("a question")
    }

    fn option(&self, id: &str) -> Option<AgentOptionValue> {
        let mut options = self.details.options.iter();
        let option = options.find(|option| option.id.as_str() == id)?;
        Some(option.current.clone())
    }

    /// How often the daemon sent `method`, from the raw log.
    fn sent(&self, method: &str) -> usize {
        let log = self.folder(&format!("state/raw/{}.jsonl", self.agent.get()));
        let log = std::fs::read_to_string(&log).unwrap_or_default();
        log.lines()
            .filter(|line| {
                line.contains(&format!("\"{method}\""))
                    || line.contains(&format!("\\\"{method}\\\""))
            })
            .count()
    }
}

impl Drop for Daemon {
    fn drop(&mut self) {
        self.stop();
    }
}

fn program(args: &str) -> AcpProgram {
    let fake = env!("CARGO_BIN_EXE_fake-acp");
    serde_json::from_value(json!({
        "command": format!("'{fake}' acp {args}"),
        "folder_variables": ["FAKE_ACP_HOME"],
    }))
    .unwrap()
}

fn choice(value: &str) -> AgentOptionValue {
    AgentOptionValue::Choice(value.to_owned())
}

fn text(text: &str) -> Prompt {
    Prompt {
        text: text.to_owned(),
        images: Vec::new(),
    }
}

fn with_image(words: &str) -> Prompt {
    Prompt {
        images: vec![Image {
            media_type: ImageMediaType::Png,
            data: Base64::new("iVBORw0KGgo=".to_owned()),
        }],
        ..text(words)
    }
}

#[tokio::test]
async fn an_agent_answers_a_prompt() {
    let mut daemon = Daemon::agent("Hello").await;
    daemon.until_turns(1).await;

    let summary = daemon.summary();
    assert_eq!(summary.harness, HarnessKind::Acp);
    assert_eq!(summary.status, AgentStatus::Idle);
    assert_eq!(summary.model.as_deref(), Some("fake-model"));
    assert_eq!(summary.mode, PermissionMode::Default);
    assert_eq!(
        summary.harness_version,
        Some(HarnessVersion::new("9.9.9".to_owned()))
    );
    assert!(summary.session.is_some());
    assert_eq!(daemon.outcomes(), [TurnOutcome::Completed]);
    assert_eq!(daemon.said(), ["> Hello", "Echo: Hello"]);
    let agent = daemon.agent;
    let commands = daemon
        .ask(Request::AgentCommands(AgentParams { agent }))
        .await;
    let Ok(ResponseBody::Commands { commands }) = commands else {
        panic!("expected the commands: {commands:?}");
    };
    assert_eq!(commands[0].name, "compact");
    // The daemon makes the folder the program keeps its sessions in.
    assert_eq!(std::fs::read_dir(daemon.folder("home")).unwrap().count(), 1);
}

#[tokio::test]
async fn pieces_show_as_whole_messages_and_a_change_shows_each_file() {
    let mut daemon = Daemon::agent("pieces").await;
    daemon.until_turns(1).await;
    assert_eq!(
        daemon.said(),
        [
            "> pieces",
            "~ The tax comes twice.",
            "Let me test.",
            "$ cargo test",
            "All pass.",
            "Done."
        ]
    );
    let test = daemon.calls()[0];
    assert_eq!(test.status, ToolCallStatus::Done);
    assert_eq!(test.output.as_deref(), Some("12 passed"));

    daemon.prompt("change notes.md").await;
    daemon.until_turns(2).await;

    let calls = daemon.calls();
    let summaries: Vec<&str> = calls.iter().map(|call| call.summary.as_str()).collect();
    assert_eq!(summaries, ["cargo test", "notes.md", "other.md"]);
    assert_eq!(calls[1].edit.as_ref().unwrap().new_text, "new\nmore\n");
    // Details that follow others closely wait a moment.
    daemon
        .until("two files changed", |daemon| {
            daemon.details.changed_files.len() == 2
        })
        .await;
}

#[tokio::test]
async fn a_plan_and_what_the_session_used_show() {
    let mut daemon = Daemon::agent("plan").await;
    daemon.until_turns(1).await;
    daemon
        .until("the plan shows", |daemon| !daemon.details.tasks.is_empty())
        .await;
    let statuses: Vec<TaskStatus> = daemon
        .details
        .tasks
        .iter()
        .map(|task| task.status)
        .collect();
    assert_eq!(statuses, [TaskStatus::Completed, TaskStatus::InProgress]);

    daemon.prompt("tokens").await;
    daemon.until_turns(2).await;

    assert_eq!(daemon.summary().context_percent, Some(25));
    let turns = daemon.turns();
    assert!((turns[1].cost.get() - 0.25).abs() < 1e-9);
    assert_eq!(
        (turns[1].usage.input, turns[1].usage.cache_read),
        (1000, 3000)
    );
    assert!((daemon.summary().cost.get() - 0.25).abs() < 1e-9);
}

#[tokio::test]
async fn a_subagent_shows_its_work_after_the_turn() {
    let mut daemon = Daemon::agent("subagent Check the rates").await;
    daemon
        .until("the subagent is done", |daemon| {
            let subagents = daemon.details.subagents.iter();
            subagents
                .map(|subagent| subagent.status)
                .eq([SubagentStatus::Done])
        })
        .await;
    daemon.until_turns(1).await;

    let subagent = &daemon.details.subagents[0];
    assert_eq!(subagent.description, "Check the rates");
    assert_eq!(subagent.tool_calls, 1);
    let under: Vec<&TranscriptItem> = daemon
        .items
        .values()
        .filter(|item| item.parent == Some(subagent.item))
        .collect();
    assert!(
        matches!(
            under.as_slice(),
            [
                TranscriptItem { body: ItemBody::ToolCall(call), .. },
                TranscriptItem { body: ItemBody::AssistantText { markdown, .. }, .. },
            ] if call.summary == "cargo test" && markdown == "Subagent done."
        ),
        "{under:?}"
    );
    assert_eq!(daemon.outcomes(), [TurnOutcome::Completed]);
}

/// Its own turn has ended: the agent's Stop is the subagent's, and so is the one in the agent map.
#[tokio::test]
async fn a_subagent_that_waits_between_two_turns_stops() {
    for from_the_map in [false, true] {
        let mut daemon = Daemon::agent("delegate Check the rates").await;
        daemon.until_turns(1).await;
        daemon
            .until("the subagent asks", |daemon| {
                let subagents = daemon.details.subagents.iter();
                subagents
                    .map(|subagent| subagent.status)
                    .eq([SubagentStatus::NeedsYou])
            })
            .await;

        if from_the_map {
            let task = daemon.details.subagents[0].task.clone().unwrap();
            let agent = daemon.agent;
            let stop = Request::AgentStopTask(StopTaskParams { agent, task });
            daemon.ask(stop).await.unwrap();
        } else {
            daemon.interrupt().await;
        }
        daemon
            .until("the subagent stopped", |daemon| {
                daemon.details.subagents[0].status == SubagentStatus::Stopped
                    && daemon.status() == Some(AgentStatus::Idle)
            })
            .await;

        assert_eq!(daemon.approval().answer, AnswerState::Cancelled);
        assert_eq!(daemon.sent("session/cancel"), 0, "the agent works on");
        daemon.prompt("Go on").await;
        daemon.until_turns(2).await;
        assert_eq!(daemon.said().last().unwrap(), "Echo: Go on");
    }
}

#[tokio::test]
async fn an_approval_takes_the_users_answer() {
    let mut daemon = Daemon::agent("approve").await;
    daemon.until_status(AgentStatus::NeedsYou).await;
    let approval = daemon.approval();
    assert_eq!(
        (approval.tool.as_str(), approval.summary.as_str()),
        ("Shell", "cargo test")
    );
    assert!(approval.tool_call.is_some());

    daemon.answer(ApprovalDecision::Allow, None).await.unwrap();
    daemon.until_turns(1).await;
    assert_eq!(daemon.said().last().unwrap(), "Picked: once");
    assert_eq!(daemon.calls()[0].status, ToolCallStatus::Done);

    daemon.prompt("approve").await;
    daemon.until_status(AgentStatus::NeedsYou).await;
    daemon
        .answer(ApprovalDecision::Deny, Some("Use nextest"))
        .await
        .unwrap();
    // The message goes as a prompt of its own once the turn ended.
    daemon.until_turns(3).await;

    let said = daemon.said();
    assert_eq!(
        &said[said.len() - 3..],
        ["Picked: no", "> Use nextest", "Echo: Use nextest"]
    );
    assert_eq!(daemon.calls()[1].status, ToolCallStatus::Failed);
}

#[tokio::test]
async fn an_always_goes_to_the_program_as_its_own_answer() {
    let mut daemon = Daemon::agent("approve").await;
    daemon.until_status(AgentStatus::NeedsYou).await;
    let offered = daemon.approval().always.clone();
    let always = offered.first().map(|choice| choice.id.clone());

    let answer = ApprovalAnswer {
        decision: ApprovalDecision::Allow,
        message: None,
        always,
    };
    daemon.answer_with(answer).await.unwrap();
    daemon.until_turns(1).await;

    let names: Vec<&str> = offered.iter().map(|choice| choice.name.as_str()).collect();
    assert_eq!(names, ["Always allow"]);
    assert_eq!(daemon.said().last().unwrap(), "Picked: always");
}

#[tokio::test]
async fn a_programs_questions_take_the_users_answers() {
    let mut daemon = Daemon::agent("question").await;
    daemon.until_status(AgentStatus::NeedsYou).await;
    let question = daemon.question().clone();
    let headers = question.questions.iter().map(|asked| asked.header.as_str());
    assert_eq!(headers.collect::<Vec<&str>>(), ["Store", "Hours"]);
    let typed = |text: &str| QuestionAnswer {
        selected: Vec::new(),
        other: Some(text.to_owned()),
    };
    let sqlite = QuestionAnswer {
        selected: vec!["SQLite".to_owned()],
        other: None,
    };

    let refused = daemon.fill_in(vec![sqlite.clone(), typed("soon")]).await;
    assert_eq!(refused.unwrap_err().code, ErrorCode::InvalidRequest);
    daemon.fill_in(vec![sqlite, typed("3")]).await.unwrap();
    daemon.until_turns(1).await;
    assert_eq!(
        daemon.said().last().unwrap(),
        r#"Got: accept {"q0":"sqlite","q1":3}"#
    );

    daemon.prompt("question").await;
    daemon.until_status(AgentStatus::NeedsYou).await;
    daemon
        .fill_in(vec![typed("A tape"), typed("3")])
        .await
        .unwrap();
    daemon.until_turns(2).await;
    assert_eq!(
        daemon.said().last().unwrap(),
        r#"Got: accept {"q0_custom":"A tape","q1":3}"#
    );
}

#[tokio::test]
async fn a_programs_questions_can_be_left_empty_or_declined() {
    let mut daemon = Daemon::agent("question").await;
    daemon.until_status(AgentStatus::NeedsYou).await;
    let empty = QuestionAnswer {
        selected: Vec::new(),
        other: None,
    };
    daemon.fill_in(vec![empty.clone(), empty]).await.unwrap();
    daemon.until_turns(1).await;
    assert_eq!(daemon.said().last().unwrap(), "Got: accept {}");

    daemon.prompt("question").await;
    daemon.until_status(AgentStatus::NeedsYou).await;
    let params = AnswerParams {
        agent: daemon.agent,
        pending: daemon.question().pending.clone(),
        answer: Answer::Decline,
    };
    daemon
        .ask(Request::AgentAnswer(params.clone()))
        .await
        .unwrap();
    daemon.until_turns(2).await;
    let again = daemon.ask(Request::AgentAnswer(params)).await;
    let typed = QuestionAnswer {
        selected: Vec::new(),
        other: Some("3".to_owned()),
    };
    let changed = daemon.fill_in(vec![typed.clone(), typed]).await;

    assert!(daemon.said().last().unwrap().starts_with("Got: decline"));
    assert_eq!(daemon.question().decline, Decline::Declined);
    assert_eq!(daemon.question().answer, AnswerState::Cancelled);
    assert!(again.is_ok(), "the same answer again: {again:?}");
    assert_eq!(changed.unwrap_err().code, ErrorCode::InvalidRequest);
}

#[tokio::test]
async fn a_stop_ends_a_programs_question() {
    let mut daemon = Daemon::agent("question").await;
    daemon.until_status(AgentStatus::NeedsYou).await;

    daemon.interrupt().await;
    daemon.until_status(AgentStatus::Idle).await;

    assert_eq!(daemon.question().answer, AnswerState::Cancelled);
    assert_eq!(daemon.turns().len(), 1);
}

/// "Allow" must not become an "always" the user did not choose.
#[tokio::test]
async fn a_request_that_offers_only_an_always_can_be_denied_alone() {
    let mut daemon = Daemon::agent("always").await;
    daemon.until_status(AgentStatus::NeedsYou).await;

    let allowed = daemon.answer(ApprovalDecision::Allow, None).await;
    daemon.answer(ApprovalDecision::Deny, None).await.unwrap();
    daemon.until_turns(1).await;

    assert_eq!(allowed.unwrap_err().code, ErrorCode::InvalidRequest);
    assert!(daemon.approval().reason.is_some());
    assert_eq!(daemon.said().last().unwrap(), "Picked: none");
}

/// Work an agent leaves running can ask after its turn. No turn ends once the user answered, which
/// would send what waited.
#[tokio::test]
async fn an_answer_between_two_turns_lets_the_next_prompt_go() {
    let mut daemon = Daemon::agent("later").await;
    daemon.until_turns(1).await;
    assert_eq!(daemon.status(), Some(AgentStatus::NeedsYou));
    daemon.prompt("Then this").await;
    daemon.answer(ApprovalDecision::Allow, None).await.unwrap();
    daemon.until_turns(2).await;
    assert_eq!(daemon.said().last().unwrap(), "Echo: Then this");

    daemon.prompt("later").await;
    daemon.until_turns(3).await;
    daemon
        .answer(ApprovalDecision::Deny, Some("Use nextest"))
        .await
        .unwrap();
    daemon.until_turns(4).await;

    let said = daemon.said();
    assert_eq!(
        &said[said.len() - 2..],
        ["> Use nextest", "Echo: Use nextest"]
    );
}

/// No answer tells that the agent stopped. The prompt that waited for the user goes then.
#[tokio::test]
async fn a_stop_between_two_turns_ends_the_question_and_lets_the_next_prompt_go() {
    let mut daemon = Daemon::agent("later").await;
    daemon.until_turns(1).await;
    assert_eq!(daemon.status(), Some(AgentStatus::NeedsYou));
    daemon.prompt("Then this").await;

    daemon.interrupt().await;
    daemon.until_turns(2).await;

    assert_eq!(daemon.approval().answer, AnswerState::Cancelled);
    assert_eq!(daemon.said().last().unwrap(), "Echo: Then this");
    assert_eq!(daemon.summary().activity, None);
    assert_eq!(daemon.sent("session/cancel"), 1);
    assert_eq!(
        daemon.outcomes(),
        [TurnOutcome::Completed, TurnOutcome::Completed]
    );
}

#[tokio::test]
async fn an_agent_can_take_its_question_back() {
    let mut daemon = Daemon::agent("withdraw").await;
    daemon.until_turns(1).await;

    assert_eq!(daemon.approval().answer, AnswerState::Cancelled);
    assert_eq!(daemon.status(), Some(AgentStatus::Idle));
}

#[tokio::test]
async fn a_stop_ends_the_turn_and_what_runs_in_it() {
    let mut daemon = Daemon::agent("slow").await;
    daemon
        .until("a command runs", |daemon| !daemon.calls().is_empty())
        .await;
    daemon.interrupt().await;
    daemon.until_turns(1).await;
    assert_eq!(daemon.calls()[0].status, ToolCallStatus::Failed);

    // One that tells its own abort as an error stopped too.
    daemon.prompt("stubborn").await;
    daemon
        .until("a command runs", |daemon| daemon.calls().len() == 2)
        .await;
    daemon.interrupt().await;
    daemon.until_turns(2).await;
    daemon.prompt("approve").await;
    daemon.until_status(AgentStatus::NeedsYou).await;
    daemon.interrupt().await;
    daemon.until_turns(3).await;

    assert_eq!(daemon.outcomes(), [TurnOutcome::Stopped; 3]);
    assert_eq!(daemon.approval().answer, AnswerState::Cancelled);
}

/// No ACP agent takes a prompt during its turn, so none can be sent for its next step.
#[tokio::test]
async fn a_prompt_during_a_turn_waits_for_its_end() {
    let mut daemon = Daemon::agent("slow").await;
    daemon
        .until("a command runs", |daemon| !daemon.calls().is_empty())
        .await;
    daemon.prompt("Then this").await;
    daemon
        .until("it waits", |daemon| {
            !daemon.details.waiting_prompts.is_empty()
        })
        .await;
    let waiting = daemon.details.waiting_prompts[0].clone();
    let now = QueuedPromptParams {
        agent: daemon.agent,
        prompt: waiting.id,
    };
    let steered = daemon.ask(Request::AgentSendQueued(now)).await;

    daemon.interrupt().await;
    daemon.until_turns(2).await;

    assert_eq!(waiting.state, WaitingState::Queued);
    assert_eq!(steered.unwrap_err().code, ErrorCode::InvalidRequest);
    assert_eq!(
        daemon.outcomes(),
        [TurnOutcome::Stopped, TurnOutcome::Completed]
    );
    assert_eq!(daemon.said().last().unwrap(), "Echo: Then this");
    assert!(daemon.details.waiting_prompts.is_empty());
}

#[tokio::test]
async fn an_agent_does_not_leave_for_another_machine() {
    let mut acp = Daemon::agent("one").await;
    acp.until_turns(1).await;
    let params = ExportStartParams {
        agent: acp.agent,
        action: TransferAction::Move,
        memory: MemoryCopy::Leave,
    };

    let refused = acp.ask(Request::AgentExportStart(params)).await;
    acp.prompt("two").await;
    acp.until_turns(2).await;

    assert_eq!(refused.unwrap_err().code, ErrorCode::Unsupported);
}

#[tokio::test]
async fn an_agent_goes_on_after_the_daemon_restarts() {
    for args in ["", "--old"] {
        let mut daemon = Daemon::start(args).await;
        daemon.start_agent(daemon.start_params(Some("Hello"))).await;
        daemon.until_turns(1).await;
        let session = daemon.summary().session.clone();

        daemon.stop();
        daemon.run().await;
        daemon.until_status(AgentStatus::Idle).await;
        daemon.prompt("Again").await;
        daemon.until_turns(2).await;

        assert_eq!(daemon.summary().session, session, "{args}");
        assert!(session.is_some());
        // The items since the restart: nothing of the old conversation came back.
        let since: Vec<String> = daemon.said().into_iter().rev().take(2).rev().collect();
        assert_eq!(since, ["> Again", "Echo: Again"], "{args}");
        assert!(!daemon.said().iter().any(|said| said.contains("An old")));
    }
}

#[tokio::test]
async fn a_clear_starts_a_new_conversation_with_the_same_settings() {
    let mut daemon = Daemon::agent("one").await;
    daemon.until_turns(1).await;
    let dry = AgentOptionValue::Choice("dry".to_owned());
    daemon.choose("tone", dry.clone()).await.unwrap();
    daemon.until_option("tone", &dry).await;
    let before = daemon.summary().session.clone();
    assert!(before.is_some());

    daemon.prompt("/clear").await;
    daemon
        .until("cleared", |daemon| daemon.summary().session.is_none())
        .await;
    daemon.until_status(AgentStatus::Idle).await;
    daemon.prompt("options").await;
    daemon.until_turns(2).await;

    let after = daemon.summary().session.clone();
    assert!(after.is_some() && after != before);
    let said = daemon.said().last().unwrap().clone();
    assert!(said.contains("dry"), "{said}");
    daemon.until_option("tone", &dry).await;
}

#[tokio::test]
async fn a_title_given_to_a_stopped_agent_reaches_its_program() {
    let mut daemon = Daemon::agent("Hello").await;
    daemon.until_turns(1).await;
    let agent = daemon.agent;
    let stop = Request::AgentStop(AgentParams { agent });
    daemon.ask(stop).await.unwrap();
    daemon.until_status(AgentStatus::Exited).await;
    let title = "The cart's tax".to_owned();
    let rename = Request::AgentRename(RenameParams { agent, title });
    daemon.ask(rename).await.unwrap();
    assert_eq!(daemon.sent("session/set_title"), 0);

    let resume = Request::AgentResume(AgentParams { agent });
    daemon.ask(resume).await.unwrap();
    daemon.until_status(AgentStatus::Idle).await;
    daemon.prompt("Again").await;
    daemon.until_turns(2).await;

    assert_eq!(daemon.sent("session/set_title"), 1);
}

#[tokio::test]
async fn an_agent_that_keeps_no_session_says_so_when_it_starts_again() {
    let mut daemon = Daemon::start("--bare").await;
    daemon.start_agent(daemon.start_params(Some("Hello"))).await;
    daemon.until_turns(1).await;
    let agent = daemon.agent;
    daemon
        .ask(Request::AgentStop(AgentParams { agent }))
        .await
        .unwrap();
    daemon.until_status(AgentStatus::Exited).await;

    daemon
        .ask(Request::AgentResume(AgentParams { agent }))
        .await
        .unwrap();
    daemon
        .until("it says why", |daemon| {
            daemon
                .said()
                .iter()
                .any(|said| said.contains("Start a new agent"))
                && daemon.status() == Some(AgentStatus::Exited)
        })
        .await;
}

#[tokio::test]
async fn an_agent_that_never_had_a_prompt_starts_again_on_a_new_session() {
    let mut daemon = Daemon::start("").await;
    daemon.start_agent(daemon.start_params(None)).await;
    daemon
        .until("it opened", |daemon| {
            daemon
                .summary
                .as_ref()
                .is_some_and(|summary| summary.model.is_some())
        })
        .await;
    assert_eq!(daemon.summary().session, None);

    daemon.stop();
    daemon.run().await;
    daemon.prompt("Hello").await;
    daemon.until_turns(1).await;

    assert_eq!(daemon.said().last().unwrap(), "Echo: Hello");
}

#[tokio::test]
async fn failures_end_the_turn_with_their_reason() {
    let mut daemon = Daemon::agent("broken").await;
    daemon.until_turns(1).await;
    assert_eq!(
        daemon.turns()[0].error.as_deref(),
        Some("Internal error: the model server is down")
    );

    daemon.prompt("limit").await;
    daemon.until_turns(2).await;
    daemon.prompt("garbage").await;
    daemon.until_turns(3).await;
    daemon.prompt("unknown").await;
    daemon.until_turns(4).await;

    assert_eq!(
        daemon.outcomes(),
        [
            TurnOutcome::Failed,
            TurnOutcome::Failed,
            TurnOutcome::Completed,
            TurnOutcome::Completed
        ]
    );
    // The daemon reads no file for an agent.
    assert_eq!(daemon.said().last().unwrap(), "Refused.");
}

#[tokio::test]
async fn an_agent_without_a_login_says_how_to_sign_in() {
    let mut daemon = Daemon::agent("nologin").await;
    daemon.until_turns(1).await;
    let notice = daemon.said().pop().unwrap();
    assert_eq!(daemon.outcomes(), [TurnOutcome::NotSignedIn]);
    assert_eq!(daemon.status(), Some(AgentStatus::NeedsYou));
    assert!(notice.contains("asks for a sign-in"), "{notice}");
    assert!(notice.contains("FAKE_ACP_HOME"), "{notice}");
    // The command opens the program as its user knows it.
    assert!(!notice.contains(" acp"), "{notice}");

    std::fs::write(daemon.folder("home").join("signed_out"), "").unwrap();
    daemon.start_agent(daemon.start_params(Some("Hello"))).await;
    daemon.items.clear();
    let agent = daemon.agent;
    daemon
        .until("the new agent says so", |daemon| {
            daemon
                .summary
                .as_ref()
                .is_some_and(|summary| summary.id == agent && summary.status == AgentStatus::Exited)
                && daemon
                    .said()
                    .iter()
                    .any(|said| said.contains("asks for a sign-in"))
        })
        .await;
}

#[tokio::test]
async fn the_model_changes_and_the_other_settings_are_the_programs_own() {
    for (args, method) in [
        ("", "session/set_config_option"),
        ("--old", "session/set_model"),
    ] {
        let mut daemon = Daemon::start(args).await;
        let start = StartParams {
            model: Some("other-model".to_owned()),
            ..daemon.start_params(Some("Hello"))
        };
        daemon.start_agent(start).await;
        daemon.until_turns(1).await;
        assert_eq!(daemon.summary().model.as_deref(), Some("other-model"));
        assert_eq!(daemon.sent(method), 1);

        let agent = daemon.agent;
        let set = |model: &str| {
            Request::AgentSetModel(SetModelParams {
                agent,
                model: model.to_owned(),
            })
        };
        daemon.ask(set("fake-model")).await.unwrap();
        let unknown = daemon.ask(set("no-model")).await;
        let mode = SetModeParams {
            agent,
            mode: PermissionMode::BypassPermissions,
        };
        let mode = daemon.ask(Request::AgentSetMode(mode)).await;
        let effort = SetEffortParams {
            agent,
            effort: Effort::High,
        };
        let effort = daemon.ask(Request::AgentSetEffort(effort)).await;

        assert!(unknown.unwrap_err().message.contains("No such model"));
        assert!(mode.is_err() && effort.is_err());
        assert_eq!(daemon.summary().mode, PermissionMode::Default);
    }
}

#[tokio::test]
async fn an_agent_shows_the_options_of_its_program() {
    let mut daemon = Daemon::agent("options").await;
    daemon.until_turns(1).await;

    let options = &daemon.details.options;
    let shown: Vec<_> = options
        .iter()
        .map(|option| (option.id.as_str(), option.category))
        .collect();
    assert_eq!(
        shown,
        [
            ("how", AgentOptionCategory::Mode),
            ("llm", AgentOptionCategory::Model),
            ("tone", AgentOptionCategory::Other),
            ("web", AgentOptionCategory::Other),
        ]
    );
    assert_eq!(options[1].choices[1].group.as_deref(), Some("Cloud"));
    assert_eq!(daemon.option("web"), Some(AgentOptionValue::Switch(false)));

    // One change can bring another: the model puts the tone back.
    daemon.choose("tone", choice("dry")).await.unwrap();
    daemon.choose("llm", choice("other-model")).await.unwrap();
    daemon.until_option("llm", &choice("other-model")).await;
    assert_eq!(daemon.option("tone"), Some(choice("plain")));
    // The agent's summary comes in an event of its own.
    daemon
        .until("the summary has the model", |daemon| {
            daemon.summary().model.as_deref() == Some("other-model")
        })
        .await;

    for (option, value) in [
        ("gone", choice("dry")),
        ("tone", choice("loud")),
        ("tone", AgentOptionValue::Switch(true)),
    ] {
        let refused = daemon.choose(option, value).await;
        assert_eq!(refused.unwrap_err().code, ErrorCode::InvalidRequest);
    }
}

#[tokio::test]
async fn a_program_can_change_its_own_mode() {
    for (args, mode) in [("", "how"), ("--old", "yetack:mode")] {
        let mut daemon = Daemon::start(args).await;
        let start = daemon.start_params(Some("mode plan"));
        daemon.start_agent(start).await;
        daemon.until_turns(1).await;
        daemon.until_option(mode, &choice("plan")).await;

        // It is no choice of the user, so the next start leaves it out.
        daemon.stop();
        daemon.run().await;
        daemon.prompt("options").await;
        daemon.until_turns(2).await;
        assert!(daemon.said().last().unwrap().starts_with("mode ask"));
        daemon.until_option(mode, &choice("ask")).await;
    }
}

#[tokio::test]
async fn a_choice_that_a_later_one_undid_does_not_come_back() {
    let mut daemon = Daemon::agent("Hello").await;
    daemon.until_turns(1).await;
    daemon.choose("tone", choice("dry")).await.unwrap();
    daemon.choose("llm", choice("other-model")).await.unwrap();
    daemon.until_option("tone", &choice("plain")).await;

    daemon.stop();
    daemon.run().await;
    daemon.prompt("options").await;
    daemon.until_turns(2).await;

    let said = daemon.said();
    assert_eq!(
        said.last().unwrap(),
        "mode ask, model other-model, tone plain, web off"
    );
}

#[tokio::test]
async fn the_options_the_user_chose_outlive_the_process() {
    let current = [
        ("web", AgentOptionValue::Switch(true)),
        ("tone", choice("dry")),
        ("how", choice("plan")),
        ("llm", choice("other-model")),
    ];
    let old = [
        ("yetack:mode", choice("plan")),
        ("yetack:model", choice("other-model")),
    ];
    for (args, choices, said) in [
        (
            "",
            current.as_slice(),
            "mode plan, model other-model, tone dry, web on",
        ),
        (
            "--old",
            old.as_slice(),
            "mode plan, model other-model, tone plain, web off",
        ),
    ] {
        let mut daemon = Daemon::start(args).await;
        let start = daemon.start_params(Some("Hello"));
        daemon.start_agent(start).await;
        daemon.until_turns(1).await;
        // The last one is chosen while the program does not run.
        let ((last, value), first) = choices.split_last().unwrap();
        for (option, value) in first {
            daemon.choose(option, value.clone()).await.unwrap();
        }
        let agent = daemon.agent;
        let stop = Request::AgentStop(AgentParams { agent });
        daemon.ask(stop).await.unwrap();
        daemon.until_status(AgentStatus::Exited).await;
        daemon.choose(last, value.clone()).await.unwrap();

        daemon.stop();
        daemon.run().await;
        assert_eq!(daemon.summary().model.as_deref(), Some("other-model"));
        let resume = Request::AgentResume(AgentParams { agent });
        daemon.ask(resume).await.unwrap();
        daemon.prompt("options").await;
        daemon.until_turns(2).await;

        assert_eq!(daemon.said().last().unwrap(), said);
        for (option, value) in choices {
            daemon.until_option(option, value).await;
        }
    }
}

#[tokio::test]
async fn an_agent_starts_only_with_what_the_program_has() {
    let mut daemon = Daemon::start("").await;
    let mode = StartParams {
        mode: Some(PermissionMode::Auto),
        ..daemon.start_params(None)
    };
    let effort = StartParams {
        effort: Some(Effort::High),
        ..daemon.start_params(None)
    };

    for params in [mode, effort] {
        let refused = daemon.ask(Request::AgentStart(params)).await;
        assert_eq!(refused.unwrap_err().code, ErrorCode::InvalidRequest);
    }
}

#[tokio::test]
async fn images_go_to_an_agent_that_takes_them() {
    let mut daemon = Daemon::agent("Hello").await;
    daemon.until_turns(1).await;
    daemon.send(with_image("Look")).await.unwrap();
    daemon.until_turns(2).await;
    assert_eq!(daemon.said().last().unwrap(), "Echo: Look (1 images)");

    let mut old = Daemon::start("--old").await;
    let start = StartParams {
        prompt: Some(with_image("Look")),
        ..old.start_params(None)
    };
    old.start_agent(start).await;
    old.until_turns(1).await;
    let refused = old.send(with_image("Look again")).await;

    assert!(
        old.said()
            .iter()
            .any(|said| said.contains("takes no images"))
    );
    assert_eq!(refused.unwrap_err().code, ErrorCode::InvalidRequest);
}

/// Neither message can be refused: the agent has not told yet that it takes no images.
#[tokio::test]
async fn each_message_that_waits_for_the_agent_to_open_says_that_it_lost_its_images() {
    let mut daemon = Daemon::start("--old").await;
    daemon.start_agent(daemon.start_params(Some("Hello"))).await;
    daemon.until_turns(1).await;
    let agent = daemon.agent;
    let stop = Request::AgentStop(AgentParams { agent });
    daemon.ask(stop).await.unwrap();
    daemon.until_status(AgentStatus::Exited).await;
    let held = daemon.folder("home").join("held");
    std::fs::write(&held, "").unwrap();
    let resume = Request::AgentResume(AgentParams { agent });
    daemon.ask(resume).await.unwrap();
    daemon
        .until("the program starts", |daemon| {
            daemon.summary().starting_since.is_some()
        })
        .await;

    daemon.send(with_image("Look")).await.unwrap();
    // This one waits in the daemon for the end of the first one's turn.
    daemon.send(with_image("Look again")).await.unwrap();
    std::fs::remove_file(held).unwrap();
    daemon.until_turns(3).await;

    let said = daemon.said();
    let notes = said.iter().filter(|said| said.contains("takes no images"));
    assert_eq!(notes.count(), 2, "{said:?}");
    assert_eq!(daemon.summary().starting_since, None, "it has started");
}

#[tokio::test]
async fn a_profile_with_a_program_is_added_and_changed() {
    let mut daemon = Daemon::start("").await;
    let folder = daemon.folder("other");
    let add = |program| {
        Request::ProfilesAdd(ProfileAddParams {
            name: "Other".to_owned(),
            folder: Some(folder.clone()),
            credentials: CredentialSource::SignIn,
            harness: HarnessKind::Acp,
            program,
            model_server: None,
            model_server_login: ModelServerLogin::Placeholder,
        })
    };
    let refused = daemon.ask(add(None)).await;
    let added = daemon.ask(add(Some(program("")))).await;
    let Ok(ResponseBody::Profile(added)) = added else {
        panic!("expected the profile: {added:?}");
    };
    let change = Request::ProfilesChange(ProfileChangeParams {
        profile: added.profile.id,
        name: None,
        credentials: None,
        program: Some(program("--old")),
        model_server: None,
        model_server_login: None,
    });
    let Ok(ResponseBody::Profile(changed)) = daemon.ask(change).await else {
        panic!("expected the profile");
    };

    assert_eq!(refused.unwrap_err().code, ErrorCode::InvalidRequest);
    // The daemon runs no program to tell.
    assert_eq!(added.sign_in, SignIn::Unknown);
    assert!(added.sign_in_command.contains("FAKE_ACP_HOME"));
    assert!(folder.is_dir());
    assert_eq!(changed.profile.program, Some(program("--old")));

    // Its agents run the changed command.
    let start = StartParams {
        profile: added.profile.id,
        ..daemon.start_params(Some("Hello"))
    };
    daemon.start_agent(start).await;
    let agent = daemon.agent;
    daemon
        .until("it takes no images", |daemon| {
            daemon
                .summary
                .as_ref()
                .is_some_and(|summary| summary.id == agent)
                && daemon.said().iter().any(|said| said == "Echo: Hello")
        })
        .await;
    assert!(daemon.send(with_image("Look")).await.is_err());
}

/// The app sends an answer again when it lost the connection before it heard back.
#[tokio::test]
async fn an_answer_sent_twice_is_no_error() {
    let mut daemon = Daemon::agent("approve").await;
    daemon.until_status(AgentStatus::NeedsYou).await;
    daemon.answer(ApprovalDecision::Allow, None).await.unwrap();

    let again = daemon.answer(ApprovalDecision::Allow, None).await;

    assert_eq!(again.unwrap(), ResponseBody::Done);
}

#[tokio::test]
async fn a_question_that_is_gone_takes_no_answer() {
    let mut daemon = Daemon::agent("Hello").await;
    daemon.until_turns(1).await;
    let params = AnswerParams {
        agent: daemon.agent,
        pending: PendingId::new("9".to_owned()),
        answer: Answer::Approval(ApprovalAnswer {
            decision: ApprovalDecision::Allow,
            message: None,
            always: None,
        }),
    };

    let answered = daemon.ask(Request::AgentAnswer(params)).await;

    assert_eq!(answered.unwrap_err().code, ErrorCode::NotFound);
}

/// A daemon whose program takes `args`, with an agent that had a turn, and the agent's session.
async fn after_a_turn(args: &str) -> (Daemon, SessionId) {
    let mut daemon = Daemon::start(args).await;
    let mut params = daemon.start_params(Some("Hello"));
    params.title = Some("Greeting".to_owned());
    daemon.start_agent(params).await;
    daemon.until_turns(1).await;
    let session = daemon.summary().session.clone().unwrap();
    (daemon, session)
}

const REPEATED: [&str; 3] = ["> An old prompt", "$ cargo test", "An old answer."];

#[tokio::test]
async fn a_programs_past_sessions_list_and_go_on_with_their_conversation() {
    let mut daemon = Daemon::start("--past").await;
    write_sessions(&daemon, &["session-a", "session-b"]);
    let work = daemon.folder("work");

    let listed = daemon.ask(Request::SessionsList).await.unwrap();
    let ResponseBody::Sessions { sessions, totals } = listed else {
        panic!("expected the sessions: {listed:?}");
    };
    // The app asks for them apart: their program takes its time.
    assert!(sessions.is_empty());
    let counted = totals.unwrap();
    assert!(counted.iter().all(|count| count.profile.get() != PROFILE));
    let (sessions, total) = daemon.past(None).await.unwrap();
    let titles: Vec<&str> = sessions
        .iter()
        .map(|session| session.title.as_str())
        .collect();
    assert_eq!((titles, total), (vec!["Session 1", "Session 0"], 2));
    assert_eq!(sessions[0].folder, work);
    let (older, total) = daemon.past(sessions.first()).await.unwrap();
    assert_eq!((older.as_slice(), total), (&sessions[1..], 2));

    daemon.resume(&sessions[1].id).await.unwrap();
    daemon
        .until("the conversation shows", |daemon| daemon.said() == REPEATED)
        .await;
    daemon.prompt("Hello").await;
    daemon.until_turns(1).await;

    let whole = [&REPEATED[..], &["> Hello", "Echo: Hello"]].concat();
    assert_eq!(daemon.said(), whole);
    assert_eq!(daemon.summary().title, "Session 0");
    assert_eq!(daemon.summary().session.as_ref(), Some(&sessions[1].id));

    // The daemon's own log has the conversation from now on.
    daemon.stop();
    daemon.items.clear();
    daemon.run().await;
    daemon.prompt("Again").await;
    daemon.until_turns(1).await;
    assert_eq!(daemon.said(), ["> Again", "Echo: Again"]);
    let history = daemon.history().await;
    daemon.take_history(history);
    let whole = [&whole[..], &["> Again", "Echo: Again"]].concat();
    assert_eq!(daemon.said(), whole);
}

/// An empty page would read as an empty conversation: the answer waits for the program.
#[tokio::test]
async fn the_history_of_a_resumed_session_waits_for_its_conversation() {
    let mut daemon = Daemon::start("--past").await;
    write_sessions(&daemon, &["session-a", "held"]);
    daemon
        .resume(&SessionId::new("session-a".to_owned()))
        .await
        .unwrap();

    let held = daemon.folder("home").join("held");
    let history = daemon
        .history_held_until(|| std::fs::remove_file(held).unwrap())
        .await;

    daemon.take_history(history);
    assert_eq!(daemon.said(), REPEATED);
}

#[tokio::test]
async fn a_history_that_waits_is_answered_when_the_program_dies_or_the_agent_closes() {
    let mut daemon = Daemon::start("--past").await;
    write_sessions(&daemon, &["session-a", "held"]);
    let session = SessionId::new("session-a".to_owned());
    daemon.resume(&session).await.unwrap();
    let agent = daemon.agent;

    let held = daemon.folder("home").join("held");
    let dead = daemon
        .history_held_until(|| std::fs::write(&held, "exit").unwrap())
        .await;
    daemon.take_history(dead);
    let said = daemon.said();
    assert!(
        matches!(said.as_slice(), [notice] if notice.starts_with('!')),
        "{said:?}"
    );

    std::fs::write(&held, "").unwrap();
    daemon.resume(&session).await.unwrap();
    let (closed, asked) = tokio::join!(
        daemon.history(),
        daemon.request(Request::AgentClose(AgentParams { agent }))
    );
    asked.unwrap();
    let Err(RequestError::Failed(error)) = closed else {
        panic!("expected an error");
    };
    assert_eq!(error.code, ErrorCode::NotFound);
}

/// Files of sessions, as if the program had run in a terminal.
fn write_sessions(daemon: &Daemon, sessions: &[&str]) {
    let home = daemon.folder("home");
    std::fs::create_dir_all(&home).unwrap();
    let work = daemon.folder("work");
    for session in sessions {
        std::fs::write(home.join(session), work.to_str().unwrap()).unwrap();
    }
}

/// Some programs ignore which page the daemon asks for.
#[tokio::test]
async fn a_session_on_several_pages_lists_once() {
    let mut daemon = Daemon::start("--past --same-page").await;
    write_sessions(&daemon, &["session-a", "session-b"]);

    let (sessions, total) = daemon.past(None).await.unwrap();

    let ids: Vec<&str> = sessions.iter().map(|session| session.id.as_str()).collect();
    assert_eq!((ids, total), (vec!["session-b", "session-a"], 2));
}

/// What the last program listed is not what the new one keeps.
#[tokio::test]
async fn a_profile_with_another_program_lists_anew() {
    let mut daemon = Daemon::start("--past").await;
    write_sessions(&daemon, &["session-a", "session-b"]);
    let (sessions, _) = daemon.past(None).await.unwrap();

    let change = Request::ProfilesChange(ProfileChangeParams {
        profile: ProfileId::new(PROFILE),
        name: None,
        credentials: None,
        program: Some(program("")),
        model_server: None,
        model_server_login: None,
    });
    daemon.ask(change).await.unwrap();
    let older = daemon.past(sessions.first()).await;
    let resumed = daemon.resume(&sessions[1].id).await;

    assert!(older.unwrap_err().message.contains("does not list"));
    assert!(resumed.unwrap_err().message.contains("does not list"));
}

/// The daemon knows the session without its program, which may list none.
#[tokio::test]
async fn a_closed_agent_comes_back_with_its_title_and_options() {
    let (mut daemon, session) = after_a_turn("--past").await;
    daemon.choose("tone", choice("dry")).await.unwrap();
    daemon.close().await;

    daemon.resume(&session).await.unwrap();
    daemon
        .until("the conversation shows", |daemon| daemon.said() == REPEATED)
        .await;
    daemon.until_option("tone", &choice("dry")).await;

    assert_eq!(daemon.summary().title, "Greeting");
    daemon.close().await;
    let (sessions, _) = daemon.past(None).await.unwrap();
    assert_eq!(sessions[0].title, "Greeting");
}

#[tokio::test]
async fn a_program_that_lists_or_repeats_nothing_says_so() {
    let (mut daemon, session) = after_a_turn("").await;
    daemon.close().await;

    let refused = daemon.past(None).await.unwrap_err();
    assert_eq!(refused.code, ErrorCode::HarnessFailed);
    assert!(refused.message.contains("does not list"), "{refused:?}");
    let unknown = daemon.resume(&SessionId::new("session-z".to_owned())).await;
    assert!(unknown.unwrap_err().message.contains("does not list"));

    daemon.resume(&session).await.unwrap();
    daemon
        .until("a notice", |daemon| !daemon.said().is_empty())
        .await;
    assert_eq!(
        daemon.said(),
        ["! The agent does not repeat this conversation: its earlier messages do not show"]
    );
}

#[tokio::test]
async fn a_fork_shows_the_conversation_and_goes_on_apart() {
    let (mut daemon, session) = after_a_turn("--past --fork").await;
    let source = daemon.agent;
    let dry = choice("dry");
    daemon.choose("tone", dry.clone()).await.unwrap();
    daemon.until_option("tone", &dry).await;

    daemon.fork("work", PROFILE).await.unwrap();
    daemon
        .until("the conversation shows", |daemon| daemon.said() == REPEATED)
        .await;
    daemon.until_option("tone", &dry).await;
    daemon.prompt("Hello").await;
    daemon.until_turns(1).await;

    let fork = daemon.summary().clone();
    assert_ne!(daemon.agent, source);
    assert_eq!(fork.title, "Greeting (fork)");
    assert!(fork.session.is_some() && fork.session.as_ref() != Some(&session));
    // The program lists both, and forks the fork too.
    let (kept, _) = daemon.past(None).await.unwrap();
    assert!(
        kept.iter()
            .any(|kept| Some(&kept.id) == fork.session.as_ref())
    );
    daemon.fork("work", PROFILE).await.unwrap();
    daemon
        .until("a session", |daemon| {
            daemon
                .summary
                .as_ref()
                .is_some_and(|summary| summary.session.is_some())
        })
        .await;
    assert_ne!(daemon.summary().session, fork.session);
}

/// A restart before the first message would lose a fork the program had not made yet.
#[tokio::test]
async fn a_fork_keeps_its_session_over_a_restart() {
    let (mut daemon, session) = after_a_turn("--past --fork").await;
    daemon.fork("work", PROFILE).await.unwrap();
    daemon
        .until("the conversation shows", |daemon| daemon.said() == REPEATED)
        .await;
    let fork = daemon.summary().session.clone();

    daemon.stop();
    daemon.run().await;
    daemon.prompt("Hello").await;
    daemon.until_turns(1).await;

    assert!(fork.is_some() && fork.as_ref() != Some(&session));
    assert_eq!(daemon.summary().session, fork);
}

/// The app greys "Fork to…" out by it, also while the agent does not run.
#[tokio::test]
async fn an_agent_says_whether_its_program_forks() {
    for (args, support) in [
        ("--past --fork", ForkSupport::Supported),
        ("--past", ForkSupport::Unsupported),
    ] {
        let (mut daemon, _) = after_a_turn(args).await;
        assert_eq!(daemon.summary().fork_support, Some(support), "{args}");
        let agent = daemon.agent;
        daemon
            .ask(Request::AgentStop(AgentParams { agent }))
            .await
            .unwrap();
        daemon.until_status(AgentStatus::Exited).await;

        daemon.stop();
        daemon.summary = None;
        daemon.run().await;

        assert_eq!(daemon.status(), Some(AgentStatus::Exited));
        assert_eq!(daemon.summary().fork_support, Some(support), "{args}");
    }
}

/// An update of the program can bring the fork.
#[tokio::test]
async fn a_program_that_starts_again_says_anew_whether_it_forks() {
    let (mut daemon, _) = after_a_turn("--past").await;
    let change = Request::ProfilesChange(ProfileChangeParams {
        profile: ProfileId::new(PROFILE),
        name: None,
        credentials: None,
        program: Some(program("--past --fork")),
        model_server: None,
        model_server_login: None,
    });
    daemon.ask(change).await.unwrap();
    assert_eq!(
        daemon.summary().fork_support,
        Some(ForkSupport::Unsupported)
    );

    let agent = daemon.agent;
    let restart = Request::AgentRestart(AgentParams { agent });
    daemon.ask(restart).await.unwrap();

    daemon
        .until("the program says it forks", |daemon| {
            daemon.summary().fork_support == Some(ForkSupport::Supported)
        })
        .await;
}

#[tokio::test]
async fn a_program_that_cannot_fork_says_so_and_starts_no_agent() {
    for (args, reason) in [
        ("--past", "does not fork a conversation"),
        ("--bare --fork", "cannot take up a past session"),
        ("--past --same-fork", "made a fork that cannot be opened"),
    ] {
        let (mut daemon, _) = after_a_turn(args).await;

        let refused = daemon.fork("work", PROFILE).await.unwrap_err();
        daemon.prompt("Again").await;
        daemon.until_turns(2).await;

        assert!(refused.message.contains(reason), "{args}: {refused:?}");
        assert_eq!(daemon.said().last().unwrap(), "Echo: Again");
    }
}

/// The program would go on in the old folder, and keeps its sessions in its own profile.
#[tokio::test]
async fn an_agent_forks_only_in_its_place_and_does_not_move() {
    let (mut daemon, _) = after_a_turn("--past --fork").await;
    let other = Request::ProfilesAdd(ProfileAddParams {
        name: "Other".to_owned(),
        folder: Some(daemon.folder("other")),
        credentials: CredentialSource::SignIn,
        harness: HarnessKind::Acp,
        program: Some(program("--past --fork")),
        model_server: None,
        model_server_login: ModelServerLogin::Placeholder,
    });
    let Ok(ResponseBody::Profile(other)) = daemon.ask(other).await else {
        panic!("expected the profile to be added");
    };

    let folder = daemon.fork("state", PROFILE).await.unwrap_err();
    let profile = daemon
        .fork("work", other.profile.id.get())
        .await
        .unwrap_err();
    let place = daemon.place("state", PROFILE);
    let moved = daemon.ask(Request::AgentChangeFolder(place)).await;
    let moved = moved.unwrap_err();

    for refused in [&folder, &profile, &moved] {
        assert_eq!(refused.code, ErrorCode::Unsupported, "{refused:?}");
    }
    assert!(folder.message.contains("only in its own folder"));
    assert!(moved.message.contains("does not move"), "{moved:?}");
}
