//! Yetack's Android app: the agents of the user's servers, reached over SSH inside the app. The
//! same code opens a window of a phone's size on a computer.

// A GUI program on Windows, so that starting it opens no console window. A debug build keeps the
// console, which shows its log.
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

mod add_server;
mod agents_view;
mod app;
mod demo;
mod key;
mod machines_view;
mod needs_user;
mod phone;
mod phone_state;
mod platform;
mod private_file;
mod server;
mod server_feed;
mod server_link;
mod startup;
mod storage;
mod ui;

use std::path::PathBuf;

use anyhow::Context;
use cockpit_app::state;
use cockpit_app::state::AppState;
use tracing_subscriber::EnvFilter;

use crate::demo::Scene;
use crate::phone_state::{Grouping, PhoneState};
use crate::platform::Platform;
use crate::startup::{Run, Startup};
use crate::storage::Storage;

/// Shows made-up servers and agents, and reaches nothing: `--demo`, or `--demo machines`.
const DEMO_FLAG: &str = "--demo";
/// Keeps the app's files in another folder than its own: `--data /tmp/phone`.
const DATA_FLAG: &str = "--data";

/// What the log shows unless `RUST_LOG` says otherwise.
const DEFAULT_LOG: &str = "info";

fn main() -> anyhow::Result<()> {
    init_log();
    let arguments = Arguments::parse(command_line())?;
    let platform = Platform::new()?;
    let (state, phone, run) = match arguments.demo {
        Some(scene) => {
            let (state, phone) = demo::scene(scene);
            (state, phone, Run::Still)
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

/// The arguments after the program's name.
#[cfg(not(target_os = "android"))]
fn command_line() -> impl Iterator<Item = String> {
    std::env::args().skip(1)
}

/// None: Android starts the app with no command line. `std::env::args` panics there, since the
/// library Android loads has no valid count of arguments.
#[cfg(target_os = "android")]
fn command_line() -> impl Iterator<Item = String> {
    std::iter::empty()
}

/// On Android, what stderr takes is in the system's log.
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

#[derive(Debug, Default, PartialEq)]
struct Arguments {
    demo: Option<Scene>,
    data: Option<PathBuf>,
}

impl Arguments {
    fn parse(arguments: impl Iterator<Item = String>) -> anyhow::Result<Self> {
        let mut parsed = Self::default();
        let mut arguments = arguments.peekable();
        while let Some(argument) = arguments.next() {
            match argument.as_str() {
                DEMO_FLAG => {
                    let scene = arguments.next_if(|next| !next.starts_with('-'));
                    parsed.demo = Some(match scene {
                        Some(scene) => scene
                            .parse()
                            .with_context(|| format!("{DEMO_FLAG} knows no scene {scene}"))?,
                        None => Scene::default(),
                    });
                }
                DATA_FLAG => {
                    let folder = arguments
                        .next()
                        .with_context(|| format!("{DATA_FLAG} names a folder"))?;
                    parsed.data = Some(PathBuf::from(folder));
                }
                other => anyhow::bail!("unknown argument {other}"),
            }
        }
        Ok(parsed)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(arguments: &[&str]) -> anyhow::Result<Arguments> {
        Arguments::parse(arguments.iter().map(|&argument| argument.to_owned()))
    }

    #[test]
    fn the_demo_takes_an_optional_scene() {
        let scene = |arguments: &[&str]| parse(arguments).unwrap().demo;

        assert_eq!(scene(&[]), None);
        assert_eq!(scene(&["--demo"]), Some(Scene::Agents));
        assert_eq!(scene(&["--demo", "machines"]), Some(Scene::Machines));
        assert_eq!(scene(&["--demo", "--data", "/tmp/a"]), Some(Scene::Agents));
        assert!(parse(&["--demo", "unknown"]).is_err());
    }

    #[test]
    fn the_folder_is_named_whole() {
        let folder = parse(&["--data", "/tmp/a"]).unwrap().data;

        assert_eq!(folder, Some(PathBuf::from("/tmp/a")));
        assert!(parse(&["--data"]).is_err());
        assert!(parse(&["--unknown"]).is_err());
    }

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
