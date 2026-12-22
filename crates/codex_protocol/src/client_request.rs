use std::path::PathBuf;

use serde::Serialize;
use strum::VariantArray;

use crate::ids::{LoginId, PromptTag, ThreadId, TurnId};
use crate::model::ReasoningEffort;

/// The notifications Codex writes as an answer or an output grows. The item that ends holds the
/// whole text, so the daemon asks Codex to leave them out.
const PARTIAL_TEXT: [&str; 7] = [
    "item/agentMessage/delta",
    "item/plan/delta",
    "item/reasoning/summaryTextDelta",
    "item/reasoning/summaryPartAdded",
    "item/reasoning/textDelta",
    "item/commandExecution/outputDelta",
    "item/fileChange/outputDelta",
];

/// A request to Codex. Each says the type its answer reads as.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "method", content = "params")]
pub enum ClientRequest {
    /// The first request. Answered by [`InitializeAnswer`](crate::InitializeAnswer).
    #[serde(rename = "initialize")]
    Initialize(InitializeParams),
    /// Answered by [`ThreadAnswer`](crate::ThreadAnswer), as are a resume and a fork.
    #[serde(rename = "thread/start")]
    ThreadStart(ThreadStart),
    #[serde(rename = "thread/resume")]
    ThreadResume(ThreadResume),
    #[serde(rename = "thread/fork")]
    ThreadFork(ThreadFork),
    /// Stops the messages of a thread, which Codex then unloads once it rests.
    #[serde(rename = "thread/unsubscribe")]
    ThreadUnsubscribe(ThreadRef),
    /// Answered by an empty object.
    #[serde(rename = "thread/name/set")]
    ThreadName(ThreadName),
    /// Compacts the thread, in a turn of its own. Answered by an empty object.
    #[serde(rename = "thread/compact/start")]
    ThreadCompact(ThreadRef),
    /// Answered by [`TurnAnswer`](crate::TurnAnswer).
    #[serde(rename = "turn/start")]
    TurnStart(TurnStart),
    /// Adds a prompt to the turn that runs. Answered by [`SteerAnswer`](crate::SteerAnswer).
    #[serde(rename = "turn/steer")]
    TurnSteer(TurnSteer),
    /// Answered by an empty object. The turn then ends as interrupted.
    #[serde(rename = "turn/interrupt")]
    TurnInterrupt(TurnInterrupt),
    /// Answered by [`ModelList`](crate::ModelList).
    #[serde(rename = "model/list")]
    ModelList(ModelListParams),
    /// The settings in force. Answered by [`ConfigAnswer`](crate::ConfigAnswer).
    #[serde(rename = "config/read")]
    ConfigRead {},
    /// Answered by [`AccountAnswer`](crate::AccountAnswer).
    #[serde(rename = "account/read")]
    AccountRead {},
    /// Answered by [`DeviceCodeLogin`](crate::DeviceCodeLogin).
    #[serde(rename = "account/login/start")]
    LoginStart(LoginStart),
    #[serde(rename = "account/login/cancel")]
    LoginCancel(LoginCancel),
    /// Answered by [`RateLimitsAnswer`](crate::RateLimitsAnswer).
    #[serde(rename = "account/rateLimits/read")]
    RateLimitsRead,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct InitializeParams {
    client_info: ClientInfo,
    capabilities: Capabilities,
}

/// The program that talks to Codex.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ClientInfo {
    pub name: String,
    pub version: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
struct Capabilities {
    opt_out_notification_methods: Vec<&'static str>,
}

impl InitializeParams {
    /// Asks for whole items only, without the text they grow by.
    #[must_use]
    pub fn new(client_info: ClientInfo) -> Self {
        Self {
            client_info,
            capabilities: Capabilities {
                opt_out_notification_methods: PARTIAL_TEXT.to_vec(),
            },
        }
    }
}

/// What a thread runs with. Codex's own settings give what is left out.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ThreadOptions {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cwd: Option<PathBuf>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub approval_policy: Option<ApprovalPolicy>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub approvals_reviewer: Option<ApprovalsReviewer>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sandbox: Option<SandboxMode>,
}

/// When Codex asks before it acts.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, VariantArray)]
#[serde(rename_all = "kebab-case")]
pub enum ApprovalPolicy {
    /// Before any command it does not know to be harmless.
    Untrusted,
    /// When the agent asks to leave the sandbox.
    OnRequest,
    Never,
}

/// Who answers the approvals.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, VariantArray)]
#[serde(rename_all = "snake_case")]
pub enum ApprovalsReviewer {
    User,
    /// A subagent weighs the risk of each.
    AutoReview,
}

/// What the agent's commands may touch.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, VariantArray)]
#[serde(rename_all = "kebab-case")]
pub enum SandboxMode {
    ReadOnly,
    WorkspaceWrite,
    DangerFullAccess,
}

/// The same as [`SandboxMode`], in the shape a turn takes it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(tag = "type", rename_all = "camelCase")]
pub enum SandboxPolicy {
    ReadOnly,
    WorkspaceWrite,
    DangerFullAccess,
}

impl From<SandboxMode> for SandboxPolicy {
    fn from(mode: SandboxMode) -> Self {
        match mode {
            SandboxMode::ReadOnly => Self::ReadOnly,
            SandboxMode::WorkspaceWrite => Self::WorkspaceWrite,
            SandboxMode::DangerFullAccess => Self::DangerFullAccess,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ThreadStart {
    #[serde(flatten)]
    options: ThreadOptions,
    #[serde(skip_serializing_if = "Option::is_none")]
    session_start_source: Option<StartSource>,
}

/// Why a thread starts, for the user's hooks.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
enum StartSource {
    Clear,
}

impl ThreadStart {
    #[must_use]
    pub fn new(options: ThreadOptions) -> Self {
        Self {
            options,
            session_start_source: None,
        }
    }

    /// The thread takes the place of one the user cleared.
    #[must_use]
    pub fn after_clear(options: ThreadOptions) -> Self {
        Self {
            options,
            session_start_source: Some(StartSource::Clear),
        }
    }
}

/// Resumes a thread. The answer leaves its turns out, since the daemon keeps its own transcript.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ThreadResume {
    thread_id: ThreadId,
    exclude_turns: bool,
    #[serde(flatten)]
    options: ThreadOptions,
}

impl ThreadResume {
    #[must_use]
    pub fn new(thread_id: ThreadId, options: ThreadOptions) -> Self {
        Self {
            thread_id,
            exclude_turns: true,
            options,
        }
    }
}

/// Copies a thread into a new one, without its turns in the answer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ThreadFork {
    thread_id: ThreadId,
    exclude_turns: bool,
    #[serde(flatten)]
    options: ThreadOptions,
}

impl ThreadFork {
    #[must_use]
    pub fn new(thread_id: ThreadId, options: ThreadOptions) -> Self {
        Self {
            thread_id,
            exclude_turns: true,
            options,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ThreadName {
    pub thread_id: ThreadId,
    pub name: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ThreadRef {
    pub thread_id: ThreadId,
}

/// Sends a prompt. What it sets holds for the next turns too.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TurnStart {
    pub thread_id: ThreadId,
    pub input: Vec<UserInput>,
    #[serde(rename = "clientUserMessageId")]
    pub tag: PromptTag,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub effort: Option<ReasoningEffort>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub approval_policy: Option<ApprovalPolicy>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub approvals_reviewer: Option<ApprovalsReviewer>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sandbox_policy: Option<SandboxPolicy>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TurnSteer {
    pub thread_id: ThreadId,
    /// The turn that runs. Codex refuses the prompt when another one does, or none.
    pub expected_turn_id: TurnId,
    pub input: Vec<UserInput>,
    #[serde(rename = "clientUserMessageId")]
    pub tag: PromptTag,
}

/// A part of a prompt.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "type", rename_all = "camelCase")]
pub enum UserInput {
    Text {
        text: String,
    },
    Image {
        url: String,
    },
    /// An image file on Codex's machine.
    LocalImage {
        path: PathBuf,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TurnInterrupt {
    pub thread_id: ThreadId,
    pub turn_id: TurnId,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelListParams {
    /// From the last page's answer.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cursor: Option<String>,
}

/// How to sign in.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(tag = "type", rename_all = "camelCase")]
pub enum LoginStart {
    /// With a ChatGPT account, by a code the user types in a browser on any device.
    ChatgptDeviceCode,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LoginCancel {
    pub login_id: LoginId,
}
