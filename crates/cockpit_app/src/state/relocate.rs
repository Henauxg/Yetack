//! The "Fork a conversation" and "Move a conversation" page, an agent's tab opened from its row
//! menu: to another machine, profile or folder. How the sidebar sorts agents stays as it is.
//!
//! The page's folder field works as the new agent page's ([`folder_field`]): it lists the folders
//! of the machine chosen as you type.

use std::path::{Path, PathBuf};

use cockpit_protocol::{
    AgentId, AgentStatus, AgentSummary, Capability, Completeness, ConversationParams,
    ConversationPlace, ConversationSize, ForkSupport, HarnessKind, MemoryCopy, Notes,
    PermissionMode, PlaceParams, ProfileId, Request, ResponseBody, SessionUse,
};

use super::app_state::{AppState, Loadable};
use super::drafts::Drafts;
use super::folder_field::FieldOwner;
use super::machine_picker::{self, MachineOption};
use super::machine_terminals::{self, StartFolder};
use super::move_progress::{self, Destination, FailedRun, LocalRun};
use super::pages::{self, Page, PageKey};
use super::profiles::{self, Billing, ProfileLabel};
use super::requests::{Outgoing, Purpose};
use super::transfer::{self, TransferRun};
use super::ui_state::{Popover, RelocateAction, RelocateForm, RelocateMenu};
use super::{actions, folder_field, git, harnesses, projects};
use crate::format;
use crate::machine::MachineId;
use crate::path_style::{self, PathStyle};

const CANNOT_FORK: &str = "This program cannot fork a conversation";
/// Beside a machine or a profile the conversation cannot go to.
const NOT_FOR_THIS_AGENT: &str = "not for this agent";
const FORKS_IN_PLACE: &str = "Its program forks a conversation only in its own folder and profile";

/// Tells a page's answers from those of one opened before or after it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct FormId(u32);

impl FormId {
    pub(super) fn after(self) -> Self {
        Self(self.0.wrapping_add(1))
    }
}

/// What a size was asked for: the page asks again once it is for another place.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SizeFor {
    machine: MachineId,
    profile: Option<ProfileId>,
    folder: String,
}

/// A row of the profile dropdown.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProfileChoice {
    pub label: ProfileLabel,
    pub own: bool,
    pub blocked: Option<&'static str>,
}

/// A line of "What happens".
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Line {
    pub text: String,
    /// What the user loses sight of, in amber after the text.
    pub warning: Option<String>,
}

impl Line {
    fn new(text: &str) -> Self {
        Self {
            text: text.to_owned(),
            warning: None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WhatHappens {
    pub goes: Vec<Line>,
    pub stays: Vec<Line>,
    pub note: Option<&'static str>,
    /// The checkbox's explanation, when the page offers to copy the memory.
    pub memory: Option<&'static str>,
}

/// Whether the agent's program can fork its conversation, or move it: the action does not show
/// otherwise.
pub fn offered(state: &AppState, agent: AgentId, action: RelocateAction) -> bool {
    let needs = match action {
        RelocateAction::Fork => Capability::Fork,
        RelocateAction::Move => Capability::ChangeFolder,
    };
    !harnesses::agent_lacks(state, agent, needs)
}

/// Why the action cannot run now, for its menu item's tooltip; `None` when it can.
pub fn blocked(state: &AppState, agent: AgentId, action: RelocateAction) -> Option<&'static str> {
    let summary = &state.agents.get(&agent)?.summary;
    if action == RelocateAction::Fork && summary.fork_support == Some(ForkSupport::Unsupported) {
        return Some(CANNOT_FORK);
    }
    if summary.session.is_none() {
        return Some("The agent has no session yet");
    }
    if action == RelocateAction::Fork {
        return None;
    }
    if summary.status == AgentStatus::Working || summary.pending_count > 0 {
        return Some("The agent is working: wait for the turn to end, or stop it");
    }
    // Its session file is the one it copies: moved, it could replace its source's own.
    (summary.session_use == SessionUse::Fork).then_some("Send the fork a message before moving it")
}

/// Opens the page for the agent, on the place it is in. One whose conversation is on its way to
/// another machine gets the page that sends it back.
pub fn open(state: &mut AppState, drafts: &mut Drafts, agent: AgentId, action: RelocateAction) {
    if matches!(state.ui.popover, Some(Popover::RowMenu { .. })) {
        state.ui.popover = None;
    }
    // Its page is the agent's, which shows only while the agent does.
    if state.ui.selected != Some(agent) && state.agents.contains_key(&agent) {
        actions::select_agent(state, agent);
    }
    let Some(entry) = state.agents.get(&agent) else {
        return;
    };
    // Before its first step, a run may yet be refused: the other action keeps its own form.
    if move_progress::out_of_sight(state, agent).is_some_and(|run| {
        let failed = matches!(run.phase, move_progress::Phase::Failed { .. });
        !failed && (run.has_step() || run.to.action == action)
    }) {
        move_progress::reopen(state, drafts, agent);
        return;
    }
    if !offered(state, agent, action) || blocked(state, agent, action).is_some() {
        return;
    }
    let folder = entry.summary.folder.to_string_lossy().into_owned();
    let profile = entry.summary.profile;
    let machine = MachineId::of(agent);
    if state
        .ui
        .pages
        .relocate(agent)
        .is_some_and(|form| form.sending)
    {
        pages::show(state, PageKey::Relocate(agent));
        return;
    }
    let id = state.next_relocate;
    state.next_relocate = id.after();
    state.ui.popover = None;
    pages::replace(
        state,
        Page::Relocate(RelocateForm {
            id,
            agent,
            action,
            machine,
            profile: Some(profile),
            menu: None,
            memory: false,
            suggested: false,
            size: Loadable::NotRequested,
            folder: String::new(),
            size_for: None,
            size_asked: false,
            folders: None,
            sending: false,
            error: None,
        }),
    );
    profiles::check_again(state, machine);
    put_folder(state, drafts, agent, folder);
}

/// The page of a fork or a move under way, or failed, which closed or gave way to another.
pub(super) fn reopen(state: &mut AppState, drafts: &mut Drafts, to: &Destination) {
    if matches!(state.ui.popover, Some(Popover::RowMenu { .. })) {
        state.ui.popover = None;
    }
    if state.ui.selected != Some(to.agent) && state.agents.contains_key(&to.agent) {
        actions::select_agent(state, to.agent);
    }
    let folder = to.folder.to_string_lossy().into_owned();
    pages::replace(
        state,
        Page::Relocate(RelocateForm {
            id: to.form,
            agent: to.agent,
            action: to.action,
            machine: to.machine,
            profile: Some(to.profile),
            menu: None,
            memory: to.memory == MemoryCopy::Copy,
            suggested: false,
            size: Loadable::NotRequested,
            folder: String::new(),
            size_for: None,
            size_asked: false,
            folders: None,
            sending: true,
            error: None,
        }),
    );
    put_folder(state, drafts, to.agent, folder);
}

/// Whether the form is the one of the transfer under way.
pub fn sends(state: &AppState, form: &RelocateForm) -> bool {
    form.sending
        && state
            .transfer
            .as_ref()
            .is_some_and(|run| run.form == form.id)
}

/// Whether the conversation stays where it is, whatever the action: an ACP agent's program forks it
/// only in its own folder and profile.
pub fn stays_in_place(state: &AppState, agent: AgentId) -> bool {
    let entry = state.agents.get(&agent);
    entry.is_some_and(|entry| entry.summary.harness == HarnessKind::Acp)
}

/// Opens or closes one of the dropdowns.
pub fn toggle_menu(state: &mut AppState, menu: RelocateMenu, agent: AgentId) {
    if let Some(form) = state.ui.pages.relocate_mut(agent)
        && !form.sending
    {
        form.menu = if form.menu == Some(menu) {
            None
        } else {
            Some(menu)
        };
        form.folders = None;
    }
}

/// The agent's own machine, marked as such, and the others. One whose daemon cannot take the
/// conversation of the agent's program cannot be picked.
pub fn machines(state: &AppState, agent: AgentId) -> Vec<MachineOption> {
    let own = MachineId::of(agent);
    let machines = machine_terminals::machines_for(state, agent);
    let options = machine_picker::options(state, &machines).into_iter();
    let options = options.map(|mut option| {
        if option.machine == own {
            option.note = Some("this agent’s");
        }
        let goes = can_go(state, agent, option.machine);
        option.or_blocked((!goes).then_some(NOT_FOR_THIS_AGENT))
    });
    options.collect()
}

/// Whether both daemons copy the conversations of the agent's program between machines, when
/// `machine` is not the agent's own.
fn can_go(state: &AppState, agent: AgentId, machine: MachineId) -> bool {
    let own = MachineId::of(agent);
    let Some(entry) = state.agents.get(&agent) else {
        return true;
    };
    let harness = entry.summary.harness;
    machine == own
        || [own, machine]
            .into_iter()
            .all(|machine| harnesses::transfers(state, machine, harness))
}

/// The profiles of the machine chosen. A conversation stays in its harness.
pub fn profile_choices(state: &AppState, form: &RelocateForm) -> Vec<ProfileChoice> {
    let summary = state.agents.get(&form.agent).map(|entry| &entry.summary);
    let own = summary.map(|summary| summary.profile);
    let harness = summary.map(|summary| summary.harness);
    let same_machine = form.machine == MachineId::of(form.agent);
    let stays = stays_in_place(state, form.agent);
    let choices = profiles::labels(state, form.machine)
        .into_iter()
        .map(|label| {
            let runs = profiles::harness(state, form.machine, label.id);
            let is_own = same_machine && own == Some(label.id);
            let blocked = match profiles::billing(state, form.machine, label.id) {
                _ if harness.is_some_and(|harness| harness != runs) => Some(match runs {
                    HarnessKind::ClaudeCode => "runs Claude Code",
                    HarnessKind::Codex => "runs Codex",
                    HarnessKind::Acp => "runs an ACP agent",
                }),
                _ if stays && !is_own => Some(NOT_FOR_THIS_AGENT),
                Billing::NotSignedIn => Some("not signed in"),
                Billing::Plan
                | Billing::Console
                | Billing::Environment
                | Billing::Provider(_)
                | Billing::OwnModels
                | Billing::ModelServer => None,
            };
            ProfileChoice {
                own: is_own,
                blocked,
                label,
            }
        });
    choices.collect()
}

/// Picks the machine the conversation goes to. Each machine has its own profiles and folders, so
/// both choices start again: the profile by its name, and the folder of the project's agent there
/// that did something last.
pub fn pick_machine(
    state: &mut AppState,
    drafts: &mut Drafts,
    machine: MachineId,
    agent: AgentId,
) -> Option<String> {
    let form = state.ui.pages.relocate(agent)?;
    let reachable = machines(state, agent)
        .iter()
        .any(|choice| choice.machine == machine && choice.blocked.is_none());
    if form.sending || !reachable {
        return None;
    }
    if machine == form.machine {
        close_menu(state, agent);
        return None;
    }
    let summary = &state.agents.get(&agent)?.summary;
    let own = machine == MachineId::of(agent);
    let profile = if own {
        Some(summary.profile)
    } else {
        matching_profile(state, summary, machine)
            .or_else(|| only_profile(state, summary.harness, machine))
    };
    let (folder, suggested) = if own {
        (Some(summary.folder.clone()), false)
    } else {
        match machine_terminals::start_folder(state, agent, machine) {
            StartFolder::Project { folder, .. } => (Some(folder), true),
            StartFolder::Home(home) => (home, false),
        }
    };
    let text = folder.map_or_else(String::new, |folder| folder.to_string_lossy().into_owned());
    if let Some(form) = state.ui.pages.relocate_mut(agent) {
        form.machine = machine;
        form.profile = profile;
        form.menu = None;
        form.memory = false;
        form.suggested = suggested;
        form.error = None;
        form.size = Loadable::NotRequested;
        form.size_for = None;
        form.size_asked = false;
    }
    profiles::check_again(state, machine);
    put_folder(state, drafts, agent, text.clone());
    Some(text)
}

/// The profile of `to` named as the agent's is on its machine, whatever its case, else the default
/// one, among those of the agent's harness. One that is not signed in gives way to none.
fn matching_profile(state: &AppState, agent: &AgentSummary, to: MachineId) -> Option<ProfileId> {
    let name = profiles::profile(state, MachineId::of(agent.id), agent.profile)
        .map(|profile| profile.name.to_lowercase());
    let mut labels = profiles::labels(state, to);
    labels.retain(|label| profiles::harness(state, to, label.id) == agent.harness);
    let found = labels
        .iter()
        .find(|label| Some(label.name.to_lowercase()) == name)
        .or_else(|| labels.iter().find(|label| label.id.is_default()))?;
    let signed_in = profiles::billing(state, to, found.id) != Billing::NotSignedIn;
    signed_in.then_some(found.id)
}

/// The one profile of `to` a Codex conversation can go to. No profile of Codex is the machine's
/// default one, which a Claude Code conversation goes to.
fn only_profile(state: &AppState, harness: HarnessKind, to: MachineId) -> Option<ProfileId> {
    if harness != HarnessKind::Codex {
        return None;
    }
    let mut takes = profiles::labels(state, to)
        .into_iter()
        .map(|label| label.id)
        .filter(|&id| {
            profiles::harness(state, to, id) == harness
                && profiles::billing(state, to, id) != Billing::NotSignedIn
        });
    let only = takes.next()?;
    takes.next().is_none().then_some(only)
}

/// The profiles of `machine` arrived: a page without a profile takes the only one there may be now,
/// as after a sign-in. One that has a profile keeps it.
pub(super) fn profiles_listed(state: &mut AppState, machine: MachineId) {
    let waiting: Vec<(AgentId, HarnessKind)> = state
        .agents
        .values()
        .filter(|entry| {
            let form = state.ui.pages.relocate(entry.id());
            form.is_some_and(|form| {
                form.machine == machine && form.profile.is_none() && !form.sending
            })
        })
        .map(|entry| (entry.id(), entry.summary.harness))
        .collect();
    for (agent, harness) in waiting {
        let only = only_profile(state, harness, machine);
        if let Some(form) = state.ui.pages.relocate_mut(agent) {
            form.profile = only;
        }
    }
}

pub fn pick_profile(state: &mut AppState, profile: ProfileId, agent: AgentId) {
    let Some(form) = state.ui.pages.relocate(agent) else {
        return;
    };
    if form.profile == Some(profile) {
        close_menu(state, agent);
        return;
    }
    let allowed = profile_choices(state, form)
        .iter()
        .any(|choice| choice.label.id == profile && choice.blocked.is_none());
    if let Some(form) = state.ui.pages.relocate_mut(agent)
        && allowed
        && !form.sending
    {
        form.profile = Some(profile);
        form.menu = None;
        form.error = None;
    }
}

pub fn toggle_memory(state: &mut AppState, agent: AgentId) {
    if let Some(form) = state.ui.pages.relocate_mut(agent)
        && !form.sending
    {
        form.memory = !form.memory;
    }
}

/// Puts `text` in the folder field, with no list under it.
fn put_folder(state: &mut AppState, drafts: &mut Drafts, agent: AgentId, text: String) {
    if let Some(form) = state.ui.pages.relocate_mut(agent) {
        form.folders = None;
        form.folder.clone_from(&text);
    }
    let draft = drafts.folder_mut(FieldOwner::Relocate(agent));
    draft.text = text;
    draft.highlighted = None;
}

/// The folder field's text changed: typed, or taken from the list.
pub fn folder_changed(state: &mut AppState, drafts: &Drafts, agent: AgentId) {
    let text = drafts.folder(FieldOwner::Relocate(agent));
    if let Some(form) = state.ui.pages.relocate_mut(agent)
        && form.folder != text
    {
        text.clone_into(&mut form.folder);
        form.suggested = false;
        form.error = None;
    }
}

/// Which rows change.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Changed {
    pub machine: bool,
    pub profile: bool,
    pub folder: bool,
}

impl Changed {
    pub fn any(self) -> bool {
        self.machine || self.profile || self.folder
    }
}

pub fn changed(state: &AppState, form: &RelocateForm, folder: &str) -> Changed {
    let Some(entry) = state.agents.get(&form.agent) else {
        return Changed::default();
    };
    let summary = &entry.summary;
    let own_machine = MachineId::of(form.agent);
    let machine = form.machine != own_machine;
    let style = folder_field::style(state, FieldOwner::Relocate(form.agent));
    let same_folder = style.same_path(
        &style.resolve(folder.trim(), ""),
        &summary.folder.to_string_lossy(),
    );
    let name_on = |machine, profile| {
        profiles::profile(state, machine, profile).map(|profile| profile.name.to_lowercase())
    };
    // Each machine has its own profiles: one of the same name reads as the same one.
    let profile = if machine {
        let to = form
            .profile
            .and_then(|profile| name_on(form.machine, profile));
        to != name_on(own_machine, summary.profile)
    } else {
        form.profile != Some(summary.profile)
    };
    Changed {
        machine,
        profile,
        folder: machine || !same_folder,
    }
}

/// Why the page's button does nothing, for its tooltip.
pub fn submit_blocked(state: &AppState, form: &RelocateForm, folder: &str) -> Option<&'static str> {
    let answers = [MachineId::of(form.agent), form.machine]
        .into_iter()
        .all(|machine| {
            state
                .machines
                .get(machine)
                .is_some_and(|known| known.is_connected())
        });
    if !answers {
        return Some("The machine does not answer");
    }
    if !can_go(state, form.agent, form.machine) {
        return Some("The conversation cannot go to that machine");
    }
    if let Some(reason) = no_profile(state, form) {
        return Some(reason);
    }
    if !profile_stands(state, form) {
        return Some("Pick a profile that is signed in");
    }
    if stays_in_place(state, form.agent) && changed(state, form, folder).any() {
        return Some(FORKS_IN_PLACE);
    }
    if let Some(reason) = blocked(state, form.agent, form.action) {
        return Some(reason);
    }
    if form.action == RelocateAction::Fork {
        return None;
    }
    (!changed(state, form, folder).any())
        .then_some("Pick another machine, profile or folder to move to")
}

/// Says that the machine chosen has profiles, but none of the agent's program: there is nothing to
/// pick, signed in or not.
fn no_profile(state: &AppState, form: &RelocateForm) -> Option<&'static str> {
    let harness = state.agents.get(&form.agent)?.summary.harness;
    let choices = profile_choices(state, form);
    let runs =
        |choice: &ProfileChoice| profiles::harness(state, form.machine, choice.label.id) == harness;
    if choices.is_empty() || choices.iter().any(runs) {
        return None;
    }
    Some(match harness {
        HarnessKind::ClaudeCode => "The machine has no Claude Code profile",
        HarnessKind::Codex => "The machine has no Codex profile",
        HarnessKind::Acp => "The machine has no profile for an ACP agent",
    })
}

/// Whether the profile chosen can still be picked: it may have gone, or signed out, since. The
/// agent's own stays possible signed out.
fn profile_stands(state: &AppState, form: &RelocateForm) -> bool {
    let Some(profile) = form.profile else {
        return false;
    };
    let choices = profile_choices(state, form);
    choices.is_empty()
        || choices
            .iter()
            .any(|choice| choice.label.id == profile && (choice.own || choice.blocked.is_none()))
}

/// The words under the folder: why it cannot change, or "another calc-parser agent works there"
/// while it is the one suggested.
pub fn folder_hint(state: &AppState, form: &RelocateForm) -> Option<String> {
    if stays_in_place(state, form.agent) {
        return Some(FORKS_IN_PLACE.to_owned());
    }
    if !form.suggested {
        return None;
    }
    let entry = state.agents.get(&form.agent)?;
    let project = projects::look(state, &projects::project_of(state, entry)).name;
    Some(format!("Suggested: another {project} agent works there"))
}

/// What the page says the fork or the move takes along.
pub fn what_happens(state: &AppState, form: &RelocateForm, folder: &str) -> WhatHappens {
    let changed = changed(state, form, folder);
    let size = form.size.loaded().copied();
    let moves = form.action == RelocateAction::Move;
    let summary = state.agents.get(&form.agent).map(|entry| &entry.summary);
    let harness = summary.map_or(HarnessKind::ClaudeCode, |summary| summary.harness);
    let claude = harness == HarnessKind::ClaudeCode;
    let codex = harness == HarnessKind::Codex;
    let mut goes = vec![Line::new(&conversation_words(changed, size))];
    if claude {
        goes.push(Line::new("Subagents and saved outputs"));
    }
    goes.push(Line::new(match harness {
        HarnessKind::ClaudeCode | HarnessKind::Codex => "Model and permission mode",
        HarnessKind::Acp => "Model and settings",
    }));
    if moves {
        goes.push(Line::new(if changed.machine {
            "Title and project"
        } else {
            "Title, project and sidebar place"
        }));
    }
    let scheduled = scheduled_line(state, form.agent);
    if moves && let Some(line) = &scheduled {
        goes.push(Line::new(line));
    }
    let mut stays = Vec::new();
    if !moves && let Some(line) = &scheduled {
        stays.push(Line::new(line));
    }
    if changed.machine {
        stays.push(files_line(state, form));
        stays.push(Line::new("Settings, MCP servers, terminals"));
        let bypasses =
            summary.is_some_and(|summary| summary.mode == PermissionMode::BypassPermissions);
        if bypasses {
            stays.push(Line::new(if codex {
                "Full access: it starts in “Ask first”"
            } else {
                "Bypass permissions: it starts in the default mode"
            }));
        }
    } else if changed.profile {
        stays.push(Line::new("Settings, skills and plugins"));
        stays.push(Line::new("MCP logins"));
    }
    // Codex keeps a subagent's conversation as one of its own, beside the agent's.
    // What an ACP agent's program repeats of a conversation has none.
    if codex && (changed.machine || changed.profile) || harness == HarnessKind::Acp {
        stays.push(Line::new("Subagents’ conversations"));
    }
    if moves {
        stays.push(background_line(
            if codex {
                "Background tasks"
            } else {
                "Background tasks and scheduled jobs"
            },
            summary.map_or(0, |summary| summary.background_running.into()),
        ));
    } else if !claude {
        // The agent keeps them, so none stops.
        stays.push(Line::new("Background tasks"));
    }
    if claude {
        stays.push(Line::new("Rewind points"));
    }
    let note = if changed.machine {
        Some("The agent may still look for paths of the old machine.")
    } else if changed.profile {
        Some("The first message there re-reads the whole conversation, without the cache.")
    } else {
        None
    };
    let memory = size
        .filter(|size| size.notes == Notes::Apart && changed.any())
        .map(|_| {
            if changed.machine {
                "notes may name paths of the old machine"
            } else if changed.profile {
                "notes the other profile already has stay as they are"
            } else {
                "notes the other folder already has stay as they are"
            }
        });
    WhatHappens {
        goes,
        stays,
        note,
        memory,
    }
}

/// "2 messages to send later", which a move takes along and a fork leaves here. Without the
/// agent's details, the summary says only that there is one or more.
fn scheduled_line(state: &AppState, agent: AgentId) -> Option<String> {
    let entry = state.agents.get(&agent)?;
    match entry.scheduled_prompts().len() {
        0 => entry
            .summary
            .next_scheduled_at
            .map(|_| "Messages to send later".to_owned()),
        count => Some(format::count(
            count,
            "message to send later",
            "messages to send later",
        )),
    }
}

fn conversation_words(changed: Changed, size: Option<ConversationSize>) -> String {
    match size {
        Some(size) if changed.machine => {
            format!("Conversation ({})", format::bytes(size.bytes))
        }
        _ => "Conversation".to_owned(),
    }
}

/// The files of the agent's checkout, which no move takes.
fn files_line(state: &AppState, form: &RelocateForm) -> Line {
    let branch = state.agents.get(&form.agent).and_then(git::branch_summary);
    let mut parts = Vec::new();
    if let Some(branch) = branch {
        let checkout = branch.checkout;
        let files = checkout.files.len();
        if files > 0 {
            let more = or_more(checkout.completeness);
            parts.push(format!("{files}{more} uncommitted"));
        }
        // A new branch has no upstream yet: its commits are those the remote lacks.
        let (ahead, more) = match (&checkout.branch.upstream, &checkout.remote) {
            (Some(upstream), _) => (usize::try_from(upstream.ahead).unwrap_or(usize::MAX), ""),
            (None, Some(remote)) => (remote.unpushed.len(), or_more(remote.unpushed_completeness)),
            (None, None) => (0, ""),
        };
        if ahead > 0 {
            let commits = if ahead == 1 && more.is_empty() {
                "commit"
            } else {
                "commits"
            };
            parts.push(format!("{ahead}{more} {commits} not pushed"));
        }
    }
    Line {
        text: if parts.is_empty() { "Files" } else { "Files:" }.to_owned(),
        warning: (!parts.is_empty()).then(|| parts.join(", ")),
    }
}

fn or_more(completeness: Completeness) -> &'static str {
    match completeness {
        Completeness::Complete => "",
        Completeness::Truncated => "+",
    }
}

/// What the agent's process takes with it as it stops.
fn background_line(text: &str, running: u32) -> Line {
    match running {
        0 => Line::new(text),
        1 => Line {
            text: format!("{text}:"),
            warning: Some("1 task stops".to_owned()),
        },
        running => Line {
            text: format!("{text}:"),
            warning: Some(format!("{running} tasks stop")),
        },
    }
}

/// Sends the fork or the move. A path that is not absolute stays in the field, and the page says
/// why: the daemon would refuse it.
pub fn submit(state: &mut AppState, drafts: &Drafts, agent: AgentId) -> Vec<Outgoing> {
    let owner = FieldOwner::Relocate(agent);
    let text = drafts.folder(owner).trim().to_owned();
    let typed = folder_field::typed(state, drafts, owner);
    let Some(form) = state.ui.pages.relocate(agent) else {
        return Vec::new();
    };
    if form.sending || submit_blocked(state, form, &text).is_some() {
        return Vec::new();
    }
    let memory = what_happens(state, form, &text).memory.is_some() && form.memory;
    let Some(form) = state.ui.pages.relocate_mut(agent) else {
        return Vec::new();
    };
    let folder = match typed {
        Ok(folder) => folder,
        Err(error) => {
            form.error = Some(error.to_owned());
            return Vec::new();
        }
    };
    let Some(profile) = form.profile else {
        return Vec::new();
    };
    form.error = None;
    form.menu = None;
    form.folders = None;
    let memory = if memory {
        MemoryCopy::Copy
    } else {
        MemoryCopy::Leave
    };
    let (id, agent, action, machine) = (form.id, form.agent, form.action, form.machine);
    let to = Destination {
        form: id,
        agent,
        action,
        machine,
        profile,
        folder: folder.clone(),
        memory,
    };
    let stops = state
        .agents
        .get(&agent)
        .is_some_and(|entry| entry.summary.status != AgentStatus::Exited);
    let busy = if machine == MachineId::of(agent) {
        // The daemon names the agent and the action in its progress: one such run at a time.
        state
            .local_moves
            .iter()
            .any(|run| run.to.agent == agent && run.to.action == action)
            .then_some("This conversation is on its way already: wait for it.")
    } else {
        // One at a time: the other goes on under its own page.
        state
            .transfer
            .is_some()
            .then_some("Another conversation is on its way: wait for it.")
    };
    let Some(form) = state.ui.pages.relocate_mut(agent) else {
        return Vec::new();
    };
    if let Some(busy) = busy {
        form.error = Some(busy.to_owned());
        return Vec::new();
    }
    form.sending = true;
    // A new try takes the place of the failure.
    state.failed_moves.retain(|run| run.to.agent != agent);
    if machine != MachineId::of(agent) {
        let mut run = TransferRun::new(id, agent, action, machine, profile, folder, memory);
        run.stops = stops;
        state.transfer = Some(run);
        return transfer::needed_requests(state);
    }
    state.local_moves.push(LocalRun {
        to,
        progress: None,
        step_since: None,
    });
    let params = PlaceParams {
        agent,
        folder,
        profile: Some(profile),
        memory,
    };
    let request = match action {
        RelocateAction::Fork => Request::AgentFork(params),
        RelocateAction::Move => Request::AgentChangeFolder(params),
    };
    vec![Outgoing {
        request,
        purpose: Purpose::Relocate { form: id, action },
        to: machine,
    }]
}

/// Cancel or Give up: a transfer under way is given up, and any other form's tab closes. A fork
/// or a move on the agent's own machine cannot be given up: it goes on.
pub fn cancel(state: &mut AppState, agent: AgentId) -> Vec<Outgoing> {
    if let Some(form) = state.ui.pages.relocate(agent) {
        if sends(state, form) {
            transfer::cancel(state);
            return transfer::needed_requests(state);
        }
        pages::close(state, PageKey::Relocate(agent));
    }
    Vec::new()
}

pub fn close_menu(state: &mut AppState, agent: AgentId) {
    if let Some(form) = state.ui.pages.relocate_mut(agent)
        && form.menu.is_some()
    {
        form.menu = None;
    }
}

/// A click elsewhere in the page: closes its dropdown, and the list under the folder field, in
/// whose place "What happens" shows again.
pub fn close_lists(state: &mut AppState, agent: AgentId) {
    if let Some(form) = state.ui.pages.relocate_mut(agent) {
        form.menu = None;
        form.folders = None;
    }
}

/// Hide: the tab closes, and the fork or the move goes on. The agent's row and the bar above its
/// composer show how far it is.
pub fn hide(state: &mut AppState, agent: AgentId) {
    if state
        .ui
        .pages
        .relocate(agent)
        .is_some_and(|form| form.sending)
    {
        pages::close(state, PageKey::Relocate(agent));
    }
}

/// Close, under a failure: the tab closes, and the agent's bar no longer shows it.
pub fn dismiss_failure(state: &mut AppState, agent: AgentId) {
    if state.ui.pages.relocate(agent).is_some() {
        move_progress::dismiss(state, agent);
    }
}

/// The daemon answered. Success closes the page and opens a fork, or, with the page hidden,
/// says so in a note. A refusal before the first step keeps the form open with the daemon's
/// reason, and a failure after it shows on its step. With the page hidden, a note says why.
pub fn answered(
    state: &mut AppState,
    form: FormId,
    action: RelocateAction,
    result: Result<ResponseBody, transfer::Failed>,
) {
    let run = state
        .local_moves
        .iter()
        .position(|run| run.to.form == form)
        .map(|at| state.local_moves.remove(at));
    let from = run.as_ref().map(|run| run.to.agent);
    let hidden = !move_progress::shows(state, form);
    let failed = match (action, result) {
        (RelocateAction::Fork, Ok(ResponseBody::AgentStarted { agent })) => {
            close(state, form);
            ended_out_of_sight(state, run.as_ref(), hidden);
            if let Some(from) = from.filter(|_| !hidden) {
                move_progress::go_on(state, from, agent);
            }
            return;
        }
        (RelocateAction::Move, Ok(ResponseBody::Done)) => {
            close(state, form);
            ended_out_of_sight(state, run.as_ref(), hidden);
            return;
        }
        (_, Ok(other)) => transfer::Failed {
            message: format!("unexpected answer {other:?}"),
            unanswered: false,
        },
        (_, Err(failed)) => failed,
    };
    let failed_run = run.and_then(|run| run.failed(&failed, hidden));
    show_failure(state, form, action, &failed, failed_run);
}

/// "Moved to …/shop", for a fork or a move that ended while its page was hidden.
fn ended_out_of_sight(state: &mut AppState, run: Option<&LocalRun>, hidden: bool) {
    if let Some(run) = run.filter(|_| hidden) {
        let done = move_progress::done_words(state, &run.to);
        state.ui.inform(done);
    }
}

/// "The conversation was not moved", or "may have moved" when the daemon got the request and
/// never answered.
pub fn not_done_words(action: RelocateAction, unsure: bool) -> &'static str {
    match (action, unsure) {
        (RelocateAction::Fork, false) => "The conversation was not forked",
        (RelocateAction::Move, false) => "The conversation was not moved",
        (RelocateAction::Fork, true) => "The conversation may have been forked",
        (RelocateAction::Move, true) => "The conversation may have moved",
    }
}

/// Says why the fork or the move failed: on its step when one had started, else in the page
/// or, once it closed, in a note.
pub(super) fn show_failure(
    state: &mut AppState,
    id: FormId,
    action: RelocateAction,
    failure: &transfer::Failed,
    failed: Option<FailedRun>,
) {
    let not_done = not_done_words(action, failure.unanswered);
    let message = format!("{not_done}. {}", format::sentence(&failure.message));
    let on_step = failed.is_some();
    if let Some(failed) = failed {
        move_progress::keep_failure(state, failed);
    }
    // The form of a failure on a step stays as it was sent: Close is all it offers.
    if let Some(form) = state.ui.pages.relocates_mut().find(|form| form.id == id) {
        if !on_step {
            form.sending = false;
            form.error = Some(message);
        }
    } else {
        state.ui.report(message);
    }
}

/// Closes the tab of the form `id`, if it is still open.
pub(super) fn close(state: &mut AppState, id: FormId) {
    let agent = state
        .ui
        .pages
        .relocates()
        .find(|form| form.id == id)
        .map(|form| form.agent);
    if let Some(agent) = agent {
        pages::close(state, PageKey::Relocate(agent));
    }
}

/// Asks for the conversation's size and notes, for the place each form names.
pub fn size_requests(state: &mut AppState) -> Vec<Outgoing> {
    let agents: Vec<AgentId> = state.ui.pages.relocates().map(|form| form.agent).collect();
    agents
        .into_iter()
        .filter_map(|agent| size_request(state, agent))
        .collect()
}

fn size_request(state: &mut AppState, agent: AgentId) -> Option<Outgoing> {
    // The size is that of a copy the daemon makes, and an ACP agent's program keeps its files to
    // itself.
    if stays_in_place(state, agent) {
        return None;
    }
    let style = folder_field::style(state, FieldOwner::Relocate(agent));
    let form = state.ui.pages.relocate_mut(agent)?;
    let folder = form.folder.trim().to_owned();
    let own = MachineId::of(form.agent);
    let here = form.machine == own;
    let wanted = SizeFor {
        machine: form.machine,
        // Any place of another machine gives the same answer.
        profile: form.profile.filter(|_| here),
        folder: if here { folder.clone() } else { String::new() },
    };
    let asks = !form.sending
        && !form.size_asked
        && form.size_for.as_ref() != Some(&wanted)
        && (!here || (form.profile.is_some() && style.is_absolute(&folder)));
    if !asks || !state.machines.get(own)?.is_connected() {
        return None;
    }
    let form = state.ui.pages.relocate_mut(agent)?;
    let to = form
        .profile
        .filter(|_| here)
        .map(|profile| ConversationPlace {
            folder: PathBuf::from(style.resolve(&folder, "")),
            profile,
        });
    // The answer for the last place shows until the next comes, so that nothing jumps.
    if form.size.loaded().is_none() {
        form.size = Loadable::Loading;
    }
    form.size_asked = true;
    form.size_for = Some(wanted.clone());
    Some(Outgoing {
        request: Request::AgentConversation(ConversationParams {
            agent: form.agent,
            to,
        }),
        purpose: Purpose::ConversationSize {
            form: form.id,
            place: wanted,
        },
        to: own,
    })
}

/// A daemon that cannot say leaves the size out. One that was not connected is asked again.
pub fn size_arrived(
    state: &mut AppState,
    id: FormId,
    place: &SizeFor,
    result: Result<ResponseBody, Loadable<ConversationSize>>,
) {
    if let Some(form) = state.ui.pages.relocates_mut().find(|form| form.id == id)
        && form.size_for.as_ref() == Some(place)
    {
        form.size_asked = false;
        form.size = match result {
            Ok(ResponseBody::Conversation(size)) => Loadable::Loaded(size),
            Ok(other) => Loadable::Failed(format!("unexpected answer {other:?}")),
            Err(failed) => failed,
        };
        if form.size == Loadable::NotRequested {
            form.size_for = None;
        }
    }
}

/// "…/calc-parser": the last part of a long path, whose whole the tooltip shows.
pub fn short_folder(folder: &Path) -> String {
    let style = PathStyle::of(folder);
    let text = folder.to_string_lossy();
    match style.file_name(&text) {
        Some(name) if style.depth(&text) > 1 => format!("…{}{name}", style.separator()),
        _ => path_style::shown(folder),
    }
}

#[cfg(test)]
mod tests {
    use cockpit_protocol::{
        AgentDetails, BranchState, CheckoutKind, CheckoutState, ClaudeRoute, CommitHash,
        CredentialSource, EnvironmentCredentials, Event, EventRecord, FileChange, FileStatus,
        GitStatus, HarnessInfo, ModelServerLogin, Profile, ProfileState, Remote, Repository,
        ScheduledPrompt, ScheduledPromptId, SendTrigger, Seq, SessionId, SignIn, Timestamp,
        Upstream,
    };

    use super::*;
    use crate::daemon_label::DaemonLabel;
    use crate::state::app_state::{AgentEntry, MachineState};
    use crate::state::docks::Dock;
    use crate::state::fixtures::{
        MACHINE, acp_state, codex_state, codex_state_on_an_older_daemon, profile_of, state_with,
        summary, the_machine_mut,
    };
    use crate::state::requests::needed_requests;
    use crate::state::{ConnectionState, apply};

    const SERVER: MachineId = MachineId::new(1);

    fn agent() -> AgentId {
        AgentId::new(1)
    }

    fn profile(id: u32, name: &str) -> Profile {
        Profile {
            id: ProfileId::new(id),
            name: name.to_owned(),
            folder: PathBuf::from(format!("/home/dev/.claude-{id}")),
            credentials: CredentialSource::SignIn,
            harness: HarnessKind::ClaudeCode,
            program: None,
            model_server: None,
            model_server_login: ModelServerLogin::Placeholder,
        }
    }

    fn set_profiles(known: &mut MachineState, profiles: &[(Profile, SignIn)]) {
        known.profiles = profiles
            .iter()
            .map(|(profile, _)| profile.clone())
            .collect();
        known.sign_ins.states = profiles
            .iter()
            .map(|(profile, sign_in)| {
                let state = ProfileState {
                    profile: profile.clone(),
                    sign_in: *sign_in,
                    sign_in_command: String::new(),
                    console_sign_in_command: None,
                    login: None,
                    spend: None,
                    route: ClaudeRoute::Anthropic,
                };
                (profile.id, state)
            })
            .collect();
    }

    #[test]
    fn an_agent_whose_program_cannot_fork_or_move_gets_no_page() {
        let with_session = || {
            let mut idle = summary(1, AgentStatus::Idle);
            idle.session = Some(SessionId::new("s-1".to_owned()));
            vec![idle]
        };
        let opens = |mut state: AppState, action| {
            let offered = offered(&state, agent(), action);
            open(&mut state, &mut Drafts::default(), agent(), action);
            (offered, state.ui.pages.relocate(agent()).is_some())
        };

        for action in [RelocateAction::Fork, RelocateAction::Move] {
            assert_eq!(opens(state_with(with_session()), action), (true, true));
            assert_eq!(opens(codex_state(with_session()), action), (true, true));
            let older = codex_state_on_an_older_daemon(with_session());
            assert_eq!(opens(older, action), (false, false));
        }
    }

    /// An idle agent of an ACP program, on a machine with another profile of the same program.
    fn acp_agent() -> AppState {
        let mut first = summary(1, AgentStatus::Idle);
        first.folder = PathBuf::from("/work/shop");
        first.session = Some(SessionId::new("session-1".to_owned()));
        let mut state = acp_state("opencode acp", vec![first]);
        let known = the_machine_mut(&mut state);
        known.connection = ConnectionState::Connected;
        let own = known.profiles[0].clone();
        let other = Profile {
            id: ProfileId::new(2),
            name: "Side".to_owned(),
            ..own.clone()
        };
        set_profiles(known, &[(own, SignIn::SignedIn), (other, SignIn::SignedIn)]);
        state
    }

    #[test]
    fn an_acp_agent_forks_only_where_it_is_and_does_not_move() {
        let mut state = acp_agent();
        open(
            &mut state,
            &mut Drafts::default(),
            agent(),
            RelocateAction::Move,
        );
        assert!(state.ui.pages.relocate(agent()).is_none());
        let mut drafts = opened(&mut state, RelocateAction::Fork);

        let choices = profile_choices(&state, &form(&state));
        pick_profile(&mut state, ProfileId::new(2), agent());
        let blocked: Vec<_> = choices.iter().map(|choice| choice.blocked).collect();
        assert_eq!(blocked, [None, Some(NOT_FOR_THIS_AGENT)]);
        assert_eq!(form(&state).profile, Some(ProfileId::DEFAULT));
        assert_eq!(size_requests(&mut state), []);
        let open = form(&state);
        assert_eq!(folder_hint(&state, &open).as_deref(), Some(FORKS_IN_PLACE));
        assert_eq!(
            submit_blocked(&state, &open, "/work/other"),
            Some(FORKS_IN_PLACE)
        );

        type_text(&mut state, &mut drafts, "/work/shop");
        let sent = submit(&mut state, &drafts, agent());
        assert!(matches!(
            sent.as_slice(),
            [Outgoing { request: Request::AgentFork(params), .. }]
                if params.folder == Path::new("/work/shop")
                    && params.profile == Some(ProfileId::DEFAULT)
        ));
    }

    #[test]
    fn a_program_that_cannot_fork_shows_the_action_with_the_reason() {
        let mut state = acp_agent();
        opened(&mut state, RelocateAction::Fork);
        let open_form = form(&state);
        let mut with = |support: Option<ForkSupport>| {
            if let Some(entry) = state.agents.get_mut(&agent()) {
                entry.summary.fork_support = support;
            }
            (
                offered(&state, agent(), RelocateAction::Fork),
                blocked(&state, agent(), RelocateAction::Fork),
                submit_blocked(&state, &open_form, "/work/shop"),
            )
        };

        assert_eq!(with(None), (true, None, None));
        assert_eq!(with(Some(ForkSupport::Supported)), (true, None, None));
        let reason = Some("This program cannot fork a conversation");
        assert_eq!(with(Some(ForkSupport::Unsupported)), (true, reason, reason));

        cancel(&mut state, agent());
        opened(&mut state, RelocateAction::Fork);
        assert!(state.ui.pages.relocate(agent()).is_none());
    }

    #[test]
    fn an_acp_agents_fork_says_what_goes_along() {
        let mut state = acp_agent();
        opened(&mut state, RelocateAction::Fork);

        let what = what_happens(&state, &form(&state), "/work/shop");

        assert_eq!(texts(&what.goes), ["Conversation", "Model and settings"]);
        assert_eq!(
            texts(&what.stays),
            ["Subagents’ conversations", "Background tasks"]
        );
        assert_eq!((what.note, what.memory), (None, None));
    }

    /// An idle agent in `/work/shop`, with a session, on a machine with two profiles.
    fn state() -> AppState {
        let mut first = summary(1, AgentStatus::Idle);
        first.folder = PathBuf::from("/work/shop");
        first.session = Some(SessionId::new("session-1".to_owned()));
        let mut state = state_with(vec![first]);
        let known = the_machine_mut(&mut state);
        known.connection = ConnectionState::Connected;
        set_profiles(
            known,
            &[
                (profile(0, "Personal"), SignIn::SignedIn),
                (profile(2, "Work"), SignIn::SignedIn),
                (profile(3, "Lab"), SignIn::NotSignedIn),
            ],
        );
        state
    }

    /// [`state`], and a server whose default profile is "Main", with a "personal" one too.
    fn with_server() -> AppState {
        let mut state = state();
        state.machines.insert(
            SERVER,
            MachineState::new(DaemonLabel::ssh("devbox".to_owned())),
        );
        let known = state.machines.get_mut(SERVER).unwrap();
        known.connection = ConnectionState::Connected;
        known.terminals.home = Some(PathBuf::from("/home/dev"));
        set_profiles(
            known,
            &[
                (profile(0, "Main"), SignIn::SignedIn),
                (profile(5, "personal"), SignIn::SignedIn),
            ],
        );
        state
    }

    fn opened(state: &mut AppState, action: RelocateAction) -> Drafts {
        let mut drafts = Drafts::default();
        open(state, &mut drafts, agent(), action);
        drafts
    }

    /// The form of the page that has the focus.
    fn form(state: &AppState) -> RelocateForm {
        let Some(PageKey::Relocate(agent)) = state.ui.pages.focused() else {
            panic!("no move page has the focus: {:?}", state.ui.pages.focused());
        };
        state.ui.pages.relocate(agent).unwrap().clone()
    }

    fn folder(drafts: &Drafts) -> &str {
        drafts.folder(FieldOwner::Relocate(agent()))
    }

    /// Answers the size asked for last.
    fn size_comes(state: &mut AppState, result: Result<ConversationSize, &str>) {
        let _ = needed_requests(state);
        let open = form(state);
        let place = open.size_for.clone().unwrap();
        let result = result
            .map(ResponseBody::Conversation)
            .map_err(|message| Loadable::Failed(message.to_owned()));
        size_arrived(state, open.id, &place, result);
    }

    /// Answers the fork or the move the focused page sent.
    fn answer(state: &mut AppState, action: RelocateAction, result: Result<ResponseBody, &str>) {
        let id = form(state).id;
        answered(state, id, action, result.map_err(transfer::Failed::refused));
    }

    fn type_text(state: &mut AppState, drafts: &mut Drafts, text: &str) {
        drafts.folder_mut(FieldOwner::Relocate(agent())).text = text.to_owned();
        folder_changed(state, drafts, agent());
    }

    #[test]
    fn the_page_opens_on_the_agents_own_place() {
        let mut state = state();

        let drafts = opened(&mut state, RelocateAction::Move);

        let form = form(&state);
        assert_eq!(folder(&drafts), "/work/shop");
        assert_eq!(form.machine, MACHINE);
        assert_eq!(form.profile, Some(ProfileId::DEFAULT));
        assert!(!changed(&state, &form, "/work/shop").any());
        assert!(!changed(&state, &form, "/work/shop/").any());
    }

    #[test]
    fn a_move_needs_a_change_and_a_fork_does_not() {
        let mut state = state();
        let mut drafts = opened(&mut state, RelocateAction::Move);

        assert!(submit_blocked(&state, &form(&state), "/work/shop").is_some());
        assert!(submit(&mut state, &drafts, agent()).is_empty());
        type_text(&mut state, &mut drafts, "/work/shop_fix");
        assert_eq!(
            submit_blocked(&state, &form(&state), "/work/shop_fix"),
            None
        );

        let drafts = opened(&mut state, RelocateAction::Fork);
        assert_eq!(submit(&mut state, &drafts, agent()).len(), 1);
    }

    #[test]
    fn a_working_or_waiting_agent_forks_but_does_not_move_and_no_session_does_neither() {
        let mut state = state();
        if let Some(entry) = state.agents.get_mut(&agent()) {
            entry.summary.status = AgentStatus::Working;
        }
        assert_eq!(blocked(&state, agent(), RelocateAction::Fork), None);
        assert!(blocked(&state, agent(), RelocateAction::Move).is_some());

        if let Some(entry) = state.agents.get_mut(&agent()) {
            entry.summary.status = AgentStatus::NeedsYou;
            entry.summary.pending_count = 1;
        }
        assert!(blocked(&state, agent(), RelocateAction::Move).is_some());

        // It waits for a sign-in, which another profile has.
        if let Some(entry) = state.agents.get_mut(&agent()) {
            entry.summary.pending_count = 0;
        }
        assert_eq!(blocked(&state, agent(), RelocateAction::Move), None);

        if let Some(entry) = state.agents.get_mut(&agent()) {
            entry.summary.session = None;
        }
        assert!(blocked(&state, agent(), RelocateAction::Fork).is_some());
    }

    #[test]
    fn a_fork_without_its_own_session_forks_but_does_not_move() {
        let mut state = state();
        if let Some(entry) = state.agents.get_mut(&agent()) {
            entry.summary.session_use = SessionUse::Fork;
        }

        assert_eq!(blocked(&state, agent(), RelocateAction::Fork), None);
        assert_eq!(
            blocked(&state, agent(), RelocateAction::Move),
            Some("Send the fork a message before moving it")
        );
    }

    #[test]
    fn a_fork_moves_once_it_has_its_own_session() {
        let mut state = state();
        let mut drafts = Drafts::default();
        if let Some(entry) = state.agents.get_mut(&agent()) {
            entry.summary.session_use = SessionUse::Fork;
        }
        let mut own = state.agents[&agent()].summary.clone();
        own.session = Some(SessionId::new("session-2".to_owned()));
        own.session_use = SessionUse::Own;

        apply::apply(
            &mut state,
            &mut drafts,
            EventRecord {
                seq: Seq::new(1),
                event: Event::AgentUpdated(own),
            },
            MACHINE,
        );

        assert_eq!(blocked(&state, agent(), RelocateAction::Move), None);
    }

    #[test]
    fn a_submit_sends_the_place_once_and_a_relative_path_stays() {
        let mut state = state();
        let mut drafts = opened(&mut state, RelocateAction::Fork);
        type_text(&mut state, &mut drafts, "shop_fix");
        assert!(submit(&mut state, &drafts, agent()).is_empty());
        assert!(form(&state).error.is_some());

        type_text(&mut state, &mut drafts, "/work/shop_fix/");
        pick_profile(&mut state, ProfileId::new(2), agent());
        let sent = submit(&mut state, &drafts, agent());
        let again = submit(&mut state, &drafts, agent());

        assert!(matches!(
            sent.as_slice(),
            [Outgoing {
                request: Request::AgentFork(PlaceParams { folder, profile: Some(profile), .. }),
                purpose: Purpose::Relocate { action: RelocateAction::Fork, .. },
                ..
            }] if folder == &PathBuf::from("/work/shop_fix") && *profile == ProfileId::new(2)
        ));
        assert!(again.is_empty(), "one request at a time");
    }

    #[test]
    fn a_lost_answer_before_any_step_says_the_fork_may_have_happened() {
        let mut state = state();
        let mut drafts = opened(&mut state, RelocateAction::Fork);
        type_text(&mut state, &mut drafts, "/work/other");
        let _ = submit(&mut state, &drafts, agent());
        let id = form(&state).id;

        let lost = transfer::Failed {
            message: "the connection was lost".to_owned(),
            unanswered: true,
        };
        answered(&mut state, id, RelocateAction::Fork, Err(lost));

        assert_eq!(
            form(&state).error.as_deref(),
            Some("The conversation may have been forked. The connection was lost.")
        );
    }

    #[test]
    fn a_fork_opens_and_a_refusal_keeps_the_page() {
        let mut state = state();
        let mut drafts = opened(&mut state, RelocateAction::Move);
        type_text(&mut state, &mut drafts, "/work/other");
        let _ = submit(&mut state, &drafts, agent());

        answer(&mut state, RelocateAction::Move, Err("no such folder"));
        let refused = form(&state);
        assert!(!refused.sending);
        assert_eq!(
            refused.error.as_deref(),
            Some("The conversation was not moved. No such folder.")
        );
        assert!(state.ui.errors.is_empty(), "the page says it, not a note");

        answer(
            &mut state,
            RelocateAction::Fork,
            Ok(ResponseBody::AgentStarted { agent: agent() }),
        );
        assert_eq!(state.ui.pages.relocate(agent()), None);
        assert_eq!(state.ui.selected, Some(agent()));
    }

    #[test]
    fn a_profile_that_is_not_signed_in_cannot_be_picked() {
        let mut state = state();
        opened(&mut state, RelocateAction::Move);

        let choices = profile_choices(&state, &form(&state));
        pick_profile(&mut state, ProfileId::new(3), agent());

        let blocked: Vec<_> = choices.iter().map(|choice| choice.blocked).collect();
        assert_eq!(blocked, [None, None, Some("not signed in")]);
        assert!(choices[0].own && !choices[1].own);
        assert_eq!(form(&state).profile, Some(ProfileId::DEFAULT));
    }

    /// A move to another machine stops the agent before that machine's daemon refuses it.
    #[test]
    fn a_conversation_goes_only_to_a_profile_of_its_harness() {
        let mut state = with_server();
        let known = state.machines.get_mut(SERVER).unwrap();
        set_profiles(
            known,
            &[
                (profile(0, "Main"), SignIn::SignedIn),
                (
                    profile_of(HarnessKind::Codex, 5, "personal"),
                    SignIn::SignedIn,
                ),
            ],
        );
        let mut drafts = opened(&mut state, RelocateAction::Move);

        pick_machine(&mut state, &mut drafts, SERVER, agent());
        let taken = form(&state).profile;
        let choices = profile_choices(&state, &form(&state));
        pick_profile(&mut state, ProfileId::new(5), agent());

        let blocked: Vec<_> = choices.iter().map(|choice| choice.blocked).collect();
        assert_eq!(taken, Some(ProfileId::DEFAULT));
        assert_eq!(blocked, [None, Some("runs Codex")]);
        assert_eq!(form(&state).profile, Some(ProfileId::DEFAULT));
    }

    #[test]
    fn another_machine_takes_the_profile_of_the_same_name_and_its_own_folder() {
        let mut state = with_server();
        let mut drafts = opened(&mut state, RelocateAction::Move);

        let text = pick_machine(&mut state, &mut drafts, SERVER, agent());

        assert_eq!(form(&state).profile, Some(ProfileId::new(5)));
        assert_eq!(text.as_deref(), Some("/home/dev"));
        assert!(!form(&state).suggested);
        pick_machine(&mut state, &mut drafts, MACHINE, agent());
        assert_eq!(form(&state).profile, Some(ProfileId::DEFAULT));
        assert_eq!(folder(&drafts), "/work/shop");
    }

    /// Another machine's profile of the same name reads as the same one.
    #[test]
    fn on_another_machine_the_profile_changes_with_its_name() {
        let mut state = with_server();
        let mut drafts = opened(&mut state, RelocateAction::Move);
        pick_machine(&mut state, &mut drafts, SERVER, agent());
        let same_name = changed(&state, &form(&state), "/home/dev");
        pick_profile(&mut state, ProfileId::DEFAULT, agent());
        let other_name = changed(&state, &form(&state), "/home/dev");

        assert!(!same_name.profile);
        assert!(other_name.profile);
    }

    #[test]
    fn a_machine_without_that_profile_takes_its_default_one_unless_signed_out() {
        let mut state = with_server();
        let known = state.machines.get_mut(SERVER).unwrap();
        set_profiles(known, &[(profile(0, "Main"), SignIn::SignedIn)]);
        let mut drafts = opened(&mut state, RelocateAction::Move);

        pick_machine(&mut state, &mut drafts, SERVER, agent());
        assert_eq!(form(&state).profile, Some(ProfileId::DEFAULT));

        pick_machine(&mut state, &mut drafts, MACHINE, agent());
        let known = state.machines.get_mut(SERVER).unwrap();
        set_profiles(known, &[(profile(0, "Main"), SignIn::NotSignedIn)]);
        pick_machine(&mut state, &mut drafts, SERVER, agent());
        assert_eq!(form(&state).profile, None);
        assert_eq!(
            submit_blocked(&state, &form(&state), "/home/dev"),
            Some("Pick a profile that is signed in")
        );
    }

    #[test]
    fn a_machine_that_does_not_answer_cannot_be_picked() {
        let mut state = with_server();
        state.machines.get_mut(SERVER).unwrap().connection =
            ConnectionState::Connecting { attempt: 1 };
        let mut drafts = opened(&mut state, RelocateAction::Move);

        let choices = machines(&state, agent());
        pick_machine(&mut state, &mut drafts, SERVER, agent());

        assert_eq!(choices[1].blocked, Some("does not answer"));
        assert_eq!(form(&state).machine, MACHINE);
    }

    /// A move stops the agent before the other machine's daemon refuses it.
    #[test]
    fn a_conversation_goes_only_where_both_daemons_copy_its_programs() {
        let listing = |capabilities: &[Capability]| {
            vec![HarnessInfo {
                kind: HarnessKind::Codex,
                capabilities: capabilities.to_vec(),
            }]
        };
        let with = listing(&[Capability::ChangeFolder, Capability::Transfer]);
        let without = listing(&[Capability::ChangeFolder]);
        let not_for_it = Some("not for this agent");
        for (own, other, blocked) in [
            (&with, &with, None),
            (&with, &without, not_for_it),
            (&without, &with, not_for_it),
            (&with, &Vec::new(), not_for_it),
        ] {
            let mut state = with_server();
            state.agents.get_mut(&agent()).unwrap().summary.harness = HarnessKind::Codex;
            the_machine_mut(&mut state).harnesses.clone_from(own);
            let server = state.machines.get_mut(SERVER).unwrap();
            server.harnesses.clone_from(other);
            let mut drafts = opened(&mut state, RelocateAction::Move);

            let choices = machines(&state, agent());
            pick_machine(&mut state, &mut drafts, SERVER, agent());

            assert_eq!(choices[0].blocked, None, "its own machine");
            assert_eq!(choices[1].blocked, blocked);
            let picked = if blocked.is_none() { SERVER } else { MACHINE };
            assert_eq!(form(&state).machine, picked);
        }
    }

    /// The other daemon went back to an older build while the page was open.
    #[test]
    fn a_machine_that_takes_the_conversation_no_more_stops_the_move() {
        let mut state = with_server();
        let mut drafts = opened(&mut state, RelocateAction::Move);
        pick_machine(&mut state, &mut drafts, SERVER, agent());
        assert_eq!(submit_blocked(&state, &form(&state), "/home/dev"), None);

        state.machines.get_mut(SERVER).unwrap().harnesses = vec![HarnessInfo {
            kind: HarnessKind::ClaudeCode,
            capabilities: vec![Capability::ChangeFolder],
        }];

        assert_eq!(
            submit_blocked(&state, &form(&state), "/home/dev"),
            Some("The conversation cannot go to that machine")
        );
    }

    /// Every machine has a Claude Code profile, and maybe no other: signing in gives none.
    #[test]
    fn a_machine_without_a_profile_of_the_agents_program_says_so() {
        let mut state = codex_agent_with_server(&[(profile(0, "Main"), SignIn::SignedIn)]);
        let mut drafts = opened(&mut state, RelocateAction::Move);
        pick_machine(&mut state, &mut drafts, SERVER, agent());
        let reason = |state: &AppState| submit_blocked(state, &form(state), "/home/dev");

        let without = reason(&state);
        let known = state.machines.get_mut(SERVER).unwrap();
        set_profiles(known, &[(codex_profile(7, "Side"), SignIn::NotSignedIn)]);
        let signed_out = reason(&state);

        assert_eq!(without, Some("The machine has no Codex profile"));
        assert_eq!(signed_out, Some("Pick a profile that is signed in"));
    }

    fn codex_agent_with_server(profiles: &[(Profile, SignIn)]) -> AppState {
        let mut state = with_server();
        state.agents.get_mut(&agent()).unwrap().summary.harness = HarnessKind::Codex;
        for machine in [MACHINE, SERVER] {
            state.machines.get_mut(machine).unwrap().harnesses = vec![HarnessInfo {
                kind: HarnessKind::Codex,
                capabilities: vec![
                    Capability::Fork,
                    Capability::ChangeFolder,
                    Capability::Transfer,
                ],
            }];
        }
        set_profiles(state.machines.get_mut(SERVER).unwrap(), profiles);
        state
    }

    fn codex_profile(id: u32, name: &str) -> Profile {
        profile_of(HarnessKind::Codex, id, name)
    }

    #[test]
    fn a_codex_agent_takes_the_only_profile_it_can_go_to() {
        let claude = (profile(0, "Main"), SignIn::SignedIn);
        let side = (codex_profile(7, "Side"), SignIn::SignedIn);
        let other = (codex_profile(8, "Other"), SignIn::SignedIn);
        let out = (codex_profile(9, "Personal"), SignIn::NotSignedIn);
        let taken = |profiles: &[(Profile, SignIn)]| {
            let mut state = codex_agent_with_server(profiles);
            let mut drafts = opened(&mut state, RelocateAction::Move);
            pick_machine(&mut state, &mut drafts, SERVER, agent());
            form(&state).profile
        };

        assert_eq!(
            taken(&[claude.clone(), side.clone()]),
            Some(ProfileId::new(7))
        );
        assert_eq!(
            taken(&[claude.clone(), side.clone(), out.clone()]),
            Some(ProfileId::new(7)),
            "the one of the agent's profile's name is signed out"
        );
        assert_eq!(taken(&[claude.clone(), side, other]), None);
        assert_eq!(taken(&[claude, out]), None);
    }

    /// The user signs in to the profile while the page waits for one.
    #[test]
    fn a_page_without_a_profile_takes_the_only_one_once_it_is_signed_in() {
        let side = codex_profile(7, "Side");
        let mut state = codex_agent_with_server(&[(side.clone(), SignIn::NotSignedIn)]);
        let mut drafts = opened(&mut state, RelocateAction::Move);
        pick_machine(&mut state, &mut drafts, SERVER, agent());
        let before = form(&state).profile;
        let list = |state: &mut AppState, profiles: &[(Profile, SignIn)]| {
            let known = state.machines.get_mut(SERVER).unwrap();
            set_profiles(known, profiles);
            let profiles = known.sign_ins.states.values().cloned().collect();
            let answer = ResponseBody::Profiles {
                profiles,
                environment_credentials: EnvironmentCredentials::Unset,
            };
            profiles::listed(state, SERVER, Ok(answer));
        };

        list(&mut state, &[(side.clone(), SignIn::SignedIn)]);
        let signed_in = form(&state).profile;
        let other = (codex_profile(8, "Other"), SignIn::SignedIn);
        list(
            &mut state,
            &[(side.clone(), SignIn::SignedIn), other.clone()],
        );
        pick_profile(&mut state, ProfileId::new(8), agent());
        list(
            &mut state,
            &[(side, SignIn::SignedIn), (other.0, SignIn::NotSignedIn)],
        );

        assert_eq!((before, signed_in), (None, Some(ProfileId::new(7))));
        assert_eq!(
            form(&state).profile,
            Some(ProfileId::new(8)),
            "the user's choice stays"
        );
    }

    /// Its page would show "Not copied" over an empty list.
    #[test]
    fn a_codex_agents_fork_says_what_is_not_copied() {
        let mut state = state();
        let known = state.agents.get_mut(&agent()).unwrap();
        known.summary.harness = HarnessKind::Codex;
        known.summary.background_running = 2;
        opened(&mut state, RelocateAction::Fork);

        let what = what_happens(&state, &form(&state), "/work/shop");

        assert_eq!(what.stays, [Line::new("Background tasks")]);
    }

    #[test]
    fn a_codex_agents_lists_name_only_what_codex_has() {
        let mut state = state();
        state.agents.get_mut(&agent()).unwrap().summary.harness = HarnessKind::Codex;
        for known in &mut the_machine_mut(&mut state).profiles {
            known.harness = HarnessKind::Codex;
        }
        opened(&mut state, RelocateAction::Move);
        let folder = what_happens(&state, &form(&state), "/work/shop_fix");

        pick_profile(&mut state, ProfileId::new(2), agent());
        let profile = what_happens(&state, &form(&state), "/work/shop");

        assert_eq!(
            texts(&profile.goes),
            [
                "Conversation",
                "Model and permission mode",
                "Title, project and sidebar place",
            ]
        );
        assert_eq!(texts(&folder.stays), ["Background tasks"]);
        assert_eq!(
            texts(&profile.stays),
            [
                "Settings, skills and plugins",
                "MCP logins",
                "Subagents’ conversations",
                "Background tasks",
            ]
        );
    }

    fn texts(lines: &[Line]) -> Vec<&str> {
        lines.iter().map(|line| line.text.as_str()).collect()
    }

    #[test]
    fn the_lists_say_what_a_profile_change_takes() {
        let mut state = state();
        opened(&mut state, RelocateAction::Move);
        let unchanged = what_happens(&state, &form(&state), "/work/shop");
        assert_eq!(unchanged.note, None);

        pick_profile(&mut state, ProfileId::new(2), agent());
        let moved = what_happens(&state, &form(&state), "/work/shop");
        opened(&mut state, RelocateAction::Fork);
        pick_profile(&mut state, ProfileId::new(2), agent());
        let forked = what_happens(&state, &form(&state), "/work/shop");

        assert_eq!(
            texts(&moved.goes),
            [
                "Conversation",
                "Subagents and saved outputs",
                "Model and permission mode",
                "Title, project and sidebar place",
            ]
        );
        assert_eq!(
            texts(&moved.stays),
            [
                "Settings, skills and plugins",
                "MCP logins",
                "Background tasks and scheduled jobs",
                "Rewind points",
            ]
        );
        assert!(moved.note.unwrap().contains("without the cache"));
        assert_eq!(forked.goes.len(), 3);
        assert!(!texts(&forked.stays).contains(&"Background tasks and scheduled jobs"));
    }

    #[test]
    fn a_machine_move_shows_the_size_and_what_stops() {
        let mut state = with_server();
        if let Some(entry) = state.agents.get_mut(&agent()) {
            entry.summary.background_running = 2;
            entry.summary.mode = PermissionMode::BypassPermissions;
        }
        let mut drafts = opened(&mut state, RelocateAction::Move);
        pick_machine(&mut state, &mut drafts, SERVER, agent());
        size_comes(
            &mut state,
            Ok(ConversationSize {
                bytes: 17 * 1024 * 1024,
                notes: Notes::Apart,
            }),
        );

        let what = what_happens(&state, &form(&state), "/home/dev");

        assert_eq!(what.goes[0].text, "Conversation (17 MB)");
        assert_eq!(what.goes.last().unwrap().text, "Title and project");
        let background = what
            .stays
            .iter()
            .find(|line| line.text.starts_with("Background"))
            .unwrap();
        assert_eq!(background.warning.as_deref(), Some("2 tasks stop"));
        assert!(
            texts(&what.stays)
                .iter()
                .any(|text| text.starts_with("Bypass permissions"))
        );
        assert_eq!(what.memory, Some("notes may name paths of the old machine"));
        assert_eq!(
            what.note,
            Some("The agent may still look for paths of the old machine.")
        );
    }

    /// Codex has no mode named "Bypass permissions", and its default one is "Auto review".
    #[test]
    fn a_codex_agent_with_full_access_hears_the_mode_it_starts_in_elsewhere() {
        let mut state = codex_agent_with_server(&[(codex_profile(7, "Side"), SignIn::SignedIn)]);
        let summary = &mut state.agents.get_mut(&agent()).unwrap().summary;
        summary.mode = PermissionMode::BypassPermissions;
        let mut drafts = opened(&mut state, RelocateAction::Fork);
        pick_machine(&mut state, &mut drafts, SERVER, agent());

        let what = what_happens(&state, &form(&state), "/home/dev");

        assert!(texts(&what.stays).contains(&"Full access: it starts in “Ask first”"));
    }

    #[test]
    fn the_memory_is_offered_only_for_notes_that_would_stay_behind() {
        let mut state = state();
        let mut drafts = opened(&mut state, RelocateAction::Move);
        pick_profile(&mut state, ProfileId::new(2), agent());
        toggle_memory(&mut state, agent());
        for (notes, copied) in [
            (Notes::None, MemoryCopy::Leave),
            (Notes::Shared, MemoryCopy::Leave),
            (Notes::Apart, MemoryCopy::Copy),
        ] {
            let size = ConversationSize { bytes: 1, notes };
            size_comes(&mut state, Ok(size));
            type_text(&mut state, &mut drafts, "/work/shop");
            let sent = submit(&mut state, &drafts, agent());

            assert!(matches!(
                sent.as_slice(),
                [Outgoing { request: Request::AgentChangeFolder(params), .. }]
                    if params.memory == copied
            ));
            if let Some(form) = state.ui.pages.relocate_mut(agent()) {
                form.sending = false;
            }
            state.local_moves.clear();
        }
    }

    #[test]
    fn escape_closes_a_dropdown_and_leaves_the_page() {
        let mut state = state();
        opened(&mut state, RelocateAction::Move);
        toggle_menu(&mut state, RelocateMenu::Profile, agent());

        assert!(state.ui.close_page_step(PageKey::Relocate(agent())));
        assert_eq!(form(&state).menu, None);
        assert!(!state.ui.close_page_step(PageKey::Relocate(agent())));
        assert!(state.ui.pages.relocate(agent()).is_some());
    }

    #[test]
    fn escape_during_a_transfer_leaves_it_going_and_the_page_open() {
        let mut state = with_server();
        let mut drafts = opened(&mut state, RelocateAction::Move);
        pick_machine(&mut state, &mut drafts, SERVER, agent());
        let sent = submit(&mut state, &drafts, agent());

        assert_eq!(sent.len(), 1);
        assert!(!state.ui.close_page_step(PageKey::Relocate(agent())));
        assert!(state.transfer.as_ref().unwrap().can_cancel(), "it goes on");
        assert!(form(&state).sending);
    }

    #[test]
    fn the_size_is_asked_once_per_place() {
        let mut state = state();
        let mut drafts = opened(&mut state, RelocateAction::Move);
        let asks = |state: &mut AppState| {
            needed_requests(state)
                .into_iter()
                .filter(|sent| matches!(sent.request, Request::AgentConversation(_)))
                .count()
        };

        assert_eq!(asks(&mut state), 1);
        assert_eq!(asks(&mut state), 0, "on its way");
        size_comes(&mut state, Err("no"));
        assert_eq!(asks(&mut state), 0, "nothing changed");
        type_text(&mut state, &mut drafts, "/work/other");
        assert_eq!(asks(&mut state), 1);
    }

    #[test]
    fn the_machine_already_chosen_keeps_the_folder_and_the_profile() {
        let mut state = with_server();
        let mut drafts = opened(&mut state, RelocateAction::Move);
        pick_profile(&mut state, ProfileId::new(2), agent());
        type_text(&mut state, &mut drafts, "/work/other");
        toggle_menu(&mut state, RelocateMenu::Machine, agent());

        let text = pick_machine(&mut state, &mut drafts, MACHINE, agent());

        assert_eq!(text, None);
        assert_eq!(folder(&drafts), "/work/other");
        assert_eq!(form(&state).profile, Some(ProfileId::new(2)));
        assert_eq!(form(&state).menu, None);
    }

    #[test]
    fn the_profile_already_chosen_closes_its_dropdown_though_signed_out() {
        let mut state = state();
        let known = the_machine_mut(&mut state);
        set_profiles(known, &[(profile(0, "Personal"), SignIn::NotSignedIn)]);
        opened(&mut state, RelocateAction::Fork);
        toggle_menu(&mut state, RelocateMenu::Profile, agent());

        pick_profile(&mut state, ProfileId::DEFAULT, agent());

        assert_eq!(form(&state).menu, None);
        assert_eq!(form(&state).profile, Some(ProfileId::DEFAULT));
    }

    #[test]
    fn a_profile_that_signs_out_or_goes_while_the_page_is_open_stops_the_move() {
        let mut state = state();
        opened(&mut state, RelocateAction::Move);
        pick_profile(&mut state, ProfileId::new(2), agent());
        let reason = |state: &AppState| submit_blocked(state, &form(state), "/work/shop");
        assert_eq!(reason(&state), None);

        let known = the_machine_mut(&mut state);
        set_profiles(
            known,
            &[
                (profile(0, "Personal"), SignIn::SignedIn),
                (profile(2, "Work"), SignIn::NotSignedIn),
            ],
        );
        assert_eq!(reason(&state), Some("Pick a profile that is signed in"));

        let known = the_machine_mut(&mut state);
        set_profiles(known, &[(profile(0, "Personal"), SignIn::SignedIn)]);
        assert_eq!(reason(&state), Some("Pick a profile that is signed in"));
    }

    #[test]
    fn the_agents_own_profile_stays_possible_signed_out() {
        let mut state = state();
        let known = the_machine_mut(&mut state);
        set_profiles(known, &[(profile(0, "Personal"), SignIn::NotSignedIn)]);
        let mut drafts = opened(&mut state, RelocateAction::Move);
        type_text(&mut state, &mut drafts, "/work/other");

        assert_eq!(submit_blocked(&state, &form(&state), "/work/other"), None);
    }

    /// The export stops the agent, so it does not start for nothing.
    #[test]
    fn nothing_is_sent_to_a_machine_that_stopped_answering() {
        let mut state = with_server();
        let mut drafts = opened(&mut state, RelocateAction::Move);
        pick_machine(&mut state, &mut drafts, SERVER, agent());
        state.machines.get_mut(SERVER).unwrap().connection =
            ConnectionState::Connecting { attempt: 1 };

        let sent = submit(&mut state, &drafts, agent());

        assert!(sent.is_empty() && state.transfer.is_none());
        assert_eq!(
            submit_blocked(&state, &form(&state), "/home/dev"),
            Some("The machine does not answer")
        );
    }

    #[test]
    fn escape_closes_the_list_of_folders_and_leaves_the_page() {
        let mut state = state();
        let mut drafts = opened(&mut state, RelocateAction::Move);
        type_text(&mut state, &mut drafts, "/work/");
        folder_field::follow(&mut state, &drafts, FieldOwner::Relocate(agent()));
        assert!(form(&state).folders.is_some());

        assert!(state.ui.close_page_step(PageKey::Relocate(agent())));
        assert_eq!(form(&state).folders, None);
        assert_eq!(folder(&drafts), "/work/");
        assert!(!state.ui.close_page_step(PageKey::Relocate(agent())));
        assert!(state.ui.pages.relocate(agent()).is_some());
    }

    #[test]
    fn an_answer_of_a_closed_page_leaves_the_next_one_alone() {
        let mut state = state();
        let mut drafts = opened(&mut state, RelocateAction::Move);
        type_text(&mut state, &mut drafts, "/work/other");
        let _ = submit(&mut state, &drafts, agent());
        let first = form(&state).id;
        assert!(cancel(&mut state, agent()).is_empty());
        let drafts = opened(&mut state, RelocateAction::Fork);
        let _ = submit(&mut state, &drafts, agent());

        answered(
            &mut state,
            first,
            RelocateAction::Move,
            Err(transfer::Failed::refused("no such folder")),
        );

        assert!(form(&state).sending && form(&state).error.is_none());
        assert_eq!(state.ui.errors.len(), 1, "a note says it");
        answered(
            &mut state,
            first,
            RelocateAction::Move,
            Ok(ResponseBody::Done),
        );
        assert!(form(&state).sending, "still open");
    }

    /// Two agents, the first one's conversation on its way to the server.
    fn with_transfer() -> (AppState, Drafts) {
        let mut state = with_server();
        let mut second = state.agents[&agent()].summary.clone();
        second.id = AgentId::new(2);
        state.agents.insert(second.id, AgentEntry::new(second));
        let mut drafts = opened(&mut state, RelocateAction::Move);
        pick_machine(&mut state, &mut drafts, SERVER, agent());
        assert_eq!(submit(&mut state, &drafts, agent()).len(), 1);
        (state, drafts)
    }

    #[test]
    fn cancel_in_another_agents_page_leaves_the_transfer_alone() {
        let (mut state, mut drafts) = with_transfer();
        let second = AgentId::new(2);
        open(&mut state, &mut drafts, second, RelocateAction::Fork);
        assert_eq!(submit(&mut state, &drafts, second).len(), 1);

        assert!(!state.ui.close_page_step(PageKey::Relocate(second)));
        let sent = cancel(&mut state, second);

        assert!(sent.is_empty());
        assert_eq!(state.ui.pages.relocate(second), None);
        assert!(
            state
                .ui
                .pages
                .relocate(agent())
                .is_some_and(|form| form.sending)
        );
        assert!(state.transfer.as_ref().unwrap().can_cancel());
    }

    #[test]
    fn a_transfers_agent_opens_the_page_that_sends_it() {
        let (mut state, mut drafts) = with_transfer();
        let sending = form(&state);
        actions::toggle_switcher(&mut state, &mut drafts);

        open(&mut state, &mut drafts, agent(), RelocateAction::Fork);

        let again = form(&state);
        assert!(sends(&state, &again));
        assert_eq!(
            (again.id, again.action, again.machine, again.profile),
            (sending.id, sending.action, SERVER, sending.profile)
        );
        assert_eq!(folder(&drafts), "/home/dev");
        cancel(&mut state, agent());
        assert!(!state.transfer.as_ref().unwrap().can_cancel());
    }

    #[test]
    fn a_second_transfer_waits_for_the_first() {
        let (mut state, mut drafts) = with_transfer();
        let second = AgentId::new(2);
        open(&mut state, &mut drafts, second, RelocateAction::Move);
        pick_machine(&mut state, &mut drafts, SERVER, second);

        assert!(submit(&mut state, &drafts, second).is_empty());
        assert!(form(&state).error.is_some() && !form(&state).sending);
    }

    #[test]
    fn a_size_of_an_earlier_place_is_dropped() {
        let mut state = with_server();
        let mut drafts = opened(&mut state, RelocateAction::Move);
        let _ = needed_requests(&mut state);
        let earlier = form(&state);
        pick_machine(&mut state, &mut drafts, SERVER, agent());
        let _ = needed_requests(&mut state);

        let size = ConversationSize {
            bytes: 1,
            notes: Notes::Shared,
        };
        size_arrived(
            &mut state,
            earlier.id,
            &earlier.size_for.unwrap(),
            Ok(ResponseBody::Conversation(size)),
        );

        assert_eq!(form(&state).size, Loadable::Loading);
    }

    /// Ticked for one profile, the box stays in sight and counts while the size for another place
    /// is on its way.
    #[test]
    fn a_ticked_memory_goes_along_while_the_next_size_is_on_its_way() {
        let mut state = state();
        let mut drafts = opened(&mut state, RelocateAction::Move);
        pick_profile(&mut state, ProfileId::new(2), agent());
        let size = ConversationSize {
            bytes: 1,
            notes: Notes::Apart,
        };
        size_comes(&mut state, Ok(size));
        toggle_memory(&mut state, agent());
        type_text(&mut state, &mut drafts, "/work/other");
        let _ = needed_requests(&mut state);

        let sent = submit(&mut state, &drafts, agent());

        assert!(matches!(
            sent.as_slice(),
            [Outgoing { request: Request::AgentChangeFolder(params), .. }]
                if params.memory == MemoryCopy::Copy
        ));
    }

    #[test]
    fn the_size_is_asked_again_after_a_lost_connection() {
        let mut state = state();
        opened(&mut state, RelocateAction::Move);
        let _ = needed_requests(&mut state);
        let open = form(&state);

        size_arrived(
            &mut state,
            open.id,
            &open.size_for.unwrap(),
            Err(Loadable::NotRequested),
        );

        assert!(!size_requests(&mut state).is_empty());
    }

    #[test]
    fn a_source_profile_the_app_does_not_know_gives_the_other_machines_default() {
        let mut state = with_server();
        the_machine_mut(&mut state).profiles.clear();
        let mut drafts = opened(&mut state, RelocateAction::Move);

        pick_machine(&mut state, &mut drafts, SERVER, agent());

        assert_eq!(form(&state).profile, Some(ProfileId::DEFAULT));
    }

    #[test]
    fn a_folder_is_shortened_in_its_own_machines_style() {
        let short = |text: &str| short_folder(Path::new(text));
        assert_eq!(short("/work/billing/calc-parser"), "…/calc-parser");
        assert_eq!(short(r"C:\work\calc-parser"), r"…\calc-parser");
        assert_eq!(short("/work"), "/work", "nothing to leave out");
        assert_eq!(short("/"), "/");
        assert_eq!(short(r"C:\"), r"C:\");
    }

    /// "Files" without its counts would hide what a move leaves behind.
    #[test]
    fn the_page_asks_for_the_agents_git_while_it_shows() {
        let mut state = state();
        state.ui.selected = Some(agent());
        opened(&mut state, RelocateAction::Move);

        let asked = needed_requests(&mut state)
            .iter()
            .any(|sent| matches!(sent.request, Request::AgentGitStatus(_)));

        assert!(asked);
    }

    #[test]
    fn a_machine_move_counts_the_work_that_stays() {
        let mut state = with_server();
        let checkout = CheckoutState {
            root: PathBuf::from("/work/shop"),
            remote: Some(Remote {
                name: "origin".to_owned(),
                repository: Repository::from_remote("https://git.example/acme/shop"),
                unpushed: vec![CommitHash::new(&"a".repeat(40)).unwrap()],
                unpushed_completeness: Completeness::Complete,
            }),
            kind: CheckoutKind::MainWorktree,
            branch: BranchState {
                name: Some("feature".to_owned()),
                head: None,
                upstream: None,
            },
            files: vec![FileStatus {
                path: PathBuf::from("/work/shop/cart.rs"),
                change: FileChange::Modified,
                counts: None,
            }],
            completeness: Completeness::Truncated,
        };
        let mut drafts = opened(&mut state, RelocateAction::Move);
        pick_machine(&mut state, &mut drafts, SERVER, agent());
        let mut warning = |checkout: CheckoutState| {
            let status = GitStatus {
                checkouts: vec![checkout],
            };
            state.agents.get_mut(&agent()).unwrap().git.status.value = Loadable::Loaded(status);
            files_line(&state, &form(&state)).warning
        };

        let without_upstream = warning(checkout.clone());
        let upstream = Upstream {
            name: "origin/feature".to_owned(),
            ahead: 2,
            behind: 0,
        };
        let with_upstream = warning(CheckoutState {
            branch: BranchState {
                upstream: Some(upstream),
                ..checkout.branch.clone()
            },
            completeness: Completeness::Complete,
            ..checkout
        });

        assert_eq!(
            without_upstream.as_deref(),
            Some("1+ uncommitted, 1 commit not pushed")
        );
        assert_eq!(
            with_upstream.as_deref(),
            Some("1 uncommitted, 2 commits not pushed")
        );
    }

    #[test]
    fn the_page_counts_the_messages_to_send_later() {
        let agent = AgentId::new(1);
        let mut state = state_with(vec![summary(1, AgentStatus::Idle)]);
        let none = scheduled_line(&state, agent);
        state
            .agents
            .get_mut(&agent)
            .unwrap()
            .summary
            .next_scheduled_at = Some(Timestamp::from_unix_millis(5_000));
        let unloaded = scheduled_line(&state, agent);
        let prompt = |id| ScheduledPrompt {
            id: ScheduledPromptId::new(id),
            text: "continue".to_owned(),
            image_count: 0,
            at: Timestamp::from_unix_millis(5_000),
            trigger: SendTrigger::Time,
            created_at: Timestamp::from_unix_millis(0),
            failed: None,
            task: None,
        };
        state.agents.get_mut(&agent).unwrap().details = Loadable::Loaded(AgentDetails {
            scheduled_prompts: vec![prompt(1), prompt(2)],
            ..AgentDetails::default()
        });

        assert_eq!(none, None);
        assert_eq!(unloaded.as_deref(), Some("Messages to send later"));
        assert_eq!(
            scheduled_line(&state, agent).as_deref(),
            Some("2 messages to send later")
        );
    }

    #[test]
    fn opening_the_page_from_its_row_raises_the_window_it_sits_in() {
        let mut state = state();
        let mut drafts = opened(&mut state, RelocateAction::Move);
        let window = pages::move_to_window(&mut state, PageKey::Relocate(agent()), None, None);
        state.ui.raise = None;

        open(&mut state, &mut drafts, agent(), RelocateAction::Move);

        assert_eq!(state.ui.raise.map(|raise| raise.window), window);
        assert_eq!(
            state.ui.pages.dock_of(&PageKey::Relocate(agent())),
            window.map(Dock::Window)
        );
    }
}
