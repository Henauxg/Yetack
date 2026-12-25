//! The Yetack daemon: Claude Code processes, the hub, the store and the socket server.
//!
//! [`serve`] runs it behind its socket: the `yetack` binary calls it for
//! `yetack serve`. [`InAppDaemon`] runs it inside the desktop app, for clients in the
//! same process.

mod agent_tools;
mod blocking;
mod browse;
mod daemon;
mod daemon_config;
mod error_chain;
mod git;
mod harness;
mod hub;
mod in_app_daemon;
mod lock_holder;
mod machine_load;
mod mcp_remove;
mod model_server;
mod process;
mod profiles;
mod project_memory;
mod read_file;
mod repository;
mod scheduled_jobs;
mod serve;
mod server;
mod session_copy;
mod session_search;
mod session_transfer;
mod sessions;
mod speech_hints;
mod store;
#[cfg(test)]
#[cfg(unix)]
mod test_script;
mod transcript;
#[cfg(windows)]
mod windows_files;
#[cfg(any(windows, test))]
mod windows_path;

pub use agent_tools::{
    AGENT_ENV, LIST_TERMINALS_TOOL, MCP_SUBCOMMAND, McpCommand, READ_TERMINAL_TOOL,
};
pub use daemon_config::{
    CLAUDE_CONFIG_DIR_ENV, CLAUDE_PROGRAM_ENV, ClaudeConfigSource, DaemonConfig, HOME_ENV,
    STATE_DIR_FLAG,
};
pub use in_app_daemon::InAppDaemon;
#[cfg(unix)]
pub use lock_holder::{
    LockHolder, LockHolderError, StopLockHolderError, lock_held_since, lock_holder,
    stop_lock_holder,
};
pub use process::ProcessError;
pub use profiles::{API_KEY_ENV, AUTH_TOKEN_ENV, ENVIRONMENT_CREDENTIALS_ENV};
pub use scheduled_jobs::may_hold_scheduled_job;
pub use serve::{START_TASK, ServeError};
#[cfg(unix)]
pub use serve::{serve, serve_with_agent_tools};
#[cfg(unix)]
pub use server::{PeerError, UserId};
pub use store::{StoreError, default_state_dir, socket_path};
