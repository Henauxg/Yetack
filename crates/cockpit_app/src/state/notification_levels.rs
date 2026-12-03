//! Which notifications this desktop raises. The app's level is the default: an agent follows it,
//! unless the agent overrides it with a level of its own. Both are in the preferences.
//!
//! When the app's level changes, the agents that override it with another level are offered back
//! on the app's level, so that one choice can reach every agent.

use cockpit_protocol::AgentId;

use super::app_state::AppState;
use super::apply::AlertKind;
use super::ui_state::Popover;
use crate::machine::MachineId;
use crate::prefs::NotificationLevel;

/// After a change of the app's level, the agents that override it with another level, which the
/// app's menu offers to put back on it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OverrideOffer {
    pub level: NotificationLevel,
    pub agents: Vec<AgentId>,
}

/// The level the window saved, else the config file's.
pub fn app_level(state: &AppState) -> NotificationLevel {
    state
        .prefs
        .notifications
        .app
        .unwrap_or(state.config_notifications)
}

/// The agent's own level, `None` when it follows the app.
pub fn agent_override(state: &AppState, agent: AgentId) -> Option<NotificationLevel> {
    let machine = state.daemon_machine(agent)?;
    state
        .prefs
        .notifications
        .agent(machine, MachineId::daemon_agent(agent))
}

/// The level that decides the agent's alerts: its override, else the app's.
pub fn agent_level(state: &AppState, agent: AgentId) -> NotificationLevel {
    agent_override(state, agent).unwrap_or_else(|| app_level(state))
}

/// Whether an alert of `kind` about `agent` shows.
pub fn shows(state: &AppState, agent: AgentId, kind: AlertKind) -> bool {
    lets_through(agent_level(state, agent), kind)
}

/// Sets the agent's override, or makes it follow the app again with `None`.
pub fn set_agent(state: &mut AppState, agent: AgentId, level: Option<NotificationLevel>) {
    close_menus(state);
    if state.agents.contains_key(&agent) {
        save_agent(state, agent, level);
    }
}

/// Gives an agent that came from another machine the override it had there. Its summary may come
/// after.
pub(super) fn carry(state: &mut AppState, agent: AgentId, level: Option<NotificationLevel>) {
    save_agent(state, agent, level);
}

/// Sets the app's level. When agents override it with another level, the menu stays open on the
/// offer to put them on it too.
pub fn set_app(state: &mut AppState, level: NotificationLevel) {
    // Picking the level the app has already changes nothing, and offers nothing.
    let changed = app_level(state) != level;
    state.prefs.notifications.app = Some(level);
    let mut agents: Vec<AgentId> = state
        .agents
        .keys()
        .copied()
        .filter(|&agent| changed && agent_override(state, agent).is_some_and(|own| own != level))
        .collect();
    agents.sort_unstable();
    if agents.is_empty() {
        state.ui.notification_offer = None;
        close_menus(state);
    } else {
        state.ui.notification_offer = Some(OverrideOffer { level, agents });
    }
}

/// The offer's "Turn them off" or "Set them to …": its agents follow the app again.
pub fn accept_offer(state: &mut AppState) {
    if let Some(offer) = state.ui.notification_offer.take() {
        for agent in offer.agents {
            save_agent(state, agent, None);
        }
    }
    close_menus(state);
}

/// The offer's "Keep": the agents keep their overrides.
pub fn decline_offer(state: &mut AppState) {
    state.ui.notification_offer = None;
    close_menus(state);
}

/// Opens or closes the app's menu. An offer left from an earlier change goes.
pub fn toggle_app_menu(state: &mut AppState) {
    state.ui.notification_offer = None;
    state.ui.toggle_popover(Popover::AppNotifications);
}

/// Drops the override of an agent the daemon removed, and takes the agent out of the offer.
pub fn forget_agent(state: &mut AppState, agent: AgentId) {
    save_agent(state, agent, None);
    if let Some(offer) = &mut state.ui.notification_offer {
        offer.agents.retain(|&offered| offered != agent);
        if offer.agents.is_empty() {
            state.ui.notification_offer = None;
        }
    }
}

/// The config file's `[notifications] enabled = false` turns the app's notifications off, until a
/// choice in the window replaces it. The preferences never save it.
pub fn start_from_config(state: &mut AppState, enabled: bool) {
    state.config_notifications = if enabled {
        NotificationLevel::All
    } else {
        NotificationLevel::Off
    };
}

fn save_agent(state: &mut AppState, agent: AgentId, level: Option<NotificationLevel>) {
    let Some(machine) = state.daemon_machine(agent).map(str::to_owned) else {
        return;
    };
    state
        .prefs
        .notifications
        .set_agent(&machine, MachineId::daemon_agent(agent), level);
}

fn lets_through(level: NotificationLevel, kind: AlertKind) -> bool {
    match level {
        NotificationLevel::All => true,
        NotificationLevel::NeedsYou => kind == AlertKind::NeedsYou,
        NotificationLevel::Off => false,
    }
}

fn close_menus(state: &mut AppState) {
    if matches!(
        state.ui.popover,
        Some(Popover::RowMenu { .. } | Popover::AgentNotifications | Popover::AppNotifications)
    ) {
        state.ui.popover = None;
    }
}

#[cfg(test)]
mod tests {
    use cockpit_protocol::AgentStatus;

    use super::*;
    use crate::state::fixtures::the_machine;
    use crate::state::{state_with, summary};

    const KINDS: [AlertKind; 2] = [AlertKind::NeedsYou, AlertKind::Finished];

    fn shown(state: &AppState, agent: AgentId) -> [bool; 2] {
        KINDS.map(|kind| shows(state, agent, kind))
    }

    #[test]
    fn an_agent_follows_the_app_unless_it_overrides_it() {
        let mut state = state_with(vec![
            summary(1, AgentStatus::Idle),
            summary(2, AgentStatus::Idle),
        ]);
        let (follows, overrides) = (AgentId::new(1), AgentId::new(2));
        set_agent(&mut state, overrides, Some(NotificationLevel::All));

        set_app(&mut state, NotificationLevel::NeedsYou);
        let needs_you = (shown(&state, follows), shown(&state, overrides));
        set_app(&mut state, NotificationLevel::Off);
        let off = (shown(&state, follows), shown(&state, overrides));

        assert_eq!(needs_you, ([true, false], [true, true]));
        assert_eq!(
            off,
            ([false, false], [true, true]),
            "an override is louder than the app"
        );
    }

    #[test]
    fn a_change_of_the_app_offers_to_put_the_agents_that_override_it_on_it() {
        let mut state = state_with(vec![
            summary(1, AgentStatus::Idle),
            summary(2, AgentStatus::Idle),
            summary(3, AgentStatus::Idle),
        ]);
        set_agent(&mut state, AgentId::new(2), Some(NotificationLevel::All));
        set_agent(&mut state, AgentId::new(3), Some(NotificationLevel::Off));
        state.ui.popover = Some(Popover::AppNotifications);

        set_app(&mut state, NotificationLevel::Off);
        let offer = state.ui.notification_offer.clone();
        let popover = state.ui.popover;
        accept_offer(&mut state);

        assert_eq!(
            offer,
            Some(OverrideOffer {
                level: NotificationLevel::Off,
                agents: vec![AgentId::new(2)],
            }),
            "an override that is the new level already is left out"
        );
        assert_eq!(
            popover,
            Some(Popover::AppNotifications),
            "the menu stays on the offer"
        );
        assert_eq!(agent_override(&state, AgentId::new(2)), None);
        assert_eq!(
            agent_override(&state, AgentId::new(3)),
            Some(NotificationLevel::Off)
        );
        assert_eq!(state.ui.notification_offer, None);
        assert_eq!(state.ui.popover, None);
    }

    #[test]
    fn picking_the_apps_own_level_offers_nothing() {
        let mut state = state_with(vec![summary(1, AgentStatus::Idle)]);
        set_app(&mut state, NotificationLevel::NeedsYou);
        set_agent(&mut state, AgentId::new(1), Some(NotificationLevel::All));

        set_app(&mut state, NotificationLevel::NeedsYou);

        assert_eq!(state.ui.notification_offer, None);
    }

    #[test]
    fn a_declined_offer_keeps_the_overrides() {
        let mut state = state_with(vec![summary(1, AgentStatus::Idle)]);
        set_agent(&mut state, AgentId::new(1), Some(NotificationLevel::All));

        set_app(&mut state, NotificationLevel::Off);
        decline_offer(&mut state);

        assert_eq!(
            agent_override(&state, AgentId::new(1)),
            Some(NotificationLevel::All)
        );
        assert_eq!(state.ui.notification_offer, None);
    }

    #[test]
    fn reopening_the_menu_drops_an_offer_left_open() {
        let mut state = state_with(vec![summary(1, AgentStatus::Idle)]);
        set_agent(&mut state, AgentId::new(1), Some(NotificationLevel::All));
        state.ui.popover = Some(Popover::AppNotifications);
        set_app(&mut state, NotificationLevel::Off);

        toggle_app_menu(&mut state);
        toggle_app_menu(&mut state);

        assert_eq!(state.ui.notification_offer, None);
        assert_eq!(state.ui.popover, Some(Popover::AppNotifications));
    }

    #[test]
    fn a_removed_agent_leaves_the_offer_which_goes_with_its_last_agent() {
        let mut state = state_with(vec![
            summary(1, AgentStatus::Idle),
            summary(2, AgentStatus::Idle),
        ]);
        for agent in [AgentId::new(1), AgentId::new(2)] {
            set_agent(&mut state, agent, Some(NotificationLevel::All));
        }
        set_app(&mut state, NotificationLevel::Off);

        forget_agent(&mut state, AgentId::new(1));
        let one_left = state.ui.notification_offer.clone();
        forget_agent(&mut state, AgentId::new(2));

        assert_eq!(
            one_left,
            Some(OverrideOffer {
                level: NotificationLevel::Off,
                agents: vec![AgentId::new(2)],
            })
        );
        assert_eq!(state.ui.notification_offer, None);
    }

    #[test]
    fn an_agents_override_is_kept_by_machine_and_dropped_once_it_is_removed() {
        let mut state = state_with(vec![summary(1, AgentStatus::Idle)]);
        let agent = AgentId::new(1);

        set_agent(&mut state, agent, Some(NotificationLevel::Off));
        let machine = the_machine(&state).daemon.machine.clone();
        let kept = state.prefs.notifications.agent(&machine, agent);
        forget_agent(&mut state, agent);

        assert_eq!(kept, Some(NotificationLevel::Off));
        assert_eq!(agent_override(&state, agent), None);
        assert!(state.prefs.notifications.agents.is_empty());
    }

    #[test]
    fn an_unknown_agent_gets_no_override() {
        let mut state = state_with(vec![summary(1, AgentStatus::Idle)]);

        set_agent(&mut state, AgentId::new(9), Some(NotificationLevel::Off));

        assert!(state.prefs.notifications.agents.is_empty());
    }

    #[test]
    fn a_pick_with_nothing_to_offer_closes_the_menu_it_came_from() {
        let mut state = state_with(vec![summary(1, AgentStatus::Idle)]);
        state.ui.popover = Some(Popover::AppNotifications);

        set_app(&mut state, NotificationLevel::NeedsYou);

        assert_eq!(state.ui.popover, None);
        assert_eq!(state.ui.notification_offer, None);
        assert_eq!(app_level(&state), NotificationLevel::NeedsYou);
    }

    #[test]
    fn the_config_file_turns_notifications_off_until_the_window_chooses() {
        let mut state = state_with(vec![summary(1, AgentStatus::Idle)]);

        start_from_config(&mut state, false);
        let from_config = app_level(&state);
        set_app(&mut state, NotificationLevel::NeedsYou);
        let chosen = app_level(&state);

        assert_eq!(from_config, NotificationLevel::Off);
        assert_eq!(chosen, NotificationLevel::NeedsYou);
    }

    #[test]
    fn the_config_files_level_is_never_saved() {
        let mut state = state_with(vec![summary(1, AgentStatus::Idle)]);

        start_from_config(&mut state, false);
        let saved = state.prefs.notifications.clone();
        start_from_config(&mut state, true);

        assert_eq!(saved.app, None);
        assert_eq!(app_level(&state), NotificationLevel::All);
    }

    #[test]
    fn an_agent_of_an_unknown_machine_leaves_this_computers_overrides_alone() {
        let mut state = state_with(vec![summary(1, AgentStatus::Idle)]);
        set_agent(&mut state, AgentId::new(1), Some(NotificationLevel::Off));

        let gone = MachineId::new(1).app_agent(AgentId::new(1));
        forget_agent(&mut state, gone);

        assert_eq!(agent_override(&state, gone), None);
        assert_eq!(
            agent_override(&state, AgentId::new(1)),
            Some(NotificationLevel::Off)
        );
    }
}
