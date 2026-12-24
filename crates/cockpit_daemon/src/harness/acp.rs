//! Any coding agent that speaks the Agent Client Protocol, run by the command of its profile: its
//! environment, its protocol, and the conversion between its messages and the cockpit's model.

mod calls;
mod compactions;
mod form;
pub(crate) mod helper;
mod launch;
mod lines;
mod notices;
mod past;
mod prompts;
mod reader;
mod recent;
mod session_messages;
mod session_options;
mod subagents;
mod told_text;
mod track;
mod wire;

pub(crate) use launch::{AcpCommand, AcpEnv, make_folder, spawn};
pub(crate) use lines::{AcpLine, AcpMessage, Interrupted, Opened, Opening, TurnEnd};
pub(crate) use prompts::{AcpPrompt, prompt_line};
pub(crate) use reader::Reader;
pub(crate) use wire::{DEFAULT_MODE, Wire};
