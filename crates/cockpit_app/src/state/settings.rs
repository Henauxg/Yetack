//! The Settings page: the app's choices that are not made where they act, kept in the
//! preferences. Its Keyboard tab records new shortcuts for the commands.

use cockpit_protocol::Repository;

use super::app_state::AppState;
use super::pages::{self, Page};
use super::projects::{self, NEW_PROJECT_NAME, ProjectKey, RuleKind};
use super::ui_state::{RefusedChord, SettingsTab, SettingsView};
use crate::keymap::{Chord, Command, Refusal};
use crate::prefs::{
    CommentPlacement, EscStop, PaneState, ProjectId, Scrollback, SteerHold, ToolCallDetail,
};

/// Opens the page, from the gear in the sidebar's foot.
pub fn open(state: &mut AppState) {
    state.ui.popover = None;
    state.ui.notification_offer = None;
    pages::open(state, Page::Settings(SettingsView::default()));
}

/// Where new comments on quotes show. The comments already written keep their place.
pub fn set_comment_placement(state: &mut AppState, placement: CommentPlacement) {
    state.prefs.chat.comments = placement;
}

/// How much of each tool call the chat shows. A call unfolded or folded by a click keeps it.
pub fn set_tool_calls(state: &mut AppState, detail: ToolCallDetail) {
    state.prefs.chat.tool_calls = detail;
}

/// How long a message steered to a busy agent waits in the app. The messages already held keep
/// their hold.
pub fn set_steer_hold(state: &mut AppState, hold: SteerHold) {
    state.prefs.chat.steer_hold = hold;
}

/// The history the terminals opened from now on keep. The open ones keep theirs: ghostty-web
/// cannot change it.
pub fn set_scrollback(state: &mut AppState, scrollback: Scrollback) {
    state.prefs.terminal.scrollback = scrollback;
}

pub fn set_esc_stop(state: &mut AppState, esc_stop: EscStop) {
    state.prefs.chat.esc_stop = esc_stop;
}

/// The files pane of an agent never opened or closed. The others keep theirs.
pub fn set_new_agents_pane(state: &mut AppState, pane: PaneState) {
    state.prefs.files_pane.new_agents = pane;
}

pub fn show_tab(state: &mut AppState, tab: SettingsTab) {
    if let Some(view) = view_mut(state) {
        *view = SettingsView {
            tab,
            ..SettingsView::default()
        };
    }
}

/// Waits for the command's new shortcut, or stops waiting when it already did.
pub fn toggle_recording(state: &mut AppState, command: Command) {
    if let Some(view) = view_mut(state) {
        view.recording = (view.recording != Some(command)).then_some(command);
        view.refused = None;
    }
}

/// The focus left the recording button: the page stops waiting for keys, and keeps saying why
/// the last chord was refused, so that its swap still works.
pub fn recording_left(state: &mut AppState) {
    if let Some(view) = view_mut(state) {
        view.recording = None;
    }
}

pub fn stop_recording(state: &mut AppState) {
    if let Some(view) = view_mut(state) {
        view.recording = None;
        view.refused = None;
    }
}

/// A chord pressed while the page records: the command takes it, or the page says why not and
/// keeps recording.
pub fn press_chord(state: &mut AppState, chord: Chord) {
    let Some(command) = view_mut(state).and_then(|view| view.recording) else {
        return;
    };
    let result = state.prefs.keys.set(command, chord.clone());
    settle(state, command, chord, result);
}

/// Gives the refused chord to its command, and the command that had it the chord given up.
pub fn swap_refused(state: &mut AppState) {
    let Some(RefusedChord { command, chord, .. }) =
        view_mut(state).and_then(|view| view.refused.clone())
    else {
        return;
    };
    let result = state.prefs.keys.swap(command, chord.clone());
    settle(state, command, chord, result);
}

/// Gives the command its default back. While another command has it, the page offers a swap.
pub fn reset(state: &mut AppState, command: Command) {
    let result = state.prefs.keys.reset(command);
    settle(state, command, command.default_chord(), result);
}

pub fn reset_all(state: &mut AppState) {
    state.prefs.keys.reset_all();
    stop_recording(state);
}

fn settle(state: &mut AppState, command: Command, chord: Chord, result: Result<(), Refusal>) {
    let Some(view) = view_mut(state) else {
        return;
    };
    match result {
        Ok(()) => {
            view.recording = None;
            view.refused = None;
        }
        Err(refusal) => {
            view.refused = Some(RefusedChord {
                command,
                chord,
                refusal,
            });
        }
    }
}

/// Shows the page on the Projects tab, with the card of `project` open and its name field
/// focused.
pub fn open_project(state: &mut AppState, project: ProjectId) {
    show_project(state, project);
    if let Some(view) = view_mut(state) {
        view.created = Some(project);
    }
}

/// Opens the page on the Projects tab, with the card of `project` open.
pub fn show_project(state: &mut AppState, project: ProjectId) {
    state.ui.popover = None;
    state.ui.notification_offer = None;
    pages::open(state, Page::Settings(SettingsView::default()));
    if let Some(view) = state.ui.pages.settings_mut() {
        view.tab = SettingsTab::Projects;
        view.project = Some(ProjectKey::Kept(project));
    }
}

/// Opens the project's card in the Projects tab, or closes it when it is open.
pub fn toggle_project(state: &mut AppState, project: &ProjectKey) {
    if let Some(view) = view_mut(state) {
        view.project = (view.project.as_ref() != Some(project)).then(|| project.clone());
        view.adding_rule = None;
        view.created = None;
    }
}

/// Shows the open card's field for a new rule of `kind`, or hides it.
pub fn show_rule_field(state: &mut AppState, kind: Option<RuleKind>) {
    if let Some(view) = view_mut(state) {
        view.adding_rule = kind;
    }
}

pub fn add_rule(state: &mut AppState, project: ProjectId, kind: RuleKind, text: String) {
    projects::add_rule(state, project, kind.rule(text));
    show_rule_field(state, None);
}

/// A new project with no rule, its card open on its name.
pub fn new_project(state: &mut AppState) {
    let id = projects::create(state, NEW_PROJECT_NAME);
    if let Some(view) = view_mut(state) {
        view.project = Some(ProjectKey::Kept(id));
        view.adding_rule = None;
        view.created = Some(id);
    }
}

/// Keeps a temporary project, and leaves its card open under its kept key.
pub fn keep_project(state: &mut AppState, repository: &Repository) {
    let id = projects::keep(state, repository);
    if let Some(view) = view_mut(state) {
        view.project = Some(ProjectKey::Kept(id));
    }
}

pub fn delete_project(state: &mut AppState, project: ProjectId) {
    projects::delete(state, project);
    if let Some(view) = view_mut(state) {
        view.project = None;
        view.adding_rule = None;
    }
}

fn view_mut(state: &mut AppState) -> Option<&mut SettingsView> {
    state.ui.pages.settings_mut()
}

#[cfg(test)]
mod tests {
    use cockpit_protocol::AgentId;

    use super::*;
    use crate::prefs::{NotificationLevel, ProjectRule};
    use crate::state::Popover;
    use crate::state::notification_levels::OverrideOffer;
    use crate::state::pages::PageKey;

    fn chord(text: &str) -> Chord {
        text.parse().unwrap()
    }

    fn view(state: &AppState) -> SettingsView {
        match state.ui.pages.settings() {
            Some(view) => view.clone(),
            None => panic!("the settings are not open"),
        }
    }

    fn keyboard() -> AppState {
        let mut state = crate::state::state_with(Vec::new());
        open(&mut state);
        show_tab(&mut state, SettingsTab::Keyboard);
        state
    }

    fn projects_tab() -> AppState {
        let mut state = crate::state::state_with(Vec::new());
        open(&mut state);
        show_tab(&mut state, SettingsTab::Projects);
        state
    }

    #[test]
    fn a_new_project_opens_its_card_and_esc_closes_its_rule_field_first() {
        let mut state = projects_tab();

        new_project(&mut state);
        let id = state.prefs.projects.list[0].id;
        let created = view(&state);
        show_rule_field(&mut state, Some(RuleKind::Folder));
        let first_esc = state.ui.close_page_step(PageKey::Settings);
        let after_first = view(&state).adding_rule;
        show_rule_field(&mut state, Some(RuleKind::Repository));
        add_rule(
            &mut state,
            id,
            RuleKind::Repository,
            "https://github.com/acme/app.git".to_owned(),
        );

        assert_eq!(created.project, Some(ProjectKey::Kept(id)));
        assert_eq!(created.created, Some(id));
        assert!(first_esc);
        assert_eq!(after_first, None);
        assert_eq!(view(&state).adding_rule, None);
        assert_eq!(
            state.prefs.projects.list[0].rules,
            [ProjectRule::Repository(Repository::from_remote(
                "github.com/acme/app"
            ))]
        );
    }

    #[test]
    fn keeping_a_temporary_project_leaves_its_card_open_and_deleting_closes_it() {
        let mut state = projects_tab();
        let repository = Repository::from_remote("github.com/acme/app");
        let temporary = ProjectKey::Repository(repository.clone());
        toggle_project(&mut state, &temporary);

        keep_project(&mut state, &repository);
        let id = state.prefs.projects.list[0].id;
        let kept = view(&state).project;
        delete_project(&mut state, id);

        assert_eq!(kept, Some(ProjectKey::Kept(id)));
        assert_eq!(view(&state).project, None);
        assert!(state.prefs.projects.list.is_empty());
    }

    #[test]
    fn opening_the_settings_closes_the_open_menu() {
        let mut state = crate::state::state_with(Vec::new());
        state.ui.popover = Some(Popover::AppNotifications);

        open(&mut state);
        set_comment_placement(&mut state, CommentPlacement::Hidden);
        set_new_agents_pane(&mut state, PaneState::Open);

        assert_eq!(state.ui.popover, None);
        assert_eq!(view(&state), SettingsView::default());
        assert_eq!(state.prefs.chat.comments, CommentPlacement::Hidden);
        assert_eq!(state.prefs.files_pane.new_agents, PaneState::Open);
    }

    #[test]
    fn settings_opened_on_a_project_drop_an_offer_left_from_the_bells_menu() {
        let mut state = crate::state::state_with(Vec::new());
        state.ui.notification_offer = Some(OverrideOffer {
            level: NotificationLevel::Off,
            agents: vec![AgentId::new(1)],
        });
        let id = projects::create(&mut state, "Work");

        show_project(&mut state, id);

        assert_eq!(state.ui.notification_offer, None);
    }

    #[test]
    fn a_chord_pressed_while_recording_becomes_the_shortcut() {
        let mut state = keyboard();

        toggle_recording(&mut state, Command::Switcher);
        let recording = view(&state).recording;
        press_chord(&mut state, chord("Ctrl+j"));

        assert_eq!(recording, Some(Command::Switcher));
        assert_eq!(view(&state).recording, None);
        assert_eq!(state.prefs.keys.shown(Command::Switcher), "Ctrl+J");
    }

    #[test]
    fn a_refused_chord_keeps_recording_and_a_swap_settles_it() {
        let mut state = keyboard();
        toggle_recording(&mut state, Command::CloseAgent);

        press_chord(&mut state, chord("j"));
        let typed = view(&state).refused.map(|refused| refused.refusal);
        press_chord(&mut state, chord("Ctrl+k"));
        let taken = view(&state);
        swap_refused(&mut state);

        assert_eq!(typed, Some(Refusal::TypesText));
        assert_eq!(taken.recording, Some(Command::CloseAgent));
        assert_eq!(
            taken.refused.map(|refused| refused.refusal),
            Some(Refusal::Taken(Command::Switcher))
        );
        assert_eq!(
            view(&state),
            SettingsView {
                tab: SettingsTab::Keyboard,
                ..SettingsView::default()
            }
        );
        assert_eq!(state.prefs.keys.shown(Command::CloseAgent), "Ctrl+K");
        assert_eq!(state.prefs.keys.shown(Command::Switcher), "Ctrl+Shift+W");
    }

    #[test]
    fn a_reset_onto_a_taken_default_offers_the_swap() {
        let mut state = keyboard();
        state
            .prefs
            .keys
            .set(Command::Switcher, chord("Ctrl+j"))
            .unwrap();
        state
            .prefs
            .keys
            .set(Command::NewAgent, chord("Ctrl+k"))
            .unwrap();

        reset(&mut state, Command::Switcher);
        let offered = view(&state).refused;
        swap_refused(&mut state);
        reset_all(&mut state);

        assert_eq!(
            offered,
            Some(RefusedChord {
                command: Command::Switcher,
                chord: chord("Ctrl+k"),
                refusal: Refusal::Taken(Command::NewAgent),
            })
        );
        assert_eq!(state.prefs.keys.changed_count(), 0);
    }

    #[test]
    fn leaving_the_recording_keeps_the_refusal_and_its_swap() {
        let mut state = keyboard();
        toggle_recording(&mut state, Command::CloseAgent);
        press_chord(&mut state, chord("Ctrl+k"));

        recording_left(&mut state);
        let left = view(&state);
        swap_refused(&mut state);

        assert_eq!(left.recording, None);
        assert!(left.refused.is_some());
        assert_eq!(state.prefs.keys.shown(Command::CloseAgent), "Ctrl+K");
    }

    #[test]
    fn another_tab_stops_the_recording() {
        let mut state = keyboard();
        toggle_recording(&mut state, Command::Rename);

        show_tab(&mut state, SettingsTab::General);
        press_chord(&mut state, chord("F7"));

        assert_eq!(view(&state).recording, None);
        assert_eq!(state.prefs.keys.shown(Command::Rename), "F2");
    }
}
