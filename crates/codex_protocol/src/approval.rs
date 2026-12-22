use std::path::PathBuf;

use serde::{Deserialize, Serialize};
use strum::VariantArray;

use crate::ids::{ItemId, ThreadId, TurnId};

/// Codex asks whether a command may run.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CommandApproval {
    pub thread_id: ThreadId,
    pub turn_id: TurnId,
    /// The command's item, which `item/started` announced. Several approvals can name one item.
    pub item_id: ItemId,
    pub command: Option<String>,
    pub cwd: Option<PathBuf>,
    /// Why Codex asks, when it says.
    pub reason: Option<String>,
}

/// Codex asks whether it may change files. The changes are in the item, not in the request.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FileChangeApproval {
    pub thread_id: ThreadId,
    pub turn_id: TurnId,
    pub item_id: ItemId,
    pub reason: Option<String>,
}

/// The answer to an approval. None carries a message for the agent.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, VariantArray)]
#[serde(rename_all = "camelCase")]
pub enum ApprovalDecision {
    Accept,
    /// Denies the action, and the turn goes on.
    Decline,
    /// Denies the action and interrupts the turn.
    Cancel,
}
