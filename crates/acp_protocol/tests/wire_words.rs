#![allow(
    clippy::panic,
    clippy::expect_used,
    clippy::unwrap_used,
    reason = "test code: a failure is a failed test"
)]

//! The words an agent writes, which the types take from their variants' names.

use acp_protocol::{
    ChildStatus, CompactionStatus, OptionCategory, OptionKind, PlanStatus, StopReason,
    SubagentActivity, SubagentStop, ToolCallStatus, ToolKind,
};
use strum::VariantArray;

fn words<W: VariantArray + Copy + Into<&'static str>>() -> Vec<&'static str> {
    W::VARIANTS.iter().map(|&word| word.into()).collect()
}

#[test]
fn words_are_pinned() {
    assert_eq!(
        words::<StopReason>(),
        [
            "end_turn",
            "max_tokens",
            "max_turn_requests",
            "refusal",
            "cancelled"
        ]
    );
    assert_eq!(
        words::<ToolKind>(),
        [
            "read",
            "edit",
            "delete",
            "move",
            "search",
            "execute",
            "think",
            "fetch",
            "switch_mode",
            "other"
        ]
    );
    assert_eq!(
        words::<ToolCallStatus>(),
        ["pending", "in_progress", "completed", "failed"]
    );
    assert_eq!(
        words::<OptionKind>(),
        ["allow_once", "allow_always", "reject_once", "reject_always"]
    );
    assert_eq!(
        words::<PlanStatus>(),
        ["pending", "in_progress", "completed"]
    );
    assert_eq!(
        words::<SubagentActivity>(),
        ["running", "requires_action", "idle", "unknown"]
    );
    assert_eq!(
        words::<SubagentStop>(),
        [
            "end_turn",
            "max_tokens",
            "max_turn_requests",
            "refusal",
            "cancelled",
            "error"
        ]
    );
    assert_eq!(
        words::<ChildStatus>(),
        ["created", "running", "completed", "failed", "interrupted"]
    );
    assert_eq!(
        words::<CompactionStatus>(),
        ["in_progress", "completed", "failed", "cancelled"]
    );
    assert_eq!(
        words::<OptionCategory>(),
        ["mode", "model", "model_config", "speed", "thought_level"]
    );
}
