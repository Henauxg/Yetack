//! Codex, run as `codex app-server`: its command line, its protocol, and the conversion between
//! its messages and the cockpit's model.

mod approvals;
pub(crate) mod helper;
mod items;
mod launch;
mod lines;
mod permissions;
pub(crate) mod plan_usage;
mod prompts;
mod reader;
mod shell_command;
pub(crate) mod wire;
mod words;

pub(crate) use launch::{
    CODEX_HOME_ENV, CREDENTIALS_ENV, CodexCommand, CodexEnv, CodexServer, spawn,
};
pub(crate) use lines::{CodexLine, CodexMessage, Opened, Opening};
pub(crate) use permissions::{DEFAULT_MODE, Permissions};
pub(crate) use prompts::prompt_line;
pub(crate) use reader::{Reader, read_applied_settings};
