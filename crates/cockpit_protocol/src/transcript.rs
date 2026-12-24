//! An agent's conversation, as the cockpit models it: independent of Claude Code's wire format.

use std::path::PathBuf;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::Value;
use strum::VariantArray;

use crate::base64_bytes::Base64;
use crate::details::SendTrigger;
use crate::ids::{AlwaysChoiceId, ItemId, PendingId, TaskId};
use crate::stored_bool::{FromStoredBool, enum_or_stored_bool};
use crate::time::Timestamp;
use crate::usage::{CostUsd, TokenUsage};

/// Titles a skill's instructions, followed by the skill's command.
const SKILL_INSTRUCTIONS_TITLE: &str = "Skill instructions";

/// The title of the notice that holds a skill's instructions, such as
/// `Skill instructions: /review`. The app finds a skill's instructions by it.
pub fn skill_instructions_title(skill: &str) -> String {
    format!("{SKILL_INSTRUCTIONS_TITLE}: /{skill}")
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TranscriptItem {
    pub id: ItemId,
    /// The subagent call this item runs under; `None` at the top level.
    pub parent: Option<ItemId>,
    pub body: ItemBody,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ItemBody {
    UserMessage(UserMessage),
    AssistantText {
        markdown: String,
        /// When Claude wrote it, as Claude Code's line or the daemon's clock says. `None` from an
        /// older daemon, and in an event log it wrote.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        sent_at: Option<Timestamp>,
    },
    /// Folded in the app.
    Thinking {
        text: String,
    },
    ToolCall(ToolCall),
    /// A tool call that runs a subagent. The subagent's own items name it as their `parent`.
    Subagent(ToolCall),
    Approval(Approval),
    Question(Question),
    Plan(Plan),
    TurnEnd(TurnEnd),
    /// A line from the daemon or Claude Code that is not part of the conversation, such as
    /// "Conversation compacted" or "claude exited with status 1".
    Notice {
        text: String,
        /// Markdown that `text` titles, such as the instructions of a skill Claude Code loaded,
        /// which the app shows folded. `None` when missing, so a notice saved without it still
        /// loads.
        #[serde(default)]
        detail: Option<String>,
        /// What the notice reports, which sets how the app draws it. `Plain` when missing, so a
        /// notice saved without it still loads.
        #[serde(default, skip_serializing_if = "NoticeKind::is_plain")]
        kind: NoticeKind,
    },
}

/// What a notice reports. The task kinds come from the status a task notification gives.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize, VariantArray,
)]
#[serde(rename_all = "snake_case")]
pub enum NoticeKind {
    /// Anything else, which the chat shows as a centered line.
    #[default]
    Plain,
    /// A message another Claude session sent the agent, such as a subagent's report.
    Message,
    TaskDone,
    TaskFailed,
    TaskStopped,
}

impl NoticeKind {
    #[must_use]
    pub fn is_plain(&self) -> bool {
        *self == Self::Plain
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UserMessage {
    pub text: String,
    pub images: Vec<Image>,
    /// When the user sent it, as the daemon or Claude Code's line says. `None` from an older
    /// daemon, and in an event log it wrote.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sent_at: Option<Timestamp>,
    /// What sent it in the user's place, as a scheduled task. `None` for a message the user sent,
    /// from an older daemon, and in an event log it wrote.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub origin: Option<MessageOrigin>,
}

/// What sent a user message in the user's place.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum MessageOrigin {
    /// A run of the scheduled task `task`. `name` is the task's name when the run went, so the
    /// message still names a task deleted since.
    Task { task: TaskId, name: String },
    /// Send later: the user scheduled it at `set_at`, for the time `trigger` says.
    SendLater {
        set_at: Timestamp,
        trigger: SendTrigger,
    },
}

/// The largest image file a prompt takes. Claude counts its own per-image limit on the base64 text,
/// a third larger than the file.
pub const MAX_PROMPT_IMAGE_BYTES: usize = 5 * 1024 * 1024;

/// The most base64 text a prompt's images hold together, so that the request that carries them (a
/// message, a start, a task's save or run) stays under a frame's limit.
pub const MAX_PROMPT_IMAGES_BYTES: usize = 12 * 1024 * 1024;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Image {
    pub media_type: ImageMediaType,
    /// The image file's bytes.
    pub data: Base64,
}

/// The image types Claude accepts.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, VariantArray)]
pub enum ImageMediaType {
    #[serde(rename = "image/png")]
    Png,
    #[serde(rename = "image/jpeg")]
    Jpeg,
    #[serde(rename = "image/gif")]
    Gif,
    #[serde(rename = "image/webp")]
    Webp,
}

impl ImageMediaType {
    /// The type a file name's extension names, whatever its case, such as `shot.PNG`.
    #[must_use]
    pub fn from_file_name(name: &str) -> Option<Self> {
        let extension = name.rsplit_once('.')?.1.to_lowercase();
        match extension.as_str() {
            "png" => Some(Self::Png),
            "jpg" | "jpeg" => Some(Self::Jpeg),
            "gif" => Some(Self::Gif),
            "webp" => Some(Self::Webp),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolCall {
    /// Claude Code's tool name, such as `Bash`, `Edit` or `mcp__server__tool`.
    pub tool: String,
    /// One line for the card's title: the command, the file path, the pattern.
    pub summary: String,
    /// What the call does, as its harness says. `None` in an event log saved before kinds existed:
    /// the daemon gives such a call its kind when it reads the log, but replays the log as it is.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<ToolKind>,
    pub input: Value,
    pub status: ToolCallStatus,
    /// `None` while the call runs. For a subagent started in the background, whose call returns only
    /// Claude Code's notes for Claude, the result its task ends with, and `None` until then.
    pub output: Option<String>,
    /// The exit code of a command, when Claude Code reports it.
    pub exit_code: Option<i32>,
    /// For `Edit` and `Write`: the file and its text before and after.
    pub edit: Option<FileEdit>,
}

/// What a tool call does, whatever its harness calls the tool.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ToolKind {
    Command,
    FileRead {
        path: PathBuf,
    },
    FileEdit {
        path: PathBuf,
    },
    /// A search in the files.
    Search,
    Web,
    Mcp(McpToolId),
    Subagent,
    Skill,
    Other,
}

/// An MCP server's tool, by its name on the server.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct McpToolId {
    pub server: String,
    pub tool: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, VariantArray)]
#[serde(rename_all = "snake_case")]
pub enum ToolCallStatus {
    Running,
    Done,
    Failed,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileEdit {
    pub path: PathBuf,
    /// Empty for a file that `Write` creates, and for texts too large to keep.
    pub old_text: String,
    pub new_text: String,
    /// Whether the daemon kept the texts. `Kept` when missing, so an edit from an older daemon,
    /// or in an event log it wrote, reads as it was.
    #[serde(default, skip_serializing_if = "EditTexts::is_kept")]
    pub texts: EditTexts,
}

/// Whether a [`FileEdit`] holds its old and new text.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize, VariantArray,
)]
#[serde(rename_all = "snake_case")]
pub enum EditTexts {
    #[default]
    Kept,
    /// The old or the new text was too large for a message, so the edit holds neither.
    TooLarge,
}

impl EditTexts {
    #[must_use]
    pub fn is_kept(&self) -> bool {
        *self == Self::Kept
    }
}

/// Claude Code asks whether a tool call may run.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Approval {
    pub pending: PendingId,
    pub tool: String,
    pub summary: String,
    pub input: Value,
    /// For `Edit` and `Write`, so the app shows the change before it is allowed.
    pub edit: Option<FileEdit>,
    /// Why Claude Code asks, when it says.
    pub reason: Option<String>,
    pub answer: AnswerState<ApprovalAnswer>,
    /// The tool call it asks about, when the daemon has its item. `None` when missing, so an
    /// approval saved without it still loads.
    #[serde(default)]
    pub tool_call: Option<ItemId>,
    /// The program's own answers that allow more than this once, in its order.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub always: Vec<AlwaysChoice>,
    #[serde(default, skip_serializing_if = "AllowOnce::is_offered")]
    pub allow_once: AllowOnce,
}

/// Whether the program takes an answer that allows the call this once.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize, VariantArray,
)]
#[serde(rename_all = "snake_case")]
pub enum AllowOnce {
    #[default]
    Offered,
    /// Only [`Approval::always`] and a denial answer it.
    Unavailable,
}

impl AllowOnce {
    fn is_offered(&self) -> bool {
        *self == Self::Offered
    }
}

/// An answer after which the agent's program no longer asks for what the answer covers.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AlwaysChoice {
    pub id: AlwaysChoiceId,
    /// In the program's words, which alone say what the answer covers and for how long.
    pub name: String,
}

/// Whether an approval, a question or a plan still waits.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", content = "answer", rename_all = "snake_case")]
pub enum AnswerState<A> {
    Waiting,
    Answered(A),
    /// Claude Code withdrew the request, after an interrupt or when the process ended.
    Cancelled,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ApprovalAnswer {
    pub decision: ApprovalDecision,
    /// For a denial, what Claude should do instead.
    pub message: Option<String>,
    /// With `Allow`, the one of [`Approval::always`] the user picked in place of "once".
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub always: Option<AlwaysChoiceId>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, VariantArray)]
#[serde(rename_all = "snake_case")]
pub enum ApprovalDecision {
    Allow,
    Deny,
}

/// An `AskUserQuestion` call.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Question {
    pub pending: PendingId,
    pub questions: Vec<AskedQuestion>,
    /// One answer per question, in the same order.
    pub answer: AnswerState<Vec<QuestionAnswer>>,
    #[serde(default, skip_serializing_if = "Decline::is_unavailable")]
    pub decline: Decline,
}

impl Question {
    pub fn is_declined(&self) -> bool {
        self.decline == Decline::Declined
    }
}

/// Whether the user may refuse to answer a [`Question`], and whether they did.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize, VariantArray,
)]
#[serde(rename_all = "snake_case")]
pub enum Decline {
    /// The program takes no refusal.
    #[default]
    Unavailable,
    Offered,
    /// The question's answer is `Cancelled` then, which is how an older app shows it.
    Declined,
}

impl Decline {
    fn is_unavailable(&self) -> bool {
        *self == Self::Unavailable
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AskedQuestion {
    /// A short label, such as "Database".
    pub header: String,
    pub text: String,
    pub options: Vec<QuestionOption>,
    /// Event logs of older daemons hold `multi_select`, a `bool`, in its place.
    #[serde(alias = "multi_select", deserialize_with = "enum_or_stored_bool")]
    pub selection: Selection,
    #[serde(default, skip_serializing_if = "Requirement::is_required")]
    pub requirement: Requirement,
    #[serde(default, skip_serializing_if = "FreeText::is_accepted")]
    pub free_text: FreeText,
    /// The answer the program proposes, which the user may change before it goes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_answer: Option<QuestionAnswer>,
}

/// Whether a question takes a typed answer: the "Other" text beside its options, or alone.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize, VariantArray,
)]
#[serde(rename_all = "snake_case")]
pub enum FreeText {
    #[default]
    Accepted,
    /// Only the question's options answer it.
    Refused,
}

impl FreeText {
    fn is_accepted(&self) -> bool {
        *self == Self::Accepted
    }
}

/// Whether a question may be left empty, among answers to others or alone.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize, VariantArray,
)]
#[serde(rename_all = "snake_case")]
pub enum Requirement {
    #[default]
    Required,
    Optional,
}

impl Requirement {
    fn is_required(&self) -> bool {
        *self == Self::Required
    }
}

/// How many options of a question the user may choose.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, VariantArray)]
#[serde(rename_all = "snake_case")]
pub enum Selection {
    Single,
    Multiple,
}

impl FromStoredBool for Selection {
    fn from_stored_bool(multi_select: bool) -> Self {
        if multi_select {
            Self::Multiple
        } else {
            Self::Single
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct QuestionOption {
    pub label: String,
    pub description: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct QuestionAnswer {
    /// The labels of the chosen options.
    pub selected: Vec<String>,
    /// The text of the "Other" field, when filled.
    pub other: Option<String>,
}

impl QuestionAnswer {
    /// The question was left without an answer.
    pub fn is_empty(&self) -> bool {
        self.selected.is_empty() && self.other.is_none()
    }
}

/// An `ExitPlanMode` call.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Plan {
    pub pending: PendingId,
    pub markdown: String,
    pub answer: AnswerState<PlanAnswer>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlanAnswer {
    pub decision: PlanDecision,
    /// With `KeepPlanning`, what to change in the plan.
    pub message: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, VariantArray)]
#[serde(rename_all = "snake_case")]
pub enum PlanDecision {
    AcceptEdits,
    AskBeforeEdits,
    KeepPlanning,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(from = "StoredTurnEnd")]
pub struct TurnEnd {
    #[serde(
        rename = "duration_ms",
        serialize_with = "crate::time::serialize_millis"
    )]
    pub duration: Duration,
    /// The cost of this turn alone.
    pub cost: CostUsd,
    pub usage: TokenUsage,
    pub outcome: TurnOutcome,
    /// Why the turn failed: `Some` with `Failed` and `NotSignedIn`, else `None`.
    pub error: Option<String>,
    /// When the turn ended, on the daemon's clock. `None` from an older daemon, and in an event
    /// log it wrote.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ended_at: Option<Timestamp>,
}

/// How a turn ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, VariantArray)]
#[serde(rename_all = "snake_case")]
pub enum TurnOutcome {
    Completed,
    /// The user stopped the turn, with an interrupt.
    Stopped,
    Failed,
    /// The turn found no valid login for the agent's profile.
    NotSignedIn,
}

/// A turn end as it reads, from this daemon or from the event log of an older one, which holds
/// `stopped` and `not_signed_in`, two `bool`s, in place of `outcome`.
#[derive(Deserialize)]
struct StoredTurnEnd {
    #[serde(
        rename = "duration_ms",
        deserialize_with = "crate::time::deserialize_millis"
    )]
    duration: Duration,
    cost: CostUsd,
    usage: TokenUsage,
    outcome: Option<TurnOutcome>,
    error: Option<String>,
    #[serde(default)]
    stopped: bool,
    #[serde(default)]
    not_signed_in: bool,
    #[serde(default)]
    ended_at: Option<Timestamp>,
}

impl From<StoredTurnEnd> for TurnEnd {
    fn from(stored: StoredTurnEnd) -> Self {
        let outcome = match stored.outcome {
            Some(outcome) => outcome,
            None if stored.stopped => TurnOutcome::Stopped,
            None if stored.not_signed_in => TurnOutcome::NotSignedIn,
            None if stored.error.is_some() => TurnOutcome::Failed,
            None => TurnOutcome::Completed,
        };
        Self {
            duration: stored.duration,
            cost: stored.cost,
            usage: stored.usage,
            outcome,
            error: stored.error,
            ended_at: stored.ended_at,
        }
    }
}
