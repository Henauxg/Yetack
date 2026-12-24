#![allow(
    clippy::panic,
    clippy::expect_used,
    clippy::unwrap_used,
    reason = "test code: a failure is a failed test"
)]

//! The words Codex writes, which the types take from their variants' names.

use codex_protocol::{
    CollabTool, ErrorKind, ItemStatus, McpAuthStatus, McpRuntimeStatus, McpStartupStatus,
    PlanStepStatus, SubagentActivityKind, TurnStatus,
};
use strum::VariantArray;

fn words<W: VariantArray + Copy + Into<&'static str>>() -> Vec<&'static str> {
    W::VARIANTS.iter().map(|&word| word.into()).collect()
}

#[test]
fn words_are_pinned() {
    assert_eq!(
        words::<TurnStatus>(),
        ["inProgress", "completed", "interrupted", "failed"]
    );
    assert_eq!(
        words::<ItemStatus>(),
        ["inProgress", "completed", "failed", "declined"]
    );
    assert_eq!(
        words::<PlanStepStatus>(),
        ["pending", "inProgress", "completed"]
    );
    assert_eq!(
        words::<ErrorKind>(),
        [
            "unauthorized",
            "usageLimitExceeded",
            "rateLimitExceeded",
            "contextWindowExceeded",
            "activeTurnNotSteerable"
        ]
    );
    assert_eq!(
        words::<CollabTool>(),
        [
            "spawnAgent",
            "sendInput",
            "resumeAgent",
            "wait",
            "closeAgent",
            "sendMessage",
            "followupTask",
            "interruptAgent",
            "listAgents"
        ]
    );
    assert_eq!(
        words::<SubagentActivityKind>(),
        ["started", "interacted", "interrupted", "completed"]
    );
    assert_eq!(
        words::<McpRuntimeStatus>(),
        [
            "notStarted",
            "starting",
            "connected",
            "authenticationRequired",
            "failed",
            "cancelled",
            "disabled"
        ]
    );
    assert_eq!(
        words::<McpAuthStatus>(),
        [
            "unknown",
            "unsupported",
            "notLoggedIn",
            "bearerToken",
            "oAuth"
        ]
    );
    assert_eq!(
        words::<McpStartupStatus>(),
        ["starting", "ready", "failed", "cancelled"]
    );
}
