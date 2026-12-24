//! The models, efforts and permission modes a prompt box offers: those of the program its agent
//! runs in. The app knows Claude Code's. A program that lists its own (`profiles.models`) is asked
//! for each profile the window shows, and the app keeps the answer until it may have changed.

use std::collections::HashMap;

use cockpit_protocol::{
    AgentSummary, Capability, Effort, HarnessKind, HarnessModels, PermissionMode, ProfileId,
    ProfileParams, ProfileState, Request,
};

use super::app_state::AppState;
use super::composer::DEFAULT_MODEL;
use super::product::Product;
use super::requests::{Outgoing, Purpose};
use super::{harnesses, profiles};
use crate::format::{self, EFFORT_CHOICES, MODEL_CHOICES};
use crate::machine::MachineId;

/// One `profiles.models` on its way. Its answer counts only while the profile still waits for it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AskId(u32);

#[derive(Debug, Clone, PartialEq, Eq)]
enum Kept {
    Asking(AskId),
    Known(HarnessModels),
    Failed(String),
}

/// A machine's answers to `profiles.models`.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct KnownModels {
    answers: HashMap<ProfileId, Kept>,
    next_ask: u32,
}

impl KnownModels {
    /// The daemon or its programs may have changed.
    pub(super) fn forget(&mut self) {
        self.answers.clear();
    }

    /// The daemon says `now` of a profile it said `before` of: another login has other models.
    pub(super) fn profile_seen(&mut self, before: Option<&ProfileState>, now: &ProfileState) {
        if before.is_some_and(|before| before.sign_in != now.sign_in) {
            self.answers.remove(&now.profile.id);
        }
    }

    /// Someone looks at the models again: what failed is asked once more.
    pub(super) fn forget_failures(&mut self) {
        self.answers
            .retain(|_, kept| !matches!(kept, Kept::Failed(_)));
    }
}

/// How the daemon answered one `profiles.models`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Answer {
    Known(HarnessModels),
    /// The connection was missing or dropped: the app asks again once it is back.
    Lost,
    Failed(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModelOption {
    /// What `agent.start` and `agent.set_model` take.
    pub model: String,
    pub label: String,
    pub efforts: Vec<Effort>,
    pub default_effort: Option<Effort>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Listing {
    Ready,
    Asking,
    /// Why the program did not list its models.
    Failed(String),
}

/// The most effort levels that fit one row of the menu.
const ONE_ROW_EFFORTS: usize = 5;

/// Whether the menu spreads `efforts` over two rows.
pub fn takes_two_rows(efforts: &[Effort]) -> bool {
    efforts.len() > ONE_ROW_EFFORTS
}

/// What the model menu of a profile's agents offers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModelMenu {
    pub product: Product,
    pub models: Vec<ModelOption>,
    pub listing: Listing,
    /// The model of an agent started without one, when the program's list says it.
    default_model: Option<String>,
    /// The effort the profile's own settings give every model.
    default_effort: Option<Effort>,
}

impl ModelMenu {
    /// Of the agents a profile starts.
    pub fn of(state: &AppState, machine: MachineId, profile: ProfileId) -> Self {
        let product = profiles::product(state, machine, profile);
        Self::new(state, machine, profile, product)
    }

    /// Of a running agent, which knows its program itself.
    pub fn of_agent(state: &AppState, agent: &AgentSummary) -> Self {
        let machine = MachineId::of(agent.id);
        let product = Product::of_summary(state, agent);
        Self::new(state, machine, agent.profile, product)
    }

    fn new(state: &AppState, machine: MachineId, profile: ProfileId, product: Product) -> Self {
        let harness = product.harness();
        if harness == HarnessKind::ClaudeCode {
            return Self::claude_code();
        }
        if harness == HarnessKind::Acp {
            // The daemon has no list to give before an agent runs.
            return Self::without_models(product);
        }
        let kept = state
            .machines
            .get(machine)
            .and_then(|known| known.models.answers.get(&profile));
        let (listed, listing) = match kept {
            Some(Kept::Known(models)) => (models.clone(), Listing::Ready),
            Some(Kept::Failed(why)) => (HarnessModels::default(), Listing::Failed(why.clone())),
            Some(Kept::Asking(_)) | None => (HarnessModels::default(), Listing::Asking),
        };
        let models = listed.models.into_iter().map(|listed| ModelOption {
            model: listed.model,
            label: listed.name,
            efforts: listed.efforts,
            default_effort: listed.default_effort,
        });
        Self {
            product,
            models: models.collect(),
            listing,
            default_model: listed.default_model,
            default_effort: listed.default_effort,
        }
    }

    fn without_models(product: Product) -> Self {
        Self {
            product,
            models: Vec::new(),
            listing: Listing::Ready,
            default_model: None,
            default_effort: None,
        }
    }

    fn claude_code() -> Self {
        let models = MODEL_CHOICES.iter().map(|choice| ModelOption {
            model: choice.alias.to_owned(),
            label: choice.label.to_owned(),
            efforts: EFFORT_CHOICES.to_vec(),
            default_effort: None,
        });
        Self {
            product: Product::ClaudeCode,
            models: models.collect(),
            listing: Listing::Ready,
            default_model: None,
            default_effort: None,
        }
    }

    /// The choice for `model`, which is the id the program reports or the one a form holds.
    pub fn chosen(&self, model: &str) -> Option<&ModelOption> {
        match self.product.harness() {
            // Claude Code reports the id of a version, and the menu offers its family.
            HarnessKind::ClaudeCode => {
                let label = format::model_label(model);
                self.models
                    .iter()
                    .find(|choice| choice.model == model || label.starts_with(&choice.label))
            }
            HarnessKind::Codex | HarnessKind::Acp => {
                self.models.iter().find(|choice| choice.model == model)
            }
        }
    }

    /// How a running agent's model reads: Claude Code's with its version, another's as listed.
    pub fn label(&self, model: &str) -> String {
        match self.product.harness() {
            HarnessKind::ClaudeCode => format::model_label(model),
            HarnessKind::Codex | HarnessKind::Acp => self
                .chosen(model)
                .map_or_else(|| model.to_owned(), |choice| choice.label.clone()),
        }
    }

    /// How a page's model reads: `None` leaves it to the program.
    pub fn form_label(&self, model: Option<&str>) -> String {
        model.map_or_else(
            || DEFAULT_MODEL.to_owned(),
            |model| {
                self.chosen(model)
                    .map_or_else(|| model.to_owned(), |choice| choice.label.clone())
            },
        )
    }

    /// The efforts of `model`, or of the default model for `None`: none while the program lists its
    /// models or for an ACP agent, and the usual ones for a model it did not list.
    pub fn efforts(&self, model: Option<&str>) -> Vec<Effort> {
        if self.listing == Listing::Asking || self.product.harness() == HarnessKind::Acp {
            return Vec::new();
        }
        self.option(model)
            .map_or_else(|| EFFORT_CHOICES.to_vec(), |choice| choice.efforts.clone())
    }

    /// What a form keeps of its model and effort when it takes this menu's profile. The profile
    /// may lack them, since another login to the same program may have other models.
    pub(super) fn kept(
        &self,
        model: Option<String>,
        effort: Option<Effort>,
    ) -> (Option<String>, Option<Effort>) {
        if self.product.harness() == HarnessKind::ClaudeCode {
            return (model, effort);
        }
        if model
            .as_deref()
            .is_some_and(|model| self.chosen(model).is_none())
        {
            return (None, None);
        }
        let efforts = self.efforts(model.as_deref());
        (model, effort.filter(|effort| efforts.contains(effort)))
    }

    /// Why the menu has no models yet, or none.
    pub fn listing_note(&self) -> Option<String> {
        let name = self.product.name();
        match &self.listing {
            Listing::Ready => None,
            Listing::Asking => Some(format!("Asking {name} for its models")),
            Listing::Failed(why) => Some(format!("{name} did not list its models: {why}")),
        }
    }

    /// The name of the model an agent gets without a choice.
    pub fn default_label(&self) -> Option<String> {
        self.default_model.as_deref().map(|model| self.label(model))
    }

    /// The effort `model` gets without a choice, and the name of the model it is for.
    pub fn effort_without_choice(&self, model: Option<&str>) -> Option<(Effort, String)> {
        let choice = self.option(model)?;
        let effort = self.default_effort.or(choice.default_effort)?;
        Some((effort, choice.label.clone()))
    }

    fn option(&self, model: Option<&str>) -> Option<&ModelOption> {
        self.chosen(model.or(self.default_model.as_deref())?)
    }
}

/// The permission modes a menu offers, with `current` last when it is another.
pub fn modes(harness: HarnessKind, current: Option<PermissionMode>) -> Vec<PermissionMode> {
    let mut modes = format::mode_choices(harness).to_vec();
    if let Some(current) = current
        && !modes.contains(&current)
    {
        modes.push(current);
    }
    modes
}

/// The mode an agent of `harness` starts in without a choice. `None` when the program's settings
/// say it, as Claude Code's do.
pub fn default_mode(harness: HarnessKind) -> Option<PermissionMode> {
    match harness {
        HarnessKind::ClaudeCode => None,
        HarnessKind::Codex => Some(PermissionMode::Auto),
        HarnessKind::Acp => Some(PermissionMode::Default),
    }
}

/// What a page's mode menu says under "Default", which only Claude Code has.
pub const DEFAULT_MODE_NOTE: &str = "The mode your Claude Code settings choose";

/// How a page's mode reads: without a choice, that of the mode the agent starts in.
pub fn form_mode_label(harness: HarnessKind, mode: Option<PermissionMode>) -> &'static str {
    mode.or(default_mode(harness))
        .map_or("Default mode", |mode| format::mode_label(harness, mode))
}

/// A model menu opens for a profile of `machine`: the app asks again for the lists that failed.
pub fn opened(state: &mut AppState, machine: MachineId) {
    if let Some(known) = state.machines.get_mut(machine) {
        known.models.forget_failures();
    }
}

/// Asks for the models of the profiles the window shows: the selected agent's, and those of the
/// new agent page and the task pages.
pub(super) fn needed_requests(state: &mut AppState) -> Vec<Outgoing> {
    let selected = state
        .ui
        .selected
        .and_then(|agent| state.agents.get(&agent))
        .map(|entry| (MachineId::of(entry.summary.id), entry.summary.profile));
    let form = state
        .ui
        .pages
        .new_agent()
        .map(|form| (form.machine, profiles::new_agent_profile(state, form)));
    let tasks = state
        .ui
        .pages
        .tasks()
        .map(|form| (form.machine, form.profile));
    let shown: Vec<(MachineId, ProfileId)> =
        selected.into_iter().chain(form).chain(tasks).collect();
    let mut requests = Vec::new();
    for (machine, profile) in shown {
        let harness = profiles::harness(state, machine, profile);
        if !harnesses::offers(state, machine, harness, Capability::ModelList) {
            continue;
        }
        let Some(known) = state.machines.get_mut(machine) else {
            continue;
        };
        if !known.is_connected() || known.models.answers.contains_key(&profile) {
            continue;
        }
        let ask = AskId(known.models.next_ask);
        known.models.next_ask = known.models.next_ask.wrapping_add(1);
        known.models.answers.insert(profile, Kept::Asking(ask));
        requests.push(Outgoing {
            request: Request::ProfilesModels(ProfileParams { profile }),
            purpose: Purpose::Models { profile, ask },
            to: machine,
        });
    }
    requests
}

pub(super) fn answered(
    state: &mut AppState,
    machine: MachineId,
    profile: ProfileId,
    ask: AskId,
    answer: Answer,
) {
    let Some(known) = state.machines.get_mut(machine) else {
        return;
    };
    let answers = &mut known.models.answers;
    if answers.get(&profile) != Some(&Kept::Asking(ask)) {
        return;
    }
    match answer {
        Answer::Known(models) => {
            answers.insert(profile, Kept::Known(models));
        }
        Answer::Lost => {
            answers.remove(&profile);
        }
        Answer::Failed(why) => {
            answers.insert(profile, Kept::Failed(why));
        }
    }
}

#[cfg(test)]
pub(super) mod tests {
    use cockpit_protocol::{AgentId, AgentStatus, HarnessInfo, HarnessModel};

    use super::*;
    use crate::state::actions::{self, MenuAction};
    use crate::state::fixtures::{MACHINE, profile_of, state_with, summary, the_machine_mut};
    use crate::state::{ConnectionState, Drafts};

    fn side() -> ProfileId {
        ProfileId::new(1)
    }

    #[test]
    fn a_page_without_a_mode_shows_the_one_the_agent_starts_in() {
        let label = |harness| form_mode_label(harness, None);

        assert_eq!(label(HarnessKind::ClaudeCode), "Default mode");
        assert_eq!(label(HarnessKind::Codex), "Auto review");
    }

    #[test]
    fn a_page_shows_its_model_as_the_menu_names_it() {
        let menu = ModelMenu::of_agent(
            &listed_state(),
            &listed_state().agents[&AgentId::new(1)].summary,
        );

        assert_eq!(menu.form_label(None), DEFAULT_MODEL);
        assert_eq!(menu.form_label(Some("model-small")), "Model Small");
        assert_eq!(menu.form_label(Some("model-old")), "model-old");
    }

    /// Two models, the first one with a level Claude Code lacks and the second one without any.
    fn listed() -> HarnessModels {
        HarnessModels {
            models: vec![
                HarnessModel {
                    model: "model-large".to_owned(),
                    name: "Model Large".to_owned(),
                    efforts: vec![Effort::Low, Effort::High, Effort::Ultra],
                    default_effort: Some(Effort::Low),
                },
                HarnessModel {
                    model: "model-small".to_owned(),
                    name: "Model Small".to_owned(),
                    efforts: Vec::new(),
                    default_effort: None,
                },
            ],
            default_model: Some("model-large".to_owned()),
            default_effort: None,
        }
    }

    /// Agent 1 runs in Codex, whose models the app knows.
    pub fn listed_state() -> AppState {
        let mut state = asking_state();
        needed_requests(&mut state);
        let answer = Answer::Known(listed());
        answered(&mut state, MACHINE, side(), AskId(0), answer);
        state
    }

    fn asking_state() -> AppState {
        let mut agent = summary(1, AgentStatus::Idle);
        agent.harness = HarnessKind::Codex;
        agent.profile = side();
        agent.model = Some("model-large".to_owned());
        let mut state = state_with(vec![agent]);
        state.ui.selected = Some(AgentId::new(1));
        let known = the_machine_mut(&mut state);
        known.connection = ConnectionState::Connected;
        known.profiles = vec![
            profile_of(HarnessKind::ClaudeCode, 0, "Personal"),
            profile_of(HarnessKind::Codex, 1, "Side"),
        ];
        known.harnesses = vec![HarnessInfo {
            kind: HarnessKind::Codex,
            capabilities: vec![Capability::ModelList],
        }];
        state
    }

    #[test]
    fn claude_codes_models_are_known_and_match_their_versions() {
        let state = state_with(Vec::new());

        let menu = ModelMenu::of(&state, MACHINE, ProfileId::DEFAULT);

        let chosen = menu
            .chosen("claude-opus-5-5")
            .map(|choice| choice.label.as_str());
        assert_eq!(chosen, Some("Opus"));
        assert_eq!(menu.label("claude-opus-5-5"), "Opus 5.5");
        assert_eq!(menu.efforts(Some("opus")), EFFORT_CHOICES);
        assert_eq!(menu.effort_without_choice(Some("opus")), None);
    }

    #[test]
    fn a_program_that_lists_its_models_is_asked_once() {
        let mut state = asking_state();
        let before = ModelMenu::of(&state, MACHINE, side());

        let first = needed_requests(&mut state).len();
        let second = needed_requests(&mut state).len();

        assert_eq!((before.listing, first, second), (Listing::Asking, 1, 0));
        let menu = ModelMenu::of(&listed_state(), MACHINE, side());
        assert_eq!(menu.listing, Listing::Ready);
        assert_eq!(menu.label("model-small"), "Model Small");
        assert_eq!(menu.label("model-old"), "model-old");
        assert_eq!(menu.default_label().as_deref(), Some("Model Large"));
    }

    #[test]
    fn each_model_has_its_own_efforts() {
        let menu = ModelMenu::of(&listed_state(), MACHINE, side());

        let large = [Effort::Low, Effort::High, Effort::Ultra];
        assert_eq!(menu.efforts(None), large);
        assert_eq!(menu.efforts(Some("model-large")), large);
        assert_eq!(menu.efforts(Some("model-small")), []);
        assert_eq!(menu.efforts(Some("model-old")), EFFORT_CHOICES);
        let default = Some((Effort::Low, "Model Large".to_owned()));
        assert_eq!(menu.effort_without_choice(None), default);
    }

    #[test]
    fn the_action_menu_offers_what_the_agents_program_has() {
        let state = listed_state();
        let agent = AgentId::new(1);
        let labels = |action| {
            let choices = actions::setting_choices(&state, &state.agents[&agent].summary, action);
            let labels: Vec<String> = choices.into_iter().map(|choice| choice.label).collect();
            labels
        };

        let picked = actions::choose_setting(&state, agent, MenuAction::Model, 1);

        assert_eq!(labels(MenuAction::Model), ["Model Large", "Model Small"]);
        assert_eq!(labels(MenuAction::Effort), ["Low", "High", "Ultra"]);
        assert!(labels(MenuAction::Mode).contains(&"Auto review".to_owned()));
        assert!(matches!(
            picked.as_slice(),
            [Outgoing { request: Request::AgentSetModel(params), .. }]
                if params.model == "model-small"
        ));
    }

    /// A level picked before the list came could be one that no model of the program has.
    #[test]
    fn no_effort_is_offered_until_the_program_listed_its_models() {
        let mut state = asking_state();
        let asking = ModelMenu::of(&state, MACHINE, side()).efforts(None);
        needed_requests(&mut state);
        let failed = Answer::Failed("codex is missing".to_owned());
        answered(&mut state, MACHINE, side(), AskId(0), failed);

        let unlisted = ModelMenu::of(&state, MACHINE, side()).efforts(None);

        assert_eq!(asking, []);
        assert_eq!(unlisted, EFFORT_CHOICES);
    }

    #[test]
    fn the_action_menu_asks_again_for_a_list_that_failed() {
        let mut state = asking_state();
        needed_requests(&mut state);
        let failed = Answer::Failed("codex is missing".to_owned());
        answered(&mut state, MACHINE, side(), AskId(0), failed);

        actions::toggle_palette(&mut state, &mut Drafts::default(), AgentId::new(1));

        assert_eq!(needed_requests(&mut state).len(), 1);
    }

    #[test]
    fn a_list_that_failed_is_asked_again_once_the_menu_opens() {
        let mut state = asking_state();
        needed_requests(&mut state);
        let failed = Answer::Failed("codex is missing".to_owned());

        answered(&mut state, MACHINE, side(), AskId(0), failed);
        let menu = ModelMenu::of(&state, MACHINE, side());
        let closed = needed_requests(&mut state).len();
        opened(&mut state, MACHINE);
        let open = needed_requests(&mut state).len();

        assert_eq!(menu.listing, Listing::Failed("codex is missing".to_owned()));
        assert_eq!((closed, open), (0, 1));
    }

    #[test]
    fn a_setting_without_choices_says_why() {
        let notes = |state: &AppState| {
            let summary = &state.agents[&AgentId::new(1)].summary;
            let note = |action| actions::setting_note(state, summary, action);
            (note(MenuAction::Model), note(MenuAction::Effort))
        };
        let mut small = listed_state();
        if let Some(entry) = small.agents.get_mut(&AgentId::new(1)) {
            entry.summary.model = Some("model-small".to_owned());
        }

        let asking = Some("Asking Codex for its models".to_owned());
        assert_eq!(notes(&asking_state()), (asking.clone(), asking));
        assert_eq!(notes(&listed_state()), (None, None));
        let no_level = Some("This model has no levels".to_owned());
        assert_eq!(notes(&small), (None, no_level));
    }

    #[test]
    fn a_menu_offers_the_modes_of_its_program_and_the_agents_own() {
        let codex = modes(HarnessKind::Codex, None);
        let claude = modes(HarnessKind::ClaudeCode, Some(PermissionMode::DontAsk));

        assert!(!codex.contains(&PermissionMode::Plan));
        assert!(codex.contains(&PermissionMode::BypassPermissions));
        assert_eq!(claude.last(), Some(&PermissionMode::DontAsk));
    }
}
