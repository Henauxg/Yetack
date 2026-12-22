use std::path::Path;

use tokio::sync::mpsc;

use crate::harness::acp::{self, AcpCommand};
use crate::harness::claude::{self, ClaudeCommand};
use crate::harness::codex::{self, CodexCommand};
use crate::process::{ProcessError, ProcessEvent, Spawned};
use crate::store::RawLog;

/// How to start the process of one agent.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum AgentCommand {
    Claude(ClaudeCommand),
    Codex(CodexCommand),
    Acp(AcpCommand),
}

impl AgentCommand {
    pub(crate) fn folder(&self) -> &Path {
        match self {
            Self::Claude(command) => &command.folder,
            Self::Codex(command) => &command.folder,
            Self::Acp(command) => &command.folder,
        }
    }

    /// Starts the process, and makes the task that owns it. Each event goes to `events` through
    /// `wrap`. It waits until the process runs in its folder.
    pub(crate) fn spawn<T, M, W>(
        &self,
        raw_log: Option<RawLog>,
        events: mpsc::Sender<M>,
        wrap: W,
    ) -> Result<Spawned<T>, ProcessError>
    where
        T: Send + 'static,
        M: Send + 'static,
        W: Fn(ProcessEvent<T>) -> M + Send + 'static,
    {
        match self {
            Self::Claude(command) => claude::spawn(command, raw_log, events, wrap),
            Self::Codex(command) => codex::spawn(command, raw_log, events, wrap),
            Self::Acp(command) => acp::spawn(command, raw_log, events, wrap),
        }
    }
}
