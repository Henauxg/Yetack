//! What the phone adds to the updates a server's session applies to the shared state.

use std::collections::BTreeSet;

use cockpit_app::machine::MachineId;
use cockpit_app::state::update_offer::{OlderDaemon, VersionGap};
use cockpit_app::state::{self, AppState, daemon_update, update_offer};
use cockpit_client::SessionError;
use cockpit_protocol::AgentId;

/// A failed attempt to connect, which the state keeps once it took the failure.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FailedAttempt {
    /// The daemon's protocol, when it differs from the app's.
    pub gap: Option<VersionGap>,
}

/// The failed attempt `error` says, if it says one.
pub fn failed_attempt(error: &SessionError) -> Option<FailedAttempt> {
    matches!(error, SessionError::Connect(_)).then(|| FailedAttempt {
        gap: update_offer::protocol_gap(error, OlderDaemon::Updatable),
    })
}

/// `machine`'s connection stopped on `error` until the user acts. What the attempt says of the
/// daemon's protocol counts, as for any failed attempt: an error before the daemon answers says
/// none.
pub fn stopped(state: &mut AppState, machine: MachineId, error: &SessionError) {
    state::stop_for_user(state, machine, error);
    if let Some(failed) = failed_attempt(error) {
        daemon_update::attempt_failed(state, machine, failed.gap);
    }
}

/// What the phone does once the state took an update of `machine`: it keeps what a failed
/// attempt said, and, having no selected agent, leaves the one the shared state selects unread as
/// it was in `unread_before`.
pub fn after_update(
    state: &mut AppState,
    machine: MachineId,
    failed_attempt: Option<FailedAttempt>,
    unread_before: &BTreeSet<AgentId>,
) {
    if let Some(failed) = failed_attempt {
        daemon_update::attempt_failed(state, machine, failed.gap);
    }
    if let Some(selected) = state.ui.selected.take()
        && unread_before.contains(&selected)
        && state.agents.contains_key(&selected)
    {
        state.ui.unread.insert(selected);
    }
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use cockpit_app::daemon_label::DaemonLabel;
    use cockpit_app::state::update_offer::GapKind;
    use cockpit_app::state::{ConnectionState, Drafts, MachineState, connected_update, summary};
    use cockpit_client::{ConnectError, SessionUpdate};
    use cockpit_protocol::{
        AgentId, AgentStatus, AgentSummary, Catchup, Event, EventRecord, PROTOCOL_VERSION,
        PlanUsage, Seq, Settings, Snapshot,
    };

    use super::*;

    /// Applies an update as a server's session does on the phone.
    fn apply(
        state: &mut AppState,
        drafts: &mut Drafts,
        mut update: SessionUpdate,
        now: Instant,
        machine: MachineId,
    ) {
        machine.update_to_app(&mut update);
        let failed = match &update {
            SessionUpdate::Disconnected { error, .. } => failed_attempt(error),
            _ => None,
        };
        let unread = state.ui.unread.clone();
        state::apply_update(state, drafts, update, now, machine);
        after_update(state, machine, failed, &unread);
    }

    const ATLAS: MachineId = MachineId::new(1);

    struct Feed {
        state: AppState,
        drafts: Drafts,
        seq: u64,
    }

    impl Feed {
        fn new() -> Self {
            let mut state = AppState::new();
            state.machines.insert(
                ATLAS,
                MachineState::new(DaemonLabel::ssh("atlas".to_owned())),
            );
            Self {
                state,
                drafts: Drafts::default(),
                seq: 0,
            }
        }

        fn apply(&mut self, update: SessionUpdate) {
            apply(
                &mut self.state,
                &mut self.drafts,
                update,
                Instant::now(),
                ATLAS,
            );
        }

        fn connect(&mut self, agents: Vec<AgentSummary>) {
            self.apply(connected_update(Catchup::Snapshot(Snapshot {
                agents,
                plan_usage: PlanUsage::default(),
                settings: Settings::default(),
                last_seq: None,
                accounts: Vec::new(),
                other_plan_usage: Vec::new(),
            })));
        }

        fn event(&mut self, event: Event) {
            self.seq += 1;
            self.apply(SessionUpdate::Event(EventRecord {
                seq: Seq::new(self.seq),
                event,
            }));
        }

        fn unread(&self) -> Vec<AgentId> {
            self.state.ui.unread.iter().copied().collect()
        }
    }

    fn on_atlas(agent: u32) -> AgentId {
        ATLAS.app_agent(AgentId::new(agent))
    }

    #[test]
    fn the_agents_take_the_machines_ids_and_none_is_selected() {
        let mut feed = Feed::new();

        feed.connect(vec![summary(1, AgentStatus::Idle)]);

        assert!(feed.state.agents.contains_key(&on_atlas(1)));
        assert_eq!(feed.state.ui.selected, None);
    }

    #[test]
    fn a_finished_agent_stays_unread_whatever_comes_next() {
        let mut feed = Feed::new();
        feed.connect(vec![summary(1, AgentStatus::Working)]);

        feed.event(Event::AgentUpdated(summary(1, AgentStatus::Idle)));
        assert_eq!(feed.unread(), [on_atlas(1)]);

        // Each of these makes the shared state select the first agent.
        feed.event(Event::AgentAdded(summary(2, AgentStatus::Working)));
        assert_eq!(feed.unread(), [on_atlas(1)]);
        feed.connect(vec![
            summary(1, AgentStatus::Idle),
            summary(2, AgentStatus::Working),
        ]);
        assert_eq!(feed.unread(), [on_atlas(1)]);
    }

    #[test]
    fn a_removed_agent_is_not_unread() {
        let mut feed = Feed::new();
        feed.connect(vec![
            summary(1, AgentStatus::Working),
            summary(2, AgentStatus::Idle),
        ]);
        feed.event(Event::AgentUpdated(summary(1, AgentStatus::Idle)));

        feed.event(Event::AgentRemoved {
            agent: AgentId::new(1),
        });

        assert!(feed.unread().is_empty());
        assert_eq!(feed.state.ui.selected, None);
    }

    #[test]
    fn a_daemon_of_an_older_protocol_is_an_older_version() {
        let mut feed = Feed::new();

        feed.apply(SessionUpdate::Disconnected {
            error: SessionError::Connect(ConnectError::VersionMismatch {
                daemon: PROTOCOL_VERSION - 1,
            }),
            retry_in: Duration::from_secs(1),
        });
        let known = feed.state.machines.get(ATLAS).unwrap();
        let gap = known.version_gap.as_ref().map(|gap| gap.kind);
        assert_eq!(gap, Some(GapKind::OlderProtocol));
        assert!(matches!(
            known.connection,
            ConnectionState::Disconnected { .. }
        ));

        feed.connect(Vec::new());
        let known = feed.state.machines.get(ATLAS).unwrap();
        assert!(known.is_connected());
        assert!(
            known
                .version_gap
                .as_ref()
                .is_none_or(|gap| gap.kind != GapKind::OlderProtocol)
        );
    }

    #[test]
    fn a_stop_for_the_user_forgets_an_older_daemon_it_no_longer_reaches() {
        let mut feed = Feed::new();
        feed.apply(SessionUpdate::Disconnected {
            error: SessionError::Connect(ConnectError::VersionMismatch {
                daemon: PROTOCOL_VERSION - 1,
            }),
            retry_in: Duration::from_secs(1),
        });
        assert!(
            feed.state
                .machines
                .get(ATLAS)
                .unwrap()
                .version_gap
                .is_some()
        );

        let changed_key = SessionError::Connect(ConnectError::Ssh {
            stderr: "Host key verification failed.".to_owned(),
        });
        stopped(&mut feed.state, ATLAS, &changed_key);

        let known = feed.state.machines.get(ATLAS).unwrap();
        assert_eq!(known.version_gap, None);
        assert!(matches!(
            known.connection,
            ConnectionState::Disconnected { retry_at: None, .. }
        ));
    }
}
