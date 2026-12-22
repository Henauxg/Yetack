//! Yetack's Android app: the agents of the user's servers, reached over SSH inside the app. The
//! same code opens a window of a phone's size on a computer.

// No console window on Windows, except in a debug build, whose console shows the log.
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

mod add_server_form;
mod agents_view;
mod app;
mod arguments;
mod blocks_places;
mod blocks_view;
mod chat_view;
mod composer_view;
mod demo;
mod file_view;
mod files_view;
mod key;
mod left_keys;
mod machines_view;
mod mcp_view;
mod message_images;
mod needs_user;
mod phone;
mod phone_state;
mod platform;
mod private_file;
mod quotes_view;
mod server;
mod server_feed;
mod server_link;
mod server_shell;
mod startup;
mod storage;
mod tabs_view;
mod terminal_feed;
mod terminal_view;
mod ui;
mod unsent;
mod waiting_view;

use std::path::PathBuf;

use cockpit_app::state;
use cockpit_app::state::AppState;
use tracing_subscriber::EnvFilter;

use crate::arguments::Arguments;
use crate::phone_state::{Grouping, PhoneState};
use crate::platform::Platform;
use crate::startup::{Run, Startup};
use crate::storage::Storage;

/// What the log shows unless `RUST_LOG` says otherwise.
const DEFAULT_LOG: &str = "info";

fn main() -> anyhow::Result<()> {
    init_log();
    let arguments = Arguments::parse(arguments::command_line())?;
    let platform = Platform::new()?;
    let (state, phone, run) = match arguments.demo {
        Some(scene) => {
            let (state, phone) = demo::scene(scene);
            let samples = demo::samples(&state);
            (state, phone, Run::Demo(samples))
        }
        None => start(&platform, arguments.data),
    };
    platform::launch(Startup {
        platform,
        state,
        phone,
        run,
    });
    Ok(())
}

/// On Android, the system's log shows what goes to stderr.
fn init_log() {
    let filter = EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new(DEFAULT_LOG));
    tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_writer(std::io::stderr)
        .with_ansi(false)
        .init();
}

/// The state of an app that starts. An error about its files shows in the app: a phone has no
/// console.
fn start(platform: &Platform, data: Option<PathBuf>) -> (AppState, PhoneState, Run) {
    let mut state = AppState::new();
    Grouping::ProjectThenMachine.apply(&mut state);
    let opened = data
        .map_or_else(|| platform.data_folder(), Ok)
        .and_then(|folder| Ok(Storage::open(folder)?))
        .and_then(|storage| Ok((storage.servers()?, storage)));
    match opened {
        Ok((servers, storage)) => {
            let phone = PhoneState::with_servers(&mut state, servers);
            (state, phone, Run::Live(storage))
        }
        Err(error) => {
            let error = state::error_chain(error.as_ref());
            tracing::error!("{error}");
            let phone = PhoneState {
                problem: Some(error),
                ..PhoneState::default()
            };
            (state, phone, Run::Still)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_damaged_servers_file_shows_and_is_kept() {
        let temp = tempfile::tempdir().unwrap();
        let file = temp.path().join("servers.json");
        std::fs::write(&file, "damaged").unwrap();

        let (state, phone, run) = start(&Platform::new().unwrap(), Some(temp.path().to_owned()));

        assert!(state.machines.is_empty());
        assert!(phone.problem.unwrap().contains("servers.json"));
        assert!(matches!(run, Run::Still), "nothing is saved over it");
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "damaged");
    }
}
