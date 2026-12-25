//! The wire format: every message round trips, a few are pinned as exact JSON, and every word the
//! protocol writes is pinned.

#![allow(
    clippy::panic,
    clippy::expect_used,
    clippy::unwrap_used,
    reason = "test code: a failure is a failed test"
)]

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Debug;
use std::path::{Path, PathBuf};
use std::time::Duration;

use cockpit_protocol::{
    AgentDetails, AgentHistory, AgentId, AgentLoad, AgentOption, AgentOptionCategory,
    AgentOptionChoice, AgentOptionId, AgentOptionValue, AgentParams, AgentStatus, AgentSummary,
    AgentWorks, AllowOnce, AlwaysChoice, AlwaysChoiceId, Answer, AnswerParams, AnswerState,
    Approval, ApprovalAnswer, ApprovalDecision, AskedQuestion, BackgroundTask, BackgroundTaskId,
    BackgroundTaskKind, BackgroundTaskStatus, Base64, BlameRun, BranchState, BuildCommit,
    ByteCount, Capability, Catchup, ChangedFile, CheckoutKind, CheckoutState, ClaudeCommandLine,
    ClaudeCommandParams, ClaudeDefaults, ClaudeDefaultsParams, ClaudeRoute, ClientMessage,
    CommandChanges, CommandKind, CommandLoad, Commit, CommitHash, CommitTexts, Completeness,
    ContextCategory, ContextUsage, Conversation, ConversationParams, ConversationPlace,
    ConversationSize, Cores, CostUsd, CredentialSource, DEFAULT_TITLE_MAX_CHARS, DaemonId, Decline,
    DetailsChange, DirEntry, DirListing, EditTexts, Effort, EffortSource, EntryKind, EntryLink,
    EnvironmentCredentials, ErrorBody, ErrorCode, Event, EventRecord, ExportEndParams,
    ExportOutcome, ExportReadParams, ExportStartParams, FileChange, FileEdit, FileLocation,
    FileNow, FileStatus, FindFilesParams, FoldersListParams, ForkSupport, FoundFile, FreeText,
    GitBlame, GitCommitFile, GitFile, GitFileParams, GitIgnore, GitShowParams, GitStatus,
    HarnessInfo, HarnessInstall, HarnessKind, HarnessLoad, HarnessModel, HarnessModels,
    HarnessParams, HarnessUpdate, HarnessVersion, HistoryPage, HistoryParams, IgnoredSearch,
    IgnoredSearched, Image, ImageMediaType, ImportStartParams, ImportWriteParams, ItemBody, ItemId,
    KeepRuns, LastRunWorks, LineCounts, ListDirParams, LoadAverage, LoadHistory, LocateFilesParams,
    LogEntry, LoginKind, MachineHarness, MachineLoad, MachineTerminalInfo,
    MachineTerminalOpenParams, Mark, MarkParams, MatchedLine, McpCallbackParams, McpRemoveParams,
    McpScope, McpServer, McpServerParams, McpServerStatus, McpSignIn, McpToggleAction,
    McpToggleParams, McpTool, McpToolId, McpTransport, MemoryCopy, MessageOrigin, Method,
    MissedRun, ModelFailure, ModelServer, ModelServerChangeParams, ModelServerChoice,
    ModelServerId, ModelServerLogin, ModelServerParams, ModelServerSettings, ModelServerState,
    ModelServerStatus, ModelWait, MoveParams, MoveProgress, MoveStep, Notes, NoticeKind,
    OlderItems, OnRemote, PROTOCOL_VERSION, PastSession, PathOrigin, PendingId, PermissionMode,
    PlaceParams, Plan, PlanAnswer, PlanDecision, PlanUsage, Position, ProcessId, Profile,
    ProfileAddParams, ProfileChangeParams, ProfileId, ProfileParams, ProfilePlanUsage,
    ProfileSpend, ProfileState, Prompt, PromptDelivery, PromptId, PromptParams, Question,
    QuestionAnswer, QuestionOption, QueuedPromptParams, RateLimitStatus, ReadFileParams,
    ReadyAddress, ReleaseVersion, Remote, RenameParams, Repository, Request, RequestId,
    Requirement, ResourceUse, ResponseBody, ResponseResult, RunOf, RunOutcome, RunsIn, Schedule,
    ScheduleParams, ScheduledPrompt, ScheduledPromptId, ScheduledPromptParams, SearchOutcome,
    SearchScope, Selection, SendTrigger, Seq, ServerLoad, ServerMessage, ServerPoint, SessionCount,
    SessionCursor, SessionId, SessionLookupParams, SessionMatch, SessionResumeParams,
    SessionSearchEnd, SessionSearchId, SessionSearchParams, SessionSearchProgress, SessionUse,
    SessionsOlderParams, SetEffortParams, SetModeParams, SetModelParams, SetOptionParams, Settings,
    ShellChoice, SignIn, SignInWait, SlashCommand, Snapshot, Speaker, SpeechHintsFile,
    SpeechHintsParams, StartParams, StartedBy, StopProcessParams, StopTaskParams, Subagent,
    SubagentRun, SubagentStatus, SubagentToolCall, Task, TaskDate, TaskId, TaskListItem,
    TaskParams, TaskPauseParams, TaskProgress, TaskRun, TaskSaveParams, TaskSpec, TaskStatus,
    TaskTime, TaskZone, TerminalChange, TerminalCursor, TerminalExit, TerminalId, TerminalInfo,
    TerminalInputParams, TerminalOpenParams, TerminalOwner, TerminalParams, TerminalReadParams,
    TerminalRenameParams, TerminalResizeParams, TerminalShareParams, TerminalSize, TerminalSizeAt,
    TerminalUpdate, TextRead, Timestamp, TokenUsage, ToolCall, ToolCallStatus, ToolKind,
    TranscriptItem, TransferAction, TransferFile, TransferId, TransferParams, TransferPart,
    TurnEnd, TurnOutcome, Upstream, UsageWindow, UserMessage, WaitingPrompt, WaitingState, Weekday,
    WindowUsage,
};
use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};
use strum::VariantArray;

const AGENT: u32 = 3;

fn agent() -> AgentId {
    AgentId::new(AGENT)
}

fn daemon_id() -> DaemonId {
    DaemonId::new("0f1e2d3c4b5a69788796a5b4c3d2e1f0".to_owned())
}

fn terminal_owner() -> TerminalOwner {
    TerminalOwner {
        daemon: DaemonId::new("a1b2c3d4e5f60718293a4b5c6d7e8f90".to_owned()),
        agent: AgentId::new(7),
    }
}

fn machine_terminal_open() -> MachineTerminalOpenParams {
    MachineTerminalOpenParams {
        owner: terminal_owner(),
        folder: Some(PathBuf::from("/srv/shop")),
        size: TerminalSize { cols: 80, rows: 24 },
        shell: Some(PathBuf::from("/usr/bin/zsh")),
    }
}

fn machine_terminals() -> ResponseBody {
    ResponseBody::MachineTerminals {
        terminals: vec![MachineTerminalInfo {
            info: TerminalInfo {
                terminal: TerminalId::new(5),
                title: "zsh".to_owned(),
                exited: None,
                shared: false,
                name: Some("logs".to_owned()),
            },
            folder: PathBuf::from("/srv/shop"),
            owner: terminal_owner(),
        }],
        shells: vec![ShellChoice {
            program: PathBuf::from("/usr/bin/zsh"),
            name: "zsh".to_owned(),
            default: true,
        }],
        home: Some(PathBuf::from("/home/sam")),
    }
}

fn server_settings() -> ModelServerSettings {
    ModelServerSettings {
        name: "Coder Large".to_owned(),
        start: ClaudeCommandLine::parse("/home/sam/models/coder.sh start")
            .unwrap()
            .unwrap(),
        ready_address: ReadyAddress::parse("http://127.0.0.1:8080/health").unwrap(),
        stop: ClaudeCommandLine::parse("/home/sam/models/coder.sh stop").unwrap(),
        idle_minutes: Some(15),
    }
}

/// One in each state.
fn model_servers() -> Vec<ModelServerStatus> {
    let failure = ModelFailure {
        reason: "The start command ended with code 1".to_owned(),
        output: "not enough memory".to_owned(),
    };
    let states = [
        ModelServerState::Stopped,
        ModelServerState::Starting {
            since: at(1_700_000_000_000),
        },
        ModelServerState::Running {
            started_by: StartedBy::Yetack,
            idle_since: Some(at(1_700_000_000_000)),
            stop_failed: None,
        },
        ModelServerState::Running {
            started_by: StartedBy::User,
            idle_since: None,
            stop_failed: Some("it still answers".to_owned()),
        },
        ModelServerState::Stopping,
        ModelServerState::Failed(failure),
    ];
    let ids = (1..).map(ModelServerId::new);
    ids.zip(states)
        .map(|(id, state)| ModelServerStatus {
            server: ModelServer {
                id,
                settings: server_settings(),
            },
            state,
        })
        .collect()
}

#[test]
fn model_servers_on_the_wire() {
    let plain = ModelServerSettings {
        stop: None,
        idle_minutes: None,
        ..server_settings()
    };
    let settings = json!({
        "name": "Coder Large",
        "start": "/home/sam/models/coder.sh start",
        "ready_address": "http://127.0.0.1:8080/health",
        "stop": "/home/sam/models/coder.sh stop",
        "idle_minutes": 15,
    });
    let states: Vec<Value> = model_servers()
        .iter()
        .map(|status| serde_json::to_value(&status.state).unwrap())
        .collect();
    let choice = |model_server, model_server_login| ProfileChangeParams {
        profile: ProfileId::new(2),
        name: None,
        credentials: None,
        program: None,
        model_server,
        model_server_login,
    };

    assert_wire(
        &Request::ModelServersAdd(server_settings()),
        json!({"method": "model_servers.add", "params": settings}),
    );
    assert_wire(
        &plain,
        json!({
            "name": "Coder Large",
            "start": "/home/sam/models/coder.sh start",
            "ready_address": "http://127.0.0.1:8080/health",
        }),
    );
    assert_eq!(
        states,
        [
            json!({"state": "stopped"}),
            json!({"state": "starting", "since": 1_700_000_000_000_u64}),
            json!({
                "state": "running",
                "started_by": "yetack",
                "idle_since": 1_700_000_000_000_u64,
            }),
            json!({"state": "running", "started_by": "user", "stop_failed": "it still answers"}),
            json!({"state": "stopping"}),
            json!({
                "state": "failed",
                "reason": "The start command ended with code 1",
                "output": "not enough memory",
            }),
        ]
    );
    assert_wire(
        &choice(
            Some(ModelServerChoice::Server(ModelServerId::new(3))),
            Some(ModelServerLogin::Own),
        ),
        json!({
            "profile": 2,
            "name": null,
            "credentials": null,
            "model_server": {"server": 3},
            "model_server_login": "own",
        }),
    );
    assert_wire(
        &choice(
            Some(ModelServerChoice::None),
            Some(ModelServerLogin::Placeholder),
        ),
        json!({
            "profile": 2,
            "name": null,
            "credentials": null,
            "model_server": "none",
            "model_server_login": "placeholder",
        }),
    );
}

fn pending() -> PendingId {
    PendingId::new("toolu_01".to_owned())
}

fn session_id() -> SessionId {
    SessionId::new("0b7e1c2a-3d4f-4a5b-8c6d-7e8f9a0b1c2d".to_owned())
}

fn at(millis: u64) -> Timestamp {
    Timestamp::from_unix_millis(millis)
}

fn summary() -> AgentSummary {
    AgentSummary {
        id: agent(),
        title: "Fix the login form".to_owned(),
        folder: PathBuf::from("/srv/projects/shop"),
        status: AgentStatus::NeedsYou,
        activity: Some("Waiting for approval: Bash".to_owned()),
        pending_count: 1,
        model: Some("opus".to_owned()),
        effort: Some(Effort::High),
        effort_source: EffortSource::HarnessDefault,
        mode: PermissionMode::AcceptEdits,
        task_progress: Some(TaskProgress { done: 3, total: 5 }),
        context_percent: Some(42),
        cache_expires_at: Some(at(1_700_000_300_000)),
        turns: 7,
        cost: CostUsd::new(1.25),
        started_at: at(1_700_000_000_000),
        last_activity_at: Some(at(1_700_000_250_000)),
        quiet_since: Some(at(1_700_000_240_000)),
        turn_started_at: Some(at(1_700_000_200_000)),
        session: Some(session_id()),
        session_use: SessionUse::Fork,
        position: Position::new(2048),
        profile: work_profile().id,
        harness: HarnessKind::ClaudeCode,
        sign_in_wait: SignInWait::Waiting,
        background_running: 2,
        mark: Mark::ToHandle,
        repository: None,
        harness_version: Some(HarnessVersion::new("9.9.9".to_owned())),
        fork_support: Some(ForkSupport::Unsupported),
        starting_since: Some(at(1_700_000_050_000)),
        model_wait: Some(ModelWait::Starting {
            since: at(1_700_000_060_000),
        }),
        next_scheduled_at: Some(at(1_700_010_060_000)),
        task: Some(TaskId::new(2)),
    }
}

fn idle_summary() -> AgentSummary {
    AgentSummary {
        id: AgentId::new(4),
        title: "Untitled".to_owned(),
        folder: PathBuf::from("/srv/projects/blog"),
        status: AgentStatus::Idle,
        activity: None,
        pending_count: 0,
        model: None,
        effort: None,
        effort_source: EffortSource::Chosen,
        mode: PermissionMode::Default,
        task_progress: None,
        context_percent: None,
        cache_expires_at: None,
        turns: 0,
        cost: CostUsd::default(),
        started_at: at(1_700_000_000_000),
        last_activity_at: Some(at(1_700_000_000_000)),
        quiet_since: None,
        turn_started_at: None,
        session: None,
        session_use: SessionUse::Own,
        position: Position::new(1024),
        profile: ProfileId::DEFAULT,
        harness: HarnessKind::ClaudeCode,
        sign_in_wait: SignInWait::NotWaiting,
        background_running: 0,
        mark: Mark::Unmarked,
        repository: None,
        harness_version: None,
        fork_support: None,
        starting_since: None,
        model_wait: None,
        next_scheduled_at: None,
        task: None,
    }
}

fn default_profile() -> Profile {
    Profile {
        id: ProfileId::DEFAULT,
        name: "Personal".to_owned(),
        folder: PathBuf::from("/home/sam/.claude"),
        credentials: CredentialSource::SignIn,
        harness: HarnessKind::ClaudeCode,
        program: None,
        model_server: None,
        model_server_login: ModelServerLogin::Placeholder,
    }
}

fn work_profile() -> Profile {
    Profile {
        id: ProfileId::new(2),
        name: "Work".to_owned(),
        folder: PathBuf::from("/home/sam/.claude-work"),
        credentials: CredentialSource::Environment,
        harness: HarnessKind::ClaudeCode,
        program: None,
        model_server: None,
        model_server_login: ModelServerLogin::Placeholder,
    }
}

fn work_profile_state() -> ProfileState {
    ProfileState {
        profile: work_profile(),
        sign_in: SignIn::NotSignedIn,
        sign_in_command: "CLAUDE_CONFIG_DIR='/home/sam/.claude-work' claude".to_owned(),
        console_sign_in_command: Some(
            "CLAUDE_CONFIG_DIR='/home/sam/.claude-work' claude --console".to_owned(),
        ),
        login: Some(LoginKind::Console),
        spend: Some(work_spend()),
        route: ClaudeRoute::Bedrock,
    }
}

fn work_spend() -> ProfileSpend {
    ProfileSpend {
        spent: CostUsd::new(12.5),
        since: Timestamp::from_unix_millis(1_700_000_000_000),
    }
}

fn image() -> Image {
    Image {
        media_type: ImageMediaType::Png,
        data: Base64::new("iVBORw0KGgo=".to_owned()),
    }
}

fn prompt() -> Prompt {
    Prompt {
        text: "Why does the form reject valid emails?".to_owned(),
        images: vec![image()],
    }
}

fn edit() -> FileEdit {
    FileEdit {
        path: PathBuf::from("src/login.rs"),
        old_text: "let valid = false;".to_owned(),
        new_text: "let valid = check(email);".to_owned(),
        texts: EditTexts::Kept,
    }
}

fn tool_call(status: ToolCallStatus) -> ToolCall {
    ToolCall {
        tool: "Bash".to_owned(),
        summary: "cargo test".to_owned(),
        kind: Some(ToolKind::Command),
        input: json!({"command": "cargo test", "description": "Run the tests"}),
        status,
        output: Some("test result: FAILED. 3 passed; 1 failed".to_owned()),
        exit_code: Some(101),
        edit: None,
    }
}

fn asked_question() -> AskedQuestion {
    AskedQuestion {
        header: "Database".to_owned(),
        text: "Which database should the tests use?".to_owned(),
        options: vec![
            QuestionOption {
                label: "SQLite".to_owned(),
                description: "In memory, no setup".to_owned(),
            },
            QuestionOption {
                label: "Postgres".to_owned(),
                description: "Like production".to_owned(),
            },
        ],
        selection: Selection::Single,
        requirement: Requirement::Required,
        free_text: FreeText::Accepted,
        default_answer: None,
    }
}

fn question_answers() -> Vec<QuestionAnswer> {
    vec![QuestionAnswer {
        selected: vec!["SQLite".to_owned()],
        other: Some("and keep the fixtures small".to_owned()),
    }]
}

fn approval_answer() -> ApprovalAnswer {
    ApprovalAnswer {
        decision: ApprovalDecision::Deny,
        message: Some("Run only the login tests".to_owned()),
        always: None,
    }
}

fn always_choice() -> AlwaysChoice {
    AlwaysChoice {
        id: AlwaysChoiceId::new("0".to_owned()),
        name: "Always allow".to_owned(),
    }
}

fn plan_answer() -> PlanAnswer {
    PlanAnswer {
        decision: PlanDecision::KeepPlanning,
        message: Some("Split the second step".to_owned()),
    }
}

/// A message a run of a task sent.
fn task_message() -> UserMessage {
    UserMessage {
        text: "Check the staging certificates.".to_owned(),
        images: Vec::new(),
        sent_at: Some(at(1_700_000_060_000)),
        origin: Some(MessageOrigin::Task {
            task: TaskId::new(5),
            name: "Certificates".to_owned(),
        }),
    }
}

/// A message Send later sent at a plan window's reset.
fn sent_later_message() -> UserMessage {
    UserMessage {
        text: "continue".to_owned(),
        images: Vec::new(),
        sent_at: Some(at(1_700_000_120_000)),
        origin: Some(MessageOrigin::SendLater {
            set_at: at(1_699_990_000_000),
            trigger: SendTrigger::LimitReset,
        }),
    }
}

/// One item of every kind, and every answer state.
fn bodies() -> Vec<ItemBody> {
    vec![
        ItemBody::UserMessage(UserMessage {
            text: prompt().text,
            images: vec![image()],
            sent_at: Some(at(1_700_000_000_000)),
            origin: None,
        }),
        ItemBody::UserMessage(task_message()),
        ItemBody::UserMessage(sent_later_message()),
        ItemBody::AssistantText {
            markdown: "The regex rejects `+` in the local part.".to_owned(),
            sent_at: Some(at(1_700_000_030_000)),
        },
        ItemBody::Thinking {
            text: "The form calls validate() twice.".to_owned(),
        },
        ItemBody::ToolCall(ToolCall {
            tool: "Edit".to_owned(),
            summary: "src/login.rs".to_owned(),
            kind: Some(ToolKind::FileEdit {
                path: PathBuf::from("src/login.rs"),
            }),
            input: json!({"file_path": "src/login.rs"}),
            status: ToolCallStatus::Done,
            output: None,
            exit_code: None,
            edit: Some(edit()),
        }),
        ItemBody::Subagent(tool_call(ToolCallStatus::Running)),
        ItemBody::Approval(Approval {
            pending: pending(),
            tool: "Bash".to_owned(),
            summary: "rm -rf target".to_owned(),
            input: json!({"command": "rm -rf target"}),
            edit: None,
            reason: Some("The command deletes files".to_owned()),
            answer: AnswerState::Answered(approval_answer()),
            tool_call: Some(ItemId::new(12)),
            always: Vec::new(),
            allow_once: AllowOnce::Offered,
        }),
        ItemBody::Approval(Approval {
            pending: pending(),
            tool: "Write".to_owned(),
            summary: "notes.md".to_owned(),
            input: json!({"file_path": "notes.md", "content": "Done"}),
            edit: Some(edit()),
            reason: None,
            answer: AnswerState::Waiting,
            tool_call: None,
            always: vec![always_choice()],
            allow_once: AllowOnce::Offered,
        }),
        ItemBody::Question(Question {
            pending: pending(),
            questions: vec![asked_question()],
            answer: AnswerState::Answered(question_answers()),
            decline: Decline::Unavailable,
        }),
        ItemBody::Plan(Plan {
            pending: pending(),
            markdown: "1. Fix the regex\n2. Add a test".to_owned(),
            answer: AnswerState::Answered(plan_answer()),
        }),
        ItemBody::Plan(Plan {
            pending: pending(),
            markdown: "1. Rewrite the form".to_owned(),
            answer: AnswerState::Cancelled,
        }),
        ItemBody::TurnEnd(TurnEnd {
            duration: Duration::from_millis(83_250),
            cost: CostUsd::new(0.42),
            usage: TokenUsage {
                input: 1_200,
                output: 3_400,
                cache_creation: 15_000,
                cache_read: 210_000,
            },
            outcome: TurnOutcome::Failed,
            error: Some("The turn reached the maximum number of turns".to_owned()),
            ended_at: Some(at(1_700_000_090_000)),
        }),
        ItemBody::Notice {
            text: "Conversation compacted".to_owned(),
            detail: None,
            kind: NoticeKind::Plain,
        },
        ItemBody::Notice {
            text: "Skill instructions: /greet".to_owned(),
            detail: Some("# /greet\n\nGreet the person the arguments name.".to_owned()),
            kind: NoticeKind::Plain,
        },
        ItemBody::Notice {
            text: "The cart test passes now.".to_owned(),
            detail: Some("The cart test passes now.\n\nNothing is pushed.".to_owned()),
            kind: NoticeKind::Message,
        },
    ]
}

fn items() -> Vec<TranscriptItem> {
    let mut items = Vec::new();
    for (raw, body) in (10..).zip(bodies()) {
        items.push(TranscriptItem {
            id: ItemId::new(raw),
            parent: (raw == 15).then(|| ItemId::new(14)),
            body,
        });
    }
    items
}

fn context_usage() -> ContextUsage {
    ContextUsage {
        tokens: 84_000,
        max_tokens: 200_000,
        percent: 42,
        categories: vec![
            ContextCategory {
                name: "System prompt".to_owned(),
                tokens: 3_000,
            },
            ContextCategory {
                name: "Messages".to_owned(),
                tokens: 81_000,
            },
        ],
    }
}

fn mcp_servers() -> Vec<McpServer> {
    vec![
        McpServer {
            name: "issues".to_owned(),
            status: McpServerStatus::Connected,
            error: None,
            version: Some("1.4.0".to_owned()),
            transport: Some(McpTransport::Stdio {
                command: "issues-mcp --stdio".to_owned(),
            }),
            scope: Some(McpScope::Project),
            tools: vec![McpTool {
                name: "list_issues".to_owned(),
                description: Some("Lists open issues".to_owned()),
                read_only: true,
                destructive: false,
                open_world: true,
                calls: 4,
            }],
        },
        McpServer {
            name: "docs".to_owned(),
            status: McpServerStatus::NeedsAuth,
            error: Some("401 Unauthorized".to_owned()),
            version: None,
            transport: Some(McpTransport::Http {
                url: "https://docs.example.com/mcp".to_owned(),
            }),
            scope: Some(McpScope::User),
            tools: Vec::new(),
        },
        McpServer {
            name: "events".to_owned(),
            status: McpServerStatus::Failed,
            error: Some("connection refused".to_owned()),
            version: None,
            transport: Some(McpTransport::Sse {
                url: "https://events.example.com/sse".to_owned(),
            }),
            scope: None,
            tools: Vec::new(),
        },
    ]
}

fn commands() -> Vec<SlashCommand> {
    vec![
        SlashCommand {
            name: "review".to_owned(),
            description: "Review the branch".to_owned(),
            kind: CommandKind::Skill,
        },
        SlashCommand {
            name: "compact".to_owned(),
            description: "Compact the conversation".to_owned(),
            kind: CommandKind::Command,
        },
    ]
}

fn options() -> Vec<AgentOption> {
    let choice = |value: &str, name: &str| AgentOptionChoice {
        value: value.to_owned(),
        name: name.to_owned(),
        description: None,
        group: None,
    };
    vec![
        AgentOption {
            id: AgentOptionId::new("llm".to_owned()),
            name: "Model".to_owned(),
            description: Some("What answers".to_owned()),
            category: AgentOptionCategory::Model,
            current: AgentOptionValue::Choice("small".to_owned()),
            choices: vec![
                choice("small", "Small"),
                AgentOptionChoice {
                    description: Some("Slower".to_owned()),
                    group: Some("Cloud".to_owned()),
                    ..choice("large", "Large")
                },
            ],
        },
        AgentOption {
            id: AgentOptionId::new("web".to_owned()),
            name: "Web search".to_owned(),
            description: None,
            category: AgentOptionCategory::Other,
            current: AgentOptionValue::Switch(true),
            choices: Vec::new(),
        },
    ]
}

fn details() -> AgentDetails {
    AgentDetails {
        tasks: vec![
            TaskListItem {
                content: "Fix the regex".to_owned(),
                status: TaskStatus::Completed,
                active_form: "Fixing the regex".to_owned(),
            },
            TaskListItem {
                content: "Add a test".to_owned(),
                status: TaskStatus::InProgress,
                active_form: "Adding a test".to_owned(),
            },
        ],
        background_tasks: vec![
            BackgroundTask {
                id: BackgroundTaskId::new("task-1".to_owned()),
                kind: BackgroundTaskKind::Command,
                description: "cargo watch".to_owned(),
                status: BackgroundTaskStatus::Running,
                started_at: at(1_700_000_100_000),
                ended_at: None,
                tool_calls: 0,
                call: Some(ItemId::new(3)),
            },
            BackgroundTask {
                id: BackgroundTaskId::new("task-2".to_owned()),
                kind: BackgroundTaskKind::Agent,
                description: "Search the callers".to_owned(),
                status: BackgroundTaskStatus::Done,
                started_at: at(1_700_000_100_000),
                ended_at: Some(at(1_700_000_160_000)),
                tool_calls: 12,
                call: None,
            },
        ],
        changed_files: vec![ChangedFile {
            path: PathBuf::from("src/login.rs"),
            lines_added: 4,
            lines_removed: 1,
        }],
        context: Some(context_usage()),
        mcp_servers: mcp_servers(),
        subagents: subagents(),
        waiting_prompts: vec![
            WaitingPrompt {
                id: PromptId::new(4),
                text: "Also check the signup form".to_owned(),
                image_count: 1,
                state: WaitingState::Sent,
                sent_at: Some(at(1_700_000_100_000)),
            },
            WaitingPrompt {
                id: PromptId::new(5),
                text: "Then run the tests".to_owned(),
                image_count: 0,
                state: WaitingState::Queued,
                sent_at: None,
            },
        ],
        scheduled_prompts: vec![scheduled_prompt()],
        options: options(),
    }
}

/// A prompt that waits for the profile's 5-hour window to reset.
fn scheduled_prompt() -> ScheduledPrompt {
    ScheduledPrompt {
        id: ScheduledPromptId::new(2),
        text: "continue".to_owned(),
        image_count: 1,
        at: at(1_700_010_060_000),
        trigger: SendTrigger::LimitReset,
        created_at: at(1_700_000_200_000),
        failed: None,
        task: None,
    }
}

/// A background subagent that waits for a foreground one it started.
fn subagents() -> Vec<Subagent> {
    vec![
        Subagent {
            item: ItemId::new(40),
            parent: None,
            description: "Search the callers".to_owned(),
            agent_type: Some("Explore".to_owned()),
            run: SubagentRun::Background,
            status: SubagentStatus::Running,
            started_at: at(1_700_000_100_000),
            ended_at: None,
            tokens: Some(18_400),
            tool_calls: 7,
            last_tool: Some(SubagentToolCall {
                item: Some(ItemId::new(44)),
                tool: "Agent".to_owned(),
                summary: "Check the lockfile".to_owned(),
            }),
            error: None,
            turn: 3,
            task: Some(BackgroundTaskId::new("task-2".to_owned())),
        },
        Subagent {
            item: ItemId::new(44),
            parent: Some(ItemId::new(40)),
            description: "Check the lockfile".to_owned(),
            agent_type: None,
            run: SubagentRun::Foreground,
            status: SubagentStatus::Failed,
            started_at: at(1_700_000_130_000),
            ended_at: Some(at(1_700_000_142_000)),
            tokens: None,
            tool_calls: 2,
            last_tool: None,
            error: Some("API error 529: overloaded".to_owned()),
            turn: 3,
            task: None,
        },
    ]
}

/// One change of every part of the details.
fn details_changes() -> Vec<DetailsChange> {
    let AgentDetails {
        tasks,
        background_tasks,
        changed_files,
        context,
        mcp_servers,
        subagents,
        waiting_prompts,
        scheduled_prompts,
        options,
    } = details();
    vec![
        DetailsChange::Tasks { tasks },
        DetailsChange::BackgroundTasks { background_tasks },
        DetailsChange::ChangedFiles { changed_files },
        DetailsChange::Context { context },
        DetailsChange::McpServers { mcp_servers },
        DetailsChange::WaitingPrompts { waiting_prompts },
        DetailsChange::ScheduledPrompts { scheduled_prompts },
        DetailsChange::Options { options },
        DetailsChange::Subagents {
            changed: subagents,
            removed: vec![ItemId::new(12)],
        },
    ]
}

fn plan_usage() -> PlanUsage {
    PlanUsage {
        windows: BTreeMap::from([
            (
                UsageWindow::FiveHour,
                WindowUsage {
                    utilization: Some(0.25),
                    resets_at: Some(at(1_700_010_000_000)),
                    status: RateLimitStatus::Allowed,
                    updated_at: Some(at(1_700_000_600_000)),
                },
            ),
            (
                UsageWindow::SevenDay,
                // As a daemon that predates `updated_at` sends it.
                WindowUsage {
                    utilization: None,
                    resets_at: None,
                    status: RateLimitStatus::AllowedWarning,
                    updated_at: None,
                },
            ),
        ]),
    }
}

fn commit() -> BuildCommit {
    BuildCommit::new("3f9c2e1a7b4d5c6e8f9a0b1c2d3e4f5a6b7c8d9e".to_owned())
}

fn settings() -> Settings {
    Settings {
        hidden_mcp_servers: BTreeSet::from(["events".to_owned()]),
    }
}

fn snapshot() -> Snapshot {
    Snapshot {
        agents: vec![summary(), idle_summary()],
        plan_usage: plan_usage(),
        settings: settings(),
        last_seq: Some(Seq::new(41)),
        profiles: vec![default_profile(), work_profile()],
        other_plan_usage: vec![ProfilePlanUsage {
            profile: work_profile().id,
            usage: plan_usage(),
        }],
    }
}

/// One request per method, in the order of `Method::VARIANTS`.
fn requests() -> Vec<Request> {
    let agent = agent();
    vec![
        Request::AgentStart(StartParams {
            folder: PathBuf::from("/srv/projects/shop"),
            title: Some("Fix the login form".to_owned()),
            model: Some("opus".to_owned()),
            effort: Some(Effort::Medium),
            mode: Some(PermissionMode::Plan),
            prompt: Some(prompt()),
            profile: work_profile().id,
        }),
        Request::AgentPrompt(PromptParams {
            agent,
            prompt: prompt(),
            delivery: PromptDelivery::Queue,
        }),
        Request::AgentCancelQueued(QueuedPromptParams {
            agent,
            prompt: PromptId::new(5),
        }),
        Request::AgentSendQueued(QueuedPromptParams {
            agent,
            prompt: PromptId::new(5),
        }),
        Request::AgentSchedulePrompt(ScheduleParams {
            agent,
            prompt: prompt(),
            at: at(1_700_010_060_000),
            trigger: SendTrigger::LimitReset,
        }),
        Request::AgentCancelScheduled(ScheduledPromptParams {
            agent,
            prompt: ScheduledPromptId::new(2),
        }),
        Request::AgentSendScheduled(ScheduledPromptParams {
            agent,
            prompt: ScheduledPromptId::new(2),
        }),
        Request::AgentAnswer(AnswerParams {
            agent,
            pending: pending(),
            answer: Answer::Approval(approval_answer()),
        }),
        Request::AgentInterrupt(AgentParams { agent }),
        Request::AgentStop(AgentParams { agent }),
        Request::AgentResume(AgentParams { agent }),
        Request::AgentRestart(AgentParams { agent }),
        Request::AgentRemove(AgentParams { agent }),
        Request::AgentClose(AgentParams { agent }),
        Request::AgentHistory(HistoryParams {
            agent,
            before: Some(ItemId::new(40)),
            limit: 50,
        }),
        Request::AgentDetails(AgentParams { agent }),
        Request::AgentSetModel(SetModelParams {
            agent,
            model: "sonnet".to_owned(),
        }),
        Request::AgentSetEffort(SetEffortParams {
            agent,
            effort: Effort::Xhigh,
        }),
        Request::AgentSetMode(SetModeParams {
            agent,
            mode: PermissionMode::BypassPermissions,
        }),
        Request::AgentSetOption(SetOptionParams {
            agent,
            option: AgentOptionId::new("tone".to_owned()),
            value: AgentOptionValue::Choice("dry".to_owned()),
        }),
        Request::AgentRename(RenameParams {
            agent,
            title: "Login form".to_owned(),
        }),
        Request::AgentMark(MarkParams {
            agent,
            mark: Mark::ToHandle,
        }),
        Request::AgentFork(PlaceParams {
            agent,
            folder: PathBuf::from("/work/app_fork"),
            profile: Some(ProfileId::new(2)),
            memory: MemoryCopy::Copy,
        }),
        Request::AgentChangeFolder(PlaceParams {
            agent,
            folder: PathBuf::from("/work/app_moved"),
            profile: None,
            memory: MemoryCopy::Leave,
        }),
        Request::AgentConversation(ConversationParams {
            agent,
            to: Some(ConversationPlace {
                folder: PathBuf::from("/work/app_moved"),
                profile: ProfileId::new(2),
            }),
        }),
        Request::AgentExportStart(ExportStartParams {
            agent,
            action: TransferAction::Move,
            memory: MemoryCopy::Copy,
        }),
        Request::SessionsExportRead(ExportReadParams {
            transfer: TransferId::new(7),
            file: 1,
            offset: 4096,
        }),
        Request::SessionsExportEnd(ExportEndParams {
            transfer: TransferId::new(7),
            outcome: ExportOutcome::Arrived,
        }),
        Request::SessionsImportStart(ImportStartParams {
            conversation: conversation(),
            action: TransferAction::Fork,
            profile: ProfileId::new(2),
            folder: PathBuf::from("/srv/work/app"),
            memory: MemoryCopy::Copy,
        }),
        Request::SessionsImportWrite(ImportWriteParams {
            transfer: TransferId::new(8),
            file: 1,
            offset: 4096,
            data: Base64::encode(b"line"),
        }),
        Request::SessionsImportFinish(TransferParams {
            transfer: TransferId::new(8),
        }),
        Request::SessionsImportCancel(TransferParams {
            transfer: TransferId::new(8),
        }),
        Request::AgentMove(MoveParams {
            agent,
            before: Some(AgentId::new(4)),
        }),
        Request::AgentContextUsage(AgentParams { agent }),
        Request::AgentStopTask(StopTaskParams {
            agent,
            task: BackgroundTaskId::new("task-1".to_owned()),
        }),
        Request::AgentStopProcess(StopProcessParams {
            agent,
            pid: ProcessId::new(4242),
        }),
        Request::AgentMcpStatus(AgentParams { agent }),
        Request::AgentMcpReconnect(McpServerParams {
            agent,
            server: "issues".to_owned(),
        }),
        Request::AgentMcpToggle(McpToggleParams {
            agent,
            server: "issues".to_owned(),
            action: McpToggleAction::Disable,
        }),
        Request::AgentMcpSignIn(McpServerParams {
            agent,
            server: "issues".to_owned(),
        }),
        Request::AgentMcpSignInCallback(McpCallbackParams {
            agent,
            server: "issues".to_owned(),
            callback_url: "http://localhost:50123/callback?code=c1&state=s1".to_owned(),
        }),
        Request::AgentCommands(AgentParams { agent }),
        Request::AgentReloadSkills(AgentParams { agent }),
        Request::AgentReloadPlugins(AgentParams { agent }),
        Request::AgentReadFile(ReadFileParams {
            agent,
            path: PathBuf::from("src/login.rs"),
            ignored: IgnoredSearch::All,
            origin: PathOrigin::Changed,
        }),
        Request::AgentListDir(ListDirParams {
            agent,
            path: PathBuf::from("src"),
        }),
        Request::AgentFindFiles(FindFilesParams {
            agent,
            name: "login".to_owned(),
        }),
        Request::AgentLocateFiles(LocateFilesParams {
            agent,
            paths: vec![PathBuf::from("/srv/projects/shop/flake.nix")],
        }),
        Request::AgentSpeechHints(SpeechHintsParams { agent }),
        Request::AgentGitFile(GitFileParams {
            agent,
            path: PathBuf::from("/srv/app/src/login.rs"),
        }),
        Request::AgentGitBlame(GitFileParams {
            agent,
            path: PathBuf::from("/srv/app/src/login.rs"),
        }),
        Request::AgentGitLog(GitFileParams {
            agent,
            path: PathBuf::from("/srv/app/src/login.rs"),
        }),
        Request::AgentGitShow(GitShowParams {
            agent,
            path: PathBuf::from("/srv/app/src/login.rs"),
            commit: CommitHash::new("9f8e7d6c5b4a39281706f5e4d3c2b1a098765432").unwrap(),
        }),
        Request::AgentGitStatus(AgentParams { agent }),
        Request::AgentTerminalOpen(TerminalOpenParams {
            agent,
            size: TerminalSize { cols: 80, rows: 24 },
            shell: Some(PathBuf::from("/usr/bin/zsh")),
        }),
        Request::AgentTerminals(AgentParams { agent }),
        Request::TerminalAttach(TerminalParams {
            agent: Some(agent),
            terminal: TerminalId::new(2),
        }),
        Request::TerminalDetach(TerminalParams {
            agent: Some(agent),
            terminal: TerminalId::new(2),
        }),
        Request::TerminalInput(TerminalInputParams {
            agent: Some(agent),
            terminal: TerminalId::new(2),
            data: "ls\r".to_owned(),
            answer: false,
        }),
        Request::TerminalResize(TerminalResizeParams {
            agent: Some(agent),
            terminal: TerminalId::new(2),
            size: TerminalSize {
                cols: 120,
                rows: 40,
            },
        }),
        Request::TerminalClose(TerminalParams {
            agent: Some(agent),
            terminal: TerminalId::new(2),
        }),
        Request::TerminalShare(TerminalShareParams {
            agent,
            terminal: TerminalId::new(2),
            shared: true,
        }),
        Request::TerminalRename(TerminalRenameParams {
            agent: Some(agent),
            terminal: TerminalId::new(2),
            name: Some("tests".to_owned()),
        }),
        Request::TerminalListShared(AgentParams { agent }),
        Request::TerminalReadText(TerminalReadParams {
            agent,
            terminal: TerminalId::new(2),
            lines: 200,
            since: Some(TerminalCursor {
                instance: 0x5eed,
                offset: 4096,
            }),
            wait_ms: Some(30_000),
        }),
        Request::McpRemove(McpRemoveParams {
            agent,
            server: "issues".to_owned(),
            scope: McpScope::Project,
        }),
        Request::SettingsSet(settings()),
        Request::DaemonSetClaudeCommand(ClaudeCommandParams {
            command: Some("direnv exec . claude".to_owned()),
        }),
        Request::SessionsList,
        Request::SessionsResume(SessionResumeParams {
            session: session_id(),
            profile: work_profile().id,
        }),
        Request::SessionsSearch(SessionSearchParams {
            search: SessionSearchId::new(4),
            profile: work_profile().id,
            query: "login form".to_owned(),
            scope: SearchScope::PromptsAndAnswers,
        }),
        Request::SessionsSearchCancel,
        Request::SessionsLookup(SessionLookupParams {
            session: session_id(),
        }),
        Request::SessionsOlder(SessionsOlderParams {
            profile: work_profile().id,
            after: Some(SessionCursor {
                last_activity: at(1_700_000_500_000),
                id: session_id(),
            }),
        }),
        Request::FoldersList(FoldersListParams {
            path: PathBuf::from("/srv/projects"),
        }),
        Request::ClaudeDefaults(ClaudeDefaultsParams {
            profile: work_profile().id,
            folder: PathBuf::from("/srv/projects/shop"),
            model: Some("opus".to_owned()),
        }),
        Request::MachineLoad,
        Request::MachineHarnesses,
        Request::MachineUpdateHarness(HarnessParams {
            harness: HarnessKind::ClaudeCode,
        }),
        Request::MachineTerminalOpen(machine_terminal_open()),
        Request::MachineTerminals,
        Request::ProfilesList,
        Request::ProfilesAdd(ProfileAddParams {
            name: "Work".to_owned(),
            folder: None,
            credentials: CredentialSource::SignIn,
            harness: HarnessKind::ClaudeCode,
            program: None,
            model_server: None,
            model_server_login: ModelServerLogin::Placeholder,
        }),
        Request::ProfilesChange(ProfileChangeParams {
            profile: work_profile().id,
            name: Some("Client work".to_owned()),
            credentials: None,
            program: None,
            model_server: None,
            model_server_login: None,
        }),
        Request::ProfilesRemove(ProfileParams {
            profile: work_profile().id,
        }),
        Request::ProfilesRefreshUsage(ProfileParams {
            profile: work_profile().id,
        }),
        Request::ProfilesResetSpend(ProfileParams {
            profile: work_profile().id,
        }),
        Request::ProfilesModels(ProfileParams {
            profile: ProfileId::new(2),
        }),
        Request::ProfilesSignIn(ProfileParams {
            profile: work_profile().id,
        }),
        Request::ProfilesSignInCancel(ProfileParams {
            profile: work_profile().id,
        }),
        Request::ModelServersList,
        Request::ModelServersAdd(server_settings()),
        Request::ModelServersChange(ModelServerChangeParams {
            server: ModelServerId::new(2),
            settings: server_settings(),
        }),
        Request::ModelServersRemove(ModelServerParams {
            server: ModelServerId::new(2),
        }),
        Request::ModelServersStart(ModelServerParams {
            server: ModelServerId::new(2),
        }),
        Request::ModelServersStop(ModelServerParams {
            server: ModelServerId::new(2),
        }),
        Request::TasksList,
        Request::TasksSave(TaskSaveParams {
            task: Some(TaskId::new(2)),
            spec: task_spec(),
            images: Some(vec![image()]),
        }),
        Request::TasksRemove(TaskParams {
            task: TaskId::new(2),
        }),
        Request::TasksRunNow(TaskParams {
            task: TaskId::new(2),
        }),
        Request::TasksSetPaused(TaskPauseParams {
            task: TaskId::new(2),
            paused: true,
        }),
        Request::TasksImages(TaskParams {
            task: TaskId::new(2),
        }),
    ]
}

fn task_spec() -> TaskSpec {
    TaskSpec {
        name: "Deps update".to_owned(),
        prompt: "Update the dependencies, run the tests, and commit.".to_owned(),
        model: Some("sonnet".to_owned()),
        effort: Some(Effort::High),
        mode: Some(PermissionMode::AcceptEdits),
        runs_in: RunsIn::NewAgent {
            profile: work_profile().id,
            folder: PathBuf::from("/srv/projects/shop"),
            if_last_run_works: LastRunWorks::Skip,
            keep: KeepRuns::LastFive,
        },
        when: Schedule::Weekly {
            days: vec![Weekday::Monday, Weekday::Friday],
            time: TaskTime::new(2, 0),
        },
        zone: TaskZone {
            name: Some("Europe/Paris".to_owned()),
            offset_seconds: 3600,
        },
        if_missed: MissedRun::RunOnce,
    }
}

/// One task per kind of schedule, of place and of outcome.
fn tasks() -> Vec<Task> {
    let picked = TaskSpec {
        runs_in: RunsIn::Agent {
            agent: agent(),
            if_agent_works: AgentWorks::SendAfterTurn,
        },
        when: Schedule::Hourly {
            every: 3,
            from: TaskTime::new(8, 30),
        },
        ..task_spec()
    };
    let once = TaskSpec {
        when: Schedule::Once {
            date: TaskDate::new(2026, 12, 15),
            time: TaskTime::new(9, 0),
        },
        ..task_spec()
    };
    let daily = TaskSpec {
        when: Schedule::Daily {
            time: TaskTime::new(7, 0),
        },
        ..task_spec()
    };
    vec![
        Task {
            id: TaskId::new(2),
            spec: task_spec(),
            paused: false,
            paused_because: None,
            next_run: Some(at(1_700_010_060_000)),
            last_run: Some(TaskRun {
                at: at(1_700_000_000_000),
                outcome: RunOutcome::Started { agent: agent() },
            }),
            runs: vec![
                TaskRun {
                    at: at(1_700_000_000_000),
                    outcome: RunOutcome::Started { agent: agent() },
                },
                TaskRun {
                    at: at(1_699_913_600_000),
                    outcome: RunOutcome::Failed {
                        reason: "the agent did not start".to_owned(),
                    },
                },
            ],
            image_count: 0,
        },
        Task {
            id: TaskId::new(3),
            spec: picked,
            paused: true,
            paused_because: Some("its agent was closed".to_owned()),
            next_run: None,
            last_run: Some(TaskRun {
                at: at(1_700_000_000_000),
                outcome: RunOutcome::Skipped {
                    reason: "the agent was working".to_owned(),
                },
            }),
            runs: Vec::new(),
            image_count: 2,
        },
        Task {
            id: TaskId::new(4),
            spec: once,
            paused: false,
            paused_because: None,
            next_run: None,
            last_run: Some(TaskRun {
                at: at(1_700_000_000_000),
                outcome: RunOutcome::Failed {
                    reason: "the folder /srv/projects/shop no longer exists".to_owned(),
                },
            }),
            runs: Vec::new(),
            image_count: 0,
        },
        Task {
            id: TaskId::new(5),
            spec: daily,
            paused: false,
            paused_because: None,
            next_run: Some(at(1_700_010_060_000)),
            last_run: None,
            runs: Vec::new(),
            image_count: 0,
        },
    ]
}

fn speech_hints_file() -> SpeechHintsFile {
    SpeechHintsFile {
        path: PathBuf::from("/srv/projects/shop/.yetack/speech-hints.txt"),
        text: "# Names in the shop\ncheckout_cart\nInvoiceMaker\n".to_owned(),
    }
}

fn dir_listing() -> DirListing {
    DirListing {
        path: PathBuf::from("/srv/projects/shop/src"),
        entries: vec![
            DirEntry {
                name: "forms".to_owned(),
                kind: EntryKind::Folder,
                size: None,
                link: EntryLink::Direct,
                ignore: GitIgnore::Ignored,
            },
            DirEntry {
                name: "login.rs".to_owned(),
                kind: EntryKind::File,
                size: Some(2_048),
                link: EntryLink::Direct,
                ignore: GitIgnore::Kept,
            },
            DirEntry {
                name: "shared".to_owned(),
                kind: EntryKind::Other,
                size: None,
                link: EntryLink::SymbolicLink,
                ignore: GitIgnore::Kept,
            },
        ],
        completeness: Completeness::Complete,
    }
}

fn answers() -> Vec<Answer> {
    vec![
        Answer::Approval(ApprovalAnswer {
            decision: ApprovalDecision::Allow,
            message: None,
            always: None,
        }),
        Answer::Approval(approval_answer()),
        Answer::Question {
            answers: question_answers(),
        },
        Answer::Decline,
        Answer::Plan(plan_answer()),
    ]
}

/// A server of 64 cores where one agent builds and another waits, over two samples.
/// The one harness, in each state its install and its update can be in.
fn harnesses() -> Vec<MachineHarness> {
    let installed = HarnessInstall::Installed {
        version: HarnessVersion::new("9.9.9".to_owned()),
    };
    [
        (installed.clone(), HarnessUpdate::NotRun),
        (installed.clone(), HarnessUpdate::Running),
        (installed.clone(), HarnessUpdate::Updated),
        (
            installed.clone(),
            HarnessUpdate::Unchanged {
                output: "Claude Code is up to date (9.9.9)".to_owned(),
            },
        ),
        (
            installed,
            HarnessUpdate::Failed {
                error: "claude update failed: no network".to_owned(),
            },
        ),
        (
            HarnessInstall::Unknown {
                error: "cannot run claude: program not found".to_owned(),
            },
            HarnessUpdate::NotRun,
        ),
    ]
    .map(|(install, update)| MachineHarness {
        kind: HarnessKind::ClaudeCode,
        install,
        update,
    })
    .to_vec()
}

fn machine_load() -> MachineLoad {
    MachineLoad {
        taken_at: at(1_700_000_003_000),
        server: ServerLoad {
            cores: 64,
            cpu: Cores::new(46.5),
            memory_used_bytes: 312_000_000_000,
            memory_total_bytes: 540_000_000_000,
            load_average: Some(LoadAverage {
                one_minute: 43.5,
                five_minutes: 38.25,
                fifteen_minutes: 30.0,
            }),
        },
        agents: vec![
            AgentLoad {
                agent: agent(),
                cpu: Cores::new(18.5),
                memory_bytes: 22_000_000_000,
                processes: 14,
                heaviest: vec![CommandLoad {
                    pid: ProcessId::new(4242),
                    command: "rustc --crate-name shop_api --edition=2024".to_owned(),
                    cpu: Cores::new(7.75),
                    memory_bytes: 6_000_000_000,
                }],
                harness: Some(HarnessLoad {
                    cpu: Cores::new(1.25),
                    memory_bytes: 9_000_000_000,
                    running_seconds: 19_200,
                    cpu_seconds: 2_340,
                }),
            },
            AgentLoad {
                agent: AgentId::new(4),
                cpu: Cores::new(0.0),
                memory_bytes: 400_000_000,
                processes: 1,
                heaviest: Vec::new(),
                harness: None,
            },
        ],
        others: ResourceUse {
            cpu: Cores::new(28.0),
            memory_bytes: 289_600_000_000,
        },
        history: LoadHistory {
            server: vec![
                ServerPoint {
                    taken_at: at(1_700_000_000_000),
                    cpu: Cores::new(44.0),
                },
                ServerPoint {
                    taken_at: at(1_700_000_003_000),
                    cpu: Cores::new(46.5),
                },
            ],
            agents: vec![
                AgentHistory {
                    agent: agent(),
                    cpu: vec![Some(Cores::new(16.0)), Some(Cores::new(18.5))],
                },
                AgentHistory {
                    agent: AgentId::new(4),
                    cpu: vec![None, Some(Cores::new(0.0))],
                },
            ],
        },
    }
}

fn git_commit() -> Commit {
    Commit {
        hash: CommitHash::new("9f8e7d6c5b4a39281706f5e4d3c2b1a098765432").unwrap(),
        title: "Fix the login form".to_owned(),
        body: "The form now checks the e-mail address.".to_owned(),
        author: "Dev".to_owned(),
        time: at(1_700_000_000_000),
    }
}

fn past_session() -> PastSession {
    PastSession {
        id: session_id(),
        title: "Fix the login form".to_owned(),
        folder: PathBuf::from("/srv/projects/shop"),
        last_activity: at(1_700_000_500_000),
        turns: 7,
        first_prompt: Some("The login form forgets the email after an error".to_owned()),
        profile: work_profile().id,
    }
}

fn session_matches() -> Vec<SessionMatch> {
    vec![SessionMatch {
        session: past_session(),
        line: MatchedLine {
            speaker: Speaker::Agent,
            before: "…the ".to_owned(),
            matched: "Login form".to_owned(),
            after: " keeps the email now…".to_owned(),
        },
    }]
}

/// One body of every kind.
fn response_bodies() -> Vec<ResponseBody> {
    vec![
        ResponseBody::Done,
        ResponseBody::CancelledPrompt { prompt: prompt() },
        ResponseBody::AgentStarted { agent: agent() },
        ResponseBody::Conversation(ConversationSize {
            bytes: 5012,
            notes: Notes::Apart,
        }),
        ResponseBody::ExportStarted {
            transfer: TransferId::new(7),
            conversation: conversation(),
        },
        ResponseBody::TransferChunk {
            data: Base64::encode(b"line"),
        },
        ResponseBody::ImportStarted {
            transfer: TransferId::new(8),
        },
        ResponseBody::History(HistoryPage {
            items: items(),
            older_items: OlderItems::Exist,
            ancestors: Vec::new(),
        }),
        ResponseBody::Details {
            details: Box::new(details()),
            last_seq: Some(Seq::new(41)),
        },
        ResponseBody::Details {
            details: Box::default(),
            last_seq: None,
        },
        ResponseBody::ContextUsage(context_usage()),
        ResponseBody::McpServers {
            servers: mcp_servers(),
        },
        ResponseBody::McpSignIn(McpSignIn::NotNeeded),
        ResponseBody::CodeSignIn {
            url: "https://example.com/device".to_owned(),
            code: "ABCD-1234".to_owned(),
        },
        ResponseBody::Models(HarnessModels {
            models: vec![HarnessModel {
                model: "model-large".to_owned(),
                name: "Model Large".to_owned(),
                efforts: vec![Effort::Low, Effort::Ultra],
                default_effort: Some(Effort::Low),
            }],
            default_model: Some("model-large".to_owned()),
            default_effort: None,
        }),
        ResponseBody::McpSignIn(McpSignIn::InBrowser {
            url: "https://claude.example/connect".to_owned(),
        }),
        ResponseBody::McpSignIn(McpSignIn::Callback {
            url: "https://issues.example/authorize?state=s1".to_owned(),
            port: Some(50123),
        }),
        ResponseBody::Commands {
            commands: commands(),
        },
        ResponseBody::SkillsReloaded {
            skills: 14,
            changes: CommandChanges {
                added: vec!["ship-check".to_owned()],
                removed: Vec::new(),
            },
        },
        ResponseBody::PluginsReloaded {
            plugins: 3,
            errors: 1,
            changes: CommandChanges {
                added: vec!["notes:search".to_owned()],
                removed: vec!["notes:find".to_owned()],
            },
        },
        ResponseBody::TerminalOpened {
            terminal: TerminalId::new(2),
        },
        ResponseBody::Terminals {
            terminals: vec![
                TerminalInfo {
                    terminal: TerminalId::new(2),
                    title: "zsh".to_owned(),
                    exited: Some(TerminalExit { code: Some(0) }),
                    shared: false,
                    name: None,
                },
                TerminalInfo {
                    terminal: TerminalId::new(3),
                    title: "bash".to_owned(),
                    exited: Some(TerminalExit { code: None }),
                    shared: false,
                    name: None,
                },
                TerminalInfo {
                    terminal: TerminalId::new(4),
                    title: "fish".to_owned(),
                    exited: None,
                    shared: true,
                    name: Some("tests".to_owned()),
                },
            ],
            shells: vec![
                ShellChoice {
                    program: PathBuf::from("/usr/bin/bash"),
                    name: "bash".to_owned(),
                    default: true,
                },
                ShellChoice {
                    program: PathBuf::from("/usr/bin/zsh"),
                    name: "zsh".to_owned(),
                    default: false,
                },
            ],
        },
        machine_terminals(),
        ResponseBody::TerminalScreen {
            offset: 4096,
            data: "bHMK".to_owned(),
            sizes: vec![
                TerminalSizeAt {
                    offset: 0,
                    size: TerminalSize { cols: 80, rows: 24 },
                },
                TerminalSizeAt {
                    offset: 4098,
                    size: TerminalSize {
                        cols: 120,
                        rows: 40,
                    },
                },
            ],
            tells_sizes: false,
        },
        ResponseBody::SharedTerminals {
            terminals: vec![TerminalInfo {
                terminal: TerminalId::new(4),
                title: "fish".to_owned(),
                exited: None,
                shared: true,
                name: None,
            }],
        },
        ResponseBody::TerminalText {
            lines: vec!["$ cargo test".to_owned(), "test result: ok".to_owned()],
            total_lines: 120,
            read: TextRead::SinceLost,
            cursor: TerminalCursor {
                instance: 0x5eed,
                offset: 4200,
            },
            exited: None,
        },
        ResponseBody::File {
            path: Some(PathBuf::from("/srv/projects/shop/src/main.rs")),
            text: "fn main() {}\n".to_owned(),
            edits: Some(vec![edit()]),
            ignored: false,
        },
        ResponseBody::Image {
            path: PathBuf::from("/srv/projects/shop/docs/cart.png"),
            image: image(),
            ignored: true,
        },
        ResponseBody::Pdf {
            path: PathBuf::from("/srv/projects/shop/docs/invoice.pdf"),
            data: Base64::new("JVBERi0=".to_owned()),
            ignored: false,
        },
        ResponseBody::Directory(dir_listing()),
        ResponseBody::FileMatches {
            matches: vec![
                PathBuf::from("/srv/projects/shop/src/login.rs"),
                PathBuf::from("/srv/projects/shop_feature/src/login.rs"),
            ],
        },
        ResponseBody::IgnoredFileMatches {
            matches: vec![FoundFile {
                path: PathBuf::from("/srv/projects/shop/.db/orders.sql"),
                modified: Some(Timestamp::from_unix_millis(1_000)),
                bytes: Some(4_096),
            }],
            cut_short: false,
        },
        ResponseBody::FileLocations {
            locations: vec![
                FileLocation {
                    path: PathBuf::from("/srv/projects/shop/flake.nix"),
                    now: FileNow::Moved {
                        to: PathBuf::from("/srv/projects/shop/nix/flake.nix"),
                    },
                },
                FileLocation {
                    path: PathBuf::from("/srv/projects/shop/src/login.rs"),
                    now: FileNow::Here,
                },
                FileLocation {
                    path: PathBuf::from("/srv/projects/shop/mod.rs"),
                    now: FileNow::Several,
                },
                FileLocation {
                    path: PathBuf::from("/srv/projects/shop/old.rs"),
                    now: FileNow::Gone,
                },
            ],
        },
        ResponseBody::FileNotFound {
            ignored: IgnoredSearched::CutShort {
                files: 2_100_000,
                seconds: 15,
            },
        },
        ResponseBody::SpeechHints {
            file: Some(speech_hints_file()),
            folder: PathBuf::from("/srv/projects/shop"),
        },
        ResponseBody::GitFile(GitFile::Committed {
            head: git_commit(),
            text: "fn login() {}".to_owned(),
        }),
        ResponseBody::GitBlame(GitBlame {
            head: git_commit().hash,
            commits: vec![git_commit()],
            runs: vec![BlameRun {
                start: 1,
                count: 1,
                commit: 0,
            }],
        }),
        ResponseBody::GitLog {
            entries: vec![LogEntry {
                commit: git_commit(),
                counts: Some(LineCounts {
                    added: 3,
                    removed: 1,
                }),
            }],
        },
        ResponseBody::GitCommitFile(GitCommitFile {
            commit: git_commit(),
            texts: CommitTexts::Text {
                before: None,
                after: Some("fn login() {}".to_owned()),
            },
            on_remote: OnRemote::Held,
        }),
        ResponseBody::GitStatus(GitStatus {
            checkouts: vec![CheckoutState {
                root: PathBuf::from("/srv/projects/shop"),
                remote: Some(Remote {
                    name: "origin".to_owned(),
                    repository: Repository::from_remote("git@github.com:acme/shop.git"),
                    unpushed: vec![git_commit().hash],
                    unpushed_completeness: Completeness::Complete,
                }),
                kind: CheckoutKind::MainWorktree,
                branch: BranchState {
                    name: Some("main".to_owned()),
                    head: Some(git_commit()),
                    upstream: Some(Upstream {
                        name: "origin/main".to_owned(),
                        ahead: 1,
                        behind: 0,
                    }),
                },
                files: vec![FileStatus {
                    path: PathBuf::from("/srv/projects/shop/src/login.rs"),
                    change: FileChange::Modified,
                    counts: Some(LineCounts {
                        added: 3,
                        removed: 1,
                    }),
                }],
                completeness: Completeness::Complete,
            }],
        }),
        ResponseBody::Sessions {
            sessions: vec![past_session()],
            totals: Some(vec![SessionCount {
                profile: work_profile().id,
                sessions: 540,
            }]),
        },
        ResponseBody::SessionSearchEnded(SessionSearchEnd {
            search: SessionSearchId::new(4),
            searched: 312,
            total: 540,
            found: session_matches(),
            outcome: SearchOutcome::TimeLimit { seconds: 20 },
        }),
        ResponseBody::MachineLoad(machine_load()),
        ResponseBody::Harnesses {
            harnesses: harnesses(),
        },
        ResponseBody::ClaudeDefaults(ClaudeDefaults {
            model: Some("claude-opus-5-5".to_owned()),
            effort: Some(Effort::High),
        }),
        ResponseBody::Profiles {
            profiles: vec![
                ProfileState {
                    profile: default_profile(),
                    sign_in: SignIn::SignedIn,
                    sign_in_command: "claude".to_owned(),
                    console_sign_in_command: None,
                    login: None,
                    spend: None,
                    route: ClaudeRoute::Anthropic,
                },
                work_profile_state(),
            ],
            environment_credentials: EnvironmentCredentials::Set,
        },
        ResponseBody::Profile(work_profile_state()),
        ResponseBody::Tasks { tasks: tasks() },
        ResponseBody::Task(Box::new(tasks().remove(0))),
        ResponseBody::TaskImages {
            images: vec![image()],
        },
    ]
}

/// One event of every kind.
fn events() -> Vec<Event> {
    let mut events = vec![
        Event::AgentAdded(idle_summary()),
        Event::AgentUpdated(summary()),
        Event::AgentRemoved { agent: agent() },
    ];
    for item in items() {
        events.push(Event::TranscriptAppended {
            agent: agent(),
            item: item.clone(),
        });
        events.push(Event::TranscriptChanged {
            agent: agent(),
            item,
        });
    }
    events.extend([
        Event::DetailsChanged {
            agent: agent(),
            details: details(),
        },
        Event::DetailsChanged {
            agent: agent(),
            details: AgentDetails::default(),
        },
        Event::DetailsUpdated {
            agent: agent(),
            changes: details_changes(),
        },
        Event::DetailsUpdated {
            agent: agent(),
            changes: Vec::new(),
        },
        Event::CommandsChanged {
            agent: agent(),
            commands: commands(),
        },
        Event::PlanUsageChanged(plan_usage()),
        Event::SettingsChanged(settings()),
        Event::ProfilePlanUsageChanged(ProfilePlanUsage {
            profile: work_profile().id,
            usage: plan_usage(),
        }),
        Event::ProfileSignInEnded {
            profile: work_profile().id,
            error: Some("The code expired".to_owned()),
        },
        Event::ProfileSpendChanged {
            profile: work_profile().id,
            spend: work_spend(),
        },
        Event::ProfilesChanged {
            profiles: vec![default_profile(), work_profile()],
        },
        Event::ClaudeCommandChanged {
            command: Some("direnv exec . claude".to_owned()),
        },
    ]);
    events
}

fn client_messages() -> Vec<ClientMessage> {
    let mut messages = vec![
        ClientMessage::Hello {
            protocol_version: PROTOCOL_VERSION,
            last_seq: None,
            heartbeat: false,
            attached_output_only: false,
        },
        ClientMessage::Hello {
            protocol_version: PROTOCOL_VERSION,
            last_seq: Some(Seq::new(41)),
            heartbeat: true,
            attached_output_only: true,
        },
    ];
    let mut requests = requests();
    for answer in answers() {
        requests.push(Request::AgentAnswer(AnswerParams {
            agent: agent(),
            pending: pending(),
            answer,
        }));
    }
    for (raw, request) in (1..).zip(requests) {
        messages.push(ClientMessage::Request {
            id: RequestId::new(raw),
            request: Box::new(request),
        });
    }
    messages.push(ClientMessage::Pong);
    messages
}

fn server_messages() -> Vec<ServerMessage> {
    let mut messages = vec![
        ServerMessage::Welcome {
            protocol_version: PROTOCOL_VERSION,
            daemon_version: ReleaseVersion::new("0.1.0".to_owned()),
            daemon_commit: Some(commit()),
            catchup: Catchup::Replay,
            replayed_through: Some(Seq::new(41)),
            agent_tools: true,
            agent_session: Some(AgentId::new(3)),
            claude_command: None,
            home: None,
            daemon_id: daemon_id(),
            harnesses: vec![HarnessInfo {
                kind: HarnessKind::ClaudeCode,
                capabilities: Capability::VARIANTS.to_vec(),
            }],
        },
        ServerMessage::Welcome {
            protocol_version: PROTOCOL_VERSION,
            daemon_version: ReleaseVersion::new("0.1.0".to_owned()),
            daemon_commit: Some(commit()),
            catchup: Catchup::Replay,
            replayed_through: None,
            agent_tools: false,
            agent_session: None,
            claude_command: None,
            home: None,
            daemon_id: daemon_id(),
            harnesses: Vec::new(),
        },
        ServerMessage::Welcome {
            protocol_version: PROTOCOL_VERSION,
            daemon_version: ReleaseVersion::new("0.1.0".to_owned()),
            daemon_commit: None,
            catchup: Catchup::Snapshot(snapshot()),
            replayed_through: None,
            agent_tools: false,
            agent_session: None,
            claude_command: None,
            home: None,
            daemon_id: daemon_id(),
            harnesses: Vec::new(),
        },
        ServerMessage::Refused {
            reason: "the daemon speaks protocol 2".to_owned(),
            daemon_version: Some(ReleaseVersion::new("0.1.0".to_owned())),
            daemon_commit: Some(commit()),
        },
        ServerMessage::Refused {
            reason: "the daemon speaks protocol 2".to_owned(),
            daemon_version: None,
            daemon_commit: None,
        },
    ];
    for (raw, body) in (1..).zip(response_bodies()) {
        messages.push(ServerMessage::Response {
            id: RequestId::new(raw),
            result: ResponseResult::Ok(body),
        });
    }
    for &code in ErrorCode::VARIANTS {
        messages.push(ServerMessage::Response {
            id: RequestId::new(99),
            result: ResponseResult::Error(ErrorBody::new(code, "it failed".to_owned())),
        });
    }
    for (raw, event) in (42..).zip(events()) {
        messages.push(ServerMessage::Event(EventRecord {
            seq: Seq::new(raw),
            event,
        }));
    }
    for change in terminal_changes() {
        messages.push(ServerMessage::Terminal(TerminalUpdate {
            agent: Some(agent()),
            terminal: TerminalId::new(2),
            change,
        }));
    }
    for bytes in [None, Some(ByteCount { done: 3, total: 8 })] {
        messages.push(ServerMessage::MoveProgress(MoveProgress {
            agent: agent(),
            action: TransferAction::Move,
            steps: MoveStep::VARIANTS.to_vec(),
            step: MoveStep::Copy,
            bytes,
        }));
    }
    messages.push(ServerMessage::TasksChanged { tasks: tasks() });
    messages.push(ServerMessage::ModelServersChanged {
        servers: model_servers(),
    });
    messages.push(ServerMessage::HarnessesChanged {
        harnesses: harnesses(),
    });
    messages.push(ServerMessage::SessionSearch(SessionSearchProgress {
        search: SessionSearchId::new(4),
        searched: 212,
        total: 540,
        found: session_matches(),
    }));
    messages.push(ServerMessage::Ping);
    messages
}

fn terminal_changes() -> Vec<TerminalChange> {
    vec![
        TerminalChange::Opened {
            title: "zsh".to_owned(),
        },
        TerminalChange::Output {
            offset: 4096,
            data: "bHMK".to_owned(),
        },
        TerminalChange::Resized {
            offset: 4100,
            size: TerminalSize { cols: 50, rows: 30 },
        },
        TerminalChange::Exited { code: Some(1) },
        TerminalChange::Exited { code: None },
        TerminalChange::Shared { shared: true },
        TerminalChange::Renamed {
            name: Some("tests".to_owned()),
        },
        TerminalChange::Renamed { name: None },
        TerminalChange::Closed,
    ]
}

/// Serializes, deserializes, and checks that both the value and its JSON come back unchanged.
fn assert_round_trips<T: Serialize + DeserializeOwned + PartialEq + Debug>(value: &T) {
    let json = serde_json::to_string(value).unwrap();
    let back: T = serde_json::from_str(&json).unwrap_or_else(|error| panic!("{json}: {error}"));
    assert_eq!(&back, value, "{json}");
    assert_eq!(serde_json::to_string(&back).unwrap(), json);
}

/// Checks that `value` serializes to `expected`, and that `expected` deserializes to `value`.
fn assert_wire<T: Serialize + DeserializeOwned + PartialEq + Debug>(value: &T, expected: Value) {
    assert_eq!(serde_json::to_value(value).unwrap(), expected);
    let back: T = serde_json::from_value(expected).unwrap();
    assert_eq!(&back, value);
}

/// The JSON text of each variant of a word enum.
fn words<T: Serialize + VariantArray>() -> Vec<String> {
    let mut words = Vec::new();
    for variant in T::VARIANTS {
        let Value::String(word) = serde_json::to_value(variant).unwrap() else {
            panic!("a word enum serializes to a string");
        };
        words.push(word);
    }
    words
}

/// The value of the `key` field of each value's JSON object.
fn tags<T: Serialize>(values: &[T], key: &str) -> Vec<String> {
    let mut tags = Vec::new();
    for value in values {
        let json = serde_json::to_value(value).unwrap();
        let Some(Value::String(tag)) = json.get(key) else {
            panic!("no `{key}` in {json}");
        };
        if !tags.contains(tag) {
            tags.push(tag.clone());
        }
    }
    tags
}

#[test]
fn every_client_message_round_trips() {
    for message in client_messages() {
        assert_round_trips(&message);
    }
}

#[test]
fn every_server_message_round_trips() {
    for message in server_messages() {
        assert_round_trips(&message);
    }
}

#[test]
fn the_samples_cover_every_method() {
    let methods: Vec<Method> = requests().iter().map(Request::method).collect();

    assert_eq!(methods, Method::VARIANTS);
}

#[test]
fn method_names_are_pinned() {
    let names: Vec<&str> = Method::VARIANTS
        .iter()
        .map(|&method| method.as_str())
        .collect();

    assert_eq!(
        names,
        [
            "agent.start",
            "agent.prompt",
            "agent.cancel_queued",
            "agent.send_queued",
            "agent.schedule_prompt",
            "agent.cancel_scheduled",
            "agent.send_scheduled",
            "agent.answer",
            "agent.interrupt",
            "agent.stop",
            "agent.resume",
            "agent.restart",
            "agent.remove",
            "agent.close",
            "agent.history",
            "agent.details",
            "agent.set_model",
            "agent.set_effort",
            "agent.set_mode",
            "agent.set_option",
            "agent.rename",
            "agent.mark",
            "agent.fork",
            "agent.change_folder",
            "agent.conversation",
            "agent.export_start",
            "sessions.export_read",
            "sessions.export_end",
            "sessions.import_start",
            "sessions.import_write",
            "sessions.import_finish",
            "sessions.import_cancel",
            "agent.move",
            "agent.context_usage",
            "agent.stop_task",
            "agent.stop_process",
            "agent.mcp_status",
            "agent.mcp_reconnect",
            "agent.mcp_toggle",
            "agent.mcp_sign_in",
            "agent.mcp_sign_in_callback",
            "agent.commands",
            "agent.reload_skills",
            "agent.reload_plugins",
            "agent.read_file",
            "agent.list_dir",
            "agent.find_files",
            "agent.locate_files",
            "agent.speech_hints",
            "agent.git_file",
            "agent.git_blame",
            "agent.git_log",
            "agent.git_show",
            "agent.git_status",
            "agent.terminal_open",
            "agent.terminals",
            "terminal.attach",
            "terminal.detach",
            "terminal.input",
            "terminal.resize",
            "terminal.close",
            "terminal.share",
            "terminal.rename",
            "terminal.list_shared",
            "terminal.read_text",
            "mcp.remove",
            "settings.set",
            "daemon.set_claude_command",
            "sessions.list",
            "sessions.resume",
            "sessions.search",
            "sessions.search_cancel",
            "sessions.lookup",
            "sessions.older",
            "folders.list",
            "claude.defaults",
            "machine.load",
            "machine.harnesses",
            "machine.update_harness",
            "machine.terminal_open",
            "machine.terminals",
            "profiles.list",
            "profiles.add",
            "profiles.change",
            "profiles.remove",
            "profiles.refresh_usage",
            "profiles.reset_spend",
            "profiles.models",
            "profiles.sign_in",
            "profiles.sign_in_cancel",
            "model_servers.list",
            "model_servers.add",
            "model_servers.change",
            "model_servers.remove",
            "model_servers.start",
            "model_servers.stop",
            "tasks.list",
            "tasks.save",
            "tasks.remove",
            "tasks.run_now",
            "tasks.set_paused",
            "tasks.images",
        ]
    );
}

#[test]
fn each_request_writes_its_method_name() {
    let written: Vec<String> = tags(&requests(), "method");
    let names: Vec<String> = Method::VARIANTS.iter().map(ToString::to_string).collect();

    assert_eq!(written, names);
}

#[test]
fn message_and_body_tags_are_pinned() {
    assert_eq!(
        tags(&client_messages(), "type"),
        ["hello", "request", "pong"]
    );
    assert_eq!(
        tags(&server_messages(), "type"),
        [
            "welcome",
            "refused",
            "response",
            "event",
            "terminal",
            "move_progress",
            "tasks_changed",
            "model_servers_changed",
            "harnesses_changed",
            "session_search",
            "ping"
        ]
    );
    assert_eq!(
        tags(&terminal_changes(), "type"),
        [
            "opened", "output", "resized", "exited", "shared", "renamed", "closed"
        ]
    );
    assert_eq!(
        tags(&[Catchup::Replay, Catchup::Snapshot(snapshot())], "type"),
        ["replay", "snapshot"]
    );
    let searched = [
        IgnoredSearched::Quick,
        IgnoredSearched::All { files: 3 },
        IgnoredSearched::CutShort {
            files: 3,
            seconds: 15,
        },
    ];
    assert_eq!(tags(&searched, "searched"), ["quick", "all", "cut_short"]);
    assert_eq!(
        tags(&response_bodies(), "type"),
        [
            "done",
            "cancelled_prompt",
            "agent_started",
            "conversation",
            "export_started",
            "transfer_chunk",
            "import_started",
            "history",
            "details",
            "context_usage",
            "mcp_servers",
            "mcp_sign_in",
            "code_sign_in",
            "models",
            "commands",
            "skills_reloaded",
            "plugins_reloaded",
            "terminal_opened",
            "terminals",
            "machine_terminals",
            "terminal_screen",
            "shared_terminals",
            "terminal_text",
            "file",
            "image",
            "pdf",
            "directory",
            "file_matches",
            "ignored_file_matches",
            "file_locations",
            "file_not_found",
            "speech_hints",
            "git_file",
            "git_blame",
            "git_log",
            "git_commit_file",
            "git_status",
            "sessions",
            "session_search_ended",
            "machine_load",
            "harnesses",
            "claude_defaults",
            "profiles",
            "profile",
            "tasks",
            "task",
            "task_images",
        ]
    );
    assert_eq!(
        tags(&events(), "type"),
        [
            "agent_added",
            "agent_updated",
            "agent_removed",
            "transcript_appended",
            "transcript_changed",
            "details_changed",
            "details_updated",
            "commands_changed",
            "plan_usage_changed",
            "settings_changed",
            "profile_plan_usage_changed",
            "profile_sign_in_ended",
            "profile_spend_changed",
            "profiles_changed",
            "claude_command_changed",
        ]
    );
    assert_eq!(
        tags(&bodies(), "type"),
        [
            "user_message",
            "assistant_text",
            "thinking",
            "tool_call",
            "subagent",
            "approval",
            "question",
            "plan",
            "turn_end",
            "notice",
        ]
    );
    assert_eq!(
        tags(&details_changes(), "part"),
        [
            "tasks",
            "background_tasks",
            "changed_files",
            "context",
            "mcp_servers",
            "waiting_prompts",
            "scheduled_prompts",
            "options",
            "subagents",
        ]
    );
    assert_eq!(
        tags(&answers(), "type"),
        ["approval", "question", "decline", "plan"]
    );
    assert_eq!(
        tags(
            &[
                AnswerState::Waiting,
                AnswerState::Answered(plan_answer()),
                AnswerState::Cancelled,
            ],
            "state",
        ),
        ["waiting", "answered", "cancelled"]
    );
    assert_eq!(
        tags(
            &[
                GitFile::Outside,
                GitFile::New { head: None },
                GitFile::Committed {
                    head: git_commit(),
                    text: String::new(),
                },
                GitFile::NotText { head: git_commit() },
            ],
            "state",
        ),
        ["outside", "new", "committed", "not_text"]
    );
    assert_eq!(
        tags(
            &[
                CommitTexts::Text {
                    before: None,
                    after: None,
                },
                CommitTexts::NotText,
            ],
            "type",
        ),
        ["text", "not_text"]
    );
    let transports: Vec<McpTransport> = mcp_servers()
        .into_iter()
        .filter_map(|server| server.transport)
        .collect();
    assert_eq!(tags(&transports, "type"), ["stdio", "http", "sse"]);
}

#[test]
fn an_agents_options_are_pinned() {
    assert_eq!(
        serde_json::to_value(options()).unwrap(),
        json!([
            {
                "id": "llm",
                "name": "Model",
                "description": "What answers",
                "category": "model",
                "current": "small",
                "choices": [
                    {"value": "small", "name": "Small"},
                    {"value": "large", "name": "Large", "description": "Slower", "group": "Cloud"},
                ],
            },
            {"id": "web", "name": "Web search", "category": "other", "current": true},
        ])
    );
}

#[test]
fn words_are_pinned() {
    assert_eq!(words::<HarnessKind>(), ["claude_code", "codex", "acp"]);
    assert_eq!(
        words::<Capability>(),
        [
            "fork",
            "change_folder",
            "transfer",
            "past_sessions",
            "session_search",
            "plan_mode",
            "plan_usage",
            "mcp_servers",
            "mcp_toggle",
            "mcp_sign_in",
            "mcp_remove",
            "reload_skills",
            "reload_plugins",
            "defaults",
            "slash_commands",
            "stop_task",
            "cost",
            "code_sign_in",
            "model_list"
        ]
    );
    assert_eq!(
        words::<AgentOptionCategory>(),
        [
            "mode",
            "model",
            "model_config",
            "speed",
            "thought_level",
            "other"
        ]
    );
    assert_eq!(words::<SearchScope>(), ["prompts", "prompts_and_answers"]);
    assert_eq!(words::<Speaker>(), ["user", "agent"]);
    assert_eq!(
        words::<AgentStatus>(),
        ["working", "needs_you", "idle", "exited"]
    );
    assert_eq!(
        words::<PermissionMode>(),
        [
            "default",
            "acceptEdits",
            "plan",
            "auto",
            "dontAsk",
            "bypassPermissions"
        ]
    );
    assert_eq!(
        words::<Effort>(),
        [
            "low",
            "medium",
            "high",
            "xhigh",
            "max",
            "ultra",
            "persistent"
        ]
    );
    assert_eq!(
        words::<ImageMediaType>(),
        ["image/png", "image/jpeg", "image/gif", "image/webp"]
    );
    assert_eq!(words::<ToolCallStatus>(), ["running", "done", "failed"]);
    assert_eq!(words::<EditTexts>(), ["kept", "too_large"]);
    assert_eq!(words::<ApprovalDecision>(), ["allow", "deny"]);
    assert_eq!(
        words::<PlanDecision>(),
        ["accept_edits", "ask_before_edits", "keep_planning"]
    );
    assert_eq!(
        words::<TaskStatus>(),
        ["pending", "in_progress", "completed"]
    );
    assert_eq!(words::<BackgroundTaskKind>(), ["agent", "command"]);
    assert_eq!(words::<EntryKind>(), ["folder", "file", "other"]);
    assert_eq!(
        words::<BackgroundTaskStatus>(),
        ["running", "stopped", "done", "failed"]
    );
    assert_eq!(
        words::<McpServerStatus>(),
        ["connected", "failed", "needs_auth", "pending", "disabled"]
    );
    assert_eq!(
        words::<McpScope>(),
        [
            "user",
            "project",
            "local",
            "dynamic",
            "enterprise",
            "managed",
            "claude_ai"
        ]
    );
    assert_eq!(words::<CommandKind>(), ["skill", "command"]);
    assert_eq!(words::<SubagentRun>(), ["foreground", "background"]);
    assert_eq!(
        words::<SubagentStatus>(),
        ["running", "needs_you", "done", "failed", "stopped"]
    );
    assert_eq!(words::<PromptDelivery>(), ["steer", "queue"]);
    assert_eq!(words::<IgnoredSearch>(), ["quick", "all", "longer"]);
    assert_eq!(words::<PathOrigin>(), ["text", "changed"]);
    assert_eq!(words::<WaitingState>(), ["queued", "sent"]);
    assert_eq!(words::<SendTrigger>(), ["time", "limit_reset"]);
    assert_eq!(
        words::<UsageWindow>(),
        [
            "five_hour",
            "seven_day",
            "seven_day_opus",
            "seven_day_sonnet",
            "overage"
        ]
    );
    assert_eq!(
        words::<RateLimitStatus>(),
        ["allowed", "allowed_warning", "rejected"]
    );
    assert_eq!(
        words::<ErrorCode>(),
        [
            "invalid_request",
            "not_found",
            "agent_exited",
            "agent_running",
            "file_unreadable",
            "harness_failed",
            "timeout",
            "unsupported",
            "profile_in_use",
            "internal",
        ]
    );
    assert_eq!(words::<SignIn>(), ["signed_in", "not_signed_in", "unknown"]);
    assert_eq!(words::<LoginKind>(), ["subscription", "console"]);
    assert_eq!(
        words::<ClaudeRoute>(),
        ["anthropic", "bedrock", "vertex", "foundry", "custom_server"]
    );
    assert_eq!(words::<CredentialSource>(), ["sign_in", "environment"]);
    assert_eq!(words::<EnvironmentCredentials>(), ["set", "unset"]);
    assert_eq!(words::<EffortSource>(), ["chosen", "harness_default"]);
    assert_eq!(words::<SignInWait>(), ["not_waiting", "waiting"]);
    assert_eq!(words::<Mark>(), ["unmarked", "to_handle", "to_handle_kept"]);
    assert_eq!(words::<SessionUse>(), ["own", "fork"]);
    assert_eq!(words::<Selection>(), ["single", "multiple"]);
    assert_eq!(words::<Requirement>(), ["required", "optional"]);
    assert_eq!(words::<FreeText>(), ["accepted", "refused"]);
    assert_eq!(words::<Decline>(), ["unavailable", "offered", "declined"]);
    assert_eq!(
        words::<TurnOutcome>(),
        ["completed", "stopped", "failed", "not_signed_in"]
    );
    assert_eq!(words::<Completeness>(), ["complete", "truncated"]);
    assert_eq!(words::<EntryLink>(), ["direct", "symbolic_link"]);
    assert_eq!(words::<GitIgnore>(), ["kept", "ignored"]);
    assert_eq!(
        words::<CheckoutKind>(),
        ["main_worktree", "linked_worktree"]
    );
    assert_eq!(words::<OnRemote>(), ["held", "may_lack"]);
    assert_eq!(
        words::<FileChange>(),
        [
            "modified",
            "added",
            "deleted",
            "renamed",
            "untracked",
            "conflicted"
        ]
    );
    assert_eq!(words::<OlderItems>(), ["exist", "none"]);
    assert_eq!(words::<McpToggleAction>(), ["enable", "disable"]);
    assert_eq!(words::<MemoryCopy>(), ["leave", "copy"]);
    assert_eq!(words::<TransferAction>(), ["move", "fork"]);
    assert_eq!(words::<TransferPart>(), ["session", "side", "memory"]);
    assert_eq!(words::<Notes>(), ["none", "shared", "apart"]);
    assert_eq!(words::<ExportOutcome>(), ["arrived", "cancelled"]);
    assert_eq!(words::<MoveStep>(), ["stop", "copy", "start", "set_aside"]);
    assert_eq!(
        words::<Weekday>(),
        [
            "monday",
            "tuesday",
            "wednesday",
            "thursday",
            "friday",
            "saturday",
            "sunday"
        ]
    );
    assert_eq!(words::<LastRunWorks>(), ["skip", "run_anyway"]);
    assert_eq!(words::<AgentWorks>(), ["send_after_turn", "skip"]);
    assert_eq!(words::<MissedRun>(), ["run_once", "skip"]);
    assert_eq!(words::<KeepRuns>(), ["all", "last_five"]);
}

#[test]
fn hello_is_one_exact_line() {
    let hello = ClientMessage::Hello {
        protocol_version: 1,
        last_seq: Some(Seq::new(41)),
        heartbeat: true,
        attached_output_only: true,
    };

    let json = serde_json::to_string(&hello).unwrap();

    assert_eq!(
        json,
        r#"{"type":"hello","protocol_version":1,"last_seq":41,"heartbeat":true,"attached_output_only":true}"#
    );
}

#[test]
fn a_ping_and_its_pong_are_one_exact_line_each() {
    let ping = serde_json::to_string(&ServerMessage::Ping).unwrap();
    let pong = serde_json::to_string(&ClientMessage::Pong).unwrap();

    assert_eq!(ping, r#"{"type":"ping"}"#);
    assert_eq!(pong, r#"{"type":"pong"}"#);
}

/// A client that predates the heartbeat leaves the field out, so the daemon never pings it. One
/// that predates `attached_output_only` gets every terminal's output.
#[test]
fn a_hello_of_an_older_client_asks_for_no_ping_and_for_every_terminals_output() {
    let older = r#"{"type":"hello","protocol_version":19,"last_seq":41}"#;

    let read: ClientMessage = serde_json::from_str(older).unwrap();

    assert_eq!(
        read,
        ClientMessage::Hello {
            protocol_version: 19,
            last_seq: Some(Seq::new(41)),
            heartbeat: false,
            attached_output_only: false,
        }
    );
}

#[test]
fn a_prompt_request_on_the_wire() {
    let message = ClientMessage::Request {
        id: RequestId::new(7),
        request: Box::new(Request::AgentPrompt(PromptParams {
            agent: agent(),
            prompt: prompt(),
            delivery: PromptDelivery::Steer,
        })),
    };

    assert_wire(
        &message,
        json!({
            "type": "request",
            "id": 7,
            "request": {
                "method": "agent.prompt",
                "params": {
                    "agent": 3,
                    "prompt": {
                        "text": "Why does the form reject valid emails?",
                        "images": [{"media_type": "image/png", "data": "iVBORw0KGgo="}],
                    },
                    "delivery": "steer",
                },
            },
        }),
    );
}

#[test]
fn an_image_type_comes_from_the_file_names_extension() {
    let of = ImageMediaType::from_file_name;

    assert_eq!(of("shot.PNG"), Some(ImageMediaType::Png));
    assert_eq!(of(r"C:\shots\sheet05.jpg"), Some(ImageMediaType::Jpeg));
    assert_eq!(of("photo.jpeg"), Some(ImageMediaType::Jpeg));
    assert_eq!(of("notes.txt"), None);
    assert_eq!(of("no-extension"), None);
}

#[test]
fn a_prompt_without_a_delivery_steers() {
    let params: PromptParams = serde_json::from_value(json!({
        "agent": 3,
        "prompt": {"text": "Why does the form reject valid emails?", "images": []},
    }))
    .unwrap();

    assert_eq!(params.delivery, PromptDelivery::Steer);
}

#[test]
fn waiting_prompts_and_their_requests_on_the_wire() {
    let [sent, _] = details().waiting_prompts.try_into().unwrap();
    let send = ClientMessage::Request {
        id: RequestId::new(12),
        request: Box::new(Request::AgentSendQueued(QueuedPromptParams {
            agent: agent(),
            prompt: PromptId::new(5),
        })),
    };

    assert_wire(
        &sent,
        json!({
            "id": 4,
            "text": "Also check the signup form",
            "image_count": 1,
            "state": "sent",
            "sent_at": 1_700_000_100_000_u64,
        }),
    );
    assert_wire(
        &send,
        json!({
            "type": "request",
            "id": 12,
            "request": {"method": "agent.send_queued", "params": {"agent": 3, "prompt": 5}},
        }),
    );
}

#[test]
fn scheduled_prompts_and_their_requests_on_the_wire() {
    let schedule = Request::AgentSchedulePrompt(ScheduleParams {
        agent: agent(),
        prompt: Prompt {
            text: "continue".to_owned(),
            images: Vec::new(),
        },
        at: at(1_700_010_060_000),
        trigger: SendTrigger::LimitReset,
    });
    let cancel = Request::AgentCancelScheduled(ScheduledPromptParams {
        agent: agent(),
        prompt: ScheduledPromptId::new(2),
    });
    let cancelled = ResponseBody::CancelledPrompt { prompt: prompt() };
    let failed = ScheduledPrompt {
        failed: Some("cannot start claude".to_owned()),
        ..scheduled_prompt()
    };

    assert_wire(
        &scheduled_prompt(),
        json!({
            "id": 2,
            "text": "continue",
            "image_count": 1,
            "at": 1_700_010_060_000_u64,
            "trigger": "limit_reset",
            "created_at": 1_700_000_200_000_u64,
        }),
    );
    assert_eq!(
        serde_json::to_value(&failed).unwrap()["failed"],
        json!("cannot start claude")
    );
    let from_task = ScheduledPrompt {
        task: Some(RunOf {
            task: TaskId::new(5),
            name: "Deps update".to_owned(),
        }),
        ..scheduled_prompt()
    };
    assert_eq!(
        serde_json::to_value(&from_task).unwrap()["task"],
        json!({"task": 5, "name": "Deps update"})
    );
    assert_eq!(
        serde_json::from_value::<ScheduledPrompt>(json!({
            "id": 2,
            "text": "continue",
            "image_count": 1,
            "at": 1_700_010_060_000_u64,
            "trigger": "limit_reset",
            "created_at": 1_700_000_200_000_u64,
            "task": {"task": 5, "name": "Deps update"},
        }))
        .unwrap(),
        from_task,
        "an app reads the task of a waiting prompt"
    );
    assert_wire(
        &schedule,
        json!({
            "method": "agent.schedule_prompt",
            "params": {
                "agent": 3,
                "prompt": {"text": "continue", "images": []},
                "at": 1_700_010_060_000_u64,
                "trigger": "limit_reset",
            },
        }),
    );
    assert_wire(
        &cancel,
        json!({"method": "agent.cancel_scheduled", "params": {"agent": 3, "prompt": 2}}),
    );
    assert_wire(
        &cancelled,
        json!({
            "type": "cancelled_prompt",
            "prompt": {
                "text": "Why does the form reject valid emails?",
                "images": [{"media_type": "image/png", "data": "iVBORw0KGgo="}],
            },
        }),
    );
}

/// An app that predates scheduled prompts reads details without them as before.
#[test]
fn details_without_scheduled_prompts_leave_the_field_out() {
    let written = serde_json::to_value(AgentDetails::default()).unwrap();
    let mut sent = serde_json::to_value(details()).unwrap();
    sent.as_object_mut().unwrap().remove("scheduled_prompts");

    let read: AgentDetails = serde_json::from_value(sent).unwrap();

    assert!(written.get("scheduled_prompts").is_none(), "{written}");
    assert_eq!(read.scheduled_prompts, []);
}

#[test]
fn an_image_answer_on_the_wire() {
    let answer = ResponseBody::Image {
        path: PathBuf::from("/srv/projects/shop/docs/cart.png"),
        image: image(),
        ignored: false,
    };

    assert_wire(
        &answer,
        json!({
            "type": "image",
            "path": "/srv/projects/shop/docs/cart.png",
            "image": {"media_type": "image/png", "data": "iVBORw0KGgo="},
        }),
    );
}

/// A file the lookup found among the files git ignores, and the answers of its search of them.
#[test]
fn the_search_of_the_ignored_files_on_the_wire() {
    let found = ResponseBody::File {
        path: Some(PathBuf::from("/srv/projects/shop/.db/orders.sql")),
        text: "SELECT 1;\n".to_owned(),
        edits: None,
        ignored: true,
    };
    let copies = ResponseBody::IgnoredFileMatches {
        matches: vec![FoundFile {
            path: PathBuf::from("/srv/projects/shop/out/a/report.csv"),
            modified: Some(Timestamp::from_unix_millis(1_000)),
            bytes: Some(48),
        }],
        cut_short: true,
    };
    let cut_short = ResponseBody::FileNotFound {
        ignored: IgnoredSearched::CutShort {
            files: 2_100_000,
            seconds: 15,
        },
    };
    let asked = Request::AgentReadFile(ReadFileParams {
        agent: AgentId::new(7),
        path: PathBuf::from("report.csv"),
        ignored: IgnoredSearch::Longer,
        origin: PathOrigin::Text,
    });

    assert_wire(
        &found,
        json!({
            "type": "file",
            "path": "/srv/projects/shop/.db/orders.sql",
            "text": "SELECT 1;\n",
            "edits": null,
            "ignored": true,
        }),
    );
    assert_wire(
        &copies,
        json!({
            "type": "ignored_file_matches",
            "matches": [{
                "path": "/srv/projects/shop/out/a/report.csv",
                "modified": 1_000,
                "bytes": 48,
            }],
            "cut_short": true,
        }),
    );
    assert_wire(
        &cut_short,
        json!({
            "type": "file_not_found",
            "ignored": {"searched": "cut_short", "files": 2_100_000, "seconds": 15},
        }),
    );
    assert_eq!(
        serde_json::to_value(&asked).unwrap()["params"]["ignored"],
        json!("longer")
    );
}

#[test]
fn a_read_file_of_a_changed_path_on_the_wire() {
    let asked = Request::AgentReadFile(ReadFileParams {
        agent: AgentId::new(7),
        path: PathBuf::from("flake.nix"),
        ignored: IgnoredSearch::Quick,
        origin: PathOrigin::Changed,
    });

    assert_wire(
        &asked,
        json!({
            "method": "agent.read_file",
            "params": {"agent": 7, "path": "flake.nix", "ignored": "quick", "origin": "changed"},
        }),
    );
}

/// An app that predates the field sends no `origin`: its path is looked up by name.
#[test]
fn a_read_file_without_its_origin_comes_from_the_text() {
    let params: ReadFileParams =
        serde_json::from_value(json!({"agent": 7, "path": "flake.nix"})).unwrap();

    assert_eq!(params.origin, PathOrigin::Text);
    assert_eq!(params.ignored, IgnoredSearch::Quick);
}

#[test]
fn a_terminal_screen_on_the_wire_with_its_sizes() {
    let answer = ResponseBody::TerminalScreen {
        offset: 4096,
        data: "bHMK".to_owned(),
        sizes: vec![TerminalSizeAt {
            offset: 0,
            size: TerminalSize { cols: 80, rows: 24 },
        }],
        tells_sizes: true,
    };

    assert_wire(
        &answer,
        json!({
            "type": "terminal_screen",
            "offset": 4096,
            "data": "bHMK",
            "sizes": [{ "offset": 0, "size": { "cols": 80, "rows": 24 } }],
            "tells_sizes": true,
        }),
    );
}

#[test]
fn a_terminals_new_size_on_the_wire() {
    let change = TerminalUpdate {
        agent: Some(agent()),
        terminal: TerminalId::new(2),
        change: TerminalChange::Resized {
            offset: 4098,
            size: TerminalSize { cols: 50, rows: 30 },
        },
    };

    assert_wire(
        &change,
        json!({
            "agent": agent().get(),
            "terminal": 2,
            "change": {
                "type": "resized",
                "offset": 4098,
                "size": { "cols": 50, "rows": 30 },
            },
        }),
    );
}

/// A daemon that predates the sizes sends none, and the protocol's version stays.
#[test]
fn a_terminal_screen_without_sizes_reads_as_an_empty_list() {
    let older = json!({ "type": "terminal_screen", "offset": 4096, "data": "bHMK" });

    let answer: ResponseBody = serde_json::from_value(older.clone()).unwrap();

    assert_eq!(
        answer,
        ResponseBody::TerminalScreen {
            offset: 4096,
            data: "bHMK".to_owned(),
            sizes: Vec::new(),
            tells_sizes: false,
        }
    );
    assert_eq!(serde_json::to_value(&answer).unwrap(), older);
}

#[test]
fn a_terminal_share_and_its_change_on_the_wire() {
    let request = Request::TerminalShare(TerminalShareParams {
        agent: agent(),
        terminal: TerminalId::new(2),
        shared: true,
    });
    let change = TerminalUpdate {
        agent: Some(agent()),
        terminal: TerminalId::new(2),
        change: TerminalChange::Shared { shared: true },
    };

    assert_wire(
        &request,
        json!({
            "method": "terminal.share",
            "params": { "agent": agent().get(), "terminal": 2, "shared": true },
        }),
    );
    assert_wire(
        &change,
        json!({
            "agent": agent().get(),
            "terminal": 2,
            "change": { "type": "shared", "shared": true },
        }),
    );
}

#[test]
fn a_terminal_rename_and_its_change_on_the_wire() {
    let request = Request::TerminalRename(TerminalRenameParams {
        agent: Some(agent()),
        terminal: TerminalId::new(2),
        name: Some("tests".to_owned()),
    });
    let back_to_the_shell = Request::TerminalRename(TerminalRenameParams {
        agent: Some(agent()),
        terminal: TerminalId::new(2),
        name: None,
    });
    let change = TerminalUpdate {
        agent: Some(agent()),
        terminal: TerminalId::new(2),
        change: TerminalChange::Renamed {
            name: Some("tests".to_owned()),
        },
    };

    assert_wire(
        &request,
        json!({
            "method": "terminal.rename",
            "params": { "agent": agent().get(), "terminal": 2, "name": "tests" },
        }),
    );
    assert_wire(
        &back_to_the_shell,
        json!({
            "method": "terminal.rename",
            "params": { "agent": agent().get(), "terminal": 2, "name": null },
        }),
    );
    assert_wire(
        &change,
        json!({
            "agent": agent().get(),
            "terminal": 2,
            "change": { "type": "renamed", "name": "tests" },
        }),
    );
}

#[test]
fn an_agents_reads_of_its_terminals_on_the_wire() {
    let list = Request::TerminalListShared(AgentParams { agent: agent() });
    let read = Request::TerminalReadText(TerminalReadParams {
        agent: agent(),
        terminal: TerminalId::new(2),
        lines: 200,
        since: None,
        wait_ms: None,
    });
    let cursor = TerminalCursor {
        instance: 0x5eed,
        offset: 4096,
    };
    let wait = Request::TerminalReadText(TerminalReadParams {
        agent: agent(),
        terminal: TerminalId::new(2),
        lines: 200,
        since: Some(cursor),
        wait_ms: Some(30_000),
    });
    let listed = ResponseBody::SharedTerminals {
        terminals: vec![TerminalInfo {
            terminal: TerminalId::new(2),
            title: "zsh".to_owned(),
            exited: None,
            shared: true,
            name: Some("tests".to_owned()),
        }],
    };
    let text = ResponseBody::TerminalText {
        lines: vec!["$ cargo test".to_owned()],
        total_lines: 40,
        read: TextRead::Last,
        cursor,
        exited: None,
    };
    let changes = ResponseBody::TerminalText {
        lines: vec!["test result: ok".to_owned()],
        total_lines: 1,
        read: TextRead::Since {
            since: cursor,
            changed: true,
        },
        cursor: TerminalCursor {
            instance: 0x5eed,
            offset: 4200,
        },
        exited: Some(TerminalExit { code: Some(0) }),
    };

    assert_wire(
        &list,
        json!({ "method": "terminal.list_shared", "params": { "agent": agent().get() } }),
    );
    assert_wire(
        &read,
        json!({
            "method": "terminal.read_text",
            "params": { "agent": agent().get(), "terminal": 2, "lines": 200 },
        }),
    );
    assert_wire(
        &wait,
        json!({
            "method": "terminal.read_text",
            "params": {
                "agent": agent().get(),
                "terminal": 2,
                "lines": 200,
                "since": { "instance": 0x5eed, "offset": 4096 },
                "wait_ms": 30_000,
            },
        }),
    );
    assert_wire(
        &changes,
        json!({
            "type": "terminal_text",
            "lines": ["test result: ok"],
            "total_lines": 1,
            "read": { "type": "since", "since": { "instance": 0x5eed, "offset": 4096 }, "changed": true },
            "cursor": { "instance": 0x5eed, "offset": 4200 },
            "exited": { "code": 0 },
        }),
    );
    assert_wire(
        &listed,
        json!({
            "type": "shared_terminals",
            "terminals": [{
                "terminal": 2,
                "title": "zsh",
                "exited": null,
                "shared": true,
                "name": "tests",
            }],
        }),
    );
    assert_wire(
        &text,
        json!({
            "type": "terminal_text",
            "lines": ["$ cargo test"],
            "total_lines": 40,
            "read": { "type": "last" },
            "cursor": { "instance": 0x5eed, "offset": 4096 },
            "exited": null,
        }),
    );
}

#[test]
fn a_pdf_answer_on_the_wire() {
    let answer = ResponseBody::Pdf {
        path: PathBuf::from("/srv/projects/shop/docs/invoice.pdf"),
        data: Base64::new("JVBERi0=".to_owned()),
        ignored: false,
    };

    assert_wire(
        &answer,
        json!({
            "type": "pdf",
            "path": "/srv/projects/shop/docs/invoice.pdf",
            "data": "JVBERi0=",
        }),
    );
}

#[test]
fn a_rename_request_on_the_wire() {
    let message = ClientMessage::Request {
        id: RequestId::new(9),
        request: Box::new(Request::AgentRename(RenameParams {
            agent: agent(),
            title: "Login form".to_owned(),
        })),
    };

    assert_wire(
        &message,
        json!({
            "type": "request",
            "id": 9,
            "request": {
                "method": "agent.rename",
                "params": {"agent": 3, "title": "Login form"},
            },
        }),
    );
}

#[test]
fn a_mark_request_on_the_wire() {
    let message = ClientMessage::Request {
        id: RequestId::new(10),
        request: Box::new(Request::AgentMark(MarkParams {
            agent: agent(),
            mark: Mark::ToHandle,
        })),
    };

    assert_wire(
        &message,
        json!({
            "type": "request",
            "id": 10,
            "request": {
                "method": "agent.mark",
                "params": {"agent": 3, "mark": "to_handle"},
            },
        }),
    );
}

#[test]
fn a_change_of_working_folder_on_the_wire() {
    let message = ClientMessage::Request {
        id: RequestId::new(11),
        request: Box::new(Request::AgentChangeFolder(PlaceParams {
            agent: agent(),
            folder: PathBuf::from("/work/app_moved"),
            profile: Some(ProfileId::new(2)),
            memory: MemoryCopy::Copy,
        })),
    };

    assert_wire(
        &message,
        json!({
            "type": "request",
            "id": 11,
            "request": {
                "method": "agent.change_folder",
                "params": {
                    "agent": 3,
                    "folder": "/work/app_moved",
                    "profile": 2,
                    "memory": "copy",
                },
            },
        }),
    );
}

#[test]
fn a_folder_listing_on_the_wire() {
    let request = ClientMessage::Request {
        id: RequestId::new(11),
        request: Box::new(Request::AgentListDir(ListDirParams {
            agent: agent(),
            path: PathBuf::from("src"),
        })),
    };
    let search = ClientMessage::Request {
        id: RequestId::new(12),
        request: Box::new(Request::AgentFindFiles(FindFilesParams {
            agent: agent(),
            name: "login".to_owned(),
        })),
    };
    let answer = ServerMessage::Response {
        id: RequestId::new(11),
        result: ResponseResult::Ok(ResponseBody::Directory(dir_listing())),
    };

    assert_wire(
        &request,
        json!({
            "type": "request",
            "id": 11,
            "request": {"method": "agent.list_dir", "params": {"agent": 3, "path": "src"}},
        }),
    );
    assert_wire(
        &search,
        json!({
            "type": "request",
            "id": 12,
            "request": {"method": "agent.find_files", "params": {"agent": 3, "name": "login"}},
        }),
    );
    assert_wire(
        &answer,
        json!({
            "type": "response",
            "id": 11,
            "result": {"ok": {
                "type": "directory",
                "path": "/srv/projects/shop/src",
                "entries": [
                    {"name": "forms", "kind": "folder", "size": null, "link": "direct", "ignore": "ignored"},
                    {"name": "login.rs", "kind": "file", "size": 2048, "link": "direct", "ignore": "kept"},
                    {"name": "shared", "kind": "other", "size": null, "link": "symbolic_link", "ignore": "kept"},
                ],
                "completeness": "complete",
            }},
        }),
    );
}

#[test]
fn speech_hints_on_the_wire() {
    let request = ClientMessage::Request {
        id: RequestId::new(13),
        request: Box::new(Request::AgentSpeechHints(SpeechHintsParams {
            agent: agent(),
        })),
    };
    let found = ResponseBody::SpeechHints {
        file: Some(speech_hints_file()),
        folder: PathBuf::from("/srv/projects/shop"),
    };
    let none = ResponseBody::SpeechHints {
        file: None,
        folder: PathBuf::from("/srv/projects/notes"),
    };

    assert_wire(
        &request,
        json!({
            "type": "request",
            "id": 13,
            "request": {"method": "agent.speech_hints", "params": {"agent": 3}},
        }),
    );
    assert_wire(
        &found,
        json!({
            "type": "speech_hints",
            "file": {
                "path": "/srv/projects/shop/.yetack/speech-hints.txt",
                "text": "# Names in the shop\ncheckout_cart\nInvoiceMaker\n",
            },
            "folder": "/srv/projects/shop",
        }),
    );
    assert_wire(
        &none,
        json!({"type": "speech_hints", "file": null, "folder": "/srv/projects/notes"}),
    );
}

#[test]
fn a_folders_listing_on_the_wire() {
    let request = ClientMessage::Request {
        id: RequestId::new(13),
        request: Box::new(Request::FoldersList(FoldersListParams {
            path: PathBuf::from("/srv/projects"),
        })),
    };
    let answer = ServerMessage::Response {
        id: RequestId::new(13),
        result: ResponseResult::Ok(ResponseBody::Directory(DirListing {
            path: PathBuf::from("/srv/projects"),
            entries: vec![
                DirEntry {
                    name: ".archive".to_owned(),
                    kind: EntryKind::Folder,
                    size: None,
                    link: EntryLink::Direct,
                    ignore: GitIgnore::Kept,
                },
                DirEntry {
                    name: "shop".to_owned(),
                    kind: EntryKind::Folder,
                    size: None,
                    link: EntryLink::SymbolicLink,
                    ignore: GitIgnore::Kept,
                },
            ],
            completeness: Completeness::Truncated,
        })),
    };

    assert_wire(
        &request,
        json!({
            "type": "request",
            "id": 13,
            "request": {"method": "folders.list", "params": {"path": "/srv/projects"}},
        }),
    );
    assert_wire(
        &answer,
        json!({
            "type": "response",
            "id": 13,
            "result": {"ok": {
                "type": "directory",
                "path": "/srv/projects",
                "entries": [
                    {"name": ".archive", "kind": "folder", "size": null, "link": "direct", "ignore": "kept"},
                    {"name": "shop", "kind": "folder", "size": null, "link": "symbolic_link", "ignore": "kept"},
                ],
                "completeness": "truncated",
            }},
        }),
    );
}

#[test]
fn git_requests_and_answers_on_the_wire() {
    let hash = "9f8e7d6c5b4a39281706f5e4d3c2b1a098765432";
    let file_request = ClientMessage::Request {
        id: RequestId::new(14),
        request: Box::new(Request::AgentGitFile(GitFileParams {
            agent: agent(),
            path: PathBuf::from("/srv/projects/shop/src/login.rs"),
        })),
    };
    let show_request = ClientMessage::Request {
        id: RequestId::new(15),
        request: Box::new(Request::AgentGitShow(GitShowParams {
            agent: agent(),
            path: PathBuf::from("/srv/projects/shop/src/login.rs"),
            commit: CommitHash::new(hash).unwrap(),
        })),
    };
    let file = ResponseBody::GitFile(GitFile::Committed {
        head: git_commit(),
        text: "fn login() {}".to_owned(),
    });
    let blame = ResponseBody::GitBlame(GitBlame {
        head: git_commit().hash,
        commits: vec![git_commit()],
        runs: vec![BlameRun {
            start: 1,
            count: 4,
            commit: 0,
        }],
    });
    let log = ResponseBody::GitLog {
        entries: vec![LogEntry {
            commit: Commit {
                body: String::new(),
                ..git_commit()
            },
            counts: Some(LineCounts {
                added: 3,
                removed: 1,
            }),
        }],
    };
    let show = ResponseBody::GitCommitFile(GitCommitFile {
        commit: git_commit(),
        texts: CommitTexts::Text {
            before: None,
            after: Some("fn login() {}".to_owned()),
        },
        on_remote: OnRemote::MayLack,
    });
    let status = ResponseBody::GitStatus(GitStatus {
        checkouts: vec![CheckoutState {
            root: PathBuf::from("/srv/projects/shop"),
            remote: Some(Remote {
                name: "origin".to_owned(),
                repository: Repository::from_remote("git@github.com:acme/shop.git"),
                unpushed: vec![git_commit().hash],
                unpushed_completeness: Completeness::Truncated,
            }),
            kind: CheckoutKind::LinkedWorktree,
            branch: BranchState {
                name: Some("main".to_owned()),
                head: Some(git_commit()),
                upstream: Some(Upstream {
                    name: "origin/main".to_owned(),
                    ahead: 1,
                    behind: 2,
                }),
            },
            files: vec![FileStatus {
                path: PathBuf::from("/srv/projects/shop/src/login.rs"),
                change: FileChange::Renamed,
                counts: None,
            }],
            completeness: Completeness::Truncated,
        }],
    });
    let commit = json!({
        "hash": hash,
        "title": "Fix the login form",
        "body": "The form now checks the e-mail address.",
        "author": "Dev",
        "time": 1_700_000_000_000_u64,
    });

    assert_wire(
        &file_request,
        json!({
            "type": "request",
            "id": 14,
            "request": {
                "method": "agent.git_file",
                "params": {"agent": 3, "path": "/srv/projects/shop/src/login.rs"},
            },
        }),
    );
    assert_wire(
        &show_request,
        json!({
            "type": "request",
            "id": 15,
            "request": {
                "method": "agent.git_show",
                "params": {"agent": 3, "path": "/srv/projects/shop/src/login.rs", "commit": hash},
            },
        }),
    );
    assert_wire(
        &file,
        json!({"type": "git_file", "state": "committed", "head": commit, "text": "fn login() {}"}),
    );
    assert_wire(
        &blame,
        json!({
            "type": "git_blame",
            "head": hash,
            "commits": [commit],
            "runs": [{"start": 1, "count": 4, "commit": 0}],
        }),
    );
    assert_wire(
        &log,
        json!({
            "type": "git_log",
            "entries": [{
                "commit": {
                    "hash": hash,
                    "title": "Fix the login form",
                    "author": "Dev",
                    "time": 1_700_000_000_000_u64,
                },
                "counts": {"added": 3, "removed": 1},
            }],
        }),
    );
    assert_wire(
        &show,
        json!({
            "type": "git_commit_file",
            "commit": commit,
            "texts": {"type": "text", "before": null, "after": "fn login() {}"},
            "on_remote": "may_lack",
        }),
    );
    assert_wire(
        &status,
        json!({
            "type": "git_status",
            "checkouts": [{
                "root": "/srv/projects/shop",
                "remote": {
                    "name": "origin",
                    "repository": "github.com/acme/shop",
                    "unpushed": [hash],
                    "unpushed_completeness": "truncated",
                },
                "kind": "linked_worktree",
                "branch": {
                    "name": "main",
                    "head": commit,
                    "upstream": {"name": "origin/main", "ahead": 1, "behind": 2},
                },
                "files": [
                    {"path": "/srv/projects/shop/src/login.rs", "change": "renamed", "counts": null},
                ],
                "completeness": "truncated",
            }],
        }),
    );
}

#[test]
fn a_close_request_on_the_wire() {
    let message = ClientMessage::Request {
        id: RequestId::new(11),
        request: Box::new(Request::AgentClose(AgentParams { agent: agent() })),
    };

    assert_wire(
        &message,
        json!({
            "type": "request",
            "id": 11,
            "request": {"method": "agent.close", "params": {"agent": 3}},
        }),
    );
}

#[test]
fn reloads_and_their_answers_on_the_wire() {
    let skills = Request::AgentReloadSkills(AgentParams { agent: agent() });
    let plugins = Request::AgentReloadPlugins(AgentParams { agent: agent() });
    let skills_reloaded = ResponseBody::SkillsReloaded {
        skills: 14,
        changes: CommandChanges {
            added: vec!["ship-check".to_owned()],
            removed: Vec::new(),
        },
    };
    let plugins_reloaded = ResponseBody::PluginsReloaded {
        plugins: 3,
        errors: 1,
        changes: CommandChanges::default(),
    };

    assert_wire(
        &skills,
        json!({"method": "agent.reload_skills", "params": {"agent": 3}}),
    );
    assert_wire(
        &plugins,
        json!({"method": "agent.reload_plugins", "params": {"agent": 3}}),
    );
    assert_wire(
        &skills_reloaded,
        json!({
            "type": "skills_reloaded",
            "skills": 14,
            "changes": {"added": ["ship-check"], "removed": []},
        }),
    );
    assert_wire(
        &plugins_reloaded,
        json!({
            "type": "plugins_reloaded",
            "plugins": 3,
            "errors": 1,
            "changes": {"added": [], "removed": []},
        }),
    );
}

#[test]
fn move_requests_on_the_wire() {
    let request = |before| ClientMessage::Request {
        id: RequestId::new(10),
        request: Box::new(Request::AgentMove(MoveParams {
            agent: agent(),
            before,
        })),
    };

    assert_wire(
        &request(Some(AgentId::new(4))),
        json!({
            "type": "request",
            "id": 10,
            "request": {"method": "agent.move", "params": {"agent": 3, "before": 4}},
        }),
    );
    assert_wire(
        &request(None),
        json!({
            "type": "request",
            "id": 10,
            "request": {"method": "agent.move", "params": {"agent": 3, "before": null}},
        }),
    );
}

#[test]
fn a_question_answer_on_the_wire() {
    let message = ClientMessage::Request {
        id: RequestId::new(8),
        request: Box::new(Request::AgentAnswer(AnswerParams {
            agent: agent(),
            pending: pending(),
            answer: Answer::Question {
                answers: question_answers(),
            },
        })),
    };

    assert_wire(
        &message,
        json!({
            "type": "request",
            "id": 8,
            "request": {
                "method": "agent.answer",
                "params": {
                    "agent": 3,
                    "pending": "toolu_01",
                    "answer": {
                        "type": "question",
                        "answers": [
                            {"selected": ["SQLite"], "other": "and keep the fixtures small"},
                        ],
                    },
                },
            },
        }),
    );
}

#[test]
fn a_request_without_params_has_no_params_field() {
    let message = ClientMessage::Request {
        id: RequestId::new(9),
        request: Box::new(Request::SessionsList),
    };

    let json = serde_json::to_string(&message).unwrap();

    assert_eq!(
        json,
        r#"{"type":"request","id":9,"request":{"method":"sessions.list"}}"#
    );
}

#[test]
fn a_welcome_with_a_snapshot_on_the_wire() {
    let message = ServerMessage::Welcome {
        protocol_version: 1,
        daemon_version: ReleaseVersion::new("0.1.0".to_owned()),
        daemon_commit: Some(commit()),
        catchup: Catchup::Snapshot(Snapshot {
            agents: Vec::new(),
            plan_usage: plan_usage(),
            settings: settings(),
            last_seq: None,
            profiles: vec![work_profile()],
            other_plan_usage: vec![ProfilePlanUsage {
                profile: work_profile().id,
                usage: PlanUsage::default(),
            }],
        }),
        replayed_through: None,
        agent_tools: false,
        agent_session: None,
        claude_command: None,
        home: Some(PathBuf::from("/home/sam")),
        daemon_id: daemon_id(),
        harnesses: Vec::new(),
    };

    assert_wire(
        &message,
        json!({
            "type": "welcome",
            "protocol_version": 1,
            "daemon_version": "0.1.0",
            "daemon_commit": "3f9c2e1a7b4d5c6e8f9a0b1c2d3e4f5a6b7c8d9e",
            "catchup": {
                "type": "snapshot",
                "agents": [],
                "plan_usage": {
                    "windows": {
                        "five_hour": {
                            "utilization": 0.25,
                            "resets_at": 1_700_010_000_000_u64,
                            "status": "allowed",
                            "updated_at": 1_700_000_600_000_u64,
                        },
                        "seven_day": {
                            "utilization": null,
                            "resets_at": null,
                            "status": "allowed_warning",
                        },
                    },
                },
                "settings": {"hidden_mcp_servers": ["events"]},
                "last_seq": null,
                "profiles": [{
                    "id": 2,
                    "name": "Work",
                    "folder": "/home/sam/.claude-work",
                    "credentials": "environment",
                    "harness": "claude_code",
                }],
                "other_plan_usage": [{"profile": 2, "usage": {"windows": {}}}],
            },
            "agent_tools": false,
            "home": "/home/sam",
            "daemon_id": "0f1e2d3c4b5a69788796a5b4c3d2e1f0",
            "harnesses": [],
        }),
    );
}

#[test]
fn a_welcome_with_a_replay_on_the_wire() {
    let message = ServerMessage::Welcome {
        protocol_version: 1,
        daemon_version: ReleaseVersion::new("0.1.0".to_owned()),
        daemon_commit: None,
        catchup: Catchup::Replay,
        replayed_through: Some(Seq::new(41)),
        agent_tools: true,
        agent_session: Some(AgentId::new(3)),
        claude_command: None,
        home: None,
        daemon_id: daemon_id(),
        harnesses: vec![HarnessInfo {
            kind: HarnessKind::ClaudeCode,
            capabilities: vec![Capability::Fork, Capability::Cost],
        }],
    };

    assert_wire(
        &message,
        json!({
            "type": "welcome",
            "protocol_version": 1,
            "daemon_version": "0.1.0",
            "daemon_commit": null,
            "catchup": {"type": "replay"},
            "replayed_through": 41,
            "agent_tools": true,
            "agent_session": 3,
            "daemon_id": "0f1e2d3c4b5a69788796a5b4c3d2e1f0",
            "harnesses": [{"kind": "claude_code", "capabilities": ["fork", "cost"]}],
        }),
    );
}

/// A daemon that predates `replayed_through` does not say where its replay ends, whether its agents
/// get the terminal tools, or its home folder.
#[test]
fn a_welcome_without_the_end_of_its_replay_reads_as_none() {
    let older = r#"{"type":"welcome","protocol_version":1,"daemon_version":"0.1.0","daemon_commit":null,"catchup":{"type":"replay"},"daemon_id":"0f1e2d3c4b5a69788796a5b4c3d2e1f0","harnesses":[]}"#;

    let read: ServerMessage = serde_json::from_str(older).unwrap();

    assert_eq!(
        read,
        ServerMessage::Welcome {
            protocol_version: 1,
            daemon_version: ReleaseVersion::new("0.1.0".to_owned()),
            daemon_commit: None,
            catchup: Catchup::Replay,
            replayed_through: None,
            agent_tools: false,
            agent_session: None,
            claude_command: None,
            home: None,
            daemon_id: daemon_id(),
            harnesses: Vec::new(),
        }
    );
}

#[test]
fn a_terminal_open_names_its_shell_only_when_it_has_one() {
    let size = TerminalSize { cols: 80, rows: 24 };
    let default = Request::AgentTerminalOpen(TerminalOpenParams {
        agent: agent(),
        size,
        shell: None,
    });
    let named = Request::AgentTerminalOpen(TerminalOpenParams {
        agent: agent(),
        size,
        shell: Some(PathBuf::from(r"C:\Windows\System32\cmd.exe")),
    });

    assert_wire(
        &default,
        json!({
            "method": "agent.terminal_open",
            "params": {"agent": 3, "size": {"cols": 80, "rows": 24}},
        }),
    );
    assert_wire(
        &named,
        json!({
            "method": "agent.terminal_open",
            "params": {
                "agent": 3,
                "size": {"cols": 80, "rows": 24},
                "shell": r"C:\Windows\System32\cmd.exe",
            },
        }),
    );
}

#[test]
fn a_terminal_list_names_its_shells_on_the_wire() {
    let listed = ResponseBody::Terminals {
        terminals: Vec::new(),
        shells: vec![ShellChoice {
            program: PathBuf::from("/usr/bin/zsh"),
            name: "zsh".to_owned(),
            default: true,
        }],
    };

    assert_wire(
        &listed,
        json!({
            "type": "terminals",
            "terminals": [],
            "shells": [{"program": "/usr/bin/zsh", "name": "zsh", "default": true}],
        }),
    );
}

/// A daemon that predates the shells lists none.
#[test]
fn a_terminal_list_without_shells_reads_as_none() {
    let older = r#"{"type":"terminals","terminals":[{"terminal":2,"title":"zsh","exited":null}]}"#;

    let read: ResponseBody = serde_json::from_str(older).unwrap();

    assert_eq!(
        read,
        ResponseBody::Terminals {
            terminals: vec![TerminalInfo {
                terminal: TerminalId::new(2),
                title: "zsh".to_owned(),
                exited: None,
                shared: false,
                name: None,
            }],
            shells: Vec::new(),
        }
    );
}

#[test]
fn machine_terminal_requests_on_the_wire() {
    let open = Request::MachineTerminalOpen(machine_terminal_open());
    let at_home = Request::MachineTerminalOpen(MachineTerminalOpenParams {
        folder: None,
        shell: None,
        ..machine_terminal_open()
    });

    assert_wire(
        &open,
        json!({
            "method": "machine.terminal_open",
            "params": {
                "owner": {"daemon": "a1b2c3d4e5f60718293a4b5c6d7e8f90", "agent": 7},
                "folder": "/srv/shop",
                "size": {"cols": 80, "rows": 24},
                "shell": "/usr/bin/zsh",
            },
        }),
    );
    assert_wire(
        &at_home,
        json!({
            "method": "machine.terminal_open",
            "params": {
                "owner": {"daemon": "a1b2c3d4e5f60718293a4b5c6d7e8f90", "agent": 7},
                "size": {"cols": 80, "rows": 24},
            },
        }),
    );
    assert_wire(
        &Request::MachineTerminals,
        json!({"method": "machine.terminals"}),
    );
}

#[test]
fn the_machine_terminals_answer_on_the_wire() {
    let homeless = ResponseBody::MachineTerminals {
        terminals: Vec::new(),
        shells: Vec::new(),
        home: None,
    };

    assert_wire(
        &machine_terminals(),
        json!({
            "type": "machine_terminals",
            "terminals": [{
                "terminal": 5,
                "title": "zsh",
                "exited": null,
                "shared": false,
                "name": "logs",
                "folder": "/srv/shop",
                "owner": {"daemon": "a1b2c3d4e5f60718293a4b5c6d7e8f90", "agent": 7},
            }],
            "shells": [{"program": "/usr/bin/zsh", "name": "zsh", "default": true}],
            "home": "/home/sam",
        }),
    );
    assert_wire(
        &homeless,
        json!({"type": "machine_terminals", "terminals": [], "shells": [], "home": null}),
    );
}

/// A terminal of the machine is named without an agent, in requests and in updates.
#[test]
fn a_machine_terminal_names_no_agent_on_the_wire() {
    let attach = Request::TerminalAttach(TerminalParams {
        agent: None,
        terminal: TerminalId::new(5),
    });
    let detach = Request::TerminalDetach(TerminalParams {
        agent: None,
        terminal: TerminalId::new(5),
    });
    let input = Request::TerminalInput(TerminalInputParams {
        agent: None,
        terminal: TerminalId::new(5),
        data: "ls\r".to_owned(),
        answer: false,
    });
    let answer = Request::TerminalInput(TerminalInputParams {
        agent: None,
        terminal: TerminalId::new(5),
        data: "\u{1b}[1;1R".to_owned(),
        answer: true,
    });
    let update = TerminalUpdate {
        agent: None,
        terminal: TerminalId::new(5),
        change: TerminalChange::Closed,
    };

    assert_wire(
        &attach,
        json!({"method": "terminal.attach", "params": {"terminal": 5}}),
    );
    assert_wire(
        &detach,
        json!({"method": "terminal.detach", "params": {"terminal": 5}}),
    );
    assert_wire(
        &input,
        json!({"method": "terminal.input", "params": {"terminal": 5, "data": "ls\r"}}),
    );
    assert_wire(
        &answer,
        json!({
            "method": "terminal.input",
            "params": {"terminal": 5, "data": "\u{1b}[1;1R", "answer": true},
        }),
    );
    assert_wire(
        &update,
        json!({"terminal": 5, "change": {"type": "closed"}}),
    );
}

#[test]
fn responses_on_the_wire() {
    let done = ServerMessage::Response {
        id: RequestId::new(7),
        result: ResponseResult::Ok(ResponseBody::Done),
    };
    let failed = ServerMessage::Response {
        id: RequestId::new(8),
        result: ResponseResult::Error(ErrorBody::new(ErrorCode::NotFound, "no agent 9".to_owned())),
    };

    assert_eq!(
        serde_json::to_string(&done).unwrap(),
        r#"{"type":"response","id":7,"result":{"ok":{"type":"done"}}}"#
    );
    assert_eq!(
        serde_json::to_string(&failed).unwrap(),
        r#"{"type":"response","id":8,"result":{"error":{"code":"not_found","message":"no agent 9"}}}"#
    );
}

#[test]
fn machine_load_requests_on_the_wire() {
    let load = ClientMessage::Request {
        id: RequestId::new(11),
        request: Box::new(Request::MachineLoad),
    };
    let stop = ClientMessage::Request {
        id: RequestId::new(12),
        request: Box::new(Request::AgentStopProcess(StopProcessParams {
            agent: agent(),
            pid: ProcessId::new(4242),
        })),
    };

    assert_wire(
        &load,
        json!({"type": "request", "id": 11, "request": {"method": "machine.load"}}),
    );
    assert_wire(
        &stop,
        json!({
            "type": "request",
            "id": 12,
            "request": {"method": "agent.stop_process", "params": {"agent": 3, "pid": 4242}},
        }),
    );
}

#[test]
fn harnesses_on_the_wire() {
    let update = Request::MachineUpdateHarness(HarnessParams {
        harness: HarnessKind::ClaudeCode,
    });
    let answer = ResponseBody::Harnesses {
        harnesses: harnesses(),
    };

    assert_wire(
        &update,
        json!({"method": "machine.update_harness", "params": {"harness": "claude_code"}}),
    );
    let installed = json!({"state": "installed", "version": "9.9.9"});
    assert_wire(
        &answer,
        json!({
            "type": "harnesses",
            "harnesses": [
                {"kind": "claude_code", "install": installed, "update": {"state": "not_run"}},
                {"kind": "claude_code", "install": installed, "update": {"state": "running"}},
                {"kind": "claude_code", "install": installed, "update": {"state": "updated"}},
                {
                    "kind": "claude_code",
                    "install": installed,
                    "update": {"state": "unchanged", "output": "Claude Code is up to date (9.9.9)"},
                },
                {
                    "kind": "claude_code",
                    "install": installed,
                    "update": {"state": "failed", "error": "claude update failed: no network"},
                },
                {
                    "kind": "claude_code",
                    "install": {"state": "unknown", "error": "cannot run claude: program not found"},
                    "update": {"state": "not_run"},
                },
            ],
        }),
    );
}

#[test]
fn only_an_idle_agent_without_background_tasks_can_restart() {
    let mut agent = idle_summary();
    agent.background_running = 0;
    assert!(agent.can_restart());

    agent.background_running = 1;
    assert!(!agent.can_restart());

    agent.background_running = 0;
    for status in AgentStatus::VARIANTS {
        agent.status = *status;
        assert_eq!(agent.can_restart(), *status == AgentStatus::Idle);
    }
}

#[test]
fn a_machine_load_answer_on_the_wire() {
    let answer = ResponseBody::MachineLoad(machine_load());

    assert_wire(
        &answer,
        json!({
            "type": "machine_load",
            "taken_at": 1_700_000_003_000_u64,
            "server": {
                "cores": 64,
                "cpu": 46.5,
                "memory_used_bytes": 312_000_000_000_u64,
                "memory_total_bytes": 540_000_000_000_u64,
                "load_average": {"one_minute": 43.5, "five_minutes": 38.25, "fifteen_minutes": 30.0},
            },
            "agents": [
                {
                    "agent": 3,
                    "cpu": 18.5,
                    "memory_bytes": 22_000_000_000_u64,
                    "processes": 14,
                    "heaviest": [{
                        "pid": 4242,
                        "command": "rustc --crate-name shop_api --edition=2024",
                        "cpu": 7.75,
                        "memory_bytes": 6_000_000_000_u64,
                    }],
                    "harness": {"cpu": 1.25, "memory_bytes": 9_000_000_000_u64, "running_seconds": 19_200, "cpu_seconds": 2_340},
                },
                {"agent": 4, "cpu": 0.0, "memory_bytes": 400_000_000, "processes": 1, "heaviest": []},
            ],
            "others": {"cpu": 28.0, "memory_bytes": 289_600_000_000_u64},
            "history": {
                "server": [
                    {"taken_at": 1_700_000_000_000_u64, "cpu": 44.0},
                    {"taken_at": 1_700_000_003_000_u64, "cpu": 46.5},
                ],
                "agents": [
                    {"agent": 3, "cpu": [16.0, 18.5]},
                    {"agent": 4, "cpu": [null, 0.0]},
                ],
            },
        }),
    );
}

/// A Windows daemon has no load average to send.
#[test]
fn a_server_load_without_a_load_average_on_the_wire() {
    let server = ServerLoad {
        cores: 8,
        cpu: Cores::new(1.5),
        memory_used_bytes: 4_000,
        memory_total_bytes: 16_000,
        load_average: None,
    };
    let fields = json!({
        "cores": 8,
        "cpu": 1.5,
        "memory_used_bytes": 4_000,
        "memory_total_bytes": 16_000,
    });

    let missing: ServerLoad = serde_json::from_value(fields).unwrap();

    assert_eq!(missing, server);
    assert_wire(
        &server,
        json!({
            "cores": 8,
            "cpu": 1.5,
            "memory_used_bytes": 4_000,
            "memory_total_bytes": 16_000,
            "load_average": null,
        }),
    );
}

#[test]
fn an_agent_update_on_the_wire() {
    let message = ServerMessage::Event(EventRecord {
        seq: Seq::new(42),
        event: Event::AgentUpdated(summary()),
    });

    assert_wire(
        &message,
        json!({
            "type": "event",
            "seq": 42,
            "event": {
                "type": "agent_updated",
                "id": 3,
                "title": "Fix the login form",
                "folder": "/srv/projects/shop",
                "status": "needs_you",
                "activity": "Waiting for approval: Bash",
                "pending_count": 1,
                "model": "opus",
                "effort": "high",
                "effort_source": "harness_default",
                "mode": "acceptEdits",
                "task_progress": {"done": 3, "total": 5},
                "context_percent": 42,
                "cache_expires_at": 1_700_000_300_000_u64,
                "turns": 7,
                "cost": 1.25,
                "started_at": 1_700_000_000_000_u64,
                "last_activity_at": 1_700_000_250_000_u64,
                "quiet_since": 1_700_000_240_000_u64,
                "turn_started_at": 1_700_000_200_000_u64,
                "session": "0b7e1c2a-3d4f-4a5b-8c6d-7e8f9a0b1c2d",
                "session_use": "fork",
                "position": 2048,
                "profile": 2,
                "harness": "claude_code",
                "sign_in_wait": "waiting",
                "background_running": 2,
                "mark": "to_handle",
                "harness_version": "9.9.9",
                "fork_support": "unsupported",
                "starting_since": 1_700_000_050_000_u64,
                "model_wait": {"state": "starting", "since": 1_700_000_060_000_u64},
                "next_scheduled_at": 1_700_010_060_000_u64,
                "task": 2,
            },
        }),
    );
}

/// A summary from a daemon that predates the count has nothing running in the background, and
/// one that predates the mark is not to handle. One that predates the last output has none, and
/// one that predates forks being told apart has its own session.
#[test]
fn a_summary_without_its_background_count_reads_none_running() {
    let mut older = serde_json::to_value(summary()).unwrap();
    older.as_object_mut().unwrap().remove("background_running");
    older.as_object_mut().unwrap().remove("mark");
    older.as_object_mut().unwrap().remove("quiet_since");
    older.as_object_mut().unwrap().remove("session_use");

    let read: AgentSummary = serde_json::from_value(older).unwrap();

    assert_eq!(read.background_running, 0);
    assert_eq!(read.mark, Mark::Unmarked);
    assert_eq!(read.quiet_since, None);
    assert_eq!(read.session_use, SessionUse::Own);
}

/// A task names the call that started it, and a task without one leaves the field out.
#[test]
fn a_background_task_on_the_wire() {
    let [running, done] = details().background_tasks.try_into().unwrap();

    assert_wire(
        &running,
        json!({
            "id": "task-1",
            "kind": "command",
            "description": "cargo watch",
            "status": "running",
            "started_at": 1_700_000_100_000_u64,
            "ended_at": null,
            "tool_calls": 0,
            "call": 3,
        }),
    );
    assert!(serde_json::to_value(&done).unwrap().get("call").is_none());
}

#[test]
fn a_subagent_on_the_wire() {
    let [running, _] = subagents().try_into().unwrap();

    assert_wire(
        &running,
        json!({
            "item": 40,
            "parent": null,
            "description": "Search the callers",
            "agent_type": "Explore",
            "run": "background",
            "status": "running",
            "started_at": 1_700_000_100_000_u64,
            "ended_at": null,
            "tokens": 18_400,
            "tool_calls": 7,
            "last_tool": {"item": 44, "tool": "Agent", "summary": "Check the lockfile"},
            "error": null,
            "turn": 3,
            "task": "task-2",
        }),
    );
}

#[test]
fn a_subagents_update_on_the_wire() {
    let [_, failed] = subagents().try_into().unwrap();
    let event = Event::DetailsUpdated {
        agent: agent(),
        changes: vec![
            DetailsChange::Subagents {
                changed: vec![failed],
                removed: vec![ItemId::new(12)],
            },
            DetailsChange::Context { context: None },
        ],
    };

    assert_wire(
        &event,
        json!({
            "type": "details_updated",
            "agent": AGENT,
            "changes": [
                {
                    "part": "subagents",
                    "changed": [{
                        "item": 44,
                        "parent": 40,
                        "description": "Check the lockfile",
                        "agent_type": null,
                        "run": "foreground",
                        "status": "failed",
                        "started_at": 1_700_000_130_000_u64,
                        "ended_at": 1_700_000_142_000_u64,
                        "tokens": null,
                        "tool_calls": 2,
                        "last_tool": null,
                        "error": "API error 529: overloaded",
                        "turn": 3,
                        "task": null,
                    }],
                    "removed": [12],
                },
                {"part": "context", "context": null},
            ],
        }),
    );
}

#[test]
fn the_details_answer_says_the_last_event_they_hold() {
    let body = ResponseBody::Details {
        details: Box::default(),
        last_seq: Some(Seq::new(41)),
    };

    assert_wire(
        &body,
        json!({
            "type": "details",
            "details": {
                "tasks": [],
                "background_tasks": [],
                "changed_files": [],
                "context": null,
                "mcp_servers": [],
                "subagents": [],
                "waiting_prompts": [],
            },
            "last_seq": 41,
        }),
    );
}

#[test]
fn details_from_a_daemon_without_subagents_still_load() {
    let mut sent = serde_json::to_value(details()).unwrap();
    sent.as_object_mut().unwrap().remove("subagents");

    let read: AgentDetails = serde_json::from_value(sent).unwrap();

    assert_eq!(read.subagents, []);
    assert_eq!(read.background_tasks, details().background_tasks);
}

#[test]
fn a_summary_logged_before_positions_reads_position_zero() {
    let mut logged = serde_json::to_value(summary()).unwrap();
    logged.as_object_mut().unwrap().remove("position");

    let read: AgentSummary = serde_json::from_value(logged).unwrap();

    assert_eq!(read.position, Position::new(0));
}

#[test]
fn a_summary_logged_before_profiles_reads_the_default_profile() {
    let mut logged = serde_json::to_value(summary()).unwrap();
    logged.as_object_mut().unwrap().remove("profile");

    let read: AgentSummary = serde_json::from_value(logged).unwrap();

    assert_eq!(read.profile, ProfileId::DEFAULT);
}

/// An event log of an older daemon holds `waits_for_sign_in`, a `bool`, or nothing.
#[test]
fn a_summary_logged_with_its_sign_in_wait_as_a_bool_keeps_it() {
    let read = |waits: Option<bool>| {
        let mut logged = serde_json::to_value(summary()).unwrap();
        let fields = logged.as_object_mut().unwrap();
        fields.remove("sign_in_wait");
        if let Some(waits) = waits {
            fields.insert("waits_for_sign_in".to_owned(), Value::Bool(waits));
        }
        serde_json::from_value::<AgentSummary>(logged)
            .unwrap()
            .sign_in_wait
    };

    assert_eq!(read(Some(true)), SignInWait::Waiting);
    assert_eq!(read(Some(false)), SignInWait::NotWaiting);
    assert_eq!(read(None), SignInWait::NotWaiting);
}

/// The event logs, `agents.json` and `settings.json` of a daemon that predates harnesses hold no
/// harness: their agents and profiles are Claude Code's.
#[test]
fn a_summary_and_a_profile_without_a_harness_are_claude_codes() {
    let mut logged = serde_json::to_value(summary()).unwrap();
    logged.as_object_mut().unwrap().remove("harness");
    let profile =
        r#"{"id":2,"name":"Work","folder":"/home/sam/.claude-work","credentials":"sign_in"}"#;

    let summary: AgentSummary = serde_json::from_value(logged).unwrap();
    let profile: Profile = serde_json::from_str(profile).unwrap();

    assert_eq!(summary.harness, HarnessKind::ClaudeCode);
    assert_eq!(profile.harness, HarnessKind::ClaudeCode);
}

/// An event log of an older daemon holds `effort_is_default`, a `bool`, or nothing.
#[test]
fn a_summary_saved_with_its_effort_source_as_a_bool_keeps_it() {
    let loaded = |is_default: Option<bool>| {
        let mut saved = serde_json::to_value(summary()).unwrap();
        let fields = saved.as_object_mut().unwrap();
        fields.remove("effort_source");
        if let Some(is_default) = is_default {
            fields.insert("effort_is_default".to_owned(), Value::Bool(is_default));
        }
        let loaded: AgentSummary = serde_json::from_value(saved).unwrap();
        (loaded.effort, loaded.effort_source)
    };

    let high = Some(Effort::High);
    assert_eq!(loaded(Some(true)), (high, EffortSource::HarnessDefault));
    assert_eq!(loaded(Some(false)), (high, EffortSource::Chosen));
    assert_eq!(loaded(None), (high, EffortSource::Chosen));
}

#[test]
fn a_summary_from_a_daemon_without_activity_times_reads_none() {
    let mut logged = serde_json::to_value(summary()).unwrap();
    let fields = logged.as_object_mut().unwrap();
    fields.remove("last_activity_at");
    fields.remove("turn_started_at");

    let read: AgentSummary = serde_json::from_value(logged).unwrap();

    assert_eq!(read.last_activity_at, None);
    assert_eq!(read.turn_started_at, None);
}

/// Until its harness reports its version, an agent's summary leaves the field out, and a summary
/// from a daemon that predates it reads none.
#[test]
fn a_summary_without_a_harness_version_leaves_it_out() {
    let sent = serde_json::to_value(idle_summary()).unwrap();
    let mut older = serde_json::to_value(summary()).unwrap();
    older.as_object_mut().unwrap().remove("harness_version");

    let read: AgentSummary = serde_json::from_value(older).unwrap();

    assert!(sent.get("harness_version").is_none());
    assert_eq!(read.harness_version, None);
}

/// Not known is no field, as from a daemon that predates it: a client then offers the fork.
#[test]
fn a_summary_says_whether_its_program_forks_only_once_known() {
    let unknown = serde_json::to_value(idle_summary()).unwrap();
    let read: AgentSummary = serde_json::from_value(unknown.clone()).unwrap();

    assert_eq!(words::<ForkSupport>(), ["supported", "unsupported"]);
    assert_eq!(unknown.get("fork_support"), None);
    assert_eq!(read.fork_support, None);
    assert_eq!(unknown.get("starting_since"), None);
    assert_eq!(unknown.get("model_wait"), None);
    assert_eq!(read.starting_since, None);
}

/// An event log of an older daemon names the version and the default effort after Claude Code.
#[test]
fn a_summary_logged_under_claude_codes_names_reads_the_same() {
    let mut logged = serde_json::to_value(summary()).unwrap();
    let fields = logged.as_object_mut().unwrap();
    let version = fields.remove("harness_version").unwrap();
    fields.insert("claude_code_version".to_owned(), version);
    fields.insert("effort_source".to_owned(), json!("claude_code_default"));

    let read: AgentSummary = serde_json::from_value(logged).unwrap();

    assert_eq!(read, summary());
}

#[test]
fn an_idle_agent_sends_no_turn_start() {
    let sent = serde_json::to_value(idle_summary()).unwrap();

    assert_eq!(sent["last_activity_at"], json!(1_700_000_000_000_u64));
    assert_eq!(sent["turn_started_at"], Value::Null);
}

#[test]
fn a_file_answer_with_or_without_the_path_it_read_and_its_edits() {
    let with_path = ResponseBody::File {
        path: Some(PathBuf::from("/srv/projects/shop/src/main.rs")),
        text: "fn main() {}\n".to_owned(),
        edits: Some(vec![edit()]),
        ignored: false,
    };

    assert_wire(
        &with_path,
        json!({
            "type": "file",
            "path": "/srv/projects/shop/src/main.rs",
            "text": "fn main() {}\n",
            "edits": [{
                "path": "src/login.rs",
                "old_text": "let valid = false;",
                "new_text": "let valid = check(email);",
            }],
        }),
    );
    // A daemon that predates the path and the edits.
    let without_path: ResponseBody =
        serde_json::from_value(json!({"type": "file", "text": "fn main() {}\n"})).unwrap();
    assert_eq!(
        without_path,
        ResponseBody::File {
            path: None,
            text: "fn main() {}\n".to_owned(),
            edits: None,
            ignored: false,
        }
    );
}

#[test]
fn a_tool_call_on_the_wire() {
    let message = ServerMessage::Event(EventRecord {
        seq: Seq::new(43),
        event: Event::TranscriptChanged {
            agent: agent(),
            item: TranscriptItem {
                id: ItemId::new(16),
                parent: Some(ItemId::new(14)),
                body: ItemBody::ToolCall(tool_call(ToolCallStatus::Failed)),
            },
        },
    });

    assert_wire(
        &message,
        json!({
            "type": "event",
            "seq": 43,
            "event": {
                "type": "transcript_changed",
                "agent": 3,
                "item": {
                    "id": 16,
                    "parent": 14,
                    "body": {
                        "type": "tool_call",
                        "tool": "Bash",
                        "summary": "cargo test",
                        "kind": {"type": "command"},
                        "input": {"command": "cargo test", "description": "Run the tests"},
                        "status": "failed",
                        "output": "test result: FAILED. 3 passed; 1 failed",
                        "exit_code": 101,
                        "edit": null,
                    },
                },
            },
        }),
    );
}

#[test]
fn what_a_tool_call_does_on_the_wire() {
    let path = || PathBuf::from("/srv/work/app/src/login.rs");
    let kinds = vec![
        ToolKind::Command,
        ToolKind::FileRead { path: path() },
        ToolKind::FileEdit { path: path() },
        ToolKind::Search,
        ToolKind::Web,
        ToolKind::Mcp(McpToolId {
            server: "tracker".to_owned(),
            tool: "list_issues".to_owned(),
        }),
        ToolKind::Subagent,
        ToolKind::Skill,
        ToolKind::Other,
    ];

    assert_wire(
        &kinds,
        json!([
            {"type": "command"},
            {"type": "file_read", "path": "/srv/work/app/src/login.rs"},
            {"type": "file_edit", "path": "/srv/work/app/src/login.rs"},
            {"type": "search"},
            {"type": "web"},
            {"type": "mcp", "server": "tracker", "tool": "list_issues"},
            {"type": "subagent"},
            {"type": "skill"},
            {"type": "other"},
        ]),
    );
}

/// An event log saved before kinds existed holds calls without one.
#[test]
fn a_tool_call_logged_before_kinds_reads_without_one() {
    let mut logged = serde_json::to_value(tool_call(ToolCallStatus::Done)).unwrap();
    logged.as_object_mut().unwrap().remove("kind");

    let read: ToolCall = serde_json::from_value(logged.clone()).unwrap();

    assert_eq!(read.kind, None);
    assert_eq!(serde_json::to_value(&read).unwrap(), logged);
}

#[test]
fn an_approval_and_a_turn_end_on_the_wire() {
    let approval = ItemBody::Approval(Approval {
        pending: pending(),
        tool: "Edit".to_owned(),
        summary: "src/login.rs".to_owned(),
        input: json!({"file_path": "src/login.rs"}),
        edit: Some(edit()),
        reason: None,
        answer: AnswerState::Answered(approval_answer()),
        tool_call: Some(ItemId::new(16)),
        always: Vec::new(),
        allow_once: AllowOnce::Offered,
    });
    let turn_end = ItemBody::TurnEnd(TurnEnd {
        duration: Duration::from_millis(83_250),
        cost: CostUsd::new(0.42),
        usage: TokenUsage::default(),
        outcome: TurnOutcome::NotSignedIn,
        error: Some("The profile is not signed in".to_owned()),
        ended_at: Some(at(1_700_000_090_000)),
    });

    assert_wire(
        &approval,
        json!({
            "type": "approval",
            "pending": "toolu_01",
            "tool": "Edit",
            "summary": "src/login.rs",
            "input": {"file_path": "src/login.rs"},
            "edit": {
                "path": "src/login.rs",
                "old_text": "let valid = false;",
                "new_text": "let valid = check(email);",
            },
            "reason": null,
            "answer": {
                "state": "answered",
                "answer": {"decision": "deny", "message": "Run only the login tests"},
            },
            "tool_call": 16,
        }),
    );
    assert_wire(
        &turn_end,
        json!({
            "type": "turn_end",
            "duration_ms": 83_250,
            "cost": 0.42,
            "usage": {"input": 0, "output": 0, "cache_creation": 0, "cache_read": 0},
            "outcome": "not_signed_in",
            "error": "The profile is not signed in",
            "ended_at": 1_700_000_090_000_u64,
        }),
    );
}

#[test]
fn a_notice_with_its_detail_on_the_wire_and_one_saved_without_it() {
    let notice = ItemBody::Notice {
        text: "Conversation summary".to_owned(),
        detail: Some("The user asked for a parser.".to_owned()),
        kind: NoticeKind::Plain,
    };
    let saved = r#"{"type":"notice","text":"Conversation compacted"}"#;

    assert_wire(
        &notice,
        json!({
            "type": "notice",
            "text": "Conversation summary",
            "detail": "The user asked for a parser.",
        }),
    );
    assert_eq!(
        serde_json::from_str::<ItemBody>(saved).unwrap(),
        ItemBody::Notice {
            text: "Conversation compacted".to_owned(),
            detail: None,
            kind: NoticeKind::Plain,
        }
    );
}

#[test]
fn each_notice_kind_on_the_wire() {
    let wire = |kind: NoticeKind| {
        serde_json::to_value(ItemBody::Notice {
            text: "Agent \"Fix the cart\" finished".to_owned(),
            detail: None,
            kind,
        })
        .unwrap()
        .get("kind")
        .cloned()
    };

    let kinds: Vec<Option<Value>> = NoticeKind::VARIANTS.iter().copied().map(wire).collect();

    assert_eq!(
        kinds,
        [
            None,
            Some(json!("message")),
            Some(json!("task_done")),
            Some(json!("task_failed")),
            Some(json!("task_stopped")),
        ]
    );
}

#[test]
fn an_approval_saved_without_its_tool_call_still_loads() {
    let saved = r#"{"type":"approval","pending":"toolu_01","tool":"Bash","summary":"ls","input":{"command":"ls"},"edit":null,"reason":null,"answer":{"state":"waiting"}}"#;

    let ItemBody::Approval(approval) = serde_json::from_str::<ItemBody>(saved).unwrap() else {
        panic!("not an approval");
    };

    assert_eq!(approval.tool_call, None);
    assert_eq!(approval.answer, AnswerState::Waiting);
}

/// Without the fields, as an older daemon wrote them: "once" is offered, and nothing proposed.
#[test]
fn an_approval_without_a_once_and_a_question_with_a_default() {
    let approval = |allow_once| Approval {
        pending: pending(),
        tool: "Bash".to_owned(),
        summary: "ls".to_owned(),
        input: json!({"command": "ls"}),
        edit: None,
        reason: None,
        answer: AnswerState::Waiting,
        tool_call: None,
        always: vec![always_choice()],
        allow_once,
    };
    let offered = serde_json::to_value(approval(AllowOnce::Offered)).unwrap();
    let unavailable = serde_json::to_value(approval(AllowOnce::Unavailable)).unwrap();
    let plain = serde_json::to_value(asked_question()).unwrap();
    let proposed = AskedQuestion {
        default_answer: Some(QuestionAnswer {
            selected: vec!["Postgres".to_owned()],
            other: None,
        }),
        ..asked_question()
    };
    let written = serde_json::to_value(&proposed).unwrap();

    assert_eq!(words::<AllowOnce>(), ["offered", "unavailable"]);
    assert_eq!(offered.get("allow_once"), None);
    assert_eq!(unavailable["allow_once"], json!("unavailable"));
    assert_eq!(
        serde_json::from_value::<Approval>(offered).unwrap(),
        approval(AllowOnce::Offered)
    );
    assert_eq!(
        serde_json::from_value::<Approval>(unavailable).unwrap(),
        approval(AllowOnce::Unavailable)
    );
    assert_eq!(plain.get("default_answer"), None);
    assert_eq!(
        serde_json::from_value::<AskedQuestion>(plain).unwrap(),
        asked_question()
    );
    assert_eq!(
        written["default_answer"],
        json!({"selected": ["Postgres"], "other": null})
    );
    assert_eq!(
        serde_json::from_value::<AskedQuestion>(written).unwrap(),
        proposed
    );
}

#[test]
fn an_edit_too_large_to_keep_says_so_and_a_kept_edit_reads_and_writes_as_before() {
    let too_large = FileEdit {
        path: PathBuf::from("data/prices.csv"),
        old_text: String::new(),
        new_text: String::new(),
        texts: EditTexts::TooLarge,
    };
    let saved = r#"{"path":"src/login.rs","old_text":"let valid = false;","new_text":"let valid = check(email);"}"#;

    assert_wire(
        &too_large,
        json!({
            "path": "data/prices.csv",
            "old_text": "",
            "new_text": "",
            "texts": "too_large",
        }),
    );
    assert_eq!(serde_json::from_str::<FileEdit>(saved).unwrap(), edit());
    assert_eq!(serde_json::to_string(&edit()).unwrap(), saved);
}

#[test]
fn a_stopped_turn_end_on_the_wire() {
    let stopped = ItemBody::TurnEnd(TurnEnd {
        duration: Duration::from_millis(6_100),
        cost: CostUsd::new(0.01),
        usage: TokenUsage::default(),
        outcome: TurnOutcome::Stopped,
        error: None,
        ended_at: None,
    });

    assert_wire(
        &stopped,
        json!({
            "type": "turn_end",
            "duration_ms": 6_100,
            "cost": 0.01,
            "usage": {"input": 0, "output": 0, "cache_creation": 0, "cache_read": 0},
            "outcome": "stopped",
            "error": null,
        }),
    );
}

#[test]
fn an_agent_message_on_the_wire_with_and_without_its_time() {
    let timed = ItemBody::AssistantText {
        markdown: "The tests pass.".to_owned(),
        sent_at: Some(at(1_700_000_030_000)),
    };
    let untimed = ItemBody::AssistantText {
        markdown: "The tests pass.".to_owned(),
        sent_at: None,
    };

    assert_wire(
        &timed,
        json!({
            "type": "assistant_text",
            "markdown": "The tests pass.",
            "sent_at": 1_700_000_030_000_u64,
        }),
    );
    assert_wire(
        &untimed,
        json!({"type": "assistant_text", "markdown": "The tests pass."}),
    );
}

/// An older app reads a message without the origin it does not know, and an older daemon's
/// message reads as one the user sent.
#[test]
fn a_messages_origin_on_the_wire_and_one_without_it() {
    let sent = UserMessage {
        origin: None,
        ..task_message()
    };

    assert_wire(
        &ItemBody::UserMessage(task_message()),
        json!({
            "type": "user_message",
            "text": "Check the staging certificates.",
            "images": [],
            "sent_at": 1_700_000_060_000_u64,
            "origin": {"kind": "task", "task": 5, "name": "Certificates"},
        }),
    );
    assert_wire(
        &ItemBody::UserMessage(sent_later_message()),
        json!({
            "type": "user_message",
            "text": "continue",
            "images": [],
            "sent_at": 1_700_000_120_000_u64,
            "origin": {
                "kind": "send_later",
                "set_at": 1_699_990_000_000_u64,
                "trigger": "limit_reset",
            },
        }),
    );
    assert_wire(
        &ItemBody::UserMessage(sent),
        json!({
            "type": "user_message",
            "text": "Check the staging certificates.",
            "images": [],
            "sent_at": 1_700_000_060_000_u64,
        }),
    );
}

#[test]
fn a_turn_end_saved_without_its_end_time_still_loads() {
    let saved = r#"{"type":"turn_end","duration_ms":6100,"cost":0.01,"usage":{"input":0,"output":0,"cache_creation":0,"cache_read":0},"outcome":"completed","error":null}"#;

    let ItemBody::TurnEnd(end) = serde_json::from_str::<ItemBody>(saved).unwrap() else {
        panic!("not a turn end");
    };

    assert_eq!(end.ended_at, None);
    assert_eq!(end.outcome, TurnOutcome::Completed);
}

/// An event log of an older daemon holds `stopped` and `not_signed_in`, two `bool`s that may be
/// missing, in place of `outcome`.
#[test]
fn turn_ends_saved_without_their_outcome_still_load() {
    let saved = |fields: &str| {
        let line = format!(
            r#"{{"type":"turn_end","duration_ms":6100,"cost":0.01,"usage":{{"input":0,"output":0,"cache_creation":0,"cache_read":0}},{fields}}}"#
        );
        let ItemBody::TurnEnd(end) = serde_json::from_str::<ItemBody>(&line).unwrap() else {
            panic!("not a turn end");
        };
        (end.outcome, end.error)
    };
    let error = |text: &str| Some(text.to_owned());

    assert_eq!(saved(r#""error":null"#), (TurnOutcome::Completed, None));
    assert_eq!(
        saved(r#""error":"Interrupted""#),
        (TurnOutcome::Failed, error("Interrupted"))
    );
    assert_eq!(
        saved(r#""error":null,"stopped":true,"not_signed_in":false"#),
        (TurnOutcome::Stopped, None)
    );
    assert_eq!(
        saved(r#""error":"The profile is not signed in","stopped":false,"not_signed_in":true"#),
        (
            TurnOutcome::NotSignedIn,
            error("The profile is not signed in")
        )
    );
}

/// An event log of an older daemon holds `queued` and `multi_select`, and `settings.json` holds
/// `use_environment_api_key`: `bool`s in place of enums. A user message's `queued` or
/// `delivery` is ignored: the waiting prompts are in the details.
#[test]
fn fields_saved_as_bools_still_load() {
    let message = |field: &str| {
        let message = format!(r#"{{"type":"user_message","text":"hello","images":[],{field}}}"#);
        serde_json::from_str::<ItemBody>(&message).unwrap()
    };
    let hello = ItemBody::UserMessage(UserMessage {
        text: "hello".to_owned(),
        images: Vec::new(),
        sent_at: None,
        origin: None,
    });
    let selection = |multi_select: bool| {
        let question = format!(
            r#"{{"header":"Database","text":"Which one?","options":[],"multi_select":{multi_select}}}"#
        );
        serde_json::from_str::<AskedQuestion>(&question)
            .unwrap()
            .selection
    };
    let credentials = |uses: bool| {
        let profile = format!(
            r#"{{"id":2,"name":"Work","folder":"/home/sam/.claude-work","use_environment_api_key":{uses}}}"#
        );
        serde_json::from_str::<Profile>(&profile).unwrap()
    };

    assert_eq!(message(r#""queued":true"#), hello);
    assert_eq!(message(r#""delivery":"delivered""#), hello);
    assert_eq!(selection(true), Selection::Multiple);
    assert_eq!(selection(false), Selection::Single);
    assert_eq!(credentials(true), work_profile());
    assert_eq!(credentials(false).credentials, CredentialSource::SignIn);
}

/// Older daemons write `environment_api_key` for a profile that takes its credentials from the
/// daemon's environment, and for whether that environment holds them.
#[test]
fn the_older_words_for_the_environments_credentials_still_read() {
    let profile = r#"{"id":2,"name":"Work","folder":"/home/sam/.claude-work","credentials":"environment_api_key"}"#;
    let answer = json!({
        "type": "profiles",
        "profiles": [],
        "environment_api_key": "set",
    });

    let profile: Profile = serde_json::from_str(profile).unwrap();
    let answer: ResponseBody = serde_json::from_value(answer).unwrap();

    assert_eq!(profile, work_profile());
    assert_eq!(
        answer,
        ResponseBody::Profiles {
            profiles: Vec::new(),
            environment_credentials: EnvironmentCredentials::Set,
        }
    );
}

/// The transcript's items and pages, and the MCP toggle, with the enums that replaced `bool`s.
#[test]
fn transcript_pages_and_mcp_toggles_on_the_wire() {
    let page = ResponseBody::History(HistoryPage {
        items: vec![TranscriptItem {
            id: ItemId::new(7),
            parent: None,
            body: ItemBody::UserMessage(UserMessage {
                text: "Run the tests".to_owned(),
                images: Vec::new(),
                sent_at: Some(at(1_700_000_000_000)),
                origin: None,
            }),
        }],
        older_items: OlderItems::None,
        ancestors: Vec::new(),
    });
    let toggle = Request::AgentMcpToggle(McpToggleParams {
        agent: agent(),
        server: "issues".to_owned(),
        action: McpToggleAction::Enable,
    });

    assert_wire(
        &page,
        json!({
            "type": "history",
            "items": [{
                "id": 7,
                "parent": null,
                "body": {
                    "type": "user_message",
                    "text": "Run the tests",
                    "images": [],
                    "sent_at": 1_700_000_000_000_u64,
                },
            }],
            "older_items": "none",
        }),
    );
    assert_wire(
        &asked_question(),
        json!({
            "header": "Database",
            "text": "Which database should the tests use?",
            "options": [
                {"label": "SQLite", "description": "In memory, no setup"},
                {"label": "Postgres", "description": "Like production"},
            ],
            "selection": "single",
        }),
    );
    assert_wire(
        &toggle,
        json!({"method": "agent.mcp_toggle", "params": {
            "agent": 3,
            "server": "issues",
            "action": "enable",
        }}),
    );
}

#[test]
fn mcp_sign_ins_on_the_wire() {
    assert_wire(
        &Request::AgentMcpSignIn(McpServerParams {
            agent: agent(),
            server: "issues".to_owned(),
        }),
        json!({"method": "agent.mcp_sign_in", "params": {"agent": 3, "server": "issues"}}),
    );
    assert_wire(
        &Request::AgentMcpSignInCallback(McpCallbackParams {
            agent: agent(),
            server: "issues".to_owned(),
            callback_url: "http://localhost:50123/callback?code=c1&state=s1".to_owned(),
        }),
        json!({"method": "agent.mcp_sign_in_callback", "params": {
            "agent": 3,
            "server": "issues",
            "callback_url": "http://localhost:50123/callback?code=c1&state=s1",
        }}),
    );
    assert_wire(
        &ResponseBody::McpSignIn(McpSignIn::Callback {
            url: "https://issues.example/authorize?state=s1".to_owned(),
            port: Some(50123),
        }),
        json!({
            "type": "mcp_sign_in",
            "step": "callback",
            "url": "https://issues.example/authorize?state=s1",
            "port": 50123,
        }),
    );
    assert_wire(
        &ResponseBody::McpSignIn(McpSignIn::NotNeeded),
        json!({"type": "mcp_sign_in", "step": "not_needed"}),
    );
}

#[test]
fn a_missing_optional_field_reads_as_none() {
    let hello: ClientMessage =
        serde_json::from_str(r#"{"type":"hello","protocol_version":1}"#).unwrap();

    assert_eq!(
        hello,
        ClientMessage::Hello {
            protocol_version: 1,
            last_seq: None,
            heartbeat: false,
            attached_output_only: false,
        }
    );
}

#[test]
fn unknown_fields_are_ignored() {
    let hello: ClientMessage =
        serde_json::from_str(r#"{"type":"hello","protocol_version":1,"last_seq":2,"extra":true}"#)
            .unwrap();

    assert_eq!(
        hello,
        ClientMessage::Hello {
            protocol_version: 1,
            last_seq: Some(Seq::new(2)),
            heartbeat: false,
            attached_output_only: false,
        }
    );
}

#[test]
fn settings_missing_a_field_take_its_default() {
    let settings: Settings = serde_json::from_str("{}").unwrap();

    assert_eq!(settings, Settings::default());
}

#[test]
fn an_unknown_method_does_not_decode() {
    let result = serde_json::from_str::<Request>(r#"{"method":"agent.fly","params":{}}"#);

    let error = result.unwrap_err().to_string();
    assert!(error.contains("unknown method `agent.fly`"), "{error}");
}

#[test]
fn the_unknown_method_message_is_pinned() {
    // Older daemons send this text for a method they do not know, and clients match it.
    assert_eq!(
        Method::unknown_message("agent.fly"),
        "unknown method `agent.fly`"
    );
}

#[test]
fn params_that_do_not_fit_the_method_do_not_decode() {
    let result = serde_json::from_str::<Request>(r#"{"method":"agent.stop","params":{}}"#);

    let error = result.unwrap_err().to_string();
    assert!(error.contains("missing field `agent`"), "{error}");
}

#[test]
fn a_response_result_converts_to_a_result() {
    let body = ResponseResult::Ok(ResponseBody::Done);
    let error = ResponseResult::Error(ErrorBody::new(ErrorCode::Timeout, "slow".to_owned()));

    assert_eq!(body.clone().into_result(), Ok(ResponseBody::Done));
    assert_eq!(ResponseResult::from(body.clone().into_result()), body);
    assert_eq!(
        error.into_result(),
        Err(ErrorBody::new(ErrorCode::Timeout, "slow".to_owned()))
    );
}

#[test]
fn profile_requests_on_the_wire() {
    let list = Request::ProfilesList;
    let add = Request::ProfilesAdd(ProfileAddParams {
        name: "Work".to_owned(),
        folder: Some(PathBuf::from("/home/sam/.claude-work")),
        credentials: CredentialSource::Environment,
        harness: HarnessKind::ClaudeCode,
        program: None,
        model_server: None,
        model_server_login: ModelServerLogin::Placeholder,
    });
    let change = Request::ProfilesChange(ProfileChangeParams {
        profile: ProfileId::new(2),
        name: None,
        credentials: Some(CredentialSource::SignIn),
        program: None,
        model_server: None,
        model_server_login: None,
    });
    let remove = Request::ProfilesRemove(ProfileParams {
        profile: ProfileId::new(2),
    });
    let refresh = Request::ProfilesRefreshUsage(ProfileParams {
        profile: ProfileId::new(2),
    });
    let reset = Request::ProfilesResetSpend(ProfileParams {
        profile: ProfileId::new(2),
    });

    assert_wire(&list, json!({"method": "profiles.list"}));
    assert_wire(
        &add,
        json!({"method": "profiles.add", "params": {
            "name": "Work",
            "folder": "/home/sam/.claude-work",
            "credentials": "environment",
            "harness": "claude_code",
        }}),
    );
    assert_wire(
        &change,
        json!({"method": "profiles.change", "params": {
            "profile": 2,
            "name": null,
            "credentials": "sign_in",
        }}),
    );
    assert_wire(
        &remove,
        json!({"method": "profiles.remove", "params": {"profile": 2}}),
    );
    assert_wire(
        &refresh,
        json!({"method": "profiles.refresh_usage", "params": {"profile": 2}}),
    );
    assert_wire(
        &reset,
        json!({"method": "profiles.reset_spend", "params": {"profile": 2}}),
    );
}

#[test]
fn a_profile_added_with_only_a_name_takes_the_proposed_folder_and_no_api_key() {
    let added: Request =
        serde_json::from_value(json!({"method": "profiles.add", "params": {"name": "Work"}}))
            .unwrap();

    assert_eq!(
        added,
        Request::ProfilesAdd(ProfileAddParams {
            name: "Work".to_owned(),
            folder: None,
            credentials: CredentialSource::SignIn,
            harness: HarnessKind::ClaudeCode,
            program: None,
            model_server: None,
            model_server_login: ModelServerLogin::Placeholder,
        })
    );
}

#[test]
fn the_profiles_answer_on_the_wire() {
    let body = ResponseBody::Profiles {
        profiles: vec![work_profile_state()],
        environment_credentials: EnvironmentCredentials::Unset,
    };

    assert_wire(
        &body,
        json!({
            "type": "profiles",
            "profiles": [{
                "profile": {
                    "id": 2,
                    "name": "Work",
                    "folder": "/home/sam/.claude-work",
                    "credentials": "environment",
                    "harness": "claude_code",
                },
                "sign_in": "not_signed_in",
                "sign_in_command": "CLAUDE_CONFIG_DIR='/home/sam/.claude-work' claude",
                "console_sign_in_command": "CLAUDE_CONFIG_DIR='/home/sam/.claude-work' claude --console",
                "login": "console",
                "spend": {"spent": 12.5, "since": 1_700_000_000_000_u64},
                "route": "bedrock",
            }],
            "environment_credentials": "unset",
        }),
    );
}

/// An older daemon sends no route and no Console command: its profiles read as on Anthropic's
/// service, with the subscription's command alone.
#[test]
fn a_profile_without_a_route_reads_as_anthropic() {
    let state: ProfileState = serde_json::from_value(json!({
        "profile": {"id": 0, "name": "Personal", "folder": "/home/sam/.claude", "credentials": "sign_in"},
        "sign_in": "signed_in",
        "sign_in_command": "claude",
    }))
    .unwrap();

    assert_eq!(state.route, ClaudeRoute::Anthropic);
    assert_eq!(state.console_sign_in_command, None);
    assert_eq!(state.login, None);
    assert_eq!(state.spend, None);
}

#[test]
fn profile_events_on_the_wire() {
    let usage = Event::ProfilePlanUsageChanged(ProfilePlanUsage {
        profile: ProfileId::new(2),
        usage: PlanUsage::default(),
    });
    let profiles = Event::ProfilesChanged {
        profiles: vec![default_profile()],
    };
    let spend = Event::ProfileSpendChanged {
        profile: ProfileId::new(2),
        spend: work_spend(),
    };

    assert_wire(
        &usage,
        json!({"type": "profile_plan_usage_changed", "profile": 2, "usage": {"windows": {}}}),
    );
    assert_wire(
        &spend,
        json!({"type": "profile_spend_changed", "profile": 2,
               "spend": {"spent": 12.5, "since": 1_700_000_000_000_u64}}),
    );
    assert_wire(
        &profiles,
        json!({"type": "profiles_changed", "profiles": [{
            "id": 0,
            "name": "Personal",
            "folder": "/home/sam/.claude",
            "credentials": "sign_in",
            "harness": "claude_code",
        }]}),
    );
}

#[test]
fn a_sign_in_by_a_code_and_the_models_on_the_wire() {
    let profile = work_profile().id;

    assert_wire(
        &Request::ProfilesSignIn(ProfileParams { profile }),
        json!({"method": "profiles.sign_in", "params": {"profile": 2}}),
    );
    assert_wire(
        &Request::ProfilesSignInCancel(ProfileParams { profile }),
        json!({"method": "profiles.sign_in_cancel", "params": {"profile": 2}}),
    );
    assert_wire(
        &Request::ProfilesModels(ProfileParams { profile }),
        json!({"method": "profiles.models", "params": {"profile": 2}}),
    );
    assert_wire(
        &ResponseBody::Models(HarnessModels {
            models: vec![HarnessModel {
                model: "model-small".to_owned(),
                name: "Model Small".to_owned(),
                efforts: Vec::new(),
                default_effort: None,
            }],
            default_model: None,
            default_effort: Some(Effort::High),
        }),
        json!({"type": "models", "default_effort": "high",
            "models": [{"model": "model-small", "name": "Model Small", "efforts": []}]}),
    );
    assert_wire(
        &ResponseBody::CodeSignIn {
            url: "https://example.com/device".to_owned(),
            code: "ABCD-1234".to_owned(),
        },
        json!({"type": "code_sign_in", "url": "https://example.com/device", "code": "ABCD-1234"}),
    );
    assert_wire(
        &Event::ProfileSignInEnded {
            profile,
            error: None,
        },
        json!({"type": "profile_sign_in_ended", "profile": 2}),
    );
    assert_wire(
        &Event::ProfileSignInEnded {
            profile,
            error: Some("The code expired".to_owned()),
        },
        json!({"type": "profile_sign_in_ended", "profile": 2, "error": "The code expired"}),
    );
}

/// An app that predates harnesses adds Claude Code profiles.
#[test]
fn a_profile_added_without_a_harness_is_claude_codes() {
    let params: ProfileAddParams =
        serde_json::from_value(json!({"name": "Work", "folder": null})).unwrap();

    assert_eq!(params.harness, HarnessKind::ClaudeCode);
}

/// A profile of another harness says nothing of a program.
#[test]
fn an_acp_profile_carries_its_program() {
    let saved = json!({"id": 3, "name": "Local", "folder": "/home/sam/.acp-local",
        "credentials": "sign_in", "harness": "acp",
        "program": {"command": "qwen --acp", "folder_variables": ["QWEN_HOME"]}});

    let profile: Profile = serde_json::from_value(saved.clone()).unwrap();

    assert_eq!(profile.program.as_ref().unwrap().command.program(), "qwen");
    assert_eq!(serde_json::to_value(profile).unwrap(), saved);
    let work = serde_json::to_value(work_profile()).unwrap();
    assert!(work.get("program").is_none());
    let read: Profile = serde_json::from_value(work).unwrap();
    assert_eq!(read, work_profile());
}

/// The event logs and `tasks.json` of a daemon from before profiles call them accounts.
#[test]
fn what_an_older_daemon_saved_of_accounts_reads_as_profiles() {
    fn read<T: DeserializeOwned>(saved: Value) -> T {
        serde_json::from_value(saved).unwrap()
    }
    let mut logged = serde_json::to_value(summary()).unwrap();
    let fields = logged.as_object_mut().unwrap();
    let profile = fields.remove("profile").unwrap();
    fields.insert("account".to_owned(), profile);
    let personal = json!({"id": 0, "name": "Personal", "folder": "/home/sam/.claude", "credentials": "sign_in"});

    let usage: Event = read(json!({"type": "account_plan_usage_changed", "account": 2,
                            "usage": {"windows": {}}}));
    let spend: Event = read(json!({"type": "account_spend_changed", "account": 2,
                            "spend": {"spent": 12.5, "since": 1_700_000_000_000_u64}}));
    let list: Event = read(json!({"type": "accounts_changed", "accounts": [personal]}));
    let runs_in: RunsIn = read(json!({"kind": "new_agent", "account": 2, "folder": "/work/app"}));

    assert_eq!(read::<AgentSummary>(logged), summary());
    assert!(
        matches!(usage, Event::ProfilePlanUsageChanged(usage) if usage.profile == work_profile().id)
    );
    assert!(
        matches!(spend, Event::ProfileSpendChanged { profile, .. } if profile == work_profile().id)
    );
    assert_eq!(
        list,
        Event::ProfilesChanged {
            profiles: vec![default_profile()]
        }
    );
    assert!(matches!(runs_in, RunsIn::NewAgent { profile, .. } if profile == work_profile().id));
}

/// An app that predates profiles reads the default profile's usage from `plan_usage_changed`,
/// whose shape stays the same.
#[test]
fn the_default_profiles_plan_usage_keeps_its_event() {
    let event = Event::PlanUsageChanged(PlanUsage::default());

    assert_wire(&event, json!({"type": "plan_usage_changed", "windows": {}}));
}

/// What a client or a daemon that predates profiles sends still reads, as the default profile.
#[test]
fn messages_without_profiles_read_as_the_default_profile() {
    let start: Request = serde_json::from_value(json!({
        "method": "agent.start",
        "params": {"folder": "/srv/projects/shop", "title": null, "model": null,
                   "effort": null, "mode": null, "prompt": null},
    }))
    .unwrap();
    let resume: Request = serde_json::from_value(json!({
        "method": "sessions.resume",
        "params": {"session": "0b7e1c2a-3d4f-4a5b-8c6d-7e8f9a0b1c2d"},
    }))
    .unwrap();
    let session: PastSession = serde_json::from_value(json!({
        "id": "0b7e1c2a-3d4f-4a5b-8c6d-7e8f9a0b1c2d",
        "title": "Fix the login form",
        "folder": "/srv/projects/shop",
        "last_activity": 1_700_000_500_000_u64,
        "turns": 7,
    }))
    .unwrap();
    let snapshot: Snapshot = serde_json::from_value(json!({
        "agents": [],
        "plan_usage": {"windows": {}},
        "settings": {},
        "last_seq": null,
    }))
    .unwrap();

    let Request::AgentStart(start) = start else {
        panic!("not a start: {start:?}");
    };
    assert_eq!(start.profile, ProfileId::DEFAULT);
    let Request::SessionsResume(resume) = resume else {
        panic!("not a resume: {resume:?}");
    };
    assert_eq!(resume.profile, ProfileId::DEFAULT);
    assert_eq!(session.profile, ProfileId::DEFAULT);
    assert!(snapshot.profiles.is_empty());
    assert!(snapshot.other_plan_usage.is_empty());
}

/// Adds `shift` to every agent id in a message's JSON: `agent` anywhere, `agent.move`'s `before`,
/// and the `id` of an agent's summary, the object that also has a `folder` and a `status`.
/// `agent.history`'s `before` is an item: its params also have a `limit`. A terminal's owner, the
/// object that also has a `daemon`, names an agent of another daemon, which no map changes.
fn shift_agent_ids(value: &mut Value, shift: u64) {
    match value {
        Value::Object(fields) => {
            let summary = fields.contains_key("folder") && fields.contains_key("status");
            let moves = fields.contains_key("agent") && !fields.contains_key("limit");
            let owner = fields.contains_key("daemon");
            for (key, field) in fields.iter_mut() {
                let is_agent = (key == "agent" && !owner)
                    || (moves && key == "before")
                    || (summary && key == "id");
                match field {
                    Value::Number(number) if is_agent => {
                        *field = json!(number.as_u64().unwrap() + shift);
                    }
                    _ => shift_agent_ids(field, shift),
                }
            }
        }
        Value::Array(items) => {
            for item in items {
                shift_agent_ids(item, shift);
            }
        }
        _ => {}
    }
}

/// Checks that `map_agents` changes exactly the agent ids the JSON holds.
fn assert_maps_every_agent<T: Serialize + Clone>(message: &T, map: impl Fn(&mut T)) {
    let mut expected = serde_json::to_value(message).unwrap();
    shift_agent_ids(&mut expected, 1000);
    let mut mapped = message.clone();
    map(&mut mapped);
    assert_eq!(serde_json::to_value(&mapped).unwrap(), expected);
}

#[test]
fn every_agent_id_of_every_message_can_be_mapped() {
    let shift = |agent: AgentId| AgentId::new(agent.get() + 1000);
    for request in requests() {
        assert_maps_every_agent(&request, |request| request.map_agents(shift));
    }
    for body in response_bodies() {
        assert_maps_every_agent(&body, |body| body.map_agents(shift));
    }
    for event in events() {
        assert_maps_every_agent(&event, |event| event.map_agents(shift));
    }
    assert_maps_every_agent(&snapshot(), |snapshot| snapshot.map_agents(shift));
    for message in server_messages() {
        match message {
            ServerMessage::MoveProgress(progress) => {
                assert_maps_every_agent(&progress, |progress| progress.map_agents(shift));
            }
            ServerMessage::TasksChanged { tasks } => {
                for task in tasks {
                    assert_maps_every_agent(&task, |task| task.map_agents(shift));
                }
            }
            _ => {}
        }
    }
}

/// Adds `shift` to every terminal id in a message's JSON: every `terminal`.
fn shift_terminal_ids(value: &mut Value, shift: u64) {
    match value {
        Value::Object(fields) => {
            for (key, field) in fields.iter_mut() {
                match field {
                    Value::Number(number) if key == "terminal" => {
                        *field = json!(number.as_u64().unwrap() + shift);
                    }
                    _ => shift_terminal_ids(field, shift),
                }
            }
        }
        Value::Array(items) => {
            for item in items {
                shift_terminal_ids(item, shift);
            }
        }
        _ => {}
    }
}

/// Checks that `map_terminals` changes exactly the terminal ids the JSON holds.
fn assert_maps_every_terminal<T: Serialize + Clone>(message: &T, map: impl Fn(&mut T)) {
    let mut expected = serde_json::to_value(message).unwrap();
    shift_terminal_ids(&mut expected, 1000);
    let mut mapped = message.clone();
    map(&mut mapped);
    assert_eq!(serde_json::to_value(&mapped).unwrap(), expected);
}

#[test]
fn every_terminal_id_of_every_message_can_be_mapped() {
    let shift = |terminal: TerminalId| TerminalId::new(terminal.get() + 1000);
    for request in requests() {
        assert_maps_every_terminal(&request, |request| request.map_terminals(shift));
    }
    for body in response_bodies() {
        assert_maps_every_terminal(&body, |body| body.map_terminals(shift));
    }
    for change in terminal_changes() {
        let update = TerminalUpdate {
            agent: None,
            terminal: TerminalId::new(2),
            change,
        };
        assert_maps_every_terminal(&update, |update| update.map_terminals(shift));
    }
}

#[test]
fn a_request_names_the_agent_it_is_about() {
    let mut requests = requests();
    let agents: Vec<Option<Method>> = requests
        .iter_mut()
        .map(|request| {
            let method = request.method();
            request.agent_mut().map(|_| method)
        })
        .collect();

    assert!(agents.contains(&Some(Method::AgentMove)));
    assert!(agents.contains(&None), "sessions.list is about no agent");
}

#[test]
fn a_refusal_without_the_daemons_build_reads_as_one_that_names_none() {
    let older = r#"{"type":"refused","reason":"the daemon speaks protocol 8, the client 9"}"#;

    let read: ServerMessage = serde_json::from_str(older).unwrap();

    assert_eq!(
        read,
        ServerMessage::Refused {
            reason: "the daemon speaks protocol 8, the client 9".to_owned(),
            daemon_version: None,
            daemon_commit: None,
        }
    );
}

#[test]
fn a_refusal_that_names_the_daemons_build_on_the_wire() {
    let message = ServerMessage::Refused {
        reason: "the daemon speaks protocol 9, the client 10".to_owned(),
        daemon_version: Some(ReleaseVersion::new("0.1.0".to_owned())),
        daemon_commit: Some(commit()),
    };

    assert_wire(
        &message,
        json!({
            "type": "refused",
            "reason": "the daemon speaks protocol 9, the client 10",
            "daemon_version": "0.1.0",
            "daemon_commit": "3f9c2e1a7b4d5c6e8f9a0b1c2d3e4f5a6b7c8d9e",
        }),
    );
}

#[test]
fn a_default_title_comes_from_the_first_message_or_the_folder() {
    let folder = Path::new("/srv/work/shop");

    let long = cockpit_protocol::default_title(Some(&"word ".repeat(40)), folder);

    assert_eq!(cockpit_protocol::default_title(None, folder), "shop");
    assert_eq!(
        cockpit_protocol::default_title(Some("  \n "), folder),
        "shop"
    );
    assert_eq!(
        cockpit_protocol::default_title(Some("\n  Fix the cart\nthen test"), folder),
        "Fix the cart"
    );
    assert_eq!(long.chars().count(), DEFAULT_TITLE_MAX_CHARS);
    assert!(long.ends_with('…'));
}

#[test]
fn a_page_with_the_subagent_calls_its_items_run_under() {
    let call = |id: u32, parent: Option<u32>| TranscriptItem {
        id: ItemId::new(id),
        parent: parent.map(ItemId::new),
        body: ItemBody::Notice {
            text: "work".to_owned(),
            detail: None,
            kind: NoticeKind::Plain,
        },
    };
    let page = ResponseBody::History(HistoryPage {
        items: vec![call(40, Some(2))],
        older_items: OlderItems::Exist,
        ancestors: vec![call(2, None)],
    });

    assert_wire(
        &page,
        json!({
            "type": "history",
            "items": [{"id": 40, "parent": 2, "body": {"type": "notice", "text": "work", "detail": null}}],
            "older_items": "exist",
            "ancestors": [{"id": 2, "parent": null, "body": {"type": "notice", "text": "work", "detail": null}}],
        }),
    );
}

fn conversation() -> Conversation {
    Conversation {
        session: SessionId::new("11111111-2222-3333-4444-555555555555".to_owned()),
        title: "Login form".to_owned(),
        model: Some("opus".to_owned()),
        effort: None,
        mode: Some(PermissionMode::Plan),
        mark: Mark::Unmarked,
        running: true,
        files: vec![
            TransferFile {
                part: TransferPart::Session,
                name: String::new(),
                bytes: 5000,
            },
            TransferFile {
                part: TransferPart::Side,
                name: "subagents/agent-1.jsonl".to_owned(),
                bytes: 12,
            },
        ],
        harness: HarnessKind::ClaudeCode,
    }
}

#[test]
fn an_export_on_the_wire() {
    let body = ResponseBody::ExportStarted {
        transfer: TransferId::new(7),
        conversation: conversation(),
    };

    assert_wire(
        &body,
        json!({
            "type": "export_started",
            "transfer": 7,
            "conversation": {
                "session": "11111111-2222-3333-4444-555555555555",
                "harness": "claude_code",
                "title": "Login form",
                "model": "opus",
                "effort": null,
                "mode": "plan",
                "mark": "unmarked",
                "running": true,
                "files": [
                    {"part": "session", "name": "", "bytes": 5000},
                    {"part": "side", "name": "subagents/agent-1.jsonl", "bytes": 12},
                ],
            },
        }),
    );
}

/// An older daemon names no program: it moves the conversations of Claude Code alone.
#[test]
fn a_conversation_names_its_program() {
    let codex = Conversation {
        harness: HarnessKind::Codex,
        ..conversation()
    };
    let mut written = serde_json::to_value(&codex).unwrap();

    assert_eq!(written["harness"], json!("codex"));
    assert_eq!(
        serde_json::from_value::<Conversation>(written.clone()).unwrap(),
        codex
    );
    written.as_object_mut().unwrap().remove("harness");
    assert_eq!(
        serde_json::from_value::<Conversation>(written).unwrap(),
        conversation()
    );
}

#[test]
fn the_requests_of_a_transfer_on_the_wire() {
    let written = |request: Request| serde_json::to_value(request).unwrap();

    assert_eq!(
        written(Request::AgentFork(PlaceParams {
            agent: agent(),
            folder: PathBuf::from("/work/app_fork"),
            profile: None,
            memory: MemoryCopy::Leave,
        })),
        json!({
            "method": "agent.fork",
            "params": {"agent": 3, "folder": "/work/app_fork", "memory": "leave"},
        }),
    );
    assert_eq!(
        written(Request::AgentConversation(ConversationParams {
            agent: agent(),
            to: Some(ConversationPlace {
                folder: PathBuf::from("/work/app_moved"),
                profile: ProfileId::new(2),
            }),
        })),
        json!({
            "method": "agent.conversation",
            "params": {"agent": 3, "to": {"folder": "/work/app_moved", "profile": 2}},
        }),
    );
    assert_eq!(
        written(Request::AgentExportStart(ExportStartParams {
            agent: agent(),
            action: TransferAction::Move,
            memory: MemoryCopy::Copy,
        })),
        json!({
            "method": "agent.export_start",
            "params": {"agent": 3, "action": "move", "memory": "copy"},
        }),
    );
    assert_eq!(
        written(Request::SessionsExportRead(ExportReadParams {
            transfer: TransferId::new(7),
            file: 1,
            offset: 4096,
        })),
        json!({
            "method": "sessions.export_read",
            "params": {"transfer": 7, "file": 1, "offset": 4096},
        }),
    );
    assert_eq!(
        written(Request::SessionsExportEnd(ExportEndParams {
            transfer: TransferId::new(7),
            outcome: ExportOutcome::Arrived,
        })),
        json!({
            "method": "sessions.export_end",
            "params": {"transfer": 7, "outcome": "arrived"},
        }),
    );
    assert_eq!(
        written(Request::SessionsImportStart(ImportStartParams {
            conversation: conversation(),
            action: TransferAction::Fork,
            profile: ProfileId::new(2),
            folder: PathBuf::from("/srv/work/app"),
            memory: MemoryCopy::Copy,
        })),
        json!({
            "method": "sessions.import_start",
            "params": {
                "conversation": {
                    "session": "11111111-2222-3333-4444-555555555555",
                    "harness": "claude_code",
                    "title": "Login form",
                    "model": "opus",
                    "effort": null,
                    "mode": "plan",
                    "mark": "unmarked",
                    "running": true,
                    "files": [
                        {"part": "session", "name": "", "bytes": 5000},
                        {"part": "side", "name": "subagents/agent-1.jsonl", "bytes": 12},
                    ],
                },
                "action": "fork",
                "profile": 2,
                "folder": "/srv/work/app",
                "memory": "copy",
            },
        }),
    );
    assert_eq!(
        written(Request::SessionsImportWrite(ImportWriteParams {
            transfer: TransferId::new(8),
            file: 1,
            offset: 4096,
            data: Base64::encode(b"line"),
        })),
        json!({
            "method": "sessions.import_write",
            "params": {"transfer": 8, "file": 1, "offset": 4096, "data": "bGluZQ=="},
        }),
    );
    assert_eq!(
        written(Request::SessionsImportFinish(TransferParams {
            transfer: TransferId::new(8),
        })),
        json!({"method": "sessions.import_finish", "params": {"transfer": 8}}),
    );
}

#[test]
fn the_answers_of_a_transfer_on_the_wire() {
    assert_wire(
        &ResponseBody::Conversation(ConversationSize {
            bytes: 5012,
            notes: Notes::Shared,
        }),
        json!({"type": "conversation", "bytes": 5012, "notes": "shared"}),
    );
    assert_wire(
        &ResponseBody::TransferChunk {
            data: Base64::encode(b"line"),
        },
        json!({"type": "transfer_chunk", "data": "bGluZQ=="}),
    );
    assert_wire(
        &ResponseBody::ImportStarted {
            transfer: TransferId::new(8),
        },
        json!({"type": "import_started", "transfer": 8}),
    );
}

#[test]
fn the_claude_command_on_the_wire() {
    let set = Request::DaemonSetClaudeCommand(ClaudeCommandParams {
        command: Some("direnv exec . claude".to_owned()),
    });
    let unset = Request::DaemonSetClaudeCommand(ClaudeCommandParams { command: None });
    let changed = Event::ClaudeCommandChanged {
        command: Some("direnv exec . claude".to_owned()),
    };
    let welcome = ServerMessage::Welcome {
        protocol_version: 1,
        daemon_version: ReleaseVersion::new("0.1.0".to_owned()),
        daemon_commit: None,
        catchup: Catchup::Replay,
        replayed_through: None,
        agent_tools: false,
        agent_session: None,
        claude_command: Some("direnv exec . claude".to_owned()),
        home: None,
        daemon_id: daemon_id(),
        harnesses: Vec::new(),
    };

    assert_wire(
        &set,
        json!({"method": "daemon.set_claude_command", "params": {"command": "direnv exec . claude"}}),
    );
    assert_wire(
        &unset,
        json!({"method": "daemon.set_claude_command", "params": {"command": null}}),
    );
    assert_wire(
        &changed,
        json!({"type": "claude_command_changed", "command": "direnv exec . claude"}),
    );
    assert_wire(
        &welcome,
        json!({
            "type": "welcome",
            "protocol_version": 1,
            "daemon_version": "0.1.0",
            "daemon_commit": null,
            "catchup": {"type": "replay"},
            "agent_tools": false,
            "claude_command": "direnv exec . claude",
            "daemon_id": "0f1e2d3c4b5a69788796a5b4c3d2e1f0",
            "harnesses": [],
        }),
    );
}

#[test]
fn a_move_progress_on_the_wire() {
    let copying = ServerMessage::MoveProgress(MoveProgress {
        agent: agent(),
        action: TransferAction::Fork,
        steps: vec![MoveStep::Copy, MoveStep::Start],
        step: MoveStep::Copy,
        bytes: Some(ByteCount {
            done: 1024,
            total: 4096,
        }),
    });
    let starting = ServerMessage::MoveProgress(MoveProgress {
        agent: agent(),
        action: TransferAction::Move,
        steps: vec![MoveStep::Stop, MoveStep::Copy, MoveStep::SetAside],
        step: MoveStep::SetAside,
        bytes: None,
    });

    assert_wire(
        &copying,
        json!({
            "type": "move_progress",
            "agent": AGENT,
            "action": "fork",
            "steps": ["copy", "start"],
            "step": "copy",
            "bytes": {"done": 1024, "total": 4096},
        }),
    );
    assert_wire(
        &starting,
        json!({
            "type": "move_progress",
            "agent": AGENT,
            "action": "move",
            "steps": ["stop", "copy", "set_aside"],
            "step": "set_aside",
        }),
    );
}

#[test]
fn the_claude_defaults_request_and_its_answer_on_the_wire() {
    let asked = Request::ClaudeDefaults(ClaudeDefaultsParams {
        profile: ProfileId::new(2),
        folder: PathBuf::from("/srv/projects/shop"),
        model: None,
    });
    let known = ResponseBody::ClaudeDefaults(ClaudeDefaults {
        model: Some("claude-opus-5-5".to_owned()),
        effort: Some(Effort::Xhigh),
    });
    let without_levels = ResponseBody::ClaudeDefaults(ClaudeDefaults {
        model: Some("claude-haiku-4-5".to_owned()),
        effort: None,
    });

    assert_wire(
        &asked,
        json!({"method": "claude.defaults", "params": {
            "profile": 2,
            "folder": "/srv/projects/shop",
            "model": null,
        }}),
    );
    assert_wire(
        &known,
        json!({"type": "claude_defaults", "model": "claude-opus-5-5", "effort": "xhigh"}),
    );
    assert_wire(
        &without_levels,
        json!({"type": "claude_defaults", "model": "claude-haiku-4-5", "effort": null}),
    );
}

#[test]
fn a_task_and_its_requests_on_the_wire() {
    let task = tasks().remove(0);
    let save = Request::TasksSave(TaskSaveParams {
        task: None,
        spec: task_spec(),
        images: None,
    });
    let pause = Request::TasksSetPaused(TaskPauseParams {
        task: TaskId::new(2),
        paused: true,
    });

    assert_wire(
        &task,
        json!({
            "id": 2,
            "spec": {
                "name": "Deps update",
                "prompt": "Update the dependencies, run the tests, and commit.",
                "model": "sonnet",
                "effort": "high",
                "mode": "acceptEdits",
                "runs_in": {
                    "kind": "new_agent",
                    "profile": 2,
                    "folder": "/srv/projects/shop",
                    "if_last_run_works": "skip",
                    "keep": "last_five",
                },
                "when": {
                    "kind": "weekly",
                    "days": ["monday", "friday"],
                    "time": {"hour": 2, "minute": 0},
                },
                "zone": {"name": "Europe/Paris", "offset_seconds": 3600},
                "if_missed": "run_once",
            },
            "next_run": 1_700_010_060_000_u64,
            "last_run": {
                "at": 1_700_000_000_000_u64,
                "outcome": {"kind": "started", "agent": 3},
            },
            "runs": [
                {"at": 1_700_000_000_000_u64, "outcome": {"kind": "started", "agent": 3}},
                {
                    "at": 1_699_913_600_000_u64,
                    "outcome": {"kind": "failed", "reason": "the agent did not start"},
                },
            ],
        }),
    );
    assert_wire(
        &save,
        json!({
            "method": "tasks.save",
            "params": {"task": null, "spec": serde_json::to_value(task_spec()).unwrap()},
        }),
    );
    assert_wire(
        &pause,
        json!({"method": "tasks.set_paused", "params": {"task": 2, "paused": true}}),
    );
    assert_wire(&Request::TasksList, json!({"method": "tasks.list"}));
    let kinds: Vec<Value> = tasks()
        .iter()
        .map(|task| serde_json::to_value(task).unwrap())
        .collect();
    let field = |path: &[&str]| -> Vec<String> {
        let mut found = Vec::new();
        for task in &kinds {
            let mut value = task;
            for key in path {
                value = &value[key];
            }
            let Value::String(word) = value else {
                panic!("no {path:?} in {task}");
            };
            if !found.contains(word) {
                found.push(word.clone());
            }
        }
        found
    };
    assert_eq!(
        field(&["spec", "when", "kind"]),
        ["weekly", "hourly", "once", "daily"]
    );
    assert_eq!(field(&["spec", "runs_in", "kind"]), ["new_agent", "agent"]);
    assert_eq!(
        kinds
            .iter()
            .filter_map(|task| task["last_run"]["outcome"]["kind"].as_str())
            .collect::<Vec<_>>(),
        ["started", "skipped", "failed"]
    );
    assert_eq!(kinds[1]["paused"], json!(true));
    assert_eq!(kinds[1].get("runs"), None, "no run leaves them out");
    let older: Task = serde_json::from_value(kinds[1].clone()).unwrap();
    assert!(older.runs.is_empty());
    assert_eq!(
        kinds[0].get("paused"),
        None,
        "a task that runs leaves it out"
    );
}

/// A daemon or an app that predates tasks reads a summary without the field.
#[test]
fn a_summary_without_a_task_leaves_the_field_out() {
    let summary = idle_summary();

    let json = serde_json::to_value(&summary).unwrap();

    assert_eq!(json.get("task"), None);
    assert_eq!(
        serde_json::from_value::<AgentSummary>(json).unwrap(),
        summary
    );
}

#[test]
fn a_tasks_images_travel_apart_from_the_task_list() {
    let save = Request::TasksSave(TaskSaveParams {
        task: Some(TaskId::new(3)),
        spec: task_spec(),
        images: Some(vec![image()]),
    });
    let ask = Request::TasksImages(TaskParams {
        task: TaskId::new(3),
    });
    let answer = ResponseBody::TaskImages {
        images: vec![image()],
    };
    let with_images = serde_json::to_value(&tasks()[1]).unwrap();
    let without = serde_json::to_value(&tasks()[0]).unwrap();

    assert_eq!(
        serde_json::to_value(&save).unwrap()["params"]["images"],
        json!([{"media_type": "image/png", "data": "iVBORw0KGgo="}])
    );
    assert_wire(
        &ask,
        json!({"method": "tasks.images", "params": {"task": 3}}),
    );
    assert_wire(
        &answer,
        json!({
            "type": "task_images",
            "images": [{"media_type": "image/png", "data": "iVBORw0KGgo="}],
        }),
    );
    assert_eq!(with_images["image_count"], json!(2));
    assert_eq!(without.get("image_count"), None, "no image leaves it out");
    let older: Task = serde_json::from_value(without).unwrap();
    assert_eq!(older.image_count, 0);
}

#[test]
fn a_page_of_older_sessions_without_a_cursor_leaves_it_out() {
    let after = Request::SessionsOlder(SessionsOlderParams {
        profile: work_profile().id,
        after: Some(SessionCursor {
            last_activity: at(1_700_000_500_000),
            id: session_id(),
        }),
    });
    let from_newest = Request::SessionsOlder(SessionsOlderParams {
        profile: work_profile().id,
        after: None,
    });

    assert_wire(
        &after,
        json!({
            "method": "sessions.older",
            "params": {
                "profile": 2,
                "after": {
                    "last_activity": 1_700_000_500_000_u64,
                    "id": "0b7e1c2a-3d4f-4a5b-8c6d-7e8f9a0b1c2d",
                },
            },
        }),
    );
    assert_wire(
        &from_newest,
        json!({"method": "sessions.older", "params": {"profile": 2}}),
    );
}

#[test]
fn file_locations_on_the_wire() {
    let asked = Request::AgentLocateFiles(LocateFilesParams {
        agent: AgentId::new(7),
        paths: vec![PathBuf::from("/srv/projects/shop/flake.nix")],
    });
    let answer = ResponseBody::FileLocations {
        locations: vec![
            FileLocation {
                path: PathBuf::from("/srv/projects/shop/flake.nix"),
                now: FileNow::Moved {
                    to: PathBuf::from("/srv/projects/shop/nix/flake.nix"),
                },
            },
            FileLocation {
                path: PathBuf::from("/srv/projects/shop/src/login.rs"),
                now: FileNow::Here,
            },
            FileLocation {
                path: PathBuf::from("/srv/projects/shop/mod.rs"),
                now: FileNow::Several,
            },
            FileLocation {
                path: PathBuf::from("/srv/projects/shop/old.rs"),
                now: FileNow::Gone,
            },
        ],
    };

    assert_eq!(
        serde_json::to_value(&asked).unwrap(),
        json!({
            "method": "agent.locate_files",
            "params": {"agent": 7, "paths": ["/srv/projects/shop/flake.nix"]},
        })
    );
    assert_wire(
        &answer,
        json!({
            "type": "file_locations",
            "locations": [
                {
                    "path": "/srv/projects/shop/flake.nix",
                    "now": {"state": "moved", "to": "/srv/projects/shop/nix/flake.nix"},
                },
                {"path": "/srv/projects/shop/src/login.rs", "now": {"state": "here"}},
                {"path": "/srv/projects/shop/mod.rs", "now": {"state": "several"}},
                {"path": "/srv/projects/shop/old.rs", "now": {"state": "gone"}},
            ],
        }),
    );
}

/// An app without them asks for every answer, and shows a refusal as a withdrawal.
#[test]
fn a_question_says_what_it_does_not_need_only_when_it_has_some() {
    let question = |requirement, free_text, decline| Question {
        pending: pending(),
        questions: vec![AskedQuestion {
            header: "City".to_owned(),
            text: "Which city?".to_owned(),
            options: Vec::new(),
            selection: Selection::Single,
            requirement,
            free_text,
            default_answer: None,
        }],
        answer: AnswerState::Cancelled,
        decline,
    };

    assert_wire(
        &question(
            Requirement::Required,
            FreeText::Accepted,
            Decline::Unavailable,
        ),
        json!({
            "pending": "toolu_01",
            "questions": [{"header": "City", "text": "Which city?", "options": [],
                "selection": "single"}],
            "answer": {"state": "cancelled"},
        }),
    );
    assert_wire(
        &question(Requirement::Optional, FreeText::Refused, Decline::Declined),
        json!({
            "pending": "toolu_01",
            "questions": [{"header": "City", "text": "Which city?", "options": [],
                "selection": "single", "requirement": "optional", "free_text": "refused"}],
            "answer": {"state": "cancelled"},
            "decline": "declined",
        }),
    );
    assert_wire(&Answer::Decline, json!({"type": "decline"}));
}

#[test]
fn an_approval_names_its_ways_to_always_allow_only_when_it_has_some() {
    let answer = |always| ApprovalAnswer {
        decision: ApprovalDecision::Allow,
        message: None,
        always,
    };

    assert_wire(&answer(None), json!({"decision": "allow", "message": null}));
    assert_wire(
        &answer(Some(always_choice().id)),
        json!({"decision": "allow", "message": null, "always": "0"}),
    );
    assert_wire(&always_choice(), json!({"id": "0", "name": "Always allow"}));
}
