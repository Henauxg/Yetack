//! The state folder: the lock, the daemon's id, `agents.json`, `settings.json`,
//! `closed-sessions.json`, `tasks.json` and its images, `account-spend.json`, the event and raw
//! logs, and the scheduled prompts.

mod agents_file;
mod atomic_file;
mod daemon_id;
mod daemon_settings;
mod event_log;
mod raw_log;
mod scheduled_file;
mod spend_file;
mod state_dir;
mod store_error;
mod task_images_file;
mod tasks_file;

pub(crate) use agents_file::{
    AgentRecord, AgentsFile, BootId, PastFile, RecordedProcess, ResumeAs, TakenUp,
};
pub(crate) use atomic_file::{read_json, write_bytes_unsynced, write_json};
pub(crate) use daemon_id::load_or_make_daemon_id;
pub(crate) use daemon_settings::DaemonSettings;
pub(crate) use event_log::{
    DetailsFrame, EventLogs, LatestDetails, LogName, ReplayRead, details_path, for_each_event,
    move_details_out, read_latest_details, read_replay,
};
pub(crate) use raw_log::{Direction, LoggedLine, RawLog};
pub(crate) use scheduled_file::{ScheduledFile, StoredPrompt};
pub(crate) use spend_file::SpendFile;
#[cfg(unix)]
pub(crate) use state_dir::lock_path;
pub(crate) use state_dir::{ServeLock, StateDir, create_private_folder, owner_only, raw_log_path};
pub use state_dir::{default_state_dir, socket_path};
pub use store_error::StoreError;
pub(crate) use task_images_file::TaskImagesFile;
pub(crate) use tasks_file::TasksFile;
