//! Yetack's Android app: the agents of the user's servers, reached over SSH inside the app. The
//! same code opens a window of a phone's size on a computer.

// No console window on Windows, except in a debug build, whose console shows the log.
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

mod add_server_form;
mod agent_actions;
mod agents_view;
mod app;
mod app_lock;
mod arguments;
mod banner;
mod blocks_places;
mod blocks_view;
mod chat_view;
mod composer_view;
mod demo;
mod demo_close;
mod demo_move;
mod demo_new_agent;
mod demo_profiles;
mod dictate;
mod dictation;
mod file_pick;
mod file_view;
mod files_view;
mod first_message;
mod key;
mod left_keys;
mod machines_view;
mod map_places;
mod map_view;
mod mcp_view;
mod message_images;
mod needs_user;
mod new_agent;
mod page_images;
mod phone;
mod phone_state;
mod platform;
mod private_file;
mod profile_places;
mod project_places;
mod quotes_view;
mod relocate;
mod saved_agent;
mod saved_form;
mod server;
mod server_feed;
mod server_link;
mod server_shell;
mod speech;
mod startup;
mod storage;
mod tabs_view;
mod terminal_feed;
mod terminal_view;
mod ui;
mod unsent;
mod waiting_view;

use std::path::PathBuf;

use cockpit_app::prefs::Prefs;
use cockpit_app::state::{self, AppState, disconnect};
use tracing_subscriber::EnvFilter;

use crate::app_lock::{AppLock, LockSettings};
use crate::arguments::Arguments;
use crate::dictation::{Dictation, DictationSettings};
use crate::page_images::PageImages;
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
    let (state, phone, dictation, lock, run) = match arguments.demo {
        Some(scene) => {
            let (state, phone) = demo::scene(scene);
            let samples = demo::samples(&state);
            let (dictation, lock) = (demo::dictation(scene), demo::lock(scene));
            (state, phone, dictation, lock, Run::Demo(samples))
        }
        None => {
            let (state, phone, run) = start(&platform, arguments.data, platform::reopens_page());
            let dictation = match &run {
                Run::Live(storage) => saved_dictation(storage),
                Run::Demo(_) | Run::Still => Dictation::default(),
            };
            let lock = AppLock::new(saved_lock(&run), platform::has_pin());
            (state, phone, dictation, lock, run)
        }
    };
    platform::launch(Startup {
        platform,
        state,
        phone,
        dictation,
        lock,
        run,
        images: PageImages::default(),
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

/// The state of an app that starts, on the agent's page that was open last when it `reopens_page`.
/// An error about its files shows in the app: a phone has no console.
fn start(
    platform: &Platform,
    data: Option<PathBuf>,
    reopens_page: bool,
) -> (AppState, PhoneState, Run) {
    let mut state = AppState::new();
    Grouping::ProjectThenMachine.apply(&mut state);
    let opened = data
        .map_or_else(|| platform.data_folder(), Ok)
        .and_then(|folder| Ok(Storage::open(folder)?))
        .and_then(|storage| Ok((storage.servers()?, storage)));
    match opened {
        Ok((servers, storage)) => {
            let mut phone = PhoneState::with_servers(&mut state, servers);
            if let Some(prefs) = saved_prefs(&storage) {
                state.prefs = prefs;
            }
            for &machine in phone.servers.keys() {
                disconnect::restore(&mut state, machine);
            }
            if reopens_page {
                let page = storage.open_page().unwrap_or_else(|error| {
                    tracing::warn!("{}", state::error_chain(&error));
                    None
                });
                phone.reopening = page.and_then(|agent| agent.among(&phone.servers));
            }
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

/// `None` leaves the phone's defaults, as a damaged file does: a preference never stops the app.
fn saved_prefs(storage: &Storage) -> Option<Prefs> {
    storage.prefs().unwrap_or_else(|error| {
        tracing::warn!("{}", state::error_chain(&error));
        None
    })
}

/// A damaged file only loses the choices: the app asks again before the voice leaves the phone.
fn saved_dictation(storage: &Storage) -> Dictation {
    let settings = storage.dictation().unwrap_or_else(|error| {
        tracing::warn!("{}", state::error_chain(&error));
        DictationSettings::default()
    });
    Dictation::with_settings(settings)
}

/// The lock is on if the app has no saved choice, or cannot read it.
fn saved_lock(run: &Run) -> LockSettings {
    let Run::Live(storage) = run else {
        return LockSettings::default();
    };
    storage.lock().unwrap_or_else(|error| {
        tracing::warn!("{}", state::error_chain(&error));
        LockSettings::default()
    })
}

#[cfg(test)]
mod tests {
    use cockpit_app::machine::MachineId;
    use cockpit_app::state::{actions, projects};
    use cockpit_protocol::AgentId;

    use super::*;

    #[test]
    fn only_an_app_whose_web_view_ended_returns_to_its_page() {
        let temp = tempfile::tempdir().unwrap();
        let server = serde_json::json!({
            "name": "atlas",
            "host": "atlas.example.org",
            "port": 22,
            "user": "ops",
            "remote_command": "/opt/yetack/bin/yetack",
        });
        let page = serde_json::json!({ "agent": {
            "host": "atlas.example.org",
            "port": 22,
            "user": "ops",
            "agent": 7,
        } });
        let servers = serde_json::json!({ "servers": [server] });
        std::fs::write(temp.path().join("servers.json"), servers.to_string()).unwrap();
        std::fs::write(temp.path().join("open_page.json"), page.to_string()).unwrap();
        let reopening = |reopens_page| {
            let folder = Some(temp.path().to_owned());
            let (_, phone, _) = start(&Platform::new().unwrap(), folder, reopens_page);
            phone.reopening
        };

        let agent = MachineId::new(1).app_agent(AgentId::new(7));
        assert_eq!(reopening(true), Some(agent));
        assert_eq!(reopening(false), None);

        std::fs::write(temp.path().join("open_page.json"), "damaged").unwrap();
        assert_eq!(reopening(true), None, "the app starts all the same");
    }

    #[test]
    fn a_disconnected_server_stays_so_when_the_app_starts_again() {
        let temp = tempfile::tempdir().unwrap();
        let server = |name: &str| {
            serde_json::json!({
                "name": name,
                "host": format!("{name}.example.org"),
                "port": 22,
                "user": "ops",
                "remote_command": "/opt/yetack/bin/yetack",
            })
        };
        let servers = serde_json::json!({ "servers": [server("atlas"), server("moth")] });
        std::fs::write(temp.path().join("servers.json"), servers.to_string()).unwrap();
        let started = || {
            let folder = Some(temp.path().to_owned());
            let (state, ..) = start(
                &Platform::new().unwrap(),
                folder,
                /* reopens_page */ false,
            );
            state
        };
        let off = |state: &AppState| -> Vec<bool> {
            let machines = state.machines.all();
            machines.map(|(_, known)| known.is_off()).collect()
        };
        let mut first = started();
        assert_eq!(off(&first), [false, false]);

        assert!(disconnect::disconnect(&mut first, MachineId::new(1)));
        let storage = Storage::open(temp.path().to_owned()).unwrap();
        storage.save_prefs(&first.prefs).unwrap();

        assert_eq!(off(&started()), [true, false]);
    }

    #[test]
    fn the_app_starts_with_the_preferences_it_saved_or_the_phones_defaults() {
        let temp = tempfile::tempdir().unwrap();
        let started = || {
            let folder = Some(temp.path().to_owned());
            let (state, ..) = start(
                &Platform::new().unwrap(),
                folder,
                /* reopens_page */ false,
            );
            state
        };
        let mut first = started();
        let defaults = first.prefs.clone();
        projects::create(&mut first, "Harbor maps");
        Grouping::Machine.apply(&mut first);
        actions::toggle_wrap(&mut first);
        let storage = Storage::open(temp.path().to_owned()).unwrap();
        storage.save_prefs(&first.prefs).unwrap();

        let again = started();
        std::fs::write(temp.path().join("prefs.json"), "damaged").unwrap();
        let damaged = started();

        assert_eq!(again.prefs, first.prefs);
        assert_eq!(Grouping::of(&again), Grouping::Machine);
        assert_eq!(damaged.prefs, defaults, "the app starts all the same");
        assert_eq!(Grouping::of(&damaged), Grouping::ProjectThenMachine);
    }

    #[test]
    fn the_lock_is_on_until_the_file_says_otherwise() {
        let temp = tempfile::tempdir().unwrap();
        let storage = Storage::open(temp.path().to_owned()).unwrap();
        let run = Run::Live(storage.clone());
        let off = LockSettings {
            on: false,
            ..LockSettings::default()
        };

        assert!(saved_lock(&run).on);
        storage.save_lock(off).unwrap();
        assert_eq!(saved_lock(&run), off);
        std::fs::write(temp.path().join("lock.json"), "damaged").unwrap();
        assert!(saved_lock(&run).on);
        assert!(saved_lock(&Run::Still).on);
    }

    #[test]
    fn a_damaged_servers_file_shows_and_is_kept() {
        let temp = tempfile::tempdir().unwrap();
        let file = temp.path().join("servers.json");
        std::fs::write(&file, "damaged").unwrap();

        let (state, phone, run) = start(
            &Platform::new().unwrap(),
            Some(temp.path().to_owned()),
            /* reopens_page */ false,
        );

        assert!(state.machines.is_empty());
        assert!(phone.problem.unwrap().contains("servers.json"));
        assert!(matches!(run, Run::Still), "nothing is saved over it");
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "damaged");
    }
}
