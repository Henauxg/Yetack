//! The page that forks or moves a conversation, among the phone's screens. The page itself is the
//! shared state's, as on the desktop: here is when its screens open and close.

use std::path::PathBuf;

use cockpit_app::machine::MachineId;
use cockpit_app::path_style::PathStyle;
use cockpit_app::state::folder_field::{self, FieldOwner};
use cockpit_app::state::move_page::Mode;
use cockpit_app::state::move_progress::{self, Run};
use cockpit_app::state::pages::{self, PageKey};
use cockpit_app::state::{
    AppState, Drafts, GitShown, RelocateAction, RelocateForm, file_tree, profiles, relocate,
};
use cockpit_protocol::AgentId;

use crate::phone_state::{PhoneState, Picker, Screen};

impl PhoneState {
    /// Opens the page over the agent's, or the page of the fork or the move under way.
    pub fn open_relocate(
        &mut self,
        state: &mut AppState,
        drafts: &mut Drafts,
        agent: AgentId,
        action: RelocateAction,
    ) {
        self.show_agent(state, agent);
        relocate::open(state, drafts, agent, action);
        self.show_relocate(state, agent);
    }

    /// Opens the Move page on its folder's screen, for an agent whose folder is gone.
    pub fn move_elsewhere(&mut self, state: &mut AppState, drafts: &mut Drafts, agent: AgentId) {
        self.open_relocate(state, drafts, agent, RelocateAction::Move);
        if self.screens.last() == Some(&Screen::Relocate(agent)) {
            self.open(Screen::RelocateFolder(agent));
        }
    }

    /// Opens the page of the agent's fork or move again, from its bar.
    pub fn reopen_relocate(&mut self, state: &mut AppState, drafts: &mut Drafts, agent: AgentId) {
        move_progress::reopen(state, drafts, agent);
        self.show_relocate(state, agent);
    }

    fn show_relocate(&mut self, state: &AppState, agent: AgentId) {
        if state.ui.pages.relocate(agent).is_some() {
            self.open(Screen::Relocate(agent));
        }
    }

    /// Goes back from the page. A fork or a move under way goes on out of sight, a failure is seen,
    /// and a form not sent closes.
    pub fn leave_relocate(&mut self, state: &mut AppState, agent: AgentId) {
        if let Some(form) = state.ui.pages.relocate(agent) {
            let run = move_progress::of_form(state, form.id);
            match Mode::of(form, run.as_ref()) {
                Mode::Form => pages::close(state, PageKey::Relocate(agent)),
                Mode::Running { .. } => relocate::hide(state, agent),
                Mode::Failed { .. } => relocate::dismiss_failure(state, agent),
            }
        }
        self.back();
    }

    /// Goes back from the folder's screen to the page, with the folder typed.
    pub fn leave_relocate_folder(
        &mut self,
        state: &mut AppState,
        drafts: &mut Drafts,
        agent: AgentId,
    ) {
        let owner = FieldOwner::Relocate(agent);
        folder_field::show_resolved(state, drafts, owner);
        let folder = drafts.folder(owner).to_owned();
        self.take_relocate_folder(state, drafts, agent, folder);
    }

    /// Puts `folder` in the page, and goes back to it.
    pub fn take_relocate_folder(
        &mut self,
        state: &mut AppState,
        drafts: &mut Drafts,
        agent: AgentId,
        folder: String,
    ) {
        folder_field::pick(state, drafts, FieldOwner::Relocate(agent), folder);
        relocate::folder_changed(state, drafts, agent);
        self.back();
    }

    /// What the screens show of the agent's git: its branch and its uncommitted files, in the menu
    /// of its folder, on the page and among its files.
    pub fn shown_git(&self) -> GitShown {
        let menu = match self.picker {
            Some(Picker::WorkingFolder(agent)) => Some(agent),
            _ => None,
        };
        let screen = || {
            self.screens.iter().find_map(|screen| match screen {
                Screen::Relocate(agent) | Screen::Files(agent) | Screen::File(agent) => {
                    Some(*agent)
                }
                _ => None,
            })
        };
        menu.or_else(screen)
            .map_or(GitShown::None, GitShown::Checkouts)
    }

    /// Shows the uncommitted files, in the agent's folder.
    pub fn open_uncommitted(&mut self, state: &mut AppState, agent: AgentId) {
        self.show_agent(state, agent);
        file_tree::open_on_changes(state, agent);
        self.open_files(state, agent);
    }

    /// Whether the shared state closed the page, or went on to the agent that has the conversation
    /// now: the screens do not show that yet.
    pub fn has_moved(&self, state: &AppState) -> bool {
        self.went_on(state).is_some() || self.relocate_closed(state).is_some()
    }

    /// The agent the shared state shows in the place of the one whose page is open.
    pub(crate) fn went_on(&self, state: &AppState) -> Option<AgentId> {
        let went = state.went_on?;
        let here = self.shown_agent() == Some(went.from) && state.ui.selected == Some(went.to);
        here.then_some(went.to)
    }

    /// The agent whose page on the screens the shared state no longer holds.
    fn relocate_closed(&self, state: &AppState) -> Option<AgentId> {
        self.screens.iter().find_map(|screen| match screen {
            Screen::Relocate(agent) if state.ui.pages.relocate(*agent).is_none() => Some(*agent),
            _ => None,
        })
    }

    /// Opens the agent where the conversation went on, or goes back to the chat it stayed in.
    pub fn follow_moved(&mut self, state: &mut AppState) {
        if let Some(to) = self.went_on(state) {
            self.screens.clear();
            self.tab_closed = false;
            self.open_agent(state, to);
        } else if let Some(agent) = self.relocate_closed(state) {
            let closed = [Screen::Relocate(agent), Screen::RelocateFolder(agent)];
            self.screens.retain(|screen| !closed.contains(screen));
            self.picker
                .take_if(|picker| matches!(picker, Picker::Relocate(..)));
        }
    }
}

/// From where to where a conversation goes, on one line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Trip {
    /// The machine, the profile or the folder it leaves, whichever changes first.
    pub from: String,
    /// The machine or the profile it goes to. `None` when the folder alone changes.
    pub to: Option<String>,
    pub folder: PathBuf,
}

impl Trip {
    pub fn of(state: &AppState, run: &Run) -> Option<Self> {
        let to = &run.to;
        let summary = &state.agents.get(&to.agent)?.summary;
        let own = MachineId::of(to.agent);
        let machine = |machine| {
            let known = state.machines.get(machine);
            known.map_or_else(String::new, |known| known.daemon.machine.clone())
        };
        let profile = |id| {
            let label = profiles::label_of(state, own, id);
            label.map_or_else(String::new, |label| label.name)
        };
        let style = PathStyle::of(&summary.folder);
        let (now, then) = (
            summary.folder.to_string_lossy(),
            to.folder.to_string_lossy(),
        );
        let (from, there) = if to.machine != own {
            (machine(own), Some(machine(to.machine)))
        } else if style.same_path(&now, &then) && summary.profile != to.profile {
            (profile(summary.profile), Some(profile(to.profile)))
        } else {
            (relocate::short_folder(&summary.folder), None)
        };
        Some(Self {
            from,
            to: there,
            folder: to.folder.clone(),
        })
    }
}

/// Whether the form, not sent, goes to another machine, or its fork or move under way does: the
/// conversation then goes through this phone.
pub fn goes_through(form: &RelocateForm) -> bool {
    form.machine != MachineId::of(form.agent)
}

#[cfg(test)]
mod tests {
    use std::collections::VecDeque;
    use std::time::SystemTime;

    use cockpit_app::sample::{self, relocation};
    use cockpit_app::state::move_progress::StepState;
    use cockpit_app::state::{Outgoing, apply_response, follow_up};
    use cockpit_protocol::Request;

    use super::*;
    use crate::agents_view::{self, GroupItem};
    use crate::composer_view::{self, ExitedBar};
    use crate::{demo, demo_move};

    /// The demo, with the page of a move open over an idle agent's.
    fn on_the_page(action: RelocateAction) -> (AppState, PhoneState, Drafts, AgentId) {
        let (mut state, mut phone) = demo::agents();
        let mut drafts = Drafts::default();
        let agent = demo::idle_agent();
        phone.open_agent(&mut state, agent);
        phone.open_relocate(&mut state, &mut drafts, agent, action);
        assert_eq!(
            phone.screens,
            [Screen::Agent(agent), Screen::Relocate(agent)]
        );
        (state, phone, drafts, agent)
    }

    /// Has the demo's daemons answer `sent` and what follows, until nothing is left to send or
    /// `stops` says so. The phone follows after each answer, as it does once it draws.
    fn play(
        state: &mut AppState,
        phone: &mut PhoneState,
        drafts: &mut Drafts,
        sent: Vec<Outgoing>,
        stops: impl Fn(&Request) -> bool,
    ) {
        let mut samples = demo::samples(state);
        let mut queue = VecDeque::from(sent);
        while let Some(mut outgoing) = queue.pop_front() {
            if stops(&outgoing.request) {
                return;
            }
            let machine = outgoing.machine();
            let request = &outgoing.request;
            let answer = sample::answer(&samples, request)
                .or_else(|| demo_move::answer(&mut samples, state, machine, request));
            let Some(answer) = answer else {
                continue;
            };
            let method = outgoing.request.method();
            apply_response(state, drafts, method, outgoing.purpose, answer, machine);
            queue.extend(follow_up(state, Vec::new()));
            if phone.has_moved(state) {
                phone.follow_moved(state);
            }
        }
    }

    fn never(_: &Request) -> bool {
        false
    }

    fn other_machine(state: &AppState, agent: AgentId) -> MachineId {
        let options = relocate::machines(state, agent);
        let other = options
            .iter()
            .find(|option| option.blocked.is_none() && option.machine != MachineId::of(agent));
        other.unwrap().machine
    }

    #[test]
    fn a_move_to_another_folder_ends_on_the_agents_chat() {
        let (mut state, mut phone, mut drafts, agent) = on_the_page(RelocateAction::Move);
        phone.open(Screen::RelocateFolder(agent));
        let folder = "/home/dev/src/tide-charts";
        phone.take_relocate_folder(&mut state, &mut drafts, agent, folder.to_owned());
        let sent = relocate::submit(&mut state, &drafts, agent);

        play(&mut state, &mut phone, &mut drafts, sent, never);

        assert_eq!(phone.screens, [Screen::Agent(agent)]);
        assert_eq!(state.agents[&agent].summary.folder, PathBuf::from(folder));
        assert!(!phone.has_moved(&state));
    }

    /// The agent there takes the place of the one here, whether the page shows or the user reads the
    /// chat meanwhile.
    #[test]
    fn a_move_to_another_machine_opens_the_agent_there() {
        for hidden in [false, true] {
            let (mut state, mut phone, mut drafts, agent) = on_the_page(RelocateAction::Move);
            let other = other_machine(&state, agent);
            relocate::pick_machine(&mut state, &mut drafts, other, agent);
            let sent = relocate::submit(&mut state, &drafts, agent);
            if hidden {
                phone.leave_relocate(&mut state, agent);
            }

            play(&mut state, &mut phone, &mut drafts, sent, never);

            let there = state.ui.selected.unwrap();
            assert_eq!(MachineId::of(there), other);
            assert_eq!(phone.screens, [Screen::Agent(there)]);
            assert!(!phone.has_started(&state) && !phone.has_moved(&state));
            assert!(!state.agents.contains_key(&agent));
        }
    }

    #[test]
    fn a_fork_opens_from_its_page_and_only_joins_the_list_once_hidden() {
        for hidden in [false, true] {
            let (mut state, mut phone, mut drafts, agent) = on_the_page(RelocateAction::Fork);
            let sent = relocate::submit(&mut state, &drafts, agent);
            if hidden {
                phone.leave_relocate(&mut state, agent);
            }
            let before = state.agents.len();

            play(&mut state, &mut phone, &mut drafts, sent, never);

            let opens_fork = state.ui.selected != Some(agent);
            assert_eq!(opens_fork, !hidden);
            assert_eq!(phone.screens, [Screen::Agent(state.ui.selected.unwrap())]);
            assert_eq!(state.agents.len(), before + 1);
        }
    }

    /// The new agent form's rule puts the selection back on the open page. It must not undo the
    /// selection of the agent that a conversation went on in.
    #[test]
    fn the_agent_a_conversation_went_on_in_is_not_taken_for_a_new_one() {
        let (mut state, mut phone, mut drafts, agent) = on_the_page(RelocateAction::Fork);
        let sent = relocate::submit(&mut state, &drafts, agent);
        let mut unfollowed = phone.clone();
        unfollowed.screens.truncate(1);
        play(&mut state, &mut phone, &mut drafts, sent, never);

        assert!(unfollowed.has_moved(&state));
        assert!(!unfollowed.has_started(&state));
    }

    #[test]
    fn leaving_the_page_under_way_hides_it_and_its_bar_opens_it_again() {
        let (mut state, mut phone, mut drafts, agent) = on_the_page(RelocateAction::Move);
        let other = other_machine(&state, agent);
        relocate::pick_machine(&mut state, &mut drafts, other, agent);
        let sent = relocate::submit(&mut state, &drafts, agent);
        play(&mut state, &mut phone, &mut drafts, sent, |request| {
            matches!(request, Request::SessionsImportWrite(_))
        });
        let shown = move_progress::out_of_sight(&state, agent);

        phone.leave_relocate(&mut state, agent);
        let hidden = move_progress::out_of_sight(&state, agent).unwrap();
        let left = phone.screens.clone();
        phone.reopen_relocate(&mut state, &mut drafts, agent);

        assert_eq!(shown, None);
        assert!(hidden.can_give_up());
        assert_eq!(left, [Screen::Agent(agent)]);
        assert_eq!(
            phone.screens,
            [Screen::Agent(agent), Screen::Relocate(agent)]
        );
        let form = state.ui.pages.relocate(agent).unwrap();
        assert!(goes_through(form));
        let trip = Trip::of(&state, &hidden).unwrap();
        assert_eq!(trip.from, "atlas");
        assert_eq!(trip.to.as_deref(), Some("kestrel"));
    }

    #[test]
    fn a_failure_is_seen_once_its_page_closes() {
        let (mut state, mut phone, mut drafts, agent) = on_the_page(RelocateAction::Move);
        let read_only = "/mnt/readonly/tides".to_owned();
        phone.open(Screen::RelocateFolder(agent));
        phone.take_relocate_folder(&mut state, &mut drafts, agent, read_only);
        let sent = relocate::submit(&mut state, &drafts, agent);
        let [outgoing] = sent.as_slice() else {
            panic!("one request: {sent:?}");
        };
        for report in demo_move::reports(&state, &outgoing.request) {
            move_progress::arrived(&mut state, report.progress);
        }

        play(&mut state, &mut phone, &mut drafts, sent, never);
        let form = state.ui.pages.relocate(agent).unwrap();
        let run = move_progress::of_form(&state, form.id).unwrap();
        let mode = Mode::of(form, Some(&run));
        let failed = run.lines(&state).into_iter();
        let failed = failed
            .filter(|line| line.state == StepState::Failed)
            .count();
        phone.leave_relocate(&mut state, agent);

        assert_eq!(mode, Mode::Failed { unsure: false });
        assert_eq!(failed, 1);
        assert_eq!(phone.screens, [Screen::Agent(agent)]);
        assert_eq!(move_progress::out_of_sight(&state, agent), None);
        assert!(state.failed_moves.is_empty());
    }

    #[test]
    fn a_form_not_sent_closes_with_its_screen() {
        let (mut state, mut phone, _, agent) = on_the_page(RelocateAction::Move);

        phone.leave_relocate(&mut state, agent);

        assert!(state.ui.pages.relocate(agent).is_none());
        assert_eq!(phone.screens, [Screen::Agent(agent)]);
    }

    #[test]
    fn leaving_the_folders_screen_takes_the_folder_typed() {
        let (mut state, mut phone, mut drafts, agent) = on_the_page(RelocateAction::Move);
        phone.open(Screen::RelocateFolder(agent));
        let typed = "/home/dev/tides/../ledger/".to_owned();
        folder_field::type_folder(&state, &mut drafts, FieldOwner::Relocate(agent), typed);

        phone.leave_relocate_folder(&mut state, &mut drafts, agent);

        let form = state.ui.pages.relocate(agent).unwrap();
        assert_eq!(form.folder, "/home/dev/ledger");
        assert_eq!(phone.screens.last(), Some(&Screen::Relocate(agent)));
        assert_eq!(relocate::submit_blocked(&state, form, &form.folder), None);
    }

    /// An exited agent whose folder is gone: the Resume is refused, and the agent moves.
    #[test]
    fn a_refused_resume_moves_the_agent_to_another_folder() {
        let (mut state, mut phone) = demo::scene(demo::Scene::FolderGone);
        let mut drafts = Drafts::default();
        let agent = demo::gone_agent();
        let bar = composer_view::exited_bar(&state, agent, SystemTime::now());

        phone.move_elsewhere(&mut state, &mut drafts, agent);

        assert!(matches!(
            bar,
            Some(ExitedBar::Refused {
                folder_gone: true,
                ..
            })
        ));
        assert_eq!(
            phone.screens,
            [
                Screen::Agent(agent),
                Screen::Relocate(agent),
                Screen::RelocateFolder(agent)
            ]
        );
    }

    /// The files list what git calls uncommitted, which must not stay as the menu last read it.
    #[test]
    fn git_is_asked_about_while_the_files_show() {
        let (mut state, mut phone, _, agent) = on_the_page(RelocateAction::Move);
        phone.leave_relocate(&mut state, agent);
        phone.open_uncommitted(&mut state, agent);
        let folder = phone.shown_git();
        phone.open_file(&mut state, agent, "README.md".into(), None);
        let file = phone.shown_git();
        phone.back();
        phone.back();

        let checkouts = GitShown::Checkouts(agent);
        assert_eq!((folder, file), (checkouts, checkouts));
        assert_eq!(phone.shown_git(), GitShown::None);
        assert_eq!(phone.screens, [Screen::Agent(agent)]);
    }

    #[test]
    fn git_is_asked_about_while_the_folders_menu_or_the_page_shows() {
        let (mut state, mut phone, _, agent) = on_the_page(RelocateAction::Move);
        let page = phone.shown_git();
        phone.leave_relocate(&mut state, agent);
        let chat = phone.shown_git();
        phone.picker = Some(Picker::WorkingFolder(agent));

        let checkouts = GitShown::Checkouts(agent);
        assert_eq!((page, chat), (checkouts, GitShown::None));
        assert_eq!(phone.shown_git(), checkouts);
    }

    /// What the agent's row in the list says of its move.
    fn row_words(state: &AppState, phone: &PhoneState, agent: AgentId) -> Option<String> {
        let groups = agents_view::view(state, phone).groups;
        let mut items = groups.into_iter().flat_map(|group| group.items);
        items.find_map(|item| match item {
            GroupItem::Row(row) if row.id == agent => row.moving,
            _ => None,
        })
    }

    #[test]
    fn the_agents_row_says_how_far_a_hidden_move_is() {
        let (mut state, mut phone, mut drafts, agent) = on_the_page(RelocateAction::Move);
        let folder = "/srv/tides-next".to_owned();
        folder_field::pick(&mut state, &mut drafts, FieldOwner::Relocate(agent), folder);
        relocate::folder_changed(&mut state, &drafts, agent);
        let sent = relocate::submit(&mut state, &drafts, agent);
        let [outgoing] = sent.as_slice() else {
            panic!("one request: {sent:?}");
        };
        let Request::AgentChangeFolder(params) = &outgoing.request else {
            panic!("a move: {outgoing:?}");
        };
        let first = relocation::play_move(&state, params).reports.remove(0);
        move_progress::arrived(&mut state, first.progress);

        let on_page = row_words(&state, &phone, agent);
        phone.leave_relocate(&mut state, agent);
        let hidden = row_words(&state, &phone, agent);

        assert_eq!(on_page, None);
        assert_eq!(hidden.as_deref(), Some("Moving \u{b7} 1 of 4"));
        play(&mut state, &mut phone, &mut drafts, sent, never);
        assert_eq!(row_words(&state, &phone, agent), None);
    }

    #[test]
    fn a_change_of_profile_alone_names_both_profiles() {
        let (mut state, mut phone, mut drafts, agent) = on_the_page(RelocateAction::Move);
        let choices = relocate::profile_choices(&state, state.ui.pages.relocate(agent).unwrap());
        let free = choices
            .iter()
            .find(|choice| !choice.own && choice.blocked.is_none());
        let picked = free.unwrap().label.clone();
        relocate::pick_profile(&mut state, picked.id, agent);
        let sent = relocate::submit(&mut state, &drafts, agent);
        let [outgoing] = sent.as_slice() else {
            panic!("one request: {sent:?}");
        };
        let Request::AgentChangeFolder(params) = &outgoing.request else {
            panic!("a move: {outgoing:?}");
        };
        let first = relocation::play_move(&state, params).reports.remove(0);
        move_progress::arrived(&mut state, first.progress);
        let form = state.ui.pages.relocate(agent).unwrap().id;

        let run = move_progress::of_form(&state, form).unwrap();
        let trip = Trip::of(&state, &run).unwrap();

        assert_eq!(trip.from, "Personal");
        assert_eq!(trip.to, Some(picked.name));
        play(&mut state, &mut phone, &mut drafts, sent, never);
        assert_eq!(phone.screens, [Screen::Agent(agent)]);
    }
}
