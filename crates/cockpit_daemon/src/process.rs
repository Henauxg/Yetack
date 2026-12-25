//! One process per running agent: its pipes, the daemon's control
//! requests and their answers, and its exit.

#[cfg(windows)]
pub(crate) mod job;
pub(crate) mod line_reader;
pub(crate) mod one_off;
mod process_error;
pub(crate) mod program;
mod task;

#[cfg(windows)]
pub(crate) use job::Job;
pub use process_error::ProcessError;
#[cfg(windows)]
pub(crate) use task::contain;
#[cfg(unix)]
pub(crate) use task::kill_group;
pub(crate) use task::{
    ControlFailure, ProcessEvent, ProcessHandle, START_TIMEOUT, STOP_TIMEOUT, Spawned, start,
};
