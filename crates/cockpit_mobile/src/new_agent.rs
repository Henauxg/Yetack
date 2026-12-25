//! The new agent form among the phone's screens. The form itself is the shared state's, as on the
//! desktop: here is when its screens open and close.

use cockpit_app::machine::MachineId;
use cockpit_app::state::folder_field::{self, FieldOwner};
use cockpit_app::state::pages::{self, PageKey};
use cockpit_app::state::{
    AppState, Drafts, FormMenu, MachineState, NewAgentForm, actions, model_menu,
};
use cockpit_protocol::AgentId;

use crate::phone_state::{PhoneState, Picker, Screen};

/// A screen of a form that the shared state holds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FormScreen {
    Form,
    Folder,
    /// The page that forks or moves this agent's conversation.
    Relocate(AgentId),
    RelocateFolder(AgentId),
}

impl PhoneState {
    /// The form's screen that `back` leaves: the shared state changes too.
    pub fn leaves_form(&self) -> Option<FormScreen> {
        if self.is_covered() {
            return None;
        }
        match self.screens.last()? {
            Screen::NewAgent => Some(FormScreen::Form),
            Screen::NewAgentFolder => Some(FormScreen::Folder),
            Screen::Relocate(agent) => Some(FormScreen::Relocate(*agent)),
            Screen::RelocateFolder(agent) => Some(FormScreen::RelocateFolder(*agent)),
            _ => None,
        }
    }

    /// Opens the form, as it was left when it was kept. A new one opens on a machine that answers,
    /// if any does, and one kept on a machine removed since moves to another.
    pub fn open_new_agent(&mut self, state: &mut AppState, drafts: &mut Drafts) {
        let kept = state.ui.pages.new_agent().is_some();
        actions::open_new_agent(state, drafts);
        let Some(machine) = state.ui.pages.new_agent().map(|form| form.machine) else {
            return;
        };
        let other = if state.machines.get(machine).is_none() {
            first_that_answers(state).or_else(|| state.machines.first())
        } else if kept || answers(state, machine) {
            None
        } else {
            first_that_answers(state)
        };
        if let Some(other) = other {
            actions::pick_new_agent_machine(state, drafts, other);
        }
        self.open(Screen::NewAgent);
    }

    /// Goes back from the form. One that starts an agent, or that holds a message, an image or a
    /// name, is kept for the next time: the back gesture is easy to make by accident.
    pub fn leave_new_agent(&mut self, state: &mut AppState, drafts: &Drafts) {
        let form = state.ui.pages.new_agent();
        if !form.is_some_and(|form| form.starting || holds_message(drafts)) {
            pages::close(state, PageKey::NewAgent);
        }
        self.back();
    }

    /// Goes back from the form, and drops what it holds.
    pub fn cancel_new_agent(&mut self, state: &mut AppState) {
        pages::close(state, PageKey::NewAgent);
        self.back();
    }

    /// Goes back from the folder's screen to the form, with the folder typed.
    pub fn leave_new_agent_folder(&mut self, state: &mut AppState, drafts: &mut Drafts) {
        folder_field::show_resolved(state, drafts, FieldOwner::NewAgent);
        let folder = drafts.folder(FieldOwner::NewAgent).to_owned();
        self.take_new_agent_folder(state, drafts, folder);
    }

    /// Puts `folder` in the form, whose error was about the last one, and goes back to it.
    pub fn take_new_agent_folder(
        &mut self,
        state: &mut AppState,
        drafts: &mut Drafts,
        folder: String,
    ) {
        folder_field::pick(state, drafts, FieldOwner::NewAgent, folder);
        actions::with_new_agent_form(state, |form| form.error = None);
        self.back();
    }

    pub fn open_form_menu(&mut self, state: &mut AppState, drafts: &Drafts, menu: FormMenu) {
        let Some(machine) = state.ui.pages.new_agent().map(|form| form.machine) else {
            return;
        };
        if menu == FormMenu::Model {
            model_menu::opened(state, machine);
        }
        // Back closes the sheet alone, so the form may still have this menu open.
        actions::with_new_agent_form(state, |form| form.menu = None);
        actions::toggle_new_agent_menu(state, drafts, menu);
        self.picker = Some(Picker::NewAgent(menu));
    }

    pub fn close_form_menu(&mut self, state: &mut AppState) {
        actions::with_new_agent_form(state, |form| form.menu = None);
        self.picker = None;
    }

    /// Whether an agent of the form started, which the shared state then selects and whose form it
    /// closes: the screens do not show that yet.
    pub fn has_started(&self, state: &AppState) -> bool {
        self.form_ended(state) || self.selects_another(state)
    }

    fn form_ended(&self, state: &AppState) -> bool {
        self.screens.contains(&Screen::NewAgent) && state.ui.pages.new_agent().is_none()
    }

    /// The agent selected is not the one whose page is open, nor the one its conversation went on
    /// in.
    fn selects_another(&self, state: &AppState) -> bool {
        let selected = state.ui.selected;
        selected.is_some() && selected != self.shown_agent() && self.went_on(state).is_none()
    }

    pub(crate) fn shown_agent(&self) -> Option<AgentId> {
        self.screens.iter().find_map(|screen| match screen {
            Screen::Agent(agent) => Some(*agent),
            _ => None,
        })
    }

    /// Opens the page of the agent that started, in the form's place. Once the user left the form,
    /// the agent only joins the list.
    pub fn follow_started(&mut self, state: &mut AppState) {
        if self.form_ended(state) {
            self.screens
                .retain(|screen| !matches!(screen, Screen::NewAgent | Screen::NewAgentFolder));
            self.picker
                .take_if(|picker| matches!(picker, Picker::NewAgent(_)));
            if let Some(agent) = state.ui.selected {
                self.open_agent(state, agent);
            }
        } else if self.selects_another(state) {
            match self.shown_agent() {
                Some(agent) => actions::select_agent(state, agent),
                None => actions::select_none(state),
            }
        }
    }
}

/// Whether the form holds something that closing it would lose.
fn holds_message(drafts: &Drafts) -> bool {
    holds_text(drafts) || !drafts.new_agent.prompt.images.is_empty()
}

/// Whether the form holds a message's text or a name, which the app keeps on disk.
pub fn holds_text(drafts: &Drafts) -> bool {
    let draft = &drafts.new_agent;
    !draft.prompt.text.trim().is_empty() || !draft.name.trim().is_empty()
}

fn answers(state: &AppState, machine: MachineId) -> bool {
    let known = state.machines.get(machine);
    known.is_some_and(MachineState::is_connected)
}

fn first_that_answers(state: &AppState) -> Option<MachineId> {
    let mut machines = state.machines.all();
    machines
        .find(|(_, known)| known.is_connected())
        .map(|(machine, _)| machine)
}

/// Whether the form names a folder, and no agent of it starts yet.
pub fn can_start(form: &NewAgentForm, folder: &str) -> bool {
    !form.starting && !folder.trim().is_empty()
}

#[cfg(test)]
mod tests {
    use cockpit_app::state::prompt_box::{self, PromptField};
    use cockpit_app::state::{self, ConnectionState, NewAgentTab, Outgoing, machines};
    use cockpit_protocol::{Base64, Image, ImageMediaType, Method, Request, ResponseBody};

    use super::*;
    use crate::{demo, saved_form};

    /// The demo, with the form open over its list.
    fn on_the_form() -> (AppState, PhoneState, Drafts) {
        let (mut state, mut phone) = demo::agents();
        let mut drafts = Drafts::default();
        phone.open_new_agent(&mut state, &mut drafts);
        (state, phone, drafts)
    }

    fn started(state: &mut AppState, drafts: &mut Drafts, sent: Vec<Outgoing>, agent: AgentId) {
        for outgoing in sent {
            let machine = MachineId::of(agent);
            state::apply_response(
                state,
                drafts,
                Method::AgentStart,
                outgoing.purpose,
                Ok(ResponseBody::AgentStarted { agent }),
                machine,
            );
        }
    }

    #[test]
    fn the_form_opens_on_a_machine_that_answers() {
        let (mut state, mut phone) = demo::agents();
        let mut drafts = Drafts::default();
        // The agent the form copies is the last one started, wherever that is.
        let copied = state.copied_agent().map(|agent| MachineId::of(agent.id));
        let first = state.machines.first();
        for machine in [copied, first].into_iter().flatten() {
            state.machines.get_mut(machine).unwrap().connection =
                ConnectionState::Connecting { attempt: 1 };
        }
        let other = first_that_answers(&state);

        phone.open_new_agent(&mut state, &mut drafts);

        assert!(other.is_some(), "the demo has two servers that answer");
        assert_eq!(state.ui.pages.new_agent().map(|form| form.machine), other);
        assert_eq!(phone.screens, [Screen::NewAgent]);
    }

    /// The user leaves the form with a message, then removes the server it was on.
    #[test]
    fn a_form_kept_on_a_server_since_removed_opens_on_another_one() {
        let (mut state, mut phone, mut drafts) = on_the_form();
        drafts.new_agent.prompt.text = "Fix the tides".to_owned();
        phone.leave_new_agent(&mut state, &drafts);
        let removed = state.ui.pages.new_agent().unwrap().machine;
        machines::forget(&mut state, &mut drafts, removed);

        phone.open_new_agent(&mut state, &mut drafts);

        let machine = state.ui.pages.new_agent().unwrap().machine;
        assert_ne!(machine, removed);
        assert!(state.machines.get(machine).is_some());
        assert_eq!(drafts.new_agent.prompt.text, "Fix the tides");
    }

    #[test]
    fn without_a_server_no_form_opens() {
        let mut state = AppState::new();
        let mut phone = PhoneState::default();

        phone.open_new_agent(&mut state, &mut Drafts::default());

        assert_eq!(phone.screens, []);
    }

    #[test]
    fn back_keeps_a_form_that_holds_a_message_and_cancel_drops_it() {
        let (mut state, mut phone, mut drafts) = on_the_form();
        phone.leave_new_agent(&mut state, &drafts);
        let empty = state.ui.pages.new_agent().is_some();
        phone.open_new_agent(&mut state, &mut drafts);
        actions::with_new_agent_form(&mut state, |form| form.tab = NewAgentTab::Resume);
        drafts.new_agent.prompt.text = "Fix the tides".to_owned();

        phone.leave_new_agent(&mut state, &drafts);
        let left = phone.screens.clone();
        phone.open_new_agent(&mut state, &mut drafts);
        let kept = (
            state.ui.pages.new_agent().map(|form| form.tab),
            drafts.new_agent.prompt.text.clone(),
        );
        phone.cancel_new_agent(&mut state);
        phone.open_new_agent(&mut state, &mut drafts);

        assert!(!empty, "a form that holds nothing closes");
        assert_eq!(left, []);
        assert_eq!(
            kept,
            (Some(NewAgentTab::Resume), "Fix the tides".to_owned())
        );
        assert_eq!(drafts.new_agent.prompt.text, "");
    }

    /// The app keeps no image on disk, so the form's stay in memory alone.
    #[test]
    fn back_keeps_a_form_that_holds_an_image_alone() {
        let (mut state, mut phone, mut drafts) = on_the_form();
        let image = Image {
            media_type: ImageMediaType::Png,
            data: Base64::encode(b"shot"),
        };
        let field = PromptField::NewAgent;
        prompt_box::add_image(&mut state, &mut drafts, field, image.clone()).unwrap();

        phone.leave_new_agent(&mut state, &drafts);
        let on_disk = saved_form::collect(&state, &drafts, &phone.servers);
        phone.open_new_agent(&mut state, &mut drafts);
        let sent = actions::start_agent(&mut state, &drafts);

        assert_eq!(on_disk, None);
        assert_eq!(drafts.new_agent.prompt.images.first(), Some(&image));
        let [outgoing] = sent.as_slice() else {
            panic!("one start: {sent:?}");
        };
        let Request::AgentStart(params) = &outgoing.request else {
            panic!("a start: {outgoing:?}");
        };
        assert_eq!(params.prompt.as_ref().unwrap().images, [image]);
    }

    #[test]
    fn the_agent_that_starts_takes_the_forms_place() {
        let (mut state, mut phone, mut drafts) = on_the_form();
        let agent = demo::first_agent();
        let sent = actions::start_agent(&mut state, &drafts);
        let before = phone.has_started(&state);

        started(&mut state, &mut drafts, sent, agent);
        let after = phone.has_started(&state);
        phone.follow_started(&mut state);

        assert_eq!((before, after), (false, true));
        assert_eq!(phone.screens, [Screen::Agent(agent)]);
        assert_eq!(state.ui.selected, Some(agent));
        assert!(!phone.has_started(&state));
    }

    /// The user left the form while the agent started, and reads another one meanwhile, or none.
    #[test]
    fn an_agent_that_starts_after_the_user_left_opens_nothing() {
        let (mut state, mut phone, mut drafts) = on_the_form();
        let agent = demo::first_agent();
        let sent = actions::start_agent(&mut state, &drafts);
        phone.leave_new_agent(&mut state, &drafts);
        let kept = state.ui.pages.new_agent().is_some();
        let mut reading = (state.clone(), phone.clone(), drafts.clone());
        let read = *state.agents.keys().find(|&&other| other != agent).unwrap();
        reading.1.open_agent(&mut reading.0, read);

        started(&mut state, &mut drafts, sent.clone(), agent);
        phone.follow_started(&mut state);
        started(&mut reading.0, &mut reading.2, sent, agent);
        reading.1.follow_started(&mut reading.0);

        assert!(
            kept,
            "the form shows that it starts, if the user comes back"
        );
        assert_eq!(
            (phone.screens.as_slice(), state.ui.selected),
            (&[][..], None)
        );
        assert_eq!(reading.1.screens, [Screen::Agent(read)]);
        assert_eq!(reading.0.ui.selected, Some(read));
        assert!(!reading.1.has_started(&reading.0));
    }

    #[test]
    fn leaving_the_folders_screen_takes_the_folder_typed() {
        let (mut state, mut phone, mut drafts) = on_the_form();
        phone.open(Screen::NewAgentFolder);
        let typed = "/home/dev/tides/../ledger/".to_owned();
        folder_field::type_folder(&state, &mut drafts, FieldOwner::NewAgent, typed);
        folder_field::follow(&mut state, &drafts, FieldOwner::NewAgent);

        phone.leave_new_agent_folder(&mut state, &mut drafts);

        assert_eq!(drafts.folder(FieldOwner::NewAgent), "/home/dev/ledger");
        assert_eq!(phone.screens, [Screen::NewAgent]);
        let form = state.ui.pages.new_agent().unwrap();
        assert_eq!(form.folders, None, "the next one starts on the recent ones");
        assert_eq!(form.defaults_folder.to_string_lossy(), "/home/dev/ledger");
    }

    #[test]
    fn another_folder_takes_the_error_about_the_last_one_away() {
        let (mut state, mut phone, mut drafts) = on_the_form();
        drafts.folder_mut(FieldOwner::NewAgent).text = "ledger".to_owned();
        actions::start_agent(&mut state, &drafts);
        let error = |state: &AppState| {
            let form = state.ui.pages.new_agent();
            form.and_then(|form| form.error.clone())
        };
        let refused = error(&state);
        phone.open(Screen::NewAgentFolder);

        phone.take_new_agent_folder(&mut state, &mut drafts, "/home/dev/ledger".to_owned());

        assert_eq!(refused.as_deref(), Some(folder_field::WHOLE_PATH));
        assert_eq!(error(&state), None);
    }

    #[test]
    fn a_menu_closed_by_back_opens_again() {
        let (mut state, mut phone, drafts) = on_the_form();

        phone.open_form_menu(&mut state, &drafts, FormMenu::Model);
        phone.back();
        phone.open_form_menu(&mut state, &drafts, FormMenu::Model);

        assert_eq!(phone.picker, Some(Picker::NewAgent(FormMenu::Model)));
        let form = state.ui.pages.new_agent().unwrap();
        assert_eq!(form.menu, Some(FormMenu::Model), "it asks for its defaults");
    }
}
