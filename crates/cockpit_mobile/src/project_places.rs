//! The pages that list the projects and edit one: when they open and close, and what they change.

use cockpit_app::prefs::ProjectId;
use cockpit_app::state::AppState;
use cockpit_app::state::project_cards::{self, ProjectCard};
use cockpit_app::state::projects::{self, NEW_PROJECT_NAME, ProjectKey, RuleKind};

use crate::phone_state::{PhoneState, Screen};

/// The project whose page is open.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EditedProject {
    pub key: ProjectKey,
    /// Just made: its name waits for the user's.
    pub fresh: bool,
}

impl PhoneState {
    /// Opens the page of a project. "No project" has none.
    pub fn open_project(&mut self, key: ProjectKey) {
        if key != ProjectKey::None {
            self.edit_project(key, false);
        }
    }

    pub fn new_project(&mut self, state: &mut AppState) {
        let id = projects::create(state, NEW_PROJECT_NAME);
        self.edit_project(ProjectKey::Kept(id), true);
    }

    fn edit_project(&mut self, key: ProjectKey, fresh: bool) {
        self.edited_project = Some(EditedProject { key, fresh });
        self.open(Screen::Project);
    }

    /// Keeps the temporary project whose page is open. The list goes on keeping to it.
    pub fn keep_project(&mut self, state: &mut AppState) {
        let Some(edited) = &mut self.edited_project else {
            return;
        };
        let ProjectKey::Repository(repository) = &edited.key else {
            return;
        };
        let kept = ProjectKey::Kept(projects::keep(state, repository));
        if self.project.as_ref() == Some(&edited.key) {
            self.project = Some(kept.clone());
        }
        edited.key = kept;
    }

    pub fn add_rule(&mut self, state: &mut AppState, id: ProjectId, kind: RuleKind, text: &str) {
        self.picker = None;
        projects::add_rule(state, id, kind.rule(text.to_owned()));
    }

    /// Deletes the project, and leaves its page.
    pub fn delete_project(&mut self, state: &mut AppState, id: ProjectId) {
        self.picker = None;
        projects::delete(state, id);
        self.screens.retain(|screen| *screen != Screen::Project);
    }

    /// The project whose page is open, `None` once it is gone, as a temporary one with its last
    /// agent.
    pub fn edited_card(&self, state: &AppState) -> Option<ProjectCard> {
        let edited = self.edited_project.as_ref()?;
        let mut cards = project_cards::cards(state).into_iter();
        cards.find(|card| card.key == edited.key)
    }
}

/// The name a project takes from what its field holds: the one it `opened` with while the field is
/// empty.
pub fn typed_name<'name>(opened: &'name str, typed: &'name str) -> &'name str {
    if typed.trim().is_empty() {
        opened
    } else {
        typed
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::demo;

    fn name(phone: &PhoneState, state: &AppState) -> Option<String> {
        phone.edited_card(state).map(|card| card.name)
    }

    /// The demo without one of its projects, whose repository then makes a temporary one.
    fn with_a_temporary_project() -> (AppState, PhoneState, ProjectKey) {
        let (mut state, phone) = demo::agents();
        let key = demo::make_temporary(&mut state);
        (state, phone, key)
    }

    #[test]
    fn a_new_project_opens_and_its_delete_goes_back_to_the_list() {
        let (mut state, mut phone) = demo::agents();
        let before = state.prefs.projects.list.len();
        phone.open(Screen::Projects);

        phone.new_project(&mut state);
        let opened = (phone.screens.clone(), name(&phone, &state));
        let ProjectKey::Kept(id) = phone.edited_project.clone().unwrap().key else {
            panic!("a new project is a kept one");
        };
        phone.delete_project(&mut state, id);

        assert_eq!(
            opened,
            (
                vec![Screen::Projects, Screen::Project],
                Some(NEW_PROJECT_NAME.to_owned())
            )
        );
        assert_eq!(phone.screens, [Screen::Projects]);
        assert_eq!(name(&phone, &state), None);
        assert_eq!(state.prefs.projects.list.len(), before);
    }

    #[test]
    fn a_kept_project_stays_open_and_the_list_goes_on_keeping_to_it() {
        let (mut state, mut phone, key) = with_a_temporary_project();
        phone.project = Some(key.clone());
        phone.open_project(key.clone());
        let temporary = phone.edited_card(&state).unwrap();

        phone.keep_project(&mut state);
        let kept = phone.edited_card(&state).unwrap();

        assert!(temporary.temporary && !kept.temporary);
        assert_eq!(kept.name, temporary.name);
        assert_eq!(phone.project, Some(kept.key));
        assert_eq!(phone.screens, [Screen::Project]);
    }

    #[test]
    fn a_temporary_project_is_gone_with_its_last_agent() {
        let (mut state, mut phone, key) = with_a_temporary_project();
        phone.open_project(key.clone());

        let agents = std::mem::take(&mut state.agents);
        state.agents = agents
            .into_iter()
            .filter(|(_, entry)| projects::project_of(&AppState::new(), entry) != key)
            .collect();

        assert_eq!(phone.edited_card(&state), None);
    }

    #[test]
    fn no_project_has_no_page() {
        let mut phone = PhoneState::default();

        phone.open_project(ProjectKey::None);

        assert_eq!(phone.screens, []);
    }

    #[test]
    fn an_emptied_name_gives_the_old_one_back() {
        assert_eq!(typed_name("Ledger", "Books"), "Books");
        assert_eq!(typed_name("Ledger", "  "), "Ledger");
    }
}
