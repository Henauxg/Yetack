//! What Claude Code gives a new agent that the new agent page leaves the model or the effort
//! to: "Default is High for Opus". The daemon asks a short-lived `claude` (`claude.defaults`), and
//! the app keeps each answer until it may have changed.
//!
//! The answer depends on the profile, the folder (its project settings) and the model. The page
//! asks when it opens, when its machine, profile or model changes, when a folder or a project is
//! picked, and when the model menu opens, each time for the folder its field names then. Typing in
//! the field asks nothing.

use std::collections::HashMap;
use std::path::PathBuf;

use cockpit_protocol::{
    ClaudeDefaults, ClaudeDefaultsParams, Effort, HarnessKind, ProfileId, ProfileState, Request,
};

use super::app_state::{AppState, MachineState};
use super::drafts::Drafts;
use super::folder_field::FieldOwner;
use super::model_menu::{Listing, ModelMenu};
use super::product::Product;
use super::profiles;
use super::requests::{Outgoing, Purpose};
use super::ui_state::{FormMenu, NewAgentForm};
use crate::format;
use crate::machine::MachineId;

/// What one `claude.defaults` asks about, on one machine.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct DefaultsKey {
    pub profile: ProfileId,
    pub folder: PathBuf,
    /// `None` for Claude Code's default model.
    pub model: Option<String>,
}

/// One `claude.defaults` on its way. Its answer counts only while its key still waits for it: the
/// answer to a request asked before the answers were forgotten is dropped.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AskId(u32);

/// What the app holds for one key.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Kept {
    Asking(AskId),
    Known(ClaudeDefaults),
    Failed(String),
}

/// A machine's answers to `claude.defaults`, kept until they may have changed: a new connection,
/// another Claude command, or a profile that signs in or out.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct KnownDefaults {
    answers: HashMap<DefaultsKey, Kept>,
    /// The number of the next request.
    next_ask: u32,
}

impl KnownDefaults {
    /// The daemon, its settings or its Claude Code may have changed.
    pub(super) fn forget(&mut self) {
        self.answers.clear();
    }

    /// The daemon says `now` of a profile it said `before` of. A profile that signed in or out
    /// may have another default model.
    pub(super) fn profile_seen(&mut self, before: Option<&ProfileState>, now: &ProfileState) {
        if before.is_some_and(|before| before.sign_in != now.sign_in) {
            self.answers.retain(|key, _| key.profile != now.profile.id);
        }
    }
}

/// How the daemon answered one `claude.defaults`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Answer {
    Known(ClaudeDefaults),
    /// The connection was missing or dropped: the page asks again once it is back.
    Lost,
    Failed(String),
}

/// What the page shows while it waits for an answer, or once it has one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Lookup<T> {
    Asking,
    Known(T),
    /// No answer, or one without the value: the page shows what it shows without the request.
    Nothing,
}

/// The effort Claude Code gives the form's model when the form leaves it the choice.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DefaultEffort {
    pub effort: Effort,
    /// The model it is for, as the model menu names it, such as "Opus". `None` when Claude Code
    /// did not name it.
    pub model: Option<String>,
}

/// What the new agent page shows of Claude Code's defaults.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PageDefaults {
    pub effort: Lookup<DefaultEffort>,
    /// Claude Code's default model, as the model menu names it, once known. Asked while the model
    /// menu is open.
    pub model: Option<String>,
}

/// "Default is High for Opus", in the parts that the desktop draws apart.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EffortNote {
    pub before: &'static str,
    pub level: &'static str,
    pub after: String,
}

impl PageDefaults {
    /// What the menu says beside its effort levels, once the page asked.
    pub fn effort_note(&self) -> Option<EffortNote> {
        let (level, after) = match &self.effort {
            Lookup::Known(known) => {
                let model = known.model.as_ref();
                let after = model.map_or_else(String::new, |model| format!(" for {model}"));
                (format::effort_label(known.effort), after)
            }
            Lookup::Asking => ("…", String::new()),
            Lookup::Nothing => return None,
        };
        Some(EffortNote {
            before: "Default is ",
            level,
            after,
        })
    }

    /// Where `program`'s default model comes from, after the word "Default".
    pub fn model_source(&self, program: Product) -> String {
        match &self.model {
            Some(name) => format!("{name}, from your settings"),
            None => format!("from your {} settings", program.name()),
        }
    }

    /// The effort the page shows for a form that chose `effort` or left it to the program.
    pub fn shown_effort(&self, effort: Option<Effort>) -> Option<Effort> {
        effort.or(match &self.effort {
            Lookup::Known(known) => Some(known.effort),
            Lookup::Asking | Lookup::Nothing => None,
        })
    }

    /// Those a program tells with its models, for an agent on `model`.
    pub fn of_menu(menu: &ModelMenu, model: Option<&str>) -> Self {
        let effort = match (&menu.listing, menu.effort_without_choice(model)) {
            (Listing::Asking, _) => Lookup::Asking,
            (_, Some((effort, model))) => Lookup::Known(DefaultEffort {
                effort,
                model: Some(model),
            }),
            (_, None) => Lookup::Nothing,
        };
        Self {
            effort,
            model: menu.default_label(),
        }
    }
}

/// The page asks for the defaults of the folder its field names now.
pub(super) fn take_folder(state: &mut AppState, drafts: &Drafts) {
    if let Some(form) = state.ui.pages.new_agent_mut() {
        form.defaults_folder = field_folder(drafts);
    }
}

/// The folder the new agent page's field names, as `agent.start` would send it.
pub(super) fn field_folder(drafts: &Drafts) -> PathBuf {
    PathBuf::from(drafts.folder(FieldOwner::NewAgent).trim())
}

/// A new page asks again what failed before.
pub(super) fn forget_failures(known: &mut MachineState) {
    known
        .claude_defaults
        .answers
        .retain(|_, kept| !matches!(kept, Kept::Failed(_)));
}

/// The requests the open new agent page needs: the defaults of its model, and of the default
/// model while the model menu is open. A machine that does not answer gets none.
pub(super) fn needed_requests(state: &mut AppState) -> Vec<Outgoing> {
    let Some(form) = state.ui.pages.new_agent() else {
        return Vec::new();
    };
    let machine = form.machine;
    if form_harness(state, form) != HarnessKind::ClaudeCode {
        return Vec::new();
    }
    let mut keys = vec![key(state, form, form.model.clone())];
    if form.menu == Some(FormMenu::Model) && form.model.is_some() {
        keys.push(key(state, form, None));
    }
    let Some(known) = state.machines.get_mut(machine) else {
        return Vec::new();
    };
    if !known.is_connected() {
        return Vec::new();
    }
    let defaults = &mut known.claude_defaults;
    let mut requests = Vec::new();
    for key in keys {
        if defaults.answers.contains_key(&key) {
            continue;
        }
        let ask = AskId(defaults.next_ask);
        defaults.next_ask = defaults.next_ask.wrapping_add(1);
        defaults.answers.insert(key.clone(), Kept::Asking(ask));
        requests.push(Outgoing {
            request: Request::ClaudeDefaults(ClaudeDefaultsParams {
                profile: key.profile,
                folder: key.folder.clone(),
                model: key.model.clone(),
            }),
            purpose: Purpose::ClaudeDefaults { key, ask },
            to: machine,
        });
    }
    requests
}

pub(super) fn answered(
    state: &mut AppState,
    machine: MachineId,
    key: DefaultsKey,
    ask: AskId,
    answer: Answer,
) {
    let Some(known) = state.machines.get_mut(machine) else {
        return;
    };
    let answers = &mut known.claude_defaults.answers;
    if answers.get(&key) != Some(&Kept::Asking(ask)) {
        return;
    }
    match answer {
        Answer::Known(defaults) => {
            answers.insert(key, Kept::Known(defaults));
        }
        Answer::Lost => {
            answers.remove(&key);
        }
        Answer::Failed(message) => {
            tracing::debug!(message, "no defaults from claude");
            answers.insert(key, Kept::Failed(message));
        }
    }
}

fn form_harness(state: &AppState, form: &NewAgentForm) -> HarnessKind {
    let profile = profiles::new_agent_profile(state, form);
    profiles::harness(state, form.machine, profile)
}

/// What the page shows for `form`. Another program tells its defaults with its models.
pub fn shown(state: &AppState, form: &NewAgentForm) -> PageDefaults {
    if form_harness(state, form) != HarnessKind::ClaudeCode {
        let profile = profiles::new_agent_profile(state, form);
        let menu = ModelMenu::of(state, form.machine, profile);
        return PageDefaults::of_menu(&menu, form.model.as_deref());
    }
    let answers = state
        .machines
        .get(form.machine)
        .map(|known| &known.claude_defaults.answers);
    let answer =
        |model: Option<String>| answers.and_then(|answers| answers.get(&key(state, form, model)));
    let effort = match answer(form.model.clone()) {
        Some(Kept::Asking(_)) => Lookup::Asking,
        Some(Kept::Known(ClaudeDefaults {
            model,
            effort: Some(effort),
        })) => Lookup::Known(DefaultEffort {
            effort: *effort,
            model: model.as_deref().map(format::model_menu_label),
        }),
        Some(Kept::Known(_) | Kept::Failed(_)) | None => Lookup::Nothing,
    };
    let model = match answer(None) {
        Some(Kept::Known(defaults)) => defaults.model.as_deref().map(format::model_menu_label),
        Some(Kept::Asking(_) | Kept::Failed(_)) | None => None,
    };
    PageDefaults { effort, model }
}

fn key(state: &AppState, form: &NewAgentForm, model: Option<String>) -> DefaultsKey {
    DefaultsKey {
        profile: profiles::new_agent_profile(state, form),
        folder: form.defaults_folder.clone(),
        model,
    }
}

#[cfg(test)]
mod tests {
    use std::time::Instant;

    use cockpit_client::RequestError;
    use cockpit_protocol::{
        AgentId, AgentStatus, Catchup, ClaudeRoute, CredentialSource, EnvironmentCredentials,
        ErrorBody, ErrorCode, HarnessKind, ModelServerLogin, Profile, ResponseBody, SignIn,
    };

    use super::*;
    use crate::daemon_label::DaemonLabel;
    use crate::state::fixtures::{
        MACHINE, connected_update, state_with, summary, the_machine, the_machine_mut,
    };
    use crate::state::pages::{self, PageKey};
    use crate::state::projects::ProjectKey;
    use crate::state::{
        ConnectionState, actions, apply_response, apply_update, claude_command, folder_field,
        needed_requests as all_needed,
    };

    /// The daemon tells Claude Code's defaults apart from its models: a task's page asks for none.
    #[test]
    fn claude_codes_models_tell_no_defaults() {
        let menu = ModelMenu::of(&state_with(Vec::new()), MACHINE, ProfileId::DEFAULT);

        for model in [None, Some("opus")] {
            let defaults = PageDefaults::of_menu(&menu, model);

            assert_eq!(defaults.effort, Lookup::Nothing);
            assert_eq!(defaults.model, None);
        }
    }

    #[test]
    fn the_menu_says_what_the_default_effort_and_model_are() {
        let note = |effort: Lookup<DefaultEffort>| {
            let defaults = PageDefaults {
                effort,
                model: None,
            };
            let note = defaults.effort_note()?;
            Some(format!("{}{}{}", note.before, note.level, note.after))
        };
        let known = |model: Option<&str>| {
            Lookup::Known(DefaultEffort {
                effort: Effort::High,
                model: model.map(str::to_owned),
            })
        };
        let named = PageDefaults {
            effort: known(None),
            model: Some("Opus".to_owned()),
        };
        let unnamed = PageDefaults {
            effort: Lookup::Asking,
            model: None,
        };

        assert_eq!(
            note(known(Some("Opus"))).as_deref(),
            Some("Default is High for Opus")
        );
        assert_eq!(note(known(None)).as_deref(), Some("Default is High"));
        assert_eq!(note(Lookup::Asking).as_deref(), Some("Default is …"));
        assert_eq!(note(Lookup::Nothing), None);
        assert_eq!(
            named.model_source(Product::Codex),
            "Opus, from your settings"
        );
        assert_eq!(
            unnamed.model_source(Product::ClaudeCode),
            "from your Claude Code settings"
        );
        assert_eq!(named.shown_effort(None), Some(Effort::High));
        assert_eq!(named.shown_effort(Some(Effort::Low)), Some(Effort::Low));
        assert_eq!(unnamed.shown_effort(None), None);
    }

    fn connect(state: &mut AppState) {
        let update = connected_update(Catchup::Replay);
        apply_update(
            state,
            &mut Drafts::default(),
            update,
            Instant::now(),
            MACHINE,
        );
    }

    /// The page opens on agent 1, which runs in /work/project-1, so on Opus there.
    fn opened() -> (AppState, Drafts) {
        let mut state = state_with(vec![summary(1, AgentStatus::Idle)]);
        connect(&mut state);
        state.ui.selected = Some(AgentId::new(1));
        let mut drafts = Drafts::default();
        actions::open_new_agent(&mut state, &mut drafts);
        (state, drafts)
    }

    /// The `claude.defaults` among the requests the state needs now.
    fn needed(state: &mut AppState) -> Vec<Outgoing> {
        all_needed(state)
            .into_iter()
            .filter(|outgoing| matches!(outgoing.request, Request::ClaudeDefaults(_)))
            .collect()
    }

    fn asked(requests: &[Outgoing]) -> Vec<(String, Option<String>)> {
        requests
            .iter()
            .filter_map(|outgoing| match &outgoing.request {
                Request::ClaudeDefaults(params) => {
                    Some((params.folder.display().to_string(), params.model.clone()))
                }
                _ => None,
            })
            .collect()
    }

    fn answer(
        state: &mut AppState,
        outgoing: Outgoing,
        result: Result<ResponseBody, RequestError>,
    ) {
        apply_response(
            state,
            &mut Drafts::default(),
            outgoing.request.method(),
            outgoing.purpose,
            result,
            MACHINE,
        );
    }

    fn known(model: &str, effort: Option<Effort>) -> Result<ResponseBody, RequestError> {
        Ok(ResponseBody::ClaudeDefaults(ClaudeDefaults {
            model: Some(model.to_owned()),
            effort,
        }))
    }

    fn page_defaults(state: &AppState) -> PageDefaults {
        let Some(form) = state.ui.pages.new_agent() else {
            panic!("no new agent page");
        };
        shown(state, form)
    }

    fn open_model_menu(state: &mut AppState, drafts: &Drafts) {
        actions::toggle_new_agent_menu(state, drafts, FormMenu::Model);
    }

    #[test]
    fn the_page_asks_once_then_shows_the_default_effort_of_its_model() {
        let (mut state, _drafts) = opened();

        let mut first = needed(&mut state);
        let again = needed(&mut state);
        let waiting = page_defaults(&state);
        let sent = first.len();
        answer(
            &mut state,
            first.remove(0),
            known("claude-opus-5-5", Some(Effort::High)),
        );

        assert_eq!(sent, 1);
        assert!(
            again.is_empty(),
            "no second request while the first is on its way"
        );
        assert_eq!(waiting.effort, Lookup::Asking);
        assert_eq!(
            page_defaults(&state),
            PageDefaults {
                effort: Lookup::Known(DefaultEffort {
                    effort: Effort::High,
                    model: Some("Opus".to_owned()),
                }),
                model: None,
            }
        );
    }

    #[test]
    fn the_first_request_names_the_pages_folder_and_model() {
        let (mut state, _drafts) = opened();

        let first = needed(&mut state);

        assert_eq!(
            asked(&first),
            [("/work/project-1".to_owned(), Some("opus".to_owned()))]
        );
    }

    #[test]
    fn typing_a_folder_asks_nothing_and_the_model_menu_asks_for_it_and_the_default_model() {
        let (mut state, mut drafts) = opened();
        let first = needed(&mut state);

        folder_field::set_text(
            &mut state,
            &mut drafts,
            FieldOwner::NewAgent,
            "/work/other".to_owned(),
        );
        let typed = needed(&mut state);
        open_model_menu(&mut state, &drafts);
        let menu = needed(&mut state);
        let default_model = menu
            .into_iter()
            .find(|outgoing| asked(std::slice::from_ref(outgoing))[0].1.is_none())
            .expect("the default model's defaults");
        answer(
            &mut state,
            default_model,
            known("claude-sonnet-4-6", Some(Effort::Medium)),
        );

        assert_eq!(asked(&first).len(), 1);
        assert!(typed.is_empty());
        assert_eq!(page_defaults(&state).model.as_deref(), Some("Sonnet"));
    }

    #[test]
    fn the_model_menu_asks_for_both_models_in_the_folder_of_that_moment() {
        let (mut state, mut drafts) = opened();
        needed(&mut state);

        folder_field::set_text(
            &mut state,
            &mut drafts,
            FieldOwner::NewAgent,
            "/work/other".to_owned(),
        );
        open_model_menu(&mut state, &drafts);
        let menu = needed(&mut state);

        assert_eq!(
            asked(&menu),
            [
                ("/work/other".to_owned(), Some("opus".to_owned())),
                ("/work/other".to_owned(), None),
            ]
        );
    }

    #[test]
    fn a_picked_folder_or_project_asks_for_the_folder_of_that_moment() {
        let (mut state, mut drafts) = opened();
        needed(&mut state);

        folder_field::pick_recent(&mut state, &mut drafts, "/work/recent".to_owned());
        let recent = needed(&mut state);
        folder_field::pick(
            &mut state,
            &mut drafts,
            FieldOwner::NewAgent,
            "/work/browsed".to_owned(),
        );
        let browsed = needed(&mut state);
        folder_field::set_text(
            &mut state,
            &mut drafts,
            FieldOwner::NewAgent,
            "/work/typed".to_owned(),
        );
        let typed = needed(&mut state);
        actions::pick_new_agent_project(&mut state, &mut drafts, ProjectKey::None);
        let project = needed(&mut state);

        let opus = |folder: &str| vec![(folder.to_owned(), Some("opus".to_owned()))];
        assert_eq!(asked(&recent), opus("/work/recent"));
        assert_eq!(asked(&browsed), opus("/work/browsed"));
        assert!(typed.is_empty());
        assert_eq!(asked(&project), opus("/work/typed"));
    }

    #[test]
    fn a_picked_model_asks_for_the_folder_of_that_moment_and_closing_the_menu_asks_nothing() {
        let (mut state, mut drafts) = opened();
        needed(&mut state);

        open_model_menu(&mut state, &drafts);
        folder_field::set_text(
            &mut state,
            &mut drafts,
            FieldOwner::NewAgent,
            "/work/typed".to_owned(),
        );
        actions::toggle_new_agent_menu(&mut state, &drafts, FormMenu::Model);
        let closed = needed(&mut state);
        actions::pick_new_agent_model(&mut state, &drafts, Some("sonnet".to_owned()));
        let picked = needed(&mut state);

        assert!(asked(&closed).is_empty(), "{:?}", asked(&closed));
        assert_eq!(
            asked(&picked),
            [("/work/typed".to_owned(), Some("sonnet".to_owned()))]
        );
    }

    #[test]
    fn a_picked_profile_is_asked_for_and_shows_no_answer_of_another() {
        let (mut state, mut drafts) = opened();
        let lab = ProfileId::new(2);
        the_machine_mut(&mut state).profiles = vec![Profile {
            id: lab,
            name: "Lab".to_owned(),
            folder: PathBuf::from("/home/dev/.claude-lab"),
            credentials: CredentialSource::SignIn,
            harness: HarnessKind::ClaudeCode,
            program: None,
            model_server: None,
            model_server_login: ModelServerLogin::Placeholder,
        }];
        let mut first = needed(&mut state);
        answer(
            &mut state,
            first.remove(0),
            known("claude-opus-5-5", Some(Effort::High)),
        );

        folder_field::set_text(
            &mut state,
            &mut drafts,
            FieldOwner::NewAgent,
            "/work/typed".to_owned(),
        );
        profiles::pick_new_agent_profile(&mut state, &mut drafts, lab);
        let picked = needed(&mut state);

        let profiles: Vec<ProfileId> = picked
            .iter()
            .filter_map(|outgoing| match &outgoing.request {
                Request::ClaudeDefaults(params) => Some(params.profile),
                _ => None,
            })
            .collect();
        assert_eq!(profiles, [lab]);
        assert_eq!(
            asked(&picked),
            [("/work/typed".to_owned(), Some("opus".to_owned()))]
        );
        assert_eq!(page_defaults(&state).effort, Lookup::Asking);
    }

    #[test]
    fn a_picked_machine_is_asked_and_shows_no_answer_of_the_first() {
        let (mut state, mut drafts) = opened();
        let devbox = MachineId::new(1);
        let mut on_devbox = MachineState::new(DaemonLabel::ssh("devbox".to_owned()));
        on_devbox.connection = ConnectionState::Connected;
        state.machines.insert(devbox, on_devbox);
        let mut first = needed(&mut state);
        answer(
            &mut state,
            first.remove(0),
            known("claude-opus-5-5", Some(Effort::High)),
        );

        actions::pick_new_agent_machine(&mut state, &mut drafts, devbox);
        let picked = needed(&mut state);

        let machines: Vec<MachineId> = picked.iter().map(|outgoing| outgoing.to).collect();
        assert_eq!(machines, [devbox]);
        assert_eq!(page_defaults(&state).effort, Lookup::Asking);
    }

    #[test]
    fn an_answer_after_the_page_closed_serves_the_next_one() {
        let (mut state, mut drafts) = opened();
        let mut first = needed(&mut state);

        pages::close(&mut state, PageKey::NewAgent);
        answer(
            &mut state,
            first.remove(0),
            known("claude-opus-5-5", Some(Effort::High)),
        );
        actions::open_new_agent(&mut state, &mut drafts);
        let next_page = needed(&mut state);

        assert!(next_page.is_empty());
        assert_eq!(
            page_defaults(&state).effort,
            Lookup::Known(DefaultEffort {
                effort: Effort::High,
                model: Some("Opus".to_owned()),
            })
        );
    }

    /// The page open, and High known for Opus in /work/project-1.
    fn high_shown() -> AppState {
        let (mut state, _drafts) = opened();
        let mut first = needed(&mut state);
        answer(
            &mut state,
            first.remove(0),
            known("claude-opus-5-5", Some(Effort::High)),
        );
        state
    }

    fn profile_state(id: ProfileId, sign_in: SignIn) -> ProfileState {
        ProfileState {
            profile: Profile {
                id,
                name: format!("Profile {}", id.get()),
                folder: PathBuf::from(format!("/home/dev/.claude-{}", id.get())),
                credentials: CredentialSource::SignIn,
                harness: HarnessKind::ClaudeCode,
                program: None,
                model_server: None,
                model_server_login: ModelServerLogin::Placeholder,
            },
            sign_in,
            sign_in_command: String::new(),
            console_sign_in_command: None,
            login: None,
            spend: None,
            route: ClaudeRoute::Anthropic,
        }
    }

    fn list_profiles(state: &mut AppState, sign_ins: &[(ProfileId, SignIn)]) {
        let profiles = sign_ins
            .iter()
            .map(|&(id, sign_in)| profile_state(id, sign_in))
            .collect();
        profiles::listed(
            state,
            MACHINE,
            Ok(ResponseBody::Profiles {
                profiles,
                environment_credentials: EnvironmentCredentials::Unset,
            }),
        );
    }

    #[test]
    fn a_new_connection_asks_again() {
        let mut state = high_shown();

        connect(&mut state);
        let reconnected = needed(&mut state);

        assert_eq!(asked(&reconnected).len(), 1);
        assert_eq!(page_defaults(&state).effort, Lookup::Asking);
    }

    #[test]
    fn an_answer_asked_before_the_answers_were_forgotten_is_dropped() {
        let (mut state, _drafts) = opened();
        let mut before = needed(&mut state);

        connect(&mut state);
        let mut after = needed(&mut state);
        answer(
            &mut state,
            before.remove(0),
            known("claude-opus-5-5", Some(Effort::Low)),
        );
        let late = page_defaults(&state).effort;
        answer(
            &mut state,
            after.remove(0),
            known("claude-opus-5-5", Some(Effort::High)),
        );

        assert_eq!(late, Lookup::Asking);
        assert!(matches!(
            page_defaults(&state).effort,
            Lookup::Known(DefaultEffort {
                effort: Effort::High,
                ..
            })
        ));
    }

    #[test]
    fn another_claude_command_asks_again_and_the_same_one_does_not() {
        let mut state = high_shown();
        let command = the_machine(&state).claude_command.clone();

        claude_command::changed(&mut state, MACHINE, command);
        let same = needed(&mut state);
        claude_command::changed(&mut state, MACHINE, Some("direnv exec . claude".to_owned()));
        let other = needed(&mut state);

        assert!(same.is_empty());
        assert_eq!(asked(&other).len(), 1);
    }

    #[test]
    fn a_profile_that_signs_in_is_asked_again_and_another_profile_keeps_its_answers() {
        let lab = ProfileId::new(2);
        let (mut state, _drafts) = opened();
        list_profiles(
            &mut state,
            &[
                (ProfileId::DEFAULT, SignIn::NotSignedIn),
                (lab, SignIn::NotSignedIn),
            ],
        );
        let mut first = needed(&mut state);
        answer(
            &mut state,
            first.remove(0),
            known("claude-sonnet-4-6", Some(Effort::Medium)),
        );

        list_profiles(
            &mut state,
            &[
                (ProfileId::DEFAULT, SignIn::NotSignedIn),
                (lab, SignIn::SignedIn),
            ],
        );
        let lab_signed_in = needed(&mut state);
        list_profiles(
            &mut state,
            &[
                (ProfileId::DEFAULT, SignIn::SignedIn),
                (lab, SignIn::SignedIn),
            ],
        );
        let default_signed_in = needed(&mut state);

        assert!(lab_signed_in.is_empty());
        assert_eq!(asked(&default_signed_in).len(), 1);
    }

    #[test]
    fn a_profile_the_daemon_answers_for_signed_out_is_asked_again() {
        let (mut state, _drafts) = opened();
        list_profiles(&mut state, &[(ProfileId::DEFAULT, SignIn::SignedIn)]);
        let mut first = needed(&mut state);
        answer(
            &mut state,
            first.remove(0),
            known("claude-opus-5-5", Some(Effort::High)),
        );

        let signed_in = profile_state(ProfileId::DEFAULT, SignIn::SignedIn);
        profiles::keep_state(&mut state, MACHINE, signed_in);
        let unchanged = needed(&mut state);
        let signed_out = profile_state(ProfileId::DEFAULT, SignIn::NotSignedIn);
        profiles::keep_state(&mut state, MACHINE, signed_out);
        let changed = needed(&mut state);

        assert!(unchanged.is_empty());
        assert_eq!(asked(&changed).len(), 1);
    }

    #[test]
    fn a_model_without_effort_levels_shows_nothing() {
        let (mut state, _drafts) = opened();
        let mut first = needed(&mut state);

        answer(&mut state, first.remove(0), known("claude-haiku-4-5", None));

        assert_eq!(page_defaults(&state).effort, Lookup::Nothing);
    }

    #[test]
    fn a_lost_request_goes_again_and_a_failed_one_in_the_next_page() {
        let (mut state, mut drafts) = opened();
        let mut first = needed(&mut state);

        answer(&mut state, first.remove(0), Err(RequestError::Disconnected));
        let mut again = needed(&mut state);
        let sent_again = again.len();
        answer(
            &mut state,
            again.remove(0),
            Err(RequestError::Failed(ErrorBody::new(
                ErrorCode::HarnessFailed,
                "claude exited before it said its settings".to_owned(),
            ))),
        );
        let after_failure = needed(&mut state);
        let failed = page_defaults(&state).effort;
        pages::close(&mut state, PageKey::NewAgent);
        actions::open_new_agent(&mut state, &mut drafts);
        let next_page = needed(&mut state);

        assert_eq!(sent_again, 1, "the lost request goes again");
        assert!(after_failure.is_empty());
        assert_eq!(failed, Lookup::Nothing);
        assert_eq!(asked(&next_page).len(), 1);
        assert!(state.ui.errors.is_empty(), "{:?}", state.ui.errors);
    }

    #[test]
    fn a_machine_that_does_not_answer_is_not_asked() {
        let mut state = state_with(vec![summary(1, AgentStatus::Idle)]);
        let mut drafts = Drafts::default();
        actions::open_new_agent(&mut state, &mut drafts);

        assert!(needed(&mut state).is_empty());
        assert_eq!(page_defaults(&state).effort, Lookup::Nothing);
    }
}
