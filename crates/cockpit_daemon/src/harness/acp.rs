//! Any coding agent that speaks the Agent Client Protocol, run by the command of its profile: its
//! environment, its protocol, and the conversion between its messages and the cockpit's model.

mod calls;
mod form;
pub(crate) mod helper;
mod launch;
mod lines;
mod past;
mod prompts;
mod reader;
mod session_options;
mod wire;

pub(crate) use launch::{AcpCommand, AcpEnv, make_folder, spawn};
pub(crate) use lines::{AcpLine, AcpMessage, Opened, Opening, TurnEnd};
pub(crate) use prompts::{AcpPrompt, prompt_line};
pub(crate) use reader::Reader;
pub(crate) use wire::{DEFAULT_MODE, Wire};
