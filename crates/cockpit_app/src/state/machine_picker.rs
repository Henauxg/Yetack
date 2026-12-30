//! The machine dropdown of the pages: its rows under a heading per group, why a machine cannot
//! be picked, and the filter. Each page adds its own reasons to the ones every page has.

use super::app_state::{AppState, MachineState};
use super::machine_sources::ListedState;
use super::machines::MachineName;
use super::server_setup::SetupStage;
use super::update_offer::GapKind;
use crate::machine::MachineId;

/// The heading of this computer and the servers of `[[machines]]`, above the sources' groups.
pub const SERVERS_HEADING: &str = "This computer and servers";

/// What the picker shows in the place of a machine's name while none is picked.
pub const NO_PICK: &str = "Pick a machine";

/// A machine's row in the dropdown.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MachineOption {
    pub machine: MachineId,
    pub name: MachineName,
    /// The source that lists it. `None` for this computer and the servers.
    pub source: Option<String>,
    /// Why it cannot be picked, on the right of its row.
    pub blocked: Option<&'static str>,
    /// What the row says of a machine that can be picked, such as "this agent's".
    pub note: Option<&'static str>,
    /// The row offers Start, which runs its source's start command.
    pub offers_start: bool,
}

impl MachineOption {
    /// Adds a page's own reason, unless the machine is blocked already.
    pub fn or_blocked(mut self, reason: Option<&'static str>) -> Self {
        self.blocked = self.blocked.or(reason);
        self
    }
}

/// The machines `machines` names, this computer and the servers first, then each source's in the
/// config's order of the sources. Each group keeps the order of the machines' numbers, which is
/// the order the source first listed them in.
pub fn options(state: &AppState, machines: &[MachineId]) -> Vec<MachineOption> {
    let rank = |option: &MachineOption| match &option.source {
        None => 0,
        Some(source) => state
            .machines
            .sources
            .iter()
            .position(|known| known.config.name == *source)
            .map_or(usize::MAX, |at| at.saturating_add(1)),
    };
    let mut options: Vec<MachineOption> = machines
        .iter()
        .filter_map(|&machine| {
            let known = state.machines.get(machine)?;
            let from = known.source.as_ref();
            Some(MachineOption {
                machine,
                name: MachineName::new(known),
                source: from.map(|from| from.source.clone()),
                blocked: blocked(known),
                note: None,
                offers_start: from.is_some_and(|from| {
                    !from.running()
                        && from.offers_start()
                        && !starting(from.state.as_deref())
                        && !from.stopping()
                }),
            })
        })
        .collect();
    options.sort_by_key(|option| (rank(option), option.machine));
    options
}

/// Why `known` cannot be picked: it stops or does not answer, the reasons that
/// every page shares.
fn blocked(known: &MachineState) -> Option<&'static str> {
    if let Some(from) = &known.source {
        if from.stopping() {
            return Some("stopping");
        }
        if !from.running() {
            return Some(if starting(from.state.as_deref()) {
                "starting"
            } else {
                "stopped"
            });
        }
        if let Some(setup) = &from.setup {
            match setup.stage {
                SetupStage::Looking | SetupStage::Installing { .. } => {
                    return Some("installing yetack");
                }
                SetupStage::Offer { .. } | SetupStage::CannotInstall { .. } => {
                    return Some("no yetack");
                }
                SetupStage::Installed(_) | SetupStage::Failed { .. } => {}
            }
        }
    }
    if known.is_connected() {
        return None;
    }
    if known.is_off() {
        return Some("disconnected");
    }
    Some(match known.version_gap.as_ref().map(|gap| gap.kind) {
        Some(GapKind::OlderProtocol) => "older version",
        Some(GapKind::NewerProtocol) => "newer version",
        Some(GapKind::OtherBuild | GapKind::NewerRelease) | None => "does not answer",
    })
}

/// Whether a source's list gives a machine as starting, as it does after its Start.
fn starting(state: Option<&str>) -> bool {
    matches!(
        state.and_then(|state| state.parse().ok()),
        Some(ListedState::Starting | ListedState::Pending)
    )
}

/// A group of rows under its heading.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OptionGroup {
    pub heading: String,
    pub options: Vec<MachineOption>,
}

/// The rows of `options` whose name or source's name holds `find`, whatever its case, under
/// their headings. A group with no row left has no heading either.
pub fn groups(options: &[MachineOption], find: &str) -> Vec<OptionGroup> {
    let find = find.trim().to_lowercase();
    let holds = |text: &str| text.to_lowercase().contains(&find);
    let mut groups: Vec<OptionGroup> = Vec::new();
    let found = options.iter().filter(|option| {
        find.is_empty() || holds(&option.name.name) || option.source.as_deref().is_some_and(holds)
    });
    for option in found {
        let heading = option.source.as_deref().unwrap_or(SERVERS_HEADING);
        match groups.last_mut() {
            Some(group) if group.heading == heading => group.options.push(option.clone()),
            _ => groups.push(OptionGroup {
                heading: heading.to_owned(),
                options: vec![option.clone()],
            }),
        }
    }
    groups
}

/// The machines that can be picked, in the rows' order.
pub fn pickable(groups: &[OptionGroup]) -> Vec<MachineId> {
    machines_where(groups, |option| option.blocked.is_none())
}

/// The machines the keys move through, in the rows' order: those that can be picked, and the
/// stopped ones that offer Start, which Enter starts. The other greyed rows are skipped.
pub fn keyed(groups: &[OptionGroup]) -> Vec<MachineId> {
    machines_where(groups, |option| {
        option.blocked.is_none() || option.offers_start
    })
}

fn machines_where(
    groups: &[OptionGroup],
    wanted: impl Fn(&MachineOption) -> bool,
) -> Vec<MachineId> {
    groups
        .iter()
        .flat_map(|group| &group.options)
        .filter(|option| wanted(option))
        .map(|option| option.machine)
        .collect()
}

/// What Enter does on the lit row.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RowEnter {
    /// Picks the machine, as a click on its row does.
    Pick(MachineId),
    /// Runs the source's start command, as a click on the row's Start does: the list stays open.
    Start(MachineId),
}

/// What Enter does on `machine`'s row: `None` for a row the keys do not stop on.
pub fn enter(groups: &[OptionGroup], machine: MachineId) -> Option<RowEnter> {
    let option = groups
        .iter()
        .flat_map(|group| &group.options)
        .find(|option| option.machine == machine)?;
    if option.blocked.is_none() {
        Some(RowEnter::Pick(machine))
    } else if option.offers_start {
        Some(RowEnter::Start(machine))
    } else {
        None
    }
}

/// Every machine of the app, as a page that may pick any of them offers them. None while the app
/// reaches one machine only: there is nothing to pick.
pub fn all_options(state: &AppState) -> Vec<MachineOption> {
    if !state.machines.several() {
        return Vec::new();
    }
    let machines: Vec<MachineId> = state.machines.all().map(|(machine, _)| machine).collect();
    options(state, &machines)
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::time::Instant;

    use cockpit_protocol::PROTOCOL_VERSION;

    use super::*;
    use crate::daemon_label::DaemonLabel;
    use crate::machine_config::{InstallChoice, MachineConfig, MachineSourceConfig, UpdateChoice};
    use crate::state::ConnectionState;
    use crate::state::fixtures::{here, state_on, the_machine_mut};
    use crate::state::machine_sources::{MachineStop, SourceMachine, SourceState};
    use crate::state::machines::NewServer;
    use crate::state::server_setup::ServerSetup;
    use crate::state::update_offer::VersionGap;

    fn source(name: &str, start: bool) -> SourceState {
        SourceState::new(MachineSourceConfig {
            name: name.to_owned(),
            list: "list".to_owned(),
            host: None,
            start: start.then(|| "start {name}".to_owned()),
            stop: None,
            remote_command: None,
            install: InstallChoice::Ask,
            update: UpdateChoice::Ask,
            claude_command: None,
            default_folder: None,
            ssh_environment: BTreeMap::new(),
        })
    }

    fn down() -> ConnectionState {
        ConnectionState::Disconnected {
            error: "ssh: connection refused".to_owned(),
            retry_at: Some(Instant::now()),
        }
    }

    /// Local, the servers devbox, gpu-box (does not answer) and lab (older), then the Coder
    /// machines c3bxu, a7k2m (installing yetack) and rrwj6 (stopped), with the Cloud machine x1
    /// between them by number, to show that the groups follow the sources' order.
    fn machines() -> AppState {
        let mut state = state_on(here());
        the_machine_mut(&mut state).connection = ConnectionState::Connected;
        state.machines.sources = vec![source("Coder", true), source("Cloud", false)];
        let rows: [(&str, Option<&str>, Option<&str>); 7] = [
            ("devbox", None, None),
            ("gpu-box", None, None),
            ("lab", None, None),
            ("x1", Some("Cloud"), Some("running")),
            ("c3bxu", Some("Coder"), Some("running")),
            ("a7k2m", Some("Coder"), Some("running")),
            ("rrwj6", Some("Coder"), Some("stopped")),
        ];
        for (number, (name, from, listed)) in (1..).zip(rows) {
            let mut known = MachineState::new(DaemonLabel::ssh(name.to_owned()));
            known.connection = ConnectionState::Connected;
            known.source = from.map(|from| SourceMachine {
                source: from.to_owned(),
                listed: name.to_owned(),
                state: listed.map(str::to_owned),
                startable: from == "Coder",
                stoppable: false,
                stop: None,
                setup: None,
            });
            state.machines.insert(MachineId::new(number), known);
        }
        let mut set = |number: u16, change: &dyn Fn(&mut MachineState)| {
            change(state.machines.get_mut(MachineId::new(number)).unwrap());
        };
        set(2, &|known| known.connection = down());
        set(3, &|known| {
            known.connection = down();
            known.version_gap = Some(VersionGap {
                kind: GapKind::OlderProtocol,
                details: String::new(),
                daemon: None,
                protocol: PROTOCOL_VERSION - 1,
            });
        });
        set(6, &|known| {
            known.connection = down();
            if let Some(from) = &mut known.source {
                from.setup = Some(ServerSetup {
                    server: NewServer {
                        config: MachineConfig {
                            name: "a7k2m".to_owned(),
                            host: "a7k2m".to_owned(),
                            remote_command: String::new(),
                            source_dir: None,
                        },
                        claude_command: None,
                    },
                    stage: SetupStage::Looking,
                });
            }
        });
        set(7, &|known| known.connection = down());
        state
    }

    /// A row as the tests compare it: its name and why it cannot be picked.
    type Shown = (String, Option<&'static str>);

    fn rows(groups: &[OptionGroup]) -> Vec<(String, Vec<Shown>)> {
        groups
            .iter()
            .map(|group| {
                let rows = group
                    .options
                    .iter()
                    .map(|option| (option.name.name.clone(), option.blocked))
                    .collect();
                (group.heading.clone(), rows)
            })
            .collect()
    }

    #[test]
    fn a_disconnected_machine_says_so_before_its_version() {
        let mut state = machines();
        for (_, known) in state.machines.all_mut() {
            known.connection = ConnectionState::Off;
        }

        let options = all_options(&state);
        let lab = options.iter().find(|option| option.name.name == "lab");

        assert_eq!(lab.and_then(|lab| lab.blocked), Some("disconnected"));
    }

    fn row(name: &str, blocked: Option<&'static str>) -> Shown {
        (name.to_owned(), blocked)
    }

    #[test]
    fn the_rows_go_under_this_computer_and_servers_then_each_source_with_their_reasons() {
        let state = machines();

        let groups = groups(&all_options(&state), "");

        assert_eq!(
            rows(&groups),
            [
                (
                    SERVERS_HEADING.to_owned(),
                    vec![
                        row("Local", None),
                        row("devbox", None),
                        row("gpu-box", Some("does not answer")),
                        row("lab", Some("older version")),
                    ]
                ),
                (
                    "Coder".to_owned(),
                    vec![
                        row("c3bxu", None),
                        row("a7k2m", Some("installing yetack")),
                        row("rrwj6", Some("stopped")),
                    ]
                ),
                ("Cloud".to_owned(), vec![row("x1", None)]),
            ]
        );
        assert_eq!(pickable(&groups), [0, 1, 5, 4].map(MachineId::new));
    }

    #[test]
    fn a_stopped_machine_offers_start_when_its_source_has_a_start_command_until_it_starts() {
        let mut state = machines();
        let starts = |state: &AppState| -> Vec<String> {
            all_options(state)
                .into_iter()
                .filter(|option| option.offers_start)
                .map(|option| option.name.name)
                .collect()
        };
        let before = starts(&state);

        let rrwj6 = state.machines.get_mut(MachineId::new(7)).unwrap();
        rrwj6.source.as_mut().unwrap().state = Some(ListedState::Starting.to_string());
        let after = starts(&state);
        let reason = options(&state, &[MachineId::new(7)])
            .first()
            .and_then(|option| option.blocked);

        assert_eq!(before, ["rrwj6"]);
        assert_eq!(after, Vec::<String>::new());
        assert_eq!(reason, Some("starting"));
    }

    /// A new agent there would end with the machine a moment later.
    #[test]
    fn a_machine_whose_stop_command_runs_cannot_be_picked() {
        let mut state = machines();
        let c3bxu = MachineId::new(5);
        if let Some(from) = state
            .machines
            .get_mut(c3bxu)
            .and_then(|known| known.source.as_mut())
        {
            from.stop = Some(MachineStop::Running);
        }

        let options = all_options(&state);
        let shown = options.iter().find(|option| option.machine == c3bxu);

        assert_eq!(
            shown.map(|option| (option.blocked, option.offers_start)),
            Some((Some("stopping"), false))
        );
    }

    #[test]
    fn the_keys_stop_on_a_stopped_machine_that_offers_start_and_skip_the_other_greyed_rows() {
        let state = machines();
        let groups = groups(&all_options(&state), "");

        let keyed = keyed(&groups);

        // gpu-box does not answer, lab is older and a7k2m installs yetack: skipped.
        assert_eq!(keyed, [0, 1, 5, 7, 4].map(MachineId::new));
        assert_eq!(pickable(&groups), [0, 1, 5, 4].map(MachineId::new));
    }

    #[test]
    fn enter_starts_a_stopped_machine_picks_a_pickable_one_and_skips_the_others() {
        let state = machines();
        let groups = groups(&all_options(&state), "");
        let rrwj6 = MachineId::new(7);
        let devbox = MachineId::new(1);

        assert_eq!(enter(&groups, rrwj6), Some(RowEnter::Start(rrwj6)));
        assert_eq!(enter(&groups, devbox), Some(RowEnter::Pick(devbox)));
        assert_eq!(enter(&groups, MachineId::new(3)), None, "lab is older");
        assert_eq!(
            enter(&groups, MachineId::new(6)),
            None,
            "a7k2m installs yetack"
        );
    }

    #[test]
    fn the_filter_matches_a_name_or_a_source_whatever_its_case_and_drops_empty_groups() {
        let state = machines();
        let options = all_options(&state);

        let by_name = rows(&groups(&options, "LA"));
        let by_source = rows(&groups(&options, "coder"));

        assert_eq!(
            by_name,
            [(
                SERVERS_HEADING.to_owned(),
                vec![row("lab", Some("older version"))]
            )]
        );
        assert_eq!(
            by_source
                .iter()
                .map(|(heading, rows)| (heading.as_str(), rows.len()))
                .collect::<Vec<_>>(),
            [("Coder", 3)]
        );
        assert_eq!(groups(&options, "nothing"), []);
    }

    #[test]
    fn a_pages_own_reason_shows_only_where_the_machine_is_not_blocked_already() {
        let state = machines();
        let options: Vec<Option<&'static str>> =
            options(&state, &[MachineId::new(1), MachineId::new(2)])
                .into_iter()
                .map(|option| option.or_blocked(Some("no profiles")).blocked)
                .collect();

        assert_eq!(options, [Some("no profiles"), Some("does not answer")]);
    }
}
