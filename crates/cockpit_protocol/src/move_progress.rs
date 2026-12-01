//! How far a fork or a move on one machine is (`agent.fork`, `agent.change_folder`).
//!
//! The daemon sends a [`MoveProgress`] to every client at each step, and a few times a second
//! while it copies. Like a terminal's output, it has no number and no log: it means nothing once
//! the request has its answer, which says how the fork or the move ended.

use serde::{Deserialize, Serialize};
use strum::VariantArray;

use crate::ids::AgentId;
use crate::transfer::TransferAction;

/// A step of a fork or a move on one machine.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, VariantArray)]
#[serde(rename_all = "snake_case")]
pub enum MoveStep {
    /// The agent's `claude` ends, which ends its session file.
    Stop,
    /// The session goes to the new place, and the copy is checked.
    Copy,
    /// Claude Code starts in the new place, until it answers.
    Start,
    /// The original goes to the daemon's set-aside folder.
    SetAside,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MoveProgress {
    /// The agent that moves, or the one a fork copies.
    pub agent: AgentId,
    pub action: TransferAction,
    /// The steps planned, in order. One that turns out not to apply is skipped: the next one
    /// comes as `step`.
    pub steps: Vec<MoveStep>,
    /// The step under way.
    pub step: MoveStep,
    /// What the copy has done of the session's own file, while `step` is the copy and once it
    /// knows the file's size.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bytes: Option<ByteCount>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct ByteCount {
    pub done: u64,
    pub total: u64,
}
