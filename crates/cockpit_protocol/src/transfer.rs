//! A conversation on its way to another machine. The daemons do not reach each other: the app reads
//! it from one in chunks, and writes them to the other.

use std::path::PathBuf;

use serde::{Deserialize, Serialize};
use strum::VariantArray;

use crate::agent::{Effort, Mark, PermissionMode};
use crate::base64_bytes::Base64;
use crate::harness::HarnessKind;
use crate::ids::{AgentId, ProfileId, SessionId};
use crate::request::MemoryCopy;

/// The most bytes of a chunk, before base64: well under a line's limit.
pub const MAX_CHUNK_BYTES: usize = 4 * 1024 * 1024;

/// One daemon's export or import. Ids are never reused while the daemon runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(transparent)]
pub struct TransferId(u32);

impl TransferId {
    pub fn new(raw: u32) -> Self {
        Self(raw)
    }

    pub fn get(self) -> u32 {
        self.0
    }
}

/// What a transfer makes on the other machine.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, VariantArray)]
#[serde(rename_all = "snake_case")]
pub enum TransferAction {
    /// The same session, whose agent here closes once the one there runs.
    Move,
    /// A new session. The agent here goes on.
    Fork,
}

/// Which of the conversation's folders a file is in.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, VariantArray)]
#[serde(rename_all = "snake_case")]
pub enum TransferPart {
    /// The session's own file, which has no name.
    Session,
    /// A side file: a subagent's conversation, a saved output.
    Side,
    /// A note of the project's memory.
    Memory,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TransferFile {
    pub part: TransferPart,
    /// Relative, with `/` between its parts. Empty for the session's own file.
    pub name: String,
    pub bytes: u64,
}

/// A conversation as its daemon describes it to the one that takes it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Conversation {
    pub session: SessionId,
    /// The program it belongs to: only a profile of the same one takes it.
    #[serde(default)]
    pub harness: HarnessKind,
    pub title: String,
    pub model: Option<String>,
    pub effort: Option<Effort>,
    pub mode: Option<PermissionMode>,
    pub mark: Mark,
    /// Whether its agent runs: a stopped agent stays stopped.
    pub running: bool,
    /// The session's own file first.
    pub files: Vec<TransferFile>,
}

impl Conversation {
    #[must_use]
    pub fn bytes(&self) -> u64 {
        self.files
            .iter()
            .fold(0, |sum, file| sum.saturating_add(file.bytes))
    }
}

/// What a fork or a move of an agent's conversation would take, for the dialog that asks.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConversationParams {
    pub agent: AgentId,
    /// Where it would go on this machine. `None` for another machine.
    pub to: Option<ConversationPlace>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConversationPlace {
    pub folder: PathBuf,
    pub profile: ProfileId,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConversationSize {
    /// The session's own file and its side files.
    pub bytes: u64,
    pub notes: Notes,
}

/// The notes of the project's memory.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, VariantArray)]
#[serde(rename_all = "snake_case")]
pub enum Notes {
    None,
    /// The conversation finds the same notes where it goes.
    Shared,
    /// Where it goes has a memory of its own.
    Apart,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExportStartParams {
    pub agent: AgentId,
    pub action: TransferAction,
    #[serde(default)]
    pub memory: MemoryCopy,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExportReadParams {
    pub transfer: TransferId,
    /// The file's index in [`Conversation::files`].
    pub file: u32,
    pub offset: u64,
}

/// How an export ends.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, VariantArray)]
#[serde(rename_all = "snake_case")]
pub enum ExportOutcome {
    /// The conversation runs on the other machine: a move closes the agent here.
    Arrived,
    /// The agent goes on here.
    Cancelled,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExportEndParams {
    pub transfer: TransferId,
    pub outcome: ExportOutcome,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ImportStartParams {
    pub conversation: Conversation,
    pub action: TransferAction,
    pub profile: ProfileId,
    /// Absolute, on the machine that takes the conversation.
    pub folder: PathBuf,
    /// What the user chose: a conversation that brings notes unasked is refused.
    #[serde(default)]
    pub memory: MemoryCopy,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ImportWriteParams {
    pub transfer: TransferId,
    pub file: u32,
    /// Where the chunk goes: the bytes the file has so far.
    pub offset: u64,
    pub data: Base64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct TransferParams {
    pub transfer: TransferId,
}
