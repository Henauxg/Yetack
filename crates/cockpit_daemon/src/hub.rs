//! The hub: one task that owns every agent, numbers the events, logs them, and sends them to every
//! connected client.

mod agents;
mod claude_command;
mod claude_defaults;
mod claude_probe;
mod clients;
mod closed_choices;
mod code_sign_in;
mod control;
mod errors;
mod folders;
mod harnesses;
mod history;
mod input;
mod model_servers;
mod order;
mod past_sessions;
mod profile_models;
mod profiles;
mod requests;
mod restart;
mod restore;
mod scheduled;
mod shells;
mod spend;
mod start;
mod state;
mod tasks;
mod terminal_text;
mod terminal_viewers;
mod terminals;
mod transfers;
mod usage_refresh;

pub(crate) use clients::ClientId;
#[cfg(unix)]
pub(crate) use input::AgentSession;
pub(crate) use input::{HubInput, Joined, Registration};
pub(crate) use restore::{Restored, restore};
pub(crate) use state::Hub;
pub(crate) use terminals::home_folder;
