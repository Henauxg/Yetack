//! A server's updates, applied to the shared state as a phone needs.

use std::time::Instant;

use cockpit_app::machine::MachineId;
use cockpit_app::state::update_offer::OlderDaemon;
use cockpit_app::state::{self, AppState, Drafts, daemon_update, update_offer};
use cockpit_client::{SessionError, SessionUpdate};

/// Applies an update from `machine`'s daemon, whose agent ids are still the daemon's.
pub fn apply(
    state: &mut AppState,
    drafts: &mut Drafts,
    mut update: SessionUpdate,
    now: Instant,
    machine: MachineId,
) {
    machine.update_to_app(&mut update);
    let failed_attempt = match &update {
        SessionUpdate::Disconnected {
            error: error @ SessionError::Connect(_),
            ..
        } => Some(update_offer::protocol_gap(error, OlderDaemon::Updatable)),
        _ => None,
    };
    let unread = state.ui.unread.clone();
    // The phone raises no notification.
    state::apply_update(state, drafts, update, now, machine);
    if let Some(gap) = failed_attempt {
        daemon_update::attempt_failed(state, machine, gap);
    }
    // The shared state always selects an agent and marks it read, for the desktop's view beside its
    // list. The phone has no such view, so a finished agent stays unread.
    if let Some(selected) = state.ui.selected.take()
        && unread.contains(&selected)
        && state.agents.contains_key(&selected)
    {
        state.ui.unread.insert(selected);
    }
}

/// Marks the agents of `machine` whose held finish is due as unread.
pub fn release_finishes(state: &mut AppState, machine: MachineId, now: Instant) {
    state::release_finishes(state, machine, now);
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use cockpit_app::daemon_label::DaemonLabel;
    use cockpit_app::state::update_offer::GapKind;
    use cockpit_app::state::{ConnectionState, MachineState, connected_update, summary};
    use cockpit_client::ConnectError;
    use cockpit_protocol::{
        AgentId, AgentStatus, AgentSummary, Catchup, Event, EventRecord, PROTOCOL_VERSION,
        PlanUsage, Seq, Settings, Snapshot,
    };

    use super::*;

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
}
