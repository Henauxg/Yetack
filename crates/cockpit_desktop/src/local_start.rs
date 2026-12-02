//! Where Local's agents run from the next start, as the Settings dialog's Local section sets it.
//! The config keeps it, as it keeps the choice of the "No daemon answers" screen.

use cockpit_app::config::{DAEMON_SECTION, DaemonConfig};
use cockpit_app::state::machines::THIS_COMPUTER;
use cockpit_app::state::{AppState, Dialog, SettingsTab};
use strum::VariantArray;

use crate::local::LocalDaemon;
use crate::no_daemon;

/// What the Local section says where the background service does not run.
const IN_APP_ONLY: &str = "On Windows, the agents always run in this app. Windows has no background service. To run agents elsewhere, add a server in Machines.";

/// Where Local's agents run from the next start, as the Settings dialog sets it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, VariantArray)]
pub enum StartDaemon {
    /// The agents stop when the app closes.
    InApp,
    /// The app starts the background service when none answers, and the agents outlive the app.
    Service,
    /// The app reaches a service that runs, and asks what to do when none answers.
    Ask,
}

impl StartDaemon {
    /// The config of this choice. A socket `current` names stays.
    fn config(self, current: Option<&DaemonConfig>) -> DaemonConfig {
        let socket = match current {
            Some(DaemonConfig::Local { socket, .. }) => socket.clone(),
            Some(DaemonConfig::Ssh { .. } | DaemonConfig::InApp) | None => None,
        };
        match self {
            Self::InApp => DaemonConfig::InApp,
            Self::Service => DaemonConfig::Local {
                socket,
                start_service: true,
            },
            Self::Ask => DaemonConfig::Local {
                socket,
                start_service: false,
            },
        }
    }
}

/// What the Local section shows of where its agents run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LocalStart {
    /// The choices, with the one the config makes.
    Choices(StartDaemon),
    /// Why the section offers no choice.
    Note(String),
}

/// What the Local section shows for the config's daemon. A daemon over SSH is set in the config
/// file alone. A config without a daemon asks, as "Ask" does.
pub fn section(local: &LocalDaemon) -> LocalStart {
    let chosen = match &local.configured {
        Some(DaemonConfig::Ssh { host, .. }) => {
            return LocalStart::Note(format!(
                "The agents run on {host}, over SSH, as the config file's [{DAEMON_SECTION}] section says. Change it in the file."
            ));
        }
        Some(DaemonConfig::InApp) => StartDaemon::InApp,
        Some(DaemonConfig::Local {
            start_service: true,
            ..
        }) => StartDaemon::Service,
        Some(DaemonConfig::Local {
            start_service: false,
            ..
        })
        | None => StartDaemon::Ask,
    };
    if local.service_offered {
        LocalStart::Choices(chosen)
    } else {
        LocalStart::Note(IN_APP_ONLY.to_owned())
    }
}

/// What the "No daemon answers" screen says of changing its choice later, while "Use this every
/// time" is ticked and where the Local section offers choices.
pub fn change_later(local: &LocalDaemon) -> Option<String> {
    (local.service_offered && no_daemon::every_time(local)).then(|| {
        format!(
            "You can change it later under {THIS_COMPUTER} in Settings, from the gear at the foot of the sidebar."
        )
    })
}

/// A click on one of the Local section's choices. Returns the daemon for the config to take. The
/// section shows the choice once the config took it.
pub fn choose(local: &mut LocalDaemon, choice: StartDaemon) -> Option<DaemonConfig> {
    local.start_error = None;
    if !matches!(section(local), LocalStart::Choices(_)) {
        return None;
    }
    Some(choice.config(local.configured.as_ref()))
}

/// Whether the section is on screen. Its line about a choice the config did not take goes with it.
pub fn on_screen(state: &AppState) -> bool {
    matches!(&state.ui.dialog, Some(Dialog::Settings(view)) if view.tab == SettingsTab::General)
}

/// Writes `next` to the config with `write`, unless the config names it already: a click sent
/// earlier may have made it so. A config without a daemon takes every choice, "Ask" included, so
/// that the question's "Use this every time" starts unticked from then on. A refusal, as a
/// read-only config gives, keeps the config's choice, and the Local section says why under it. The
/// window's notes sit under the dialog's backdrop, so they say it only when the section is not on
/// screen.
pub fn save(
    state: &mut AppState,
    local: &mut LocalDaemon,
    next: DaemonConfig,
    write: impl FnOnce(&DaemonConfig) -> Result<(), String>,
) {
    if local.configured.as_ref() == Some(&next) {
        return;
    }
    let error = match write(&next) {
        Ok(()) => {
            local.configured = Some(next);
            return;
        }
        Err(error) => error,
    };
    if on_screen(state) {
        local.start_error = Some(format!("Not saved: {error}"));
    } else {
        state.ui.report(format!(
            "Cannot save where {THIS_COMPUTER}'s agents run: {error}"
        ));
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use cockpit_app::config::Config;
    use cockpit_app::daemon_label::DaemonLabel;
    use cockpit_app::state::{settings, state_with};

    use super::*;
    use crate::no_daemon::{Absence, DaemonChoice};

    const READ_ONLY: &str =
        "/nix/store/made-up-home-manager-files/.config/yetack/config.toml is read-only";

    /// The General tab, where the background service runs and the config names no daemon.
    fn general() -> (AppState, LocalDaemon) {
        let mut state = state_with(Vec::new());
        settings::open(&mut state);
        let local = LocalDaemon {
            service_offered: true,
            ..LocalDaemon::default()
        };
        (state, local)
    }

    #[test]
    fn each_start_choice_names_its_daemon_and_keeps_a_socket_the_config_names() {
        let socket = Some(PathBuf::from("/run/cockpit/agents.sock"));
        let (_, mut local) = general();
        local.configured = Some(DaemonConfig::Local {
            socket: socket.clone(),
            start_service: false,
        });

        let to_service = choose(&mut local, StartDaemon::Service);
        let to_app = choose(&mut local, StartDaemon::InApp);

        assert_eq!(
            to_service,
            Some(DaemonConfig::Local {
                socket,
                start_service: true,
            })
        );
        assert_eq!(to_app, Some(DaemonConfig::InApp));
        assert_eq!(
            section(&local),
            LocalStart::Choices(StartDaemon::Ask),
            "the section waits for the config to take a choice"
        );
    }

    #[test]
    fn quick_clicks_end_on_the_last_choice_and_write_each_change_once() {
        let (mut state, mut local) = general();
        let mut written = Vec::new();

        // The clicks come before the connection task writes the first one.
        let mut sent = Vec::new();
        for choice in [StartDaemon::Service, StartDaemon::Service, StartDaemon::Ask] {
            sent.extend(choose(&mut local, choice));
        }
        for next in sent {
            save(&mut state, &mut local, next, |next| {
                written.push(next.clone());
                Ok(())
            });
        }
        let current = choose(&mut local, StartDaemon::Ask);
        if let Some(current) = current {
            save(&mut state, &mut local, current, |_| {
                Err(READ_ONLY.to_owned())
            });
        }

        assert_eq!(section(&local), LocalStart::Choices(StartDaemon::Ask));
        assert_eq!(
            written,
            [
                DaemonConfig::Local {
                    socket: None,
                    start_service: true,
                },
                DaemonConfig::default(),
            ]
        );
        assert_eq!(
            local.start_error, None,
            "the config names the current choice already"
        );
    }

    #[test]
    fn a_start_choice_the_config_refuses_keeps_the_old_one_and_says_why_under_it() {
        let (mut state, mut local) = general();
        let Some(next) = choose(&mut local, StartDaemon::InApp) else {
            panic!("the section offers no choice");
        };

        save(&mut state, &mut local, next, |_| Err(READ_ONLY.to_owned()));
        let refused = (section(&local), local.start_error.clone());
        let service = choose(&mut local, StartDaemon::Service);
        let cleared = local.start_error.clone();
        if let Some(service) = service {
            save(&mut state, &mut local, service, |_| Ok(()));
        }

        assert_eq!(
            refused,
            (
                LocalStart::Choices(StartDaemon::Ask),
                Some(format!("Not saved: {READ_ONLY}"))
            )
        );
        assert!(state.ui.errors.is_empty(), "the section says it once");
        assert_eq!(cleared, None, "a new choice clears the line");
        assert_eq!(section(&local), LocalStart::Choices(StartDaemon::Service));
    }

    #[test]
    fn a_refusal_the_section_cannot_show_goes_to_the_notes() {
        let mut state = state_with(Vec::new());
        let mut local = LocalDaemon::default();

        save(&mut state, &mut local, DaemonConfig::InApp, |_| {
            Err(READ_ONLY.to_owned())
        });
        settings::open(&mut state);
        settings::show_tab(&mut state, SettingsTab::Keyboard);
        save(&mut state, &mut local, DaemonConfig::InApp, |_| {
            Err(READ_ONLY.to_owned())
        });

        assert_eq!(local.configured, None);
        assert_eq!(state.ui.errors.len(), 2);
        assert_eq!(local.start_error, None);
    }

    #[test]
    fn where_no_background_service_runs_the_agents_run_in_the_app() {
        let (mut state, mut local) = general();
        local.service_offered = false;
        show_question(&mut state, &mut local);

        let section = section(&local);
        let chosen = choose(&mut local, StartDaemon::InApp);
        let hint = change_later(&local);
        local.service_offered = true;

        assert_eq!(section, LocalStart::Note(IN_APP_ONLY.to_owned()));
        assert_eq!(chosen, None);
        assert_eq!(hint, None, "the section offers no choice to change");
        assert_eq!(change_later(&local).as_deref(), Some(CHANGE_LATER));
    }

    /// The hint under a ticked "Use this every time".
    const CHANGE_LATER: &str = "You can change it later under Local in Settings, from the gear at the foot of the sidebar.";

    /// The "No daemon answers" screen, at a start where nothing runs, as a dialog beside servers.
    fn show_question(state: &mut AppState, local: &mut LocalDaemon) {
        no_daemon::show(
            state,
            local,
            &DaemonLabel::socket(),
            "no daemon listens on its socket".to_owned(),
            Absence::NothingRuns,
            None,
        );
    }

    #[test]
    fn the_hint_shows_only_while_the_box_is_ticked() {
        let (mut state, mut local) = general();
        show_question(&mut state, &mut local);

        let ticked = change_later(&local);
        no_daemon::toggle_every_time(&mut local);
        let unticked = change_later(&local);
        no_daemon::toggle_every_time(&mut local);

        assert_eq!(ticked.as_deref(), Some(CHANGE_LATER));
        assert_eq!(unticked, None);
        assert_eq!(change_later(&local).as_deref(), Some(CHANGE_LATER));
    }

    #[test]
    fn ask_chosen_in_settings_keeps_asking_on_the_screen() {
        let (mut state, mut local) = general();
        local.configured = "".parse::<Config>().unwrap().daemon;
        show_question(&mut state, &mut local);
        let mut written = Vec::new();

        let ask = choose(&mut local, StartDaemon::Ask);
        if let Some(ask) = ask {
            save(&mut state, &mut local, ask, |next| {
                written.push(next.clone());
                Ok(())
            });
        }
        let hint = change_later(&local);
        let chosen = no_daemon::choose(&mut local, DaemonChoice::InApp);

        assert_eq!(
            written,
            [DaemonConfig::Local {
                socket: None,
                start_service: false,
            }],
            "the config names the daemon from then on"
        );
        assert_eq!(chosen.map(|chosen| chosen.every_time), Some(false));
        assert_eq!(hint, None);

        // Shown afresh, as at the next start.
        show_question(&mut state, &mut local);
        assert_eq!(
            no_daemon::choose(&mut local, DaemonChoice::InApp).map(|chosen| chosen.every_time),
            Some(false)
        );
    }

    #[test]
    fn a_daemon_over_ssh_is_changed_in_the_config_file() {
        let (_, mut local) = general();
        local.configured = Some(DaemonConfig::Ssh {
            host: "build-box".to_owned(),
            remote_command: "/opt/yetack".to_owned(),
            source_dir: None,
        });

        let section = section(&local);
        let chosen = choose(&mut local, StartDaemon::InApp);

        assert_eq!(
            section,
            LocalStart::Note(
                "The agents run on build-box, over SSH, as the config file's [daemon] section says. Change it in the file.".to_owned()
            )
        );
        assert_eq!(chosen, None);
    }
}
