//! The model servers the daemon starts and stops for its agents: the check of their address, the
//! commands that start and stop them, and the record that tells the next daemon what still runs.
//! What an agent waits for, and when a server stops, is the hub's part (`hub/model_servers.rs`).

mod command;
mod list;
mod ready_check;
mod started;

pub(crate) use command::{Output, wait_until_ready};
pub(crate) use list::ModelServerList;
pub(crate) use ready_check::{Answer, check};
pub(crate) use started::StartedServers;
