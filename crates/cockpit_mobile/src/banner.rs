//! The banner that says another agent needs the user, while the app is open.

use cockpit_app::prefs::NotificationLevel;
use cockpit_app::state::{Alert, AlertKind, AppState, notification_levels};
use cockpit_protocol::{AgentId, AgentStatus};

use crate::phone_state::{PhoneState, Screen};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Banner {
    pub agent: AgentId,
    /// What the agent waits for.
    pub text: String,
    /// Tells a banner from the one before it, of the same agent too.
    pub number: u32,
}

impl PhoneState {
    /// Shows the last of `alerts` that is worth a banner, in place of the one that shows. The
    /// list still says of the other agents that they wait.
    pub fn raise_banner(&mut self, state: &AppState, alerts: Vec<Alert>) {
        let alert = alerts
            .into_iter()
            .rfind(|alert| alert.kind == AlertKind::NeedsYou && self.may_show(state, alert.agent));
        if let Some(alert) = alert {
            self.banners = self.banners.wrapping_add(1);
            self.banner = Some(Banner {
                agent: alert.agent,
                text: alert.body,
                number: self.banners,
            });
        }
    }

    /// The banner, until its agent has its answer or its chat shows.
    pub fn shown_banner(&self, state: &AppState) -> Option<&Banner> {
        self.banner
            .as_ref()
            .filter(|banner| self.may_show(state, banner.agent))
    }

    /// Closes this banner, unless another one took its place.
    pub fn close_banner(&mut self, number: u32) {
        self.banner.take_if(|banner| banner.number == number);
    }

    /// Whether `agent` waits for the user out of their sight. A file of the agent's own covers its
    /// chat, where the question is.
    fn may_show(&self, state: &AppState, agent: AgentId) -> bool {
        let waits = state
            .agents
            .get(&agent)
            .is_some_and(|entry| entry.summary.status == AgentStatus::NeedsYou);
        waits && self.screens.last() != Some(&Screen::Agent(agent)) && notifies(state, agent)
    }
}

/// Whether `agent` raises banners.
pub fn notifies(state: &AppState, agent: AgentId) -> bool {
    notification_levels::shows(state, agent, AlertKind::NeedsYou)
}

/// Mutes `agent`, or lets it raise banners again: it then follows the app's level, unless that one
/// mutes it too.
pub fn toggle_notifies(state: &mut AppState, agent: AgentId) {
    if notifies(state, agent) {
        notification_levels::set_agent(state, agent, Some(NotificationLevel::Off));
        return;
    }
    notification_levels::set_agent(state, agent, None);
    if !notifies(state, agent) {
        notification_levels::set_agent(state, agent, Some(NotificationLevel::NeedsYou));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::demo;

    fn alert(agent: AgentId, kind: AlertKind) -> Alert {
        Alert {
            agent,
            kind,
            title: String::new(),
            body: "Waits for approval: git push".to_owned(),
        }
    }

    /// The demo on the page of an agent, with another one that waits for the user.
    fn beside_a_waiting_agent() -> (AppState, PhoneState, AgentId) {
        let (state, phone, _) = demo::opened();
        (state, phone, demo::waiting_agent())
    }

    fn shown(phone: &PhoneState, state: &AppState) -> Option<AgentId> {
        phone.shown_banner(state).map(|banner| banner.agent)
    }

    #[test]
    fn another_agent_that_waits_raises_a_banner_until_it_has_its_answer() {
        let (mut state, mut phone, waiting) = beside_a_waiting_agent();

        phone.raise_banner(&state, vec![alert(waiting, AlertKind::NeedsYou)]);
        let raised = phone.shown_banner(&state).cloned();
        state.agents.get_mut(&waiting).unwrap().summary.status = AgentStatus::Working;

        let raised = raised.unwrap();
        assert_eq!(raised.agent, waiting);
        assert_eq!(raised.text, "Waits for approval: git push");
        assert_eq!(phone.shown_banner(&state), None);
    }

    #[test]
    fn a_finish_the_open_chat_and_a_muted_agent_raise_none() {
        let (mut state, phone, waiting) = beside_a_waiting_agent();
        let raised = |state: &AppState, phone: &PhoneState, agent, kind| {
            let mut phone = phone.clone();
            phone.raise_banner(state, vec![alert(agent, kind)]);
            phone.banner.is_some()
        };
        let open = demo::first_agent();
        let mut over_its_chat = phone.clone();
        over_its_chat.open_file(&mut state, open, "src/tide.rs".into(), None);

        let finish = raised(&state, &phone, waiting, AlertKind::Finished);
        let own_chat = raised(&state, &phone, open, AlertKind::NeedsYou);
        let own_file = raised(&state, &over_its_chat, open, AlertKind::NeedsYou);
        notification_levels::set_agent(&mut state, waiting, Some(NotificationLevel::Off));
        let muted = raised(&state, &phone, waiting, AlertKind::NeedsYou);

        assert_eq!(
            (finish, own_chat, own_file, muted),
            (false, false, true, false)
        );
    }

    #[test]
    fn an_agent_is_muted_and_heard_again_whatever_the_apps_level() {
        let (mut state, mut phone, waiting) = beside_a_waiting_agent();
        phone.raise_banner(&state, vec![alert(waiting, AlertKind::NeedsYou)]);

        toggle_notifies(&mut state, waiting);
        let muted = (notifies(&state, waiting), shown(&phone, &state));
        toggle_notifies(&mut state, waiting);
        let level = notification_levels::agent_override(&state, waiting);
        state.prefs.notifications.app = Some(NotificationLevel::Off);
        let app_muted = notifies(&state, waiting);
        toggle_notifies(&mut state, waiting);

        assert_eq!(muted, (false, None), "the banner that shows goes too");
        assert_eq!(level, None, "it follows the app again");
        assert!(!app_muted);
        assert!(notifies(&state, waiting));
    }

    #[test]
    fn a_newer_banner_takes_the_place_and_outlives_the_older_ones_time() {
        let (mut state, mut phone, first) = beside_a_waiting_agent();
        let second = demo::idle_agent();
        state.agents.get_mut(&second).unwrap().summary.status = AgentStatus::NeedsYou;

        phone.raise_banner(&state, vec![alert(first, AlertKind::NeedsYou)]);
        let older = phone.shown_banner(&state).unwrap().number;
        phone.raise_banner(&state, vec![alert(second, AlertKind::NeedsYou)]);
        phone.close_banner(older);
        let newer = phone.shown_banner(&state).cloned().unwrap();
        phone.close_banner(newer.number);

        assert_eq!(newer.agent, second);
        assert_eq!(shown(&phone, &state), None);
    }
}
