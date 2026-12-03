//! Which agents have a system notification on screen, and what an update of the state shows or
//! closes: at most one per agent. The app shows and closes them.

use std::collections::BTreeMap;

use cockpit_protocol::{AgentId, AgentStatus};

use super::app_state::AppState;
use super::apply::{Alert, AlertKind};
use super::notification_levels;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NotificationCommand {
    /// Shows the alert in place of its agent's notification, if one is on screen.
    Show(Alert),
    Close(AgentId),
}

/// Which agents have a notification on screen, and of which kind.
#[derive(Debug, Default)]
pub struct NotificationLedger {
    shown: BTreeMap<AgentId, AlertKind>,
    /// `UiState::focus_returns` at the last update.
    focus_returns: u64,
}

impl NotificationLedger {
    /// Each alert replaces its agent's notification. A "needs you" notification closes once its
    /// agent no longer needs you; a "finished" one stays until a close. Any notification closes
    /// once its agent is gone, or once the levels no longer let it through. An alert the levels
    /// hold back is dropped. While the window has the focus, you are in the app: every alert is
    /// dropped. The window getting the focus back closes every notification.
    pub fn update(&mut self, alerts: Vec<Alert>, state: &AppState) -> Vec<NotificationCommand> {
        let focused = state.ui.window_focused;
        let came_back = self.focus_returns != state.ui.focus_returns;
        self.focus_returns = state.ui.focus_returns;
        let mut commands = Vec::new();
        if focused || came_back {
            let shown = std::mem::take(&mut self.shown);
            commands.extend(shown.into_keys().map(NotificationCommand::Close));
        }
        for alert in alerts {
            if !focused && notification_levels::shows(state, alert.agent, alert.kind) {
                self.shown.insert(alert.agent, alert.kind);
                commands.push(NotificationCommand::Show(alert));
            }
        }
        let stale: Vec<AgentId> = self
            .shown
            .iter()
            .filter(|&(&agent, &kind)| {
                let status = state.agents.get(&agent).map(|entry| entry.summary.status);
                match (kind, status) {
                    (_, None) => true,
                    _ if !notification_levels::shows(state, agent, kind) => true,
                    (AlertKind::NeedsYou, Some(status)) => status != AgentStatus::NeedsYou,
                    (AlertKind::Finished, Some(_)) => false,
                }
            })
            .map(|(agent, _)| *agent)
            .collect();
        for agent in stale {
            self.shown.remove(&agent);
            commands.push(NotificationCommand::Close(agent));
        }
        commands
    }
}

#[cfg(test)]
mod tests {
    use cockpit_protocol::AgentSummary;

    use super::*;
    use crate::prefs::NotificationLevel;
    use crate::state::file_reread;
    use crate::state::fixtures::{state_with, summary};

    /// A state whose window is behind another, where alerts show.
    fn away(summaries: Vec<AgentSummary>) -> AppState {
        let mut state = state_with(summaries);
        state.ui.window_focused = false;
        state
    }

    fn alert(id: u32, kind: AlertKind) -> Alert {
        Alert {
            agent: AgentId::new(id),
            kind,
            title: format!("Agent {id}"),
            body: String::new(),
        }
    }

    fn set_status(state: &mut AppState, id: u32, status: AgentStatus) {
        if let Some(entry) = state.agents.get_mut(&AgentId::new(id)) {
            entry.summary.status = status;
        }
    }

    #[test]
    fn a_needs_you_notification_closes_once_the_agent_no_longer_needs_you() {
        let mut state = away(vec![
            summary(1, AgentStatus::NeedsYou),
            summary(2, AgentStatus::NeedsYou),
        ]);
        let mut ledger = NotificationLedger::default();
        let shown = ledger.update(
            vec![alert(1, AlertKind::NeedsYou), alert(2, AlertKind::NeedsYou)],
            &state,
        );

        set_status(&mut state, 1, AgentStatus::Working);
        let answered = ledger.update(Vec::new(), &state);
        let again = ledger.update(Vec::new(), &state);

        assert_eq!(shown.len(), 2);
        assert_eq!(answered, [NotificationCommand::Close(AgentId::new(1))]);
        assert!(again.is_empty());
    }

    #[test]
    fn a_new_alert_replaces_the_agents_notification() {
        let mut state = away(vec![summary(1, AgentStatus::NeedsYou)]);
        let mut ledger = NotificationLedger::default();
        ledger.update(vec![alert(1, AlertKind::NeedsYou)], &state);

        set_status(&mut state, 1, AgentStatus::Idle);
        let finished = alert(1, AlertKind::Finished);
        let commands = ledger.update(vec![finished.clone()], &state);
        set_status(&mut state, 1, AgentStatus::Working);
        let working = ledger.update(Vec::new(), &state);

        // One Show, which takes the place of the "needs you" notification: no Close.
        assert_eq!(commands, [NotificationCommand::Show(finished)]);
        assert_eq!(ledger.shown.len(), 1);
        // A "finished" notification stays until a close: the agent working again is none.
        assert!(working.is_empty());
    }

    #[test]
    fn a_removed_agent_closes_its_notification() {
        let mut state = away(vec![summary(1, AgentStatus::Idle)]);
        let mut ledger = NotificationLedger::default();
        ledger.update(vec![alert(1, AlertKind::Finished)], &state);

        state.agents.clear();
        let commands = ledger.update(Vec::new(), &state);

        assert_eq!(commands, [NotificationCommand::Close(AgentId::new(1))]);
    }

    #[test]
    fn nothing_shows_while_the_window_has_the_focus() {
        let mut state = away(vec![
            summary(1, AgentStatus::NeedsYou),
            summary(2, AgentStatus::Idle),
        ]);
        state.ui.window_focused = true;
        let mut ledger = NotificationLedger::default();

        let focused = ledger.update(
            vec![alert(1, AlertKind::NeedsYou), alert(2, AlertKind::Finished)],
            &state,
        );
        state.ui.window_focused = false;
        let away = ledger.update(vec![alert(2, AlertKind::Finished)], &state);

        assert!(focused.is_empty());
        assert_eq!(
            away,
            [NotificationCommand::Show(alert(2, AlertKind::Finished))]
        );
    }

    #[test]
    fn coming_back_to_the_window_closes_the_notifications() {
        let mut state = away(vec![
            summary(1, AgentStatus::NeedsYou),
            summary(2, AgentStatus::Idle),
        ]);
        let mut ledger = NotificationLedger::default();
        ledger.update(
            vec![alert(1, AlertKind::NeedsYou), alert(2, AlertKind::Finished)],
            &state,
        );

        state.ui.window_focused = true;
        let back = ledger.update(Vec::new(), &state);
        let again = ledger.update(Vec::new(), &state);

        assert_eq!(
            back,
            [
                NotificationCommand::Close(AgentId::new(1)),
                NotificationCommand::Close(AgentId::new(2))
            ]
        );
        assert!(again.is_empty());
    }

    #[test]
    fn a_return_to_the_window_closes_the_notifications_even_after_leaving_again() {
        let mut state = away(vec![summary(1, AgentStatus::NeedsYou)]);
        let mut ledger = NotificationLedger::default();
        ledger.update(vec![alert(1, AlertKind::NeedsYou)], &state);

        // Both reach the state before the notifier hears of the return.
        file_reread::window_focused(&mut state, true);
        file_reread::window_focused(&mut state, false);
        let heard = ledger.update(Vec::new(), &state);
        let later = ledger.update(vec![alert(1, AlertKind::NeedsYou)], &state);
        let next = ledger.update(Vec::new(), &state);

        assert_eq!(heard, [NotificationCommand::Close(AgentId::new(1))]);
        assert_eq!(
            later,
            [NotificationCommand::Show(alert(1, AlertKind::NeedsYou))]
        );
        // The return counts once: the notification shown since stays.
        assert!(next.is_empty());
    }

    #[test]
    fn an_alert_heard_with_a_return_shows_after_the_close() {
        let mut state = away(vec![
            summary(1, AgentStatus::NeedsYou),
            summary(2, AgentStatus::Idle),
        ]);
        let mut ledger = NotificationLedger::default();
        ledger.update(vec![alert(1, AlertKind::NeedsYou)], &state);

        file_reread::window_focused(&mut state, true);
        file_reread::window_focused(&mut state, false);
        let commands = ledger.update(vec![alert(2, AlertKind::Finished)], &state);

        assert_eq!(
            commands,
            [
                NotificationCommand::Close(AgentId::new(1)),
                NotificationCommand::Show(alert(2, AlertKind::Finished))
            ]
        );
    }

    #[test]
    fn the_levels_hold_back_an_alert_and_close_what_they_no_longer_let_through() {
        let state_of = |level| {
            let mut state = away(vec![
                summary(1, AgentStatus::Idle),
                summary(2, AgentStatus::NeedsYou),
            ]);
            notification_levels::set_agent(&mut state, AgentId::new(1), Some(level));
            state
        };
        let needs_you_only = state_of(NotificationLevel::NeedsYou);
        let mut ledger = NotificationLedger::default();

        let held_back = ledger.update(vec![alert(1, AlertKind::Finished)], &needs_you_only);
        let shown = ledger.update(vec![alert(2, AlertKind::NeedsYou)], &needs_you_only);
        let mut app_off = state_of(NotificationLevel::NeedsYou);
        notification_levels::set_app(&mut app_off, NotificationLevel::Off);
        let closed = ledger.update(Vec::new(), &app_off);

        assert!(held_back.is_empty());
        assert_eq!(shown.len(), 1);
        assert_eq!(closed, [NotificationCommand::Close(AgentId::new(2))]);
    }
}
