//! One `claude` process per running agent: its command line, its pipes, the daemon's control
//! requests and their answers, and its exit.

mod claude_command;
#[cfg(windows)]
pub(crate) mod job;
mod line_reader;
mod process_error;
pub(crate) mod program;
mod task;

pub(crate) use claude_command::{ClaudeCommand, InterruptedTurn, UserSetup};
#[cfg(windows)]
pub(crate) use job::Job;
pub use process_error::ProcessError;
#[cfg(windows)]
pub(crate) use task::contain;
#[cfg(unix)]
pub(crate) use task::kill_group;
pub(crate) use task::{ControlFailure, ProcessEvent, ProcessHandle, STOP_TIMEOUT, Spawned, spawn};
