//! The Yetack desktop app: a window that watches and steers the agents of one daemon.

// A GUI program on Windows, so that starting it opens no console window. A debug build keeps the
// console, which shows its log.
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

mod app_update;
mod bridge;
mod browser;
mod command_line;
mod config;
mod connection;
mod demo;
mod desktop_state;
mod file_manager;
mod fonts;
mod harness_release;
mod in_app_host;
mod local;
mod local_start;
mod logging;
mod machine_line;
mod no_daemon;
mod notifications;
mod page_files;
mod pdf_files;
mod perf_box;
mod prefs_file;
mod reach;
mod reach_label;
mod release_daemon;
mod self_update;
mod server_daemon;
#[cfg(unix)]
mod service;
mod service_update;
mod source_runs;
#[cfg(all(windows, feature = "voice"))]
mod speech_library;
mod style;
mod terminal_feed;
mod ui;
mod update_script;
mod voice_desk;
#[cfg(feature = "voice")]
mod voice_engine;
mod voice_hints;
#[cfg(feature = "voice")]
mod voice_models;
mod voice_prefs;
#[cfg_attr(
    not(feature = "voice"),
    expect(
        dead_code,
        reason = "a build without the `voice` feature never records, and shows no mic"
    )
)]
mod voice_state;
#[cfg(target_os = "linux")]
mod webview_settings;
mod zip_archive;

use std::process::ExitCode;

use cockpit_app::daemon_label::DaemonLabel;
use cockpit_app::machine::MachineId;
use cockpit_app::machine_config::MachineConfig;
use cockpit_app::state::machine_sources::SourceState;
use cockpit_app::state::{self, Drafts, MachineState, WindowSpot};
use dioxus::LaunchBuilder;
use dioxus::desktop::tao::dpi::PhysicalPosition;
use dioxus::desktop::tao::event::Event;
use dioxus::desktop::tao::window::Icon;
use dioxus::desktop::{LogicalSize, WindowBuilder};

use crate::config::{Config, ConfigError, DaemonConfig, Environment};
use crate::connection::Startup;
use crate::desktop_state::DesktopState;
use crate::in_app_host::InAppHost;
use crate::prefs_file::PrefsFile;
use crate::reach::Places;
use crate::style::STYLESHEET;

/// The name the window title, the sidebar and the notifications show.
const APP_NAME: &str = "Yetack";

/// The window's icon, for window managers that read it from the window. A Wayland desktop takes
/// the icon from the desktop entry instead, which `flake.nix` installs with the same artwork.
pub(crate) const ICON_PNG: &[u8] = include_bytes!("../assets/yetack-256.png");

/// The theme's background, so the window does not flash white before the page draws.
const BACKGROUND: (u8, u8, u8, u8) = (24, 24, 24, 255);

/// A popped-out window's size when it opens.
pub(crate) const POPOUT_SIZE: LogicalSize<f64> = LogicalSize::new(900.0, 800.0);

fn main() -> anyhow::Result<ExitCode> {
    #[cfg(unix)]
    if let Some(state_dir) = service::requested(&std::env::args_os().skip(1).collect::<Vec<_>>()) {
        return Ok(service::run(state_dir));
    }
    // SAFETY: no other thread runs yet: nothing above starts one, and the signal watcher, the
    // daemon's threads and the window start below.
    #[cfg(target_os = "linux")]
    unsafe {
        webview_settings::turn_off_accelerated_compositing()
    };
    let environment = Environment::from_process();
    logging::init(&environment);
    #[cfg(all(windows, feature = "voice"))]
    speech_library::restrict_dll_search();
    let arguments: Vec<String> = std::env::args().skip(1).collect();
    if let Some(pid) = self_update::after_update(&arguments) {
        self_update::wait_for_exit(pid);
    }
    self_update::remove_leftovers();
    let demo = demo::is_requested(&arguments);
    // Logged as well: a GUI program on Windows has no stderr for the error `main` returns.
    let log = |error: &ConfigError| tracing::error!("{}", state::error_chain(error));
    let config = Config::load(&environment).inspect_err(log)?;
    let places = Places::new(&environment).inspect_err(log)?;
    let label = reach::label(config.daemon.as_ref().unwrap_or(&DaemonConfig::default()));
    let mut state = if demo {
        demo::state(&label)
    } else {
        local::new_state(&label)
    };
    if !demo {
        state.machines.sources = config
            .machine_sources
            .into_iter()
            .map(SourceState::new)
            .collect();
    }
    let mut desktop = if demo {
        demo::desktop()
    } else {
        DesktopState::default()
    };
    desktop.local.configured = config.daemon;
    desktop.local.label = label;
    if let Some(screen) = demo::update_screen(&arguments) {
        demo::show_update_screen(&mut state, &mut desktop, screen);
    }
    let mut drafts = if demo {
        demo::drafts()
    } else {
        Drafts::default()
    };
    if let Some(scene) = demo::showcase_scene(&arguments) {
        demo::showcase(&mut state, &mut drafts, scene);
        demo::calm_load();
        // The made-up new release would show in the pictures.
        desktop.prefs.updates.check = false;
    }
    if let Some(scene) = demo::machines_scene(&arguments) {
        demo::show_machines(&mut state, &mut desktop, scene);
    }
    if let Some(screen) = demo::app_update_screen(&arguments) {
        demo::show_app_update(&mut desktop, screen);
    }
    let demo_local = demo::local_scene(&arguments);
    if let Some(scene) = demo_local {
        demo::show_local(&mut desktop.local, scene);
    }
    let machines: Vec<(MachineId, MachineConfig)> =
        (1..).map(MachineId::new).zip(config.machines).collect();
    if !demo {
        for (machine, remote) in &machines {
            state.machines.insert(
                *machine,
                MachineState::new(DaemonLabel::ssh(remote.name.clone())),
            );
        }
    }
    // The demo's agents take the ids of real ones: its choices, a muted agent first, stay out of
    // the real preferences.
    let prefs_file = prefs_file::file(&environment).filter(|_| !demo);
    if let Some(file) = &prefs_file {
        let saved = PrefsFile::load(file);
        state.prefs = saved.app;
        desktop.prefs = saved.desktop;
    }
    state::notification_levels::start_from_config(&mut state, config.notifications.enabled);
    let in_app = InAppHost::default();
    in_app_host::stop_on_signals(in_app.clone(), remove_gpu_marker);
    in_app_host::stop_on_panic(in_app.clone());
    let startup = Startup {
        state,
        desktop,
        machines,
        places,
        in_app: in_app.clone(),
        notifications: !demo,
        demo,
        demo_local,
        prefs_file,
        drafts,
    };
    let window = WindowBuilder::new()
        .with_title(APP_NAME)
        .with_inner_size(LogicalSize::new(1440.0, 900.0))
        .with_min_inner_size(LogicalSize::new(720.0, 480.0));
    let mut desktop = dioxus::desktop::Config::new()
        .with_window(window)
        .with_menu(None)
        .with_background_color(BACKGROUND)
        .with_custom_head(page_head())
        .with_custom_event_handler(move |event, _| {
            // The event loop ends the process right after this event, without dropping anything.
            if let Event::LoopDestroyed = event {
                in_app.shutdown();
                remove_gpu_marker();
            }
        });
    match dioxus::desktop::icon_from_memory::<Icon>(ICON_PNG) {
        Ok(icon) => desktop = desktop.with_icon(icon),
        Err(error) => tracing::warn!("cannot load the window icon: {error}"),
    }
    #[cfg(target_os = "linux")]
    if let Err(error) = webview_settings::set_missing_dpi() {
        tracing::warn!("cannot check GTK's DPI: {error}");
    }
    LaunchBuilder::desktop()
        .with_cfg(desktop)
        .with_context(startup)
        .launch(ui::App);
    Ok(ExitCode::SUCCESS)
}

/// A clean exit removes the file a GPU step keeps: the step that runs then does not end the app,
/// which is ending anyway.
fn remove_gpu_marker() {
    #[cfg(feature = "voice")]
    if let Some(marker) = voice_models::gpu_marker() {
        marker.remove();
    }
}

/// The page's head, the same in every window: the fonts and the style sheet.
fn page_head() -> String {
    format!("<style>{}{STYLESHEET}</style>", fonts::font_faces())
}

/// A popped-out window, with the main window's look, at `spot` or where the system puts it.
pub(crate) fn popout_config(title: &str, spot: Option<WindowSpot>) -> dioxus::desktop::Config {
    let mut window = WindowBuilder::new()
        .with_title(title)
        .with_inner_size(POPOUT_SIZE)
        .with_min_inner_size(LogicalSize::new(360.0, 240.0));
    if let Some(spot) = spot {
        window = window.with_position(PhysicalPosition::new(spot.x, spot.y));
    }
    let mut config = dioxus::desktop::Config::new()
        .with_window(window)
        .with_menu(None)
        .with_background_color(BACKGROUND)
        .with_custom_head(page_head());
    if let Ok(icon) = dioxus::desktop::icon_from_memory::<Icon>(ICON_PNG) {
        config = config.with_icon(icon);
    }
    config
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_icon_decodes() {
        assert!(dioxus::desktop::icon_from_memory::<Icon>(ICON_PNG).is_ok());
    }
}
