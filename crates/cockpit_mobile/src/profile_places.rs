//! The profiles and the model servers among the phone's screens. The shared state's Profiles page
//! says what shows, as on the desktop: here is which screens it opens, and what back leaves.

use cockpit_app::machine::MachineId;
use cockpit_app::state::pages::{self, PageKey};
use cockpit_app::state::profiles::{self, ProfilesPage};
use cockpit_app::state::{AppState, Drafts, Outgoing, model_servers, profile_copy};
use cockpit_protocol::{ModelServerId, ProfileId};

use crate::phone_state::{PhoneState, Picker, Screen};

impl Screen {
    fn is_of_profiles(self) -> bool {
        matches!(
            self,
            Self::Profiles
                | Self::Profile(..)
                | Self::AddProfile
                | Self::ProfileOrder
                | Self::CopyProfiles
                | Self::ModelServer(..)
                | Self::AddModelServer
        )
    }
}

/// The screens of the shared page, from bottom to top.
fn screens_of(page: Option<&ProfilesPage>) -> Vec<Screen> {
    match page {
        None => Vec::new(),
        Some(ProfilesPage::List(view)) => {
            let machine = view.machine;
            let profile = view
                .expanded
                .map(|profile| Screen::Profile(machine, profile));
            let server = view
                .server
                .map(|server| Screen::ModelServer(machine, server));
            let mut screens = vec![Screen::Profiles];
            screens.extend(profile.or(server));
            screens
        }
        Some(ProfilesPage::Add(form)) => vec![
            Screen::Profiles,
            match form.added {
                Some(profile) => Screen::Profile(form.machine, profile),
                None => Screen::AddProfile,
            },
        ],
        Some(ProfilesPage::Server(form)) => {
            let mut screens = screens_of(Some(&form.back));
            screens.push(Screen::AddModelServer);
            screens
        }
        Some(ProfilesPage::Copy(_)) => vec![Screen::Profiles, Screen::CopyProfiles],
    }
}

/// Whether the list of servers that a profile picks from is open.
fn picks_server(state: &AppState) -> bool {
    match state.ui.pages.profiles() {
        Some(ProfilesPage::List(view)) => view.expanded.is_some() && view.server_menu,
        Some(ProfilesPage::Add(form)) => form.server_menu,
        Some(ProfilesPage::Server(_) | ProfilesPage::Copy(_)) | None => false,
    }
}

impl PhoneState {
    /// Opens the list of `machine`'s profiles and model servers.
    pub fn open_profiles(&mut self, state: &mut AppState, machine: MachineId) {
        profiles::open_profiles_of(state, machine);
        self.cover_with_profiles(state);
    }

    /// Opens the page of a model server, over the list.
    pub fn open_model_server(
        &mut self,
        state: &mut AppState,
        machine: MachineId,
        server: ModelServerId,
    ) {
        model_servers::open_card(state, machine, server);
        self.cover_with_profiles(state);
    }

    fn cover_with_profiles(&mut self, state: &mut AppState) {
        self.reopening = None;
        self.picker = None;
        self.viewed_image = None;
        self.follow_profiles(state);
    }

    pub fn open_profile(&mut self, state: &mut AppState, profile: ProfileId) {
        // The second tap of a double tap would close the page.
        let expanded = match state.ui.pages.profiles() {
            Some(ProfilesPage::List(view)) => view.expanded,
            _ => None,
        };
        if expanded != Some(profile) {
            profiles::toggle_profile(state, profile);
        }
        self.follow_profiles(state);
    }

    pub fn open_listed_server(&mut self, state: &mut AppState, server: ModelServerId) {
        let open = match state.ui.pages.profiles() {
            Some(ProfilesPage::List(view)) => view.server,
            _ => None,
        };
        if open != Some(server) {
            model_servers::toggle_card(state, server);
        }
        self.follow_profiles(state);
    }

    pub fn pick_profiles_machine(&mut self, state: &mut AppState, machine: MachineId) {
        self.picker = None;
        profiles::pick_profiles_machine(state, machine);
    }

    pub fn open_add_profile(&mut self, state: &mut AppState, drafts: &mut Drafts) {
        profiles::open_add_profile(state, drafts);
        self.follow_profiles(state);
    }

    pub fn open_copy_profiles(&mut self, state: &mut AppState) {
        self.picker = None;
        profile_copy::open(state);
        self.follow_profiles(state);
    }

    pub fn pick_copy_target(&mut self, state: &mut AppState, machine: MachineId) {
        self.picker = None;
        profile_copy::pick_target(state, machine);
    }

    /// Copies the ticked profiles, and shows those of the machine they go to.
    pub fn copy_profiles(&mut self, state: &mut AppState) -> Vec<Outgoing> {
        let sent = profile_copy::copy(state);
        self.follow_profiles(state);
        sent
    }

    /// Opens "Add a model server". A profile whose page or form shows picks it once it is added.
    pub fn open_add_model_server(&mut self, state: &mut AppState, drafts: &mut Drafts) {
        let picks = match state.ui.pages.profiles() {
            Some(ProfilesPage::List(view)) => view.expanded,
            // The second tap of a double tap.
            Some(ProfilesPage::Server(_)) => return,
            _ => None,
        };
        model_servers::open_add(state, drafts, picks);
        self.follow_profiles(state);
    }

    /// Picks the server for the profile whose page or form shows.
    pub fn pick_model_server(
        &mut self,
        state: &mut AppState,
        server: ModelServerId,
    ) -> Vec<Outgoing> {
        let shown = match state.ui.pages.profiles() {
            Some(ProfilesPage::List(view)) => view.expanded.map(|profile| (view.machine, profile)),
            _ => None,
        };
        let sent = match shown {
            Some((machine, profile)) => model_servers::pick(state, machine, profile, Some(server)),
            None => {
                profiles::with_add_form(state, |form| form.pick_server(Some(server)));
                Vec::new()
            }
        };
        self.follow_profiles(state);
        sent
    }

    /// Removes the profile, and leaves its page.
    pub fn remove_profile(
        &mut self,
        state: &mut AppState,
        machine: MachineId,
        profile: ProfileId,
    ) -> Vec<Outgoing> {
        self.picker = None;
        let sent = profiles::remove_profile(state, machine, profile);
        self.follow_profiles(state);
        sent
    }

    /// Removes the model server, and leaves its page.
    pub fn remove_model_server(
        &mut self,
        state: &mut AppState,
        machine: MachineId,
        server: ModelServerId,
    ) -> Vec<Outgoing> {
        self.picker = None;
        let sent = model_servers::remove(state, machine, server);
        self.follow_profiles(state);
        sent
    }

    /// Whether `back` leaves a screen of the profiles, or the list of servers over one: the shared
    /// state changes too.
    pub fn leaves_profiles(&self) -> bool {
        if self.viewed_image.is_some() {
            return false;
        }
        match self.picker {
            Some(picker) => picker == Picker::ModelServer,
            None => self
                .screens
                .last()
                .is_some_and(|screen| screen.is_of_profiles()),
        }
    }

    pub fn leave_profiles(&mut self, state: &mut AppState) {
        if self.picker == Some(Picker::ModelServer) {
            model_servers::close_menu(state);
        } else {
            match self.screens.last() {
                Some(Screen::Profiles) => pages::close(state, PageKey::Profiles),
                Some(Screen::Profile(..) | Screen::ModelServer(..)) => profiles::close_cards(state),
                Some(Screen::AddProfile) => profiles::close_add_profile(state),
                Some(Screen::AddModelServer) => model_servers::close_add(state),
                Some(Screen::CopyProfiles) => profile_copy::back(state),
                Some(Screen::ProfileOrder) => {
                    self.screens.pop();
                }
                _ => {}
            }
        }
        self.follow_profiles(state);
    }

    /// Whether the shared page shows something else than the screens, as once the daemon added a
    /// profile or a server.
    pub fn profiles_moved(&self, state: &AppState) -> bool {
        let screens = self.screens.iter().copied();
        // The shared page knows nothing of the order's.
        let shown: Vec<Screen> = screens
            .filter(|screen| screen.is_of_profiles() && *screen != Screen::ProfileOrder)
            .collect();
        shown != screens_of(state.ui.pages.profiles())
            || (self.picker == Some(Picker::ModelServer)) != picks_server(state)
    }

    /// Shows what the shared page shows.
    pub fn follow_profiles(&mut self, state: &mut AppState) {
        if matches!(state.ui.pages.profiles(), Some(ProfilesPage::Add(form)) if form.added.is_some())
        {
            // The new profile's page signs in to it.
            profiles::close_add_profile(state);
        }
        let orders = self.screens.contains(&Screen::ProfileOrder);
        self.screens.retain(|screen| !screen.is_of_profiles());
        self.screens.extend(screens_of(state.ui.pages.profiles()));
        if orders && self.screens.last() == Some(&Screen::Profiles) {
            self.screens.push(Screen::ProfileOrder);
        }
        if picks_server(state) {
            self.picker = Some(Picker::ModelServer);
        } else {
            self.picker.take_if(|picker| *picker == Picker::ModelServer);
        }
    }
}

#[cfg(test)]
mod tests {
    use cockpit_app::sample;
    use cockpit_app::state::apply_response;
    use cockpit_app::state::model_servers::ServerSwitch;
    use cockpit_protocol::Request;

    use super::*;
    use crate::demo_profiles::{self, ACP_PROFILE, CONSOLE_PROFILE};

    /// The machine of the demo's second server, which answers.
    const ATLAS: MachineId = MachineId::new(2);

    fn console() -> ProfileId {
        ProfileId::new(CONSOLE_PROFILE)
    }

    fn large() -> ModelServerId {
        ModelServerId::new(sample::model_servers::CODER_LARGE)
    }

    /// The list of atlas's profiles, over the machines.
    fn listed() -> (AppState, PhoneState, Drafts) {
        let (mut state, mut phone) = crate::demo::agents();
        phone.open(Screen::Machines);
        phone.open_profiles(&mut state, ATLAS);
        (state, phone, Drafts::default())
    }

    /// Answers `sent`, and what the answers make the app send, as the demo's daemons do. Then shows
    /// what the shared page shows.
    fn answer(
        state: &mut AppState,
        phone: &mut PhoneState,
        drafts: &mut Drafts,
        mut sent: Vec<Outgoing>,
    ) {
        while !sent.is_empty() {
            for outgoing in sent {
                let (request, machine) = (&outgoing.request, outgoing.to);
                let answer = demo_profiles::answer(state, machine, request).or_else(|| {
                    let answer = sample::model_servers::answer(state, machine, request);
                    sample::model_servers::apply(state, machine, request);
                    answer
                });
                let (method, answer) = (request.method(), answer.unwrap());
                apply_response(state, drafts, method, outgoing.purpose, answer, machine);
            }
            sent = model_servers::needed_requests(state);
        }
        if phone.profiles_moved(state) {
            phone.follow_profiles(state);
        }
    }

    fn switch(state: &AppState) -> ServerSwitch {
        ServerSwitch::of_card(state, ATLAS, console())
    }

    #[test]
    fn back_leaves_a_profile_then_the_list_then_the_machines() {
        let (mut state, mut phone, _) = listed();
        phone.open_profile(&mut state, console());
        let opened = phone.screens.clone();

        assert!(phone.leaves_profiles());
        phone.leave_profiles(&mut state);
        let list = phone.screens.clone();
        phone.leave_profiles(&mut state);

        assert_eq!(
            opened,
            [
                Screen::Machines,
                Screen::Profiles,
                Screen::Profile(ATLAS, console())
            ]
        );
        assert_eq!(list, [Screen::Machines, Screen::Profiles]);
        assert_eq!(phone.screens, [Screen::Machines]);
        assert!(state.ui.pages.profiles().is_none());
        assert!(!phone.leaves_profiles());
    }

    /// The second tap of a quick double tap still lands on the card.
    #[test]
    fn a_second_tap_on_a_card_leaves_its_page_open() {
        let (mut state, mut phone, _) = listed();
        phone.open_profile(&mut state, console());
        phone.open_profile(&mut state, console());
        let profile = phone.screens.last().copied();
        phone.leave_profiles(&mut state);

        phone.open_listed_server(&mut state, large());
        phone.open_listed_server(&mut state, large());

        assert_eq!(profile, Some(Screen::Profile(ATLAS, console())));
        assert_eq!(
            phone.screens.last(),
            Some(&Screen::ModelServer(ATLAS, large()))
        );
    }

    /// An event of a daemon makes the phone follow the shared page, which has no page of the order.
    #[test]
    fn the_order_stays_open_as_the_list_changes_and_back_leaves_it() {
        let (mut state, mut phone, _) = listed();
        phone.open(Screen::ProfileOrder);

        assert!(!phone.profiles_moved(&state));
        phone.follow_profiles(&mut state);
        let followed = phone.screens.clone();
        assert!(phone.leaves_profiles());
        phone.leave_profiles(&mut state);

        assert_eq!(
            followed,
            [Screen::Machines, Screen::Profiles, Screen::ProfileOrder]
        );
        assert_eq!(phone.screens, [Screen::Machines, Screen::Profiles]);
    }

    #[test]
    fn copied_profiles_show_on_the_machine_they_go_to() {
        let (mut state, mut phone, mut drafts) = listed();
        let kestrel = MachineId::new(1);
        state
            .machines
            .get_mut(kestrel)
            .unwrap()
            .profiles
            .truncate(1);
        phone.picker = Some(Picker::Profiles);
        phone.open_copy_profiles(&mut state);
        let opened = (phone.picker, phone.screens.clone());

        let sent = phone.copy_profiles(&mut state);
        answer(&mut state, &mut phone, &mut drafts, sent);

        let copy = [Screen::Machines, Screen::Profiles, Screen::CopyProfiles];
        assert_eq!(opened, (None, copy.to_vec()));
        assert_eq!(phone.screens, [Screen::Machines, Screen::Profiles]);
        let shown = state.ui.pages.profiles().map(ProfilesPage::machine);
        assert_eq!(shown, Some(kestrel));
        let names = |machine| -> Vec<String> {
            let labels = profiles::labels(&state, machine).into_iter();
            labels.map(|label| label.name).collect()
        };
        assert_eq!(names(kestrel), names(ATLAS));
    }

    #[test]
    fn back_leaves_the_copy_for_the_list_it_came_from() {
        let (mut state, mut phone, _) = listed();
        phone.open_copy_profiles(&mut state);
        phone.picker = Some(Picker::CopyTarget);

        assert!(!phone.leaves_profiles());
        phone.back();
        phone.leave_profiles(&mut state);

        assert_eq!(phone.screens, [Screen::Machines, Screen::Profiles]);
        let shown = state.ui.pages.profiles().map(ProfilesPage::machine);
        assert_eq!(shown, Some(ATLAS));
    }

    #[test]
    fn another_sheet_or_an_image_closes_without_leaving_the_page() {
        let (mut state, mut phone, _) = listed();
        phone.open_profile(&mut state, console());
        phone.picker = Some(Picker::RemoveProfile(ATLAS, console()));

        assert!(!phone.leaves_profiles());
        phone.back();

        assert_eq!(phone.picker, None);
        assert_eq!(
            phone.screens.last(),
            Some(&Screen::Profile(ATLAS, console()))
        );
        assert!(!phone.profiles_moved(&state));
    }

    #[test]
    fn an_added_profile_opens_on_its_page() {
        let (mut state, mut phone, mut drafts) = listed();
        phone.open_add_profile(&mut state, &mut drafts);
        let form = phone.screens.last().copied();
        profiles::type_profile_name(&state, &mut drafts, "Client".to_owned());
        let sent = profiles::add_profile(&mut state, &drafts);
        assert!(matches!(
            sent.first().map(|outgoing| &outgoing.request),
            Some(Request::ProfilesAdd(_))
        ));

        answer(&mut state, &mut phone, &mut drafts, sent);

        let added = state.machines.get(ATLAS).unwrap().profiles.last().unwrap();
        assert_eq!(added.name, "Client");
        assert_eq!(form, Some(Screen::AddProfile));
        assert_eq!(
            phone.screens,
            [
                Screen::Machines,
                Screen::Profiles,
                Screen::Profile(ATLAS, added.id)
            ]
        );
        assert!(!phone.profiles_moved(&state));
    }

    #[test]
    fn the_switch_opens_the_servers_and_goes_off_without_a_pick() {
        let (mut state, mut phone, _) = listed();
        phone.open_profile(&mut state, console());

        let sent = model_servers::turn_card_switch(&mut state, ATLAS, console());
        phone.follow_profiles(&mut state);
        let opened = (sent.len(), phone.picker, switch(&state).is_on());
        assert!(phone.leaves_profiles());
        phone.leave_profiles(&mut state);

        assert_eq!(opened, (0, Some(Picker::ModelServer), true));
        assert_eq!(phone.picker, None);
        assert!(!switch(&state).is_on());
        assert_eq!(
            phone.screens.last(),
            Some(&Screen::Profile(ATLAS, console()))
        );
    }

    #[test]
    fn a_picked_server_closes_the_menu_and_the_switch_stays_on() {
        let (mut state, mut phone, mut drafts) = listed();
        phone.open_profile(&mut state, console());
        model_servers::turn_card_switch(&mut state, ATLAS, console());
        phone.follow_profiles(&mut state);

        let sent = phone.pick_model_server(&mut state, large());
        let picked = (sent.len(), phone.picker, switch(&state).picked);
        answer(&mut state, &mut phone, &mut drafts, sent);

        assert_eq!(picked, (1, None, Some(large())));
        assert_eq!(switch(&state).picked, Some(large()));
    }

    #[test]
    fn a_server_added_from_a_profile_goes_back_to_it_and_is_picked() {
        let (mut state, mut phone, mut drafts) = listed();
        phone.open_profile(&mut state, console());
        model_servers::turn_card_switch(&mut state, ATLAS, console());
        phone.follow_profiles(&mut state);

        phone.open_add_model_server(&mut state, &mut drafts);
        let opened = (phone.picker, phone.screens.clone());
        let draft = &mut drafts.add_server;
        draft.name = "Drafts".to_owned();
        draft.start = "/home/dev/models/drafts.sh start".to_owned();
        draft.ready_address = "http://127.0.0.1:8091/health".to_owned();
        let sent = model_servers::add(&mut state, &drafts);
        answer(&mut state, &mut phone, &mut drafts, sent);

        assert_eq!(
            opened,
            (
                None,
                vec![
                    Screen::Machines,
                    Screen::Profiles,
                    Screen::Profile(ATLAS, console()),
                    Screen::AddModelServer
                ]
            )
        );
        assert_eq!(
            phone.screens.last(),
            Some(&Screen::Profile(ATLAS, console()))
        );
        let picked = switch(&state).picked.unwrap();
        let added = model_servers::server(&state, ATLAS, picked).unwrap();
        assert_eq!(added.server.settings.name, "Drafts");
    }

    #[test]
    fn a_second_tap_on_add_opens_one_form() {
        let (mut state, mut phone, mut drafts) = listed();

        phone.open_add_model_server(&mut state, &mut drafts);
        phone.open_add_model_server(&mut state, &mut drafts);

        assert_eq!(
            phone.screens,
            [Screen::Machines, Screen::Profiles, Screen::AddModelServer]
        );
    }

    #[test]
    fn a_new_profile_picks_its_server_in_its_form() {
        let (mut state, mut phone, mut drafts) = listed();
        phone.open_add_profile(&mut state, &mut drafts);
        model_servers::turn_form_switch(&mut state);
        phone.follow_profiles(&mut state);
        let menu = phone.picker;

        let sent = phone.pick_model_server(&mut state, large());

        assert_eq!(menu, Some(Picker::ModelServer));
        assert!(sent.is_empty(), "the form sends it with the profile");
        assert_eq!(phone.picker, None);
        assert_eq!(phone.screens.last(), Some(&Screen::AddProfile));
        assert!(matches!(
            state.ui.pages.profiles(),
            Some(ProfilesPage::Add(form)) if form.model_server == Some(large())
        ));
    }

    #[test]
    fn a_removed_profile_or_server_leaves_its_page() {
        let (mut state, mut phone, _) = listed();
        phone.open_profile(&mut state, console());
        phone.picker = Some(Picker::RemoveProfile(ATLAS, console()));

        let removed = phone.remove_profile(&mut state, ATLAS, console());
        let after_profile = (phone.picker, phone.screens.clone());
        phone.open_listed_server(&mut state, large());
        let server = phone.screens.last().copied();
        phone.remove_model_server(&mut state, ATLAS, large());

        assert_eq!(removed.len(), 1);
        assert_eq!(
            after_profile,
            (None, vec![Screen::Machines, Screen::Profiles])
        );
        assert_eq!(server, Some(Screen::ModelServer(ATLAS, large())));
        assert_eq!(phone.screens, [Screen::Machines, Screen::Profiles]);
    }

    #[test]
    fn a_failed_models_card_opens_its_server_over_the_chat() {
        let (mut state, mut phone) = crate::demo::agents();
        let agent = crate::demo::idle_agent();
        phone.open_agent(&mut state, agent);

        phone.open_model_server(&mut state, ATLAS, large());
        let opened = phone.screens.clone();
        phone.leave_profiles(&mut state);
        phone.leave_profiles(&mut state);

        assert_eq!(
            opened,
            [
                Screen::Agent(agent),
                Screen::Profiles,
                Screen::ModelServer(ATLAS, large())
            ]
        );
        assert_eq!(phone.screens, [Screen::Agent(agent)]);
    }

    #[test]
    fn another_machines_profiles_take_the_place_of_the_list() {
        let (mut state, mut phone, _) = listed();
        phone.picker = Some(Picker::ProfilesMachine);
        let kestrel = MachineId::new(1);

        phone.pick_profiles_machine(&mut state, kestrel);

        assert_eq!(phone.picker, None);
        assert_eq!(phone.screens, [Screen::Machines, Screen::Profiles]);
        assert_eq!(
            state.ui.pages.profiles().map(ProfilesPage::machine),
            Some(kestrel)
        );
        phone.open_profile(&mut state, ProfileId::new(ACP_PROFILE));
        assert_eq!(
            phone.screens.last(),
            Some(&Screen::Profile(kestrel, ProfileId::new(ACP_PROFILE)))
        );
    }
}
