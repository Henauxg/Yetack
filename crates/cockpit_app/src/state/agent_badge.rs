//! The small tile that stands for an agent's program and profile on its row: the program's logo,
//! the profile's letters, or both, on the profile's color.

use cockpit_protocol::{AgentSummary, ProfileId};

use super::app_state::AppState;
use super::product::Product;
use super::profiles;
use crate::machine::MachineId;
use crate::prefs::{BadgeContent, ProfileColor};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentBadge {
    pub logo: Option<Product>,
    pub letters: Option<String>,
    /// `None` on a machine with one profile, whose color would say nothing.
    pub color: Option<ProfileColor>,
    /// Such as "Codex. Profile: Work".
    pub title: String,
}

impl AgentBadge {
    /// The style sheet's classes for what the badge holds.
    pub fn class(&self) -> &'static str {
        let letters = self.letters.as_ref().map(|letters| letters.chars().count());
        match (self.logo, letters) {
            (Some(_), None) | (None, None) => "agent-badge",
            (Some(_), Some(_)) => "agent-badge with-letters",
            (None, Some(0 | 1)) => "agent-badge letters-alone",
            (None, Some(_)) => "agent-badge letters-alone with-letters",
        }
    }
}

/// The agent's badge, `None` when it would say nothing: one program everywhere, and one profile on
/// the agent's machine. The profile's letters stand in for the logo of a program the app does not
/// know.
pub fn of(state: &AppState, summary: &AgentSummary) -> Option<AgentBadge> {
    let machine = MachineId::of(summary.id);
    let label = profiles::label(state, machine, summary.profile);
    let product = Product::of_summary(state, summary);
    let content = state.prefs.sidebar.badge;
    let several_programs = shows_logos(state);
    let logo = (content != BadgeContent::Letters && several_programs)
        .then_some(product)
        .filter(|product| product.logo_path().is_some());
    let letters = label
        .as_ref()
        .filter(|_| content != BadgeContent::Logo || logo.is_none())
        .map(|label| match content {
            // Without logos, the row looks as it does with Claude Code alone.
            BadgeContent::Logo if !several_programs => first_letter(&label.name),
            BadgeContent::Logo | BadgeContent::Letters | BadgeContent::Both => {
                label.letters.as_str().to_owned()
            }
        });
    if logo.is_none() && letters.is_none() {
        return None;
    }
    let program = several_programs.then(|| product.name().to_owned());
    let profile = label
        .as_ref()
        .map(|label| format!("Profile: {}", label.name));
    let title: Vec<String> = program.into_iter().chain(profile).collect();
    Some(AgentBadge {
        logo,
        letters,
        color: label.map(|label| label.color),
        title: title.join(". "),
    })
}

/// The badge of a profile in a list of the profiles, which shows its program and its color in any
/// case.
pub fn of_profile(state: &AppState, machine: MachineId, id: ProfileId) -> Option<AgentBadge> {
    let label = profiles::label_of(state, machine, id)?;
    let product = profiles::product(state, machine, id);
    let content = state.prefs.sidebar.badge;
    let logo =
        (content != BadgeContent::Letters && product.logo_path().is_some()).then_some(product);
    let letters = (content != BadgeContent::Logo || logo.is_none())
        .then(|| label.letters.as_str().to_owned());
    Some(AgentBadge {
        logo,
        letters,
        color: Some(label.color),
        title: format!("{}. Profile: {}", product.name(), label.name),
    })
}

/// Logos show once the machines have profiles of two programs: with one, they tell nothing.
pub fn shows_logos(state: &AppState) -> bool {
    let mut programs = state
        .machines
        .all()
        .flat_map(|(_, known)| known.profiles.iter())
        .map(Product::of_profile);
    let Some(first) = programs.next() else {
        return false;
    };
    programs.any(|program| program != first)
}

/// The first letter of `name`, in capitals. A letter whose capital is two letters keeps both.
fn first_letter(name: &str) -> String {
    name.chars().take(1).flat_map(char::to_uppercase).collect()
}

#[cfg(test)]
mod tests {
    use cockpit_protocol::{AgentStatus, HarnessKind, ProfileId};

    use super::*;
    use crate::state::fixtures::{MACHINE, profile_of, state_with, summary, the_machine_mut};

    fn badge(state: &AppState, agent: &AgentSummary) -> Option<(Option<Product>, Option<String>)> {
        of(state, agent).map(|badge| (badge.logo, badge.letters))
    }

    #[test]
    fn one_program_and_one_profile_need_no_badge() {
        let agent = summary(1, AgentStatus::Idle);
        let state = state_with(vec![agent.clone()]);

        assert_eq!(of(&state, &agent), None);
    }

    #[test]
    fn a_badge_shows_what_the_setting_says_once_two_programs_run() {
        let agent = summary(1, AgentStatus::Idle);
        let mut state = state_with(vec![agent.clone()]);
        the_machine_mut(&mut state).profiles = vec![
            profile_of(HarnessKind::ClaudeCode, 0, "Personal"),
            profile_of(HarnessKind::Codex, 1, "Side"),
        ];
        let claude = Some(Product::ClaudeCode);
        let letters = Some("PE".to_owned());

        assert_eq!(badge(&state, &agent), Some((claude, None)));
        state.prefs.sidebar.badge = BadgeContent::Letters;
        assert_eq!(badge(&state, &agent), Some((None, letters.clone())));
        state.prefs.sidebar.badge = BadgeContent::Both;
        assert_eq!(badge(&state, &agent), Some((claude, letters)));
        let title = of(&state, &agent).map(|badge| badge.title);
        assert_eq!(title.as_deref(), Some("Claude Code. Profile: Personal"));
    }

    /// The lists of profiles show each one's badge, where an agent's would show none.
    #[test]
    fn a_profile_has_its_badge_with_one_program_too() {
        let mut state = state_with(Vec::new());
        the_machine_mut(&mut state).profiles =
            vec![profile_of(HarnessKind::ClaudeCode, 0, "Personal")];
        let parts = |state: &AppState| {
            let badge = of_profile(state, MACHINE, ProfileId::DEFAULT);
            badge.map(|badge| (badge.logo, badge.letters))
        };
        let logo = parts(&state);
        state.prefs.sidebar.badge = BadgeContent::Letters;

        assert_eq!(logo, Some((Some(Product::ClaudeCode), None)));
        assert_eq!(parts(&state), Some((None, Some("PE".to_owned()))));
        assert_eq!(of_profile(&state, MACHINE, ProfileId::new(7)), None);
    }

    #[test]
    fn letters_stand_in_for_the_logo_a_program_lacks() {
        let mut agent = summary(1, AgentStatus::Idle);
        agent.harness = HarnessKind::Acp;
        agent.profile = ProfileId::new(1);
        let mut state = state_with(vec![agent.clone()]);
        let mut local = profile_of(HarnessKind::Acp, 1, "Local");
        local.program = serde_json::from_str(r#"{"command": "my-agent acp"}"#).ok();
        the_machine_mut(&mut state).profiles =
            vec![profile_of(HarnessKind::ClaudeCode, 0, "Personal"), local];

        for content in [
            BadgeContent::Logo,
            BadgeContent::Letters,
            BadgeContent::Both,
        ] {
            state.prefs.sidebar.badge = content;
            assert_eq!(badge(&state, &agent), Some((None, Some("LO".to_owned()))));
        }
        let title = of(&state, &agent).map(|badge| badge.title);
        assert_eq!(title.as_deref(), Some("ACP agent. Profile: Local"));
    }

    #[test]
    fn with_one_program_a_badge_is_the_first_letter_of_its_profile() {
        let agent = summary(1, AgentStatus::Idle);
        let mut state = state_with(vec![agent.clone()]);
        the_machine_mut(&mut state).profiles = vec![
            profile_of(HarnessKind::ClaudeCode, 0, "Personal"),
            profile_of(HarnessKind::ClaudeCode, 1, "Work"),
        ];

        let badge = of(&state, &agent).unwrap();

        assert_eq!((badge.logo, badge.letters.as_deref()), (None, Some("P")));
        assert_eq!(badge.class(), "agent-badge letters-alone");
        assert_eq!(badge.title, "Profile: Personal");
    }

    #[test]
    fn a_first_letter_is_in_capitals() {
        let letters: Vec<String> = ["work", "Élan", "ßeta", ""]
            .into_iter()
            .map(first_letter)
            .collect();

        assert_eq!(letters, ["W", "É", "SS", ""]);
    }
}
