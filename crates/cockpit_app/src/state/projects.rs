//! Projects, which the sidebar can group agents by.
//!
//! An agent belongs to, in this order:
//!
//! 1. the project it was moved to by hand, from its row's menu or by a drag, if that project
//!    still exists;
//! 2. the kept project with the most precise rule that holds its folder: a folder, then its
//!    repository, then a folder that ends with `*`, the longest first, and the first project
//!    in the list between equal rules;
//! 3. a temporary project of its repository, which the app makes up and never saves: it goes
//!    away with its last agent;
//! 4. no project.
//!
//! A temporary project becomes a kept one when the user keeps it, or moves an agent into it.
//! Only then can it be renamed, colored, or given more rules.

use std::fmt;
use std::path::{Path, PathBuf};
use std::str::FromStr;

use cockpit_protocol::{AgentId, Repository};
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use strum::VariantArray;

use super::app_state::{AgentEntry, AppState, RecentFolder};
use super::{grouping, project_menu};
use crate::machine::MachineId;
use crate::path_style::{self, PathStyle};
use crate::prefs::{ProfileColor, Project, ProjectId, ProjectRule};

/// The words of a project key as the page names a group's header: `kept:3`, `repo:<remote>` and
/// `none`.
const KEPT_PREFIX: &str = "kept:";
const REPOSITORY_PREFIX: &str = "repo:";
const NONE_WORD: &str = "none";
/// What a folder rule ends with to hold every path that starts with the rest.
const WILDCARD: char = '*';
/// The name of a project made without one.
pub const NEW_PROJECT_NAME: &str = "New project";

/// A project the sidebar groups agents by.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum ProjectKey {
    Kept(ProjectId),
    /// The temporary project of a repository no kept project claims.
    Repository(Repository),
    /// "No project".
    None,
}

impl fmt::Display for ProjectKey {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Kept(id) => write!(formatter, "{KEPT_PREFIX}{}", id.get()),
            Self::Repository(repository) => write!(formatter, "{REPOSITORY_PREFIX}{repository}"),
            Self::None => formatter.write_str(NONE_WORD),
        }
    }
}

impl FromStr for ProjectKey {
    type Err = String;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        if text == NONE_WORD {
            return Ok(Self::None);
        }
        if let Some(repository) = text.strip_prefix(REPOSITORY_PREFIX) {
            return Ok(Self::Repository(Repository::from_remote(repository)));
        }
        text.strip_prefix(KEPT_PREFIX)
            .and_then(|id| id.parse().ok())
            .map(|id| Self::Kept(ProjectId::new(id)))
            .ok_or_else(|| format!("not a project: {text}"))
    }
}

/// The preferences keep the folded projects by their key's text.
impl Serialize for ProjectKey {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_str(self)
    }
}

/// The page sends a header's key as its text.
impl<'de> Deserialize<'de> for ProjectKey {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let text = String::deserialize(deserializer)?;
        text.parse().map_err(serde::de::Error::custom)
    }
}

/// The kind of rule the Projects tab's field adds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RuleKind {
    Repository,
    Folder,
}

impl RuleKind {
    pub fn rule(self, text: String) -> ProjectRule {
        match self {
            Self::Repository => ProjectRule::Repository(Repository::from_remote(&text)),
            Self::Folder => ProjectRule::Folder(text),
        }
    }
}

impl From<&ProjectRule> for RuleKind {
    fn from(rule: &ProjectRule) -> Self {
        match rule {
            ProjectRule::Repository(_) => Self::Repository,
            ProjectRule::Folder(_) => Self::Folder,
        }
    }
}

/// How a project shows: its name, its color, and whether it is temporary.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProjectLook {
    pub name: String,
    pub color: Option<ProfileColor>,
    pub temporary: bool,
}

pub fn project_of(state: &AppState, entry: &AgentEntry) -> ProjectKey {
    if let Some(chosen) = moved_to(state, entry.id()) {
        return chosen;
    }
    let summary = &entry.summary;
    let kept = claiming(state, &summary.folder, summary.repository.as_ref());
    match (kept, &summary.repository) {
        (Some(project), _) => ProjectKey::Kept(project.id),
        (None, Some(repository)) => ProjectKey::Repository(repository.clone()),
        (None, None) => ProjectKey::None,
    }
}

/// The project an agent started in `folder` on `machine` joins by itself, when the app can tell
/// before it starts: from a kept project's folder rule, or from the repository of an agent
/// already in that folder. `None` when only the new agent's repository can tell.
pub fn for_new_agent(state: &AppState, machine: MachineId, folder: &Path) -> Option<ProjectKey> {
    let repository =
        agents_in(state, machine, folder).find_map(|entry| entry.summary.repository.as_ref());
    let kept = claiming(state, folder, repository);
    match (kept, repository) {
        (Some(project), _) => Some(ProjectKey::Kept(project.id)),
        (None, Some(repository)) => Some(ProjectKey::Repository(repository.clone())),
        (None, None) => None,
    }
}

/// The agents on `machine` in `folder`, compared as the recent folders compare paths: a Windows
/// folder matches its verbatim form and its other cases.
fn agents_in<'state>(
    state: &'state AppState,
    machine: MachineId,
    folder: &Path,
) -> impl Iterator<Item = &'state AgentEntry> {
    let text = path_style::shown(folder);
    let style = PathStyle::of_text(&text);
    state.agents.values().filter(move |entry| {
        MachineId::of(entry.id()) == machine
            && style.same_path(&path_style::shown(&entry.summary.folder), &text)
    })
}

/// A recent folder of the new agent page, with the project an agent started there joins.
#[derive(Debug)]
pub struct ProjectFolder {
    pub recent: RecentFolder,
    pub project: ProjectKey,
}

/// The machine's recent folders, the latest first, each with the project an agent started there
/// joins. With `picked`, only that project's folders. "No project" picked lists them all: it
/// starts the agent where you say, without grouping it.
pub fn recent_folders(
    state: &AppState,
    machine: MachineId,
    picked: Option<&ProjectKey>,
) -> Vec<ProjectFolder> {
    state
        .recent_folders(machine)
        .into_iter()
        .map(|recent| ProjectFolder {
            project: for_new_agent(state, machine, &recent.folder).unwrap_or(ProjectKey::None),
            recent,
        })
        .filter(|folder| {
            picked.is_none_or(|picked| {
                *picked == ProjectKey::None
                    || lists(
                        state,
                        machine,
                        picked,
                        &folder.recent.folder,
                        &folder.project,
                    )
            })
        })
        .collect()
}

/// Whether the picked project lists `folder`: an agent started there joins it by itself
/// (`automatic`), or one of its agents runs there, such as one moved to it by hand.
fn lists(
    state: &AppState,
    machine: MachineId,
    picked: &ProjectKey,
    folder: &Path,
    automatic: &ProjectKey,
) -> bool {
    automatic == picked
        || agents_in(state, machine, folder).any(|entry| project_of(state, entry) == *picked)
}

/// The folder that a pick of `project` puts in the new agent page's field: the project's latest
/// recent folder. `None` leaves the field as it is: it already names one of the project's
/// folders, the project has no recent folder on the machine, or it is "No project".
pub fn folder_for_pick(
    state: &AppState,
    machine: MachineId,
    typed: &str,
    project: &ProjectKey,
) -> Option<PathBuf> {
    if *project == ProjectKey::None {
        return None;
    }
    let typed = Path::new(typed.trim());
    if !typed.as_os_str().is_empty() {
        let automatic = for_new_agent(state, machine, typed).unwrap_or(ProjectKey::None);
        if lists(state, machine, project, typed, &automatic) {
            return None;
        }
    }
    recent_folders(state, machine, Some(project))
        .into_iter()
        .next()
        .map(|folder| folder.recent.folder)
}

/// The project the agent was moved to by hand, while that project exists.
pub fn moved_to(state: &AppState, agent: AgentId) -> Option<ProjectKey> {
    let key = grouping::agent_key(state, agent)?;
    let chosen = *state
        .prefs
        .projects
        .agents
        .get(&key.machine)?
        .get(&key.agent)?;
    match chosen {
        None => Some(ProjectKey::None),
        Some(id) => kept(state, id).map(|_| ProjectKey::Kept(id)),
    }
}

/// How precisely a rule holds a folder, the least precise first.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Precision {
    /// A folder rule that ends with `*`, by the length of its start.
    Wildcard(usize),
    Repository,
    /// A folder rule, by the number of names in its path.
    Folder(usize),
}

/// The kept project whose rule holds the folder most precisely. Between equal rules, the first
/// project in the list wins.
fn claiming<'state>(
    state: &'state AppState,
    folder: &Path,
    repository: Option<&Repository>,
) -> Option<&'state Project> {
    let mut best: Option<(Precision, &Project)> = None;
    for project in &state.prefs.projects.list {
        let precision = project
            .rules
            .iter()
            .filter_map(|rule| precision(rule, folder, repository))
            .max();
        if let Some(precision) = precision
            && best.is_none_or(|(found, _)| precision > found)
        {
            best = Some((precision, project));
        }
    }
    best.map(|(_, project)| project)
}

fn precision(
    rule: &ProjectRule,
    folder: &Path,
    repository: Option<&Repository>,
) -> Option<Precision> {
    match rule {
        ProjectRule::Repository(wanted) => {
            (repository == Some(wanted)).then_some(Precision::Repository)
        }
        ProjectRule::Folder(wanted) => {
            let text = folder.to_string_lossy();
            let style = PathStyle::of(folder);
            match wanted.strip_suffix(WILDCARD) {
                Some(start) => style
                    .starts_with_text(&text, start)
                    .then_some(Precision::Wildcard(start.len())),
                None => style
                    .strip_prefix(&text, wanted)
                    .map(|_| Precision::Folder(style.depth(wanted))),
            }
        }
    }
}

pub fn kept(state: &AppState, id: ProjectId) -> Option<&Project> {
    state
        .prefs
        .projects
        .list
        .iter()
        .find(|project| project.id == id)
}

pub fn look(state: &AppState, key: &ProjectKey) -> ProjectLook {
    match key {
        ProjectKey::Kept(id) => kept(state, *id).map_or_else(
            || ProjectLook {
                name: String::new(),
                color: None,
                temporary: false,
            },
            |project| ProjectLook {
                name: project.name.clone(),
                color: Some(project.color),
                temporary: false,
            },
        ),
        ProjectKey::Repository(repository) => ProjectLook {
            name: repository.name().to_owned(),
            color: Some(color_of(repository)),
            temporary: true,
        },
        ProjectKey::None => ProjectLook {
            name: "No project".to_owned(),
            color: None,
            temporary: false,
        },
    }
}

/// A temporary project's color, the same for a repository every time.
fn color_of(repository: &Repository) -> ProfileColor {
    // FNV-1a: stable across runs and versions, unlike the standard hasher.
    let mut hash: u32 = 0x811c_9dc5;
    for byte in repository.as_str().bytes() {
        hash = (hash ^ u32::from(byte)).wrapping_mul(0x0100_0193);
    }
    let count = u32::try_from(ProfileColor::VARIANTS.len()).unwrap_or(1);
    let index = usize::try_from(hash % count).unwrap_or(0);
    ProfileColor::VARIANTS
        .get(index)
        .copied()
        .unwrap_or(ProfileColor::Blue)
}

/// The projects the sidebar heads when it groups by project, in its order: the kept ones, the
/// temporary ones by name, then "No project". A project shows while it has an agent, whatever
/// the status filter hides.
pub fn shown_projects(state: &AppState) -> Vec<ProjectKey> {
    let mut used: Vec<ProjectKey> = Vec::new();
    for entry in state.agents.values() {
        let key = project_of(state, entry);
        if !used.contains(&key) {
            used.push(key);
        }
    }
    let mut keys: Vec<ProjectKey> = state
        .prefs
        .projects
        .list
        .iter()
        .map(|project| ProjectKey::Kept(project.id))
        .filter(|key| used.contains(key))
        .collect();
    let mut temporary: Vec<ProjectKey> = used
        .iter()
        .filter(|key| matches!(key, ProjectKey::Repository(_)))
        .cloned()
        .collect();
    temporary.sort_by_key(|key| look(state, key).name.to_lowercase());
    keys.extend(temporary);
    if used.contains(&ProjectKey::None) {
        keys.push(ProjectKey::None);
    }
    keys
}

/// The projects an agent can move to, as its row's menu lists them: every kept project in
/// its order, the temporary ones by name, then "No project".
pub fn move_targets(state: &AppState) -> Vec<ProjectKey> {
    let mut targets: Vec<ProjectKey> = state
        .prefs
        .projects
        .list
        .iter()
        .map(|project| ProjectKey::Kept(project.id))
        .collect();
    targets.extend(
        shown_projects(state)
            .into_iter()
            .filter(|key| matches!(key, ProjectKey::Repository(_))),
    );
    targets.push(ProjectKey::None);
    targets
}

/// The name of a new project for the agent: its repository's, or its folder's.
pub fn suggested_name(state: &AppState, agent: AgentId) -> Option<String> {
    let entry = state.agents.get(&agent)?;
    Some(match &entry.summary.repository {
        Some(repository) => repository.name().to_owned(),
        None => {
            let folder = entry.summary.folder.to_string_lossy();
            PathStyle::of(&entry.summary.folder)
                .file_name(&folder)
                .unwrap_or(NEW_PROJECT_NAME)
                .to_owned()
        }
    })
}

/// A new kept project for the agent, under its suggested name, with the agent moved into it.
pub fn create_for(state: &mut AppState, agent: AgentId) -> Option<ProjectId> {
    let name = suggested_name(state, agent)?;
    Some(create_named_for(state, agent, &name))
}

/// A new kept project named `name`, with the agent moved into it.
pub fn create_named_for(state: &mut AppState, agent: AgentId, name: &str) -> ProjectId {
    let id = create(state, name.trim());
    move_agent(state, agent, &ProjectKey::Kept(id));
    id
}

/// Makes the temporary project of `repository` a kept one, at the end of the order, or finds
/// the kept one that already claims it.
pub fn keep(state: &mut AppState, repository: &Repository) -> ProjectId {
    let claimed = state.prefs.projects.list.iter().find(|project| {
        project
            .rules
            .contains(&ProjectRule::Repository(repository.clone()))
    });
    if let Some(project) = claimed {
        return project.id;
    }
    let name = repository.name().to_owned();
    let color = color_of(repository);
    add(
        state,
        name,
        color,
        vec![ProjectRule::Repository(repository.clone())],
    )
}

/// A new kept project, with no rule: its agents are the ones moved to it.
pub fn create(state: &mut AppState, name: &str) -> ProjectId {
    let used: Vec<ProfileColor> = state
        .prefs
        .projects
        .list
        .iter()
        .map(|project| project.color)
        .collect();
    let color = ProfileColor::VARIANTS
        .iter()
        .copied()
        .find(|color| !used.contains(color))
        .unwrap_or(ProfileColor::Blue);
    add(state, name.to_owned(), color, Vec::new())
}

fn add(
    state: &mut AppState,
    name: String,
    color: ProfileColor,
    rules: Vec<ProjectRule>,
) -> ProjectId {
    let projects = &mut state.prefs.projects;
    let id = ProjectId::new(projects.next_id);
    projects.next_id = projects.next_id.wrapping_add(1);
    projects.list.push(Project {
        id,
        name,
        color,
        rules,
    });
    id
}

/// The kept project behind `key`: a temporary one is kept first. `None` for "No project".
pub fn kept_id(state: &mut AppState, key: &ProjectKey) -> Option<ProjectId> {
    match key {
        ProjectKey::Kept(id) => Some(*id),
        ProjectKey::Repository(repository) => Some(keep(state, repository)),
        ProjectKey::None => None,
    }
}

/// Puts a started agent in the project picked in the new agent page. The rules need its
/// summary to tell whether the pick is a choice to keep, so a pick for an agent whose summary
/// has not arrived waits for it (`apply_pick`).
pub fn pick_for_new_agent(state: &mut AppState, agent: AgentId, project: ProjectKey) {
    if state.agents.contains_key(&agent) {
        move_agent(state, agent, &project);
    } else {
        state.ui.picked_projects.insert(agent, project);
    }
}

/// Applies the page's pick for an agent whose summary just arrived.
pub fn apply_pick(state: &mut AppState, agent: AgentId) {
    if let Some(project) = state.ui.picked_projects.remove(&agent) {
        move_agent(state, agent, &project);
    }
}

/// Moves the agent to `target`, which keeps a temporary project. When the rules would put the
/// agent there anyway, no choice is kept, so that a later rule change moves it again.
pub fn move_agent(state: &mut AppState, agent: AgentId, target: &ProjectKey) {
    if let ProjectKey::Kept(id) = target
        && kept(state, *id).is_none()
    {
        return;
    }
    forget_agent(state, agent);
    let Some(key) = grouping::agent_key(state, agent) else {
        return;
    };
    let chosen = kept_id(state, target);
    let wanted = chosen.map_or(ProjectKey::None, ProjectKey::Kept);
    let by_rules = state
        .agents
        .get(&agent)
        .map(|entry| project_of(state, entry));
    if by_rules.as_ref() != Some(&wanted) {
        state
            .prefs
            .projects
            .agents
            .entry(key.machine)
            .or_default()
            .insert(key.agent, chosen);
    }
    project_menu::prune(state);
}

/// Renames a kept project. An empty name changes nothing.
pub fn rename(state: &mut AppState, id: ProjectId, name: &str) {
    let name = name.trim();
    if name.is_empty() {
        return;
    }
    if let Some(project) = kept_mut(state, id) {
        name.clone_into(&mut project.name);
    }
}

pub fn set_color(state: &mut AppState, id: ProjectId, color: ProfileColor) {
    if let Some(project) = kept_mut(state, id) {
        project.color = color;
    }
}

/// Adds a rule from what the user typed: a remote in any form, or a folder's path. Empty text
/// and a rule the project has already add nothing.
pub fn add_rule(state: &mut AppState, id: ProjectId, rule: ProjectRule) {
    let rule = match rule {
        ProjectRule::Folder(text) => ProjectRule::Folder(text.trim().to_owned()),
        repository @ ProjectRule::Repository(_) => repository,
    };
    let empty = match &rule {
        ProjectRule::Repository(repository) => repository.is_empty(),
        ProjectRule::Folder(text) => text.is_empty(),
    };
    if empty {
        return;
    }
    if let Some(project) = kept_mut(state, id)
        && !project.rules.contains(&rule)
    {
        project.rules.push(rule);
    }
}

pub fn remove_rule(state: &mut AppState, id: ProjectId, index: usize) {
    if let Some(project) = kept_mut(state, id)
        && index < project.rules.len()
    {
        project.rules.remove(index);
    }
}

/// Deletes a kept project. Its agents go where the rules put them now, and the ones moved to it
/// by hand lose that choice, as the new agent form does.
pub fn delete(state: &mut AppState, id: ProjectId) {
    let projects = &mut state.prefs.projects;
    projects.list.retain(|project| project.id != id);
    for agents in projects.agents.values_mut() {
        agents.retain(|_, chosen| *chosen != Some(id));
    }
    projects.agents.retain(|_, agents| !agents.is_empty());
    if let Some(form) = state.ui.pages.new_agent_mut() {
        form.project
            .take_if(|picked| *picked == ProjectKey::Kept(id));
    }
}

/// Moves a kept project just above `before`, or to the end of the kept ones.
pub fn reorder(state: &mut AppState, id: ProjectId, before: Option<ProjectId>) {
    let list = &mut state.prefs.projects.list;
    let Some(from) = list.iter().position(|project| project.id == id) else {
        return;
    };
    let project = list.remove(from);
    let at = before
        .and_then(|before| list.iter().position(|project| project.id == before))
        .unwrap_or(list.len());
    list.insert(at, project);
}

/// Drops the choice of an agent the daemon removed, whose id a later agent may take.
pub fn forget_agent(state: &mut AppState, agent: AgentId) {
    let Some(key) = grouping::agent_key(state, agent) else {
        return;
    };
    let projects = &mut state.prefs.projects;
    if let Some(agents) = projects.agents.get_mut(&key.machine) {
        agents.remove(&key.agent);
        if agents.is_empty() {
            projects.agents.remove(&key.machine);
        }
    }
}

fn kept_mut(state: &mut AppState, id: ProjectId) -> Option<&mut Project> {
    state
        .prefs
        .projects
        .list
        .iter_mut()
        .find(|project| project.id == id)
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use cockpit_protocol::{
        AgentStatus, AgentSummary, Catchup, Event, EventRecord, Method, PlanUsage, ResponseBody,
        Seq, Settings, Snapshot,
    };

    use super::*;
    use crate::prefs::GroupBy;
    use crate::state::drafts::{Drafts, FolderDraft};
    use crate::state::fixtures::{MACHINE, state_with, summary};
    use crate::state::folder_field::FieldOwner;
    use crate::state::pages::PageKey;
    use crate::state::requests::{self, Purpose};
    use crate::state::{actions, apply, folder_field};

    const BILLING: &str = "github.com/acme/billing";
    const GATEWAY: &str = "github.com/acme/api-gateway";

    fn repo(remote: &str) -> Repository {
        Repository::from_remote(remote)
    }

    /// Agents 1 and 2 in the billing repository, 3 in the gateway's, 4 outside git.
    fn agents() -> AppState {
        let mut state = state_with(
            [
                (1, Some(BILLING)),
                (2, Some(BILLING)),
                (3, Some(GATEWAY)),
                (4, None),
            ]
            .into_iter()
            .map(|(id, repository)| {
                let mut agent = summary(id, AgentStatus::Idle);
                agent.repository = repository.map(repo);
                agent
            })
            .collect(),
        );
        state.prefs.sidebar.group_by = GroupBy::Project;
        state
    }

    fn project(state: &AppState, id: u32) -> ProjectKey {
        project_of(state, &state.agents[&AgentId::new(id)])
    }

    fn order(state: &AppState) -> Vec<AgentId> {
        state
            .sidebar_order()
            .iter()
            .map(|entry| entry.id())
            .collect()
    }

    /// Whether `upper` sits just above `lower` in the sidebar's order.
    fn just_above(state: &AppState, upper: u32, lower: u32) -> bool {
        let order = order(state);
        let at = |id| order.iter().position(|agent| *agent == AgentId::new(id));
        at(upper).map(|at| at + 1) == at(lower)
    }

    /// The app's order puts the gateway's agent 3 between the billing agents 1 and 2. On
    /// screen, the gateway's group comes first: 3, then 1 and 2, then 4.
    fn interleaved() -> AppState {
        let mut state = agents();
        state.prefs.agent_order = [1, 3, 2, 4]
            .into_iter()
            .filter_map(|id| grouping::agent_key(&state, AgentId::new(id)))
            .collect();
        state
    }

    fn shown(state: &AppState) -> Vec<AgentId> {
        state
            .sidebar_groups()
            .iter()
            .flat_map(|group| group.rows.iter().map(|entry| entry.id()))
            .collect()
    }

    #[test]
    fn alt_up_moves_the_agent_above_the_row_above_it_on_screen() {
        let mut state = interleaved();
        state.ui.selected = Some(AgentId::new(2));

        actions::move_selected(&mut state, actions::Direction::Up);

        assert_eq!(shown(&state), [3, 2, 1, 4].map(AgentId::new));
    }

    #[test]
    fn closing_an_agent_selects_the_row_below_it_on_screen() {
        let mut state = interleaved();
        state.ui.selected = Some(AgentId::new(1));

        actions::close_agent(&mut state, &mut Drafts::default(), AgentId::new(1));

        assert_eq!(state.ui.selected, Some(AgentId::new(2)));
    }

    #[test]
    fn a_drop_above_a_row_of_another_project_moves_the_agent_into_it() {
        let mut state = agents();

        actions::drop_agent(&mut state, AgentId::new(4), Some(AgentId::new(1)), None);

        let billing = ProjectKey::Kept(state.prefs.projects.list[0].id);
        assert_eq!(project(&state, 4), billing);
        assert!(just_above(&state, 4, 1));
    }

    #[test]
    fn a_drop_at_a_group_end_moves_the_agent_to_its_bottom() {
        let mut state = agents();

        actions::drop_agent(&mut state, AgentId::new(1), None, Some(&ProjectKey::None));

        assert_eq!(project(&state, 1), ProjectKey::None);
        assert!(just_above(&state, 4, 1));
    }

    #[test]
    fn a_drop_in_the_same_group_keeps_no_choice() {
        let mut state = agents();

        actions::drop_agent(&mut state, AgentId::new(2), Some(AgentId::new(1)), None);

        assert!(state.prefs.projects.agents.is_empty());
        assert!(state.prefs.projects.list.is_empty());
        assert!(just_above(&state, 2, 1));
    }

    #[test]
    fn a_new_agent_s_project_comes_from_the_folder_s_rules_or_its_agents() {
        let mut state = agents();
        let work = create(&mut state, "Work");
        add_rule(
            &mut state,
            work,
            ProjectRule::Folder("/scratch/*".to_owned()),
        );
        let guess =
            |state: &AppState, folder: &str| for_new_agent(state, MACHINE, Path::new(folder));

        assert_eq!(
            guess(&state, "/work/project-1"),
            Some(ProjectKey::Repository(repo(BILLING)))
        );
        assert_eq!(
            guess(&state, "/scratch/notes"),
            Some(ProjectKey::Kept(work))
        );
        assert_eq!(guess(&state, "/elsewhere"), None);
        assert_eq!(
            for_new_agent(&state, MachineId::new(1), Path::new("/work/project-1")),
            None
        );
    }

    /// Agent 2 started after agent 1: its folder comes first.
    #[test]
    fn the_pages_recent_folders_say_their_project_and_a_pick_keeps_its_own() {
        let state = agents();
        let billing = ProjectKey::Repository(repo(BILLING));
        let folders = |picked: Option<&ProjectKey>| -> Vec<(PathBuf, ProjectKey)> {
            recent_folders(&state, MACHINE, picked)
                .into_iter()
                .map(|folder| (folder.recent.folder, folder.project))
                .collect()
        };

        let all = folders(None);
        let picked = folders(Some(&billing));

        assert_eq!(
            all,
            [
                (PathBuf::from("/work/project-4"), ProjectKey::None),
                (
                    PathBuf::from("/work/project-3"),
                    ProjectKey::Repository(repo(GATEWAY))
                ),
                (PathBuf::from("/work/project-2"), billing.clone()),
                (PathBuf::from("/work/project-1"), billing.clone()),
            ]
        );
        assert_eq!(
            picked,
            [
                (PathBuf::from("/work/project-2"), billing.clone()),
                (PathBuf::from("/work/project-1"), billing.clone()),
            ]
        );
    }

    #[test]
    fn a_project_pick_puts_its_latest_folder_unless_the_field_names_one_of_its_own() {
        let state = agents();
        let billing = ProjectKey::Repository(repo(BILLING));
        let pick =
            |typed: &str, project: &ProjectKey| folder_for_pick(&state, MACHINE, typed, project);
        let nowhere = ProjectKey::Kept(ProjectId::new(9));

        assert_eq!(
            pick("/work/project-3", &billing),
            Some(PathBuf::from("/work/project-2"))
        );
        assert_eq!(pick("", &billing), Some(PathBuf::from("/work/project-2")));
        assert_eq!(pick("/work/project-1", &billing), None);
        assert_eq!(pick("/work/project-3", &nowhere), None);
    }

    /// Agent 4 started last, and was moved by hand to a project its folder would not give.
    #[test]
    fn the_new_agent_page_opens_on_the_last_agent_s_project_picked_by_hand() {
        let mut state = agents();
        let mut drafts = Drafts::default();
        let work = create(&mut state, "Work");
        let automatic = |state: &mut AppState, drafts: &mut Drafts| {
            actions::open_new_agent(state, drafts);
            let project = state
                .ui
                .pages
                .new_agent()
                .and_then(|form| form.project.clone());
            state.ui.pages.close(PageKey::NewAgent);
            project
        };

        let before = automatic(&mut state, &mut drafts);
        move_agent(&mut state, AgentId::new(4), &ProjectKey::Kept(work));
        let after = automatic(&mut state, &mut drafts);

        assert_eq!(before, None);
        assert_eq!(after, Some(ProjectKey::Kept(work)));
    }

    /// Agent 4 started last, and each agent was moved by hand to a project its folder would not
    /// give.
    #[test]
    fn the_new_agent_page_opens_on_the_selected_agent_s_project_picked_by_hand() {
        let mut state = agents();
        let work = create(&mut state, "Work");
        let home = create(&mut state, "Home");
        move_agent(&mut state, AgentId::new(4), &ProjectKey::Kept(home));
        move_agent(&mut state, AgentId::new(2), &ProjectKey::Kept(work));
        state.ui.selected = Some(AgentId::new(2));

        actions::open_new_agent(&mut state, &mut Drafts::default());

        assert!(
            state
                .ui
                .pages
                .new_agent()
                .is_some_and(|form| form.project == Some(ProjectKey::Kept(work)))
        );
    }

    /// "Work" has no rule: agent 4 is in it because it was moved there by hand.
    #[test]
    fn a_project_picked_lists_the_folders_of_its_agents_moved_by_hand() {
        let mut state = agents();
        let work = ProjectKey::Kept(create(&mut state, "Work"));
        move_agent(&mut state, AgentId::new(4), &work);

        let listed: Vec<PathBuf> = recent_folders(&state, MACHINE, Some(&work))
            .into_iter()
            .map(|folder| folder.recent.folder)
            .collect();
        let kept_field = folder_for_pick(&state, MACHINE, "/work/project-4", &work);
        let filled_field = folder_for_pick(&state, MACHINE, "", &work);

        assert_eq!(listed, [PathBuf::from("/work/project-4")]);
        assert_eq!(kept_field, None);
        assert_eq!(filled_field, Some(PathBuf::from("/work/project-4")));
    }

    /// The daemon may report a Windows folder in its verbatim form, which the recent folders show
    /// without the `\\?\` prefix.
    #[test]
    fn a_windows_recent_folder_finds_the_repository_of_its_verbatim_agent() {
        let mut agent = summary(1, AgentStatus::Idle);
        agent.folder = PathBuf::from(r"\\?\D:\Work\Billing");
        agent.repository = Some(repo(BILLING));
        let state = state_with(vec![agent]);

        let folders = recent_folders(&state, MACHINE, None);
        let other_case = for_new_agent(&state, MACHINE, Path::new(r"d:\work\billing"));

        let billing = ProjectKey::Repository(repo(BILLING));
        assert_eq!(folders.len(), 1);
        assert_eq!(folders[0].project, billing);
        assert_eq!(other_case, Some(billing));
    }

    /// The field lists the folders in `/work/`, with the first one highlighted, when the pick
    /// comes.
    #[test]
    fn a_project_pick_that_fills_the_field_closes_the_list_under_it() {
        let mut state = agents();
        let mut drafts = Drafts::default();
        let billing = ProjectKey::Repository(repo(BILLING));
        actions::open_new_agent(&mut state, &mut drafts);
        *drafts.folder_mut(FieldOwner::NewAgent) = FolderDraft {
            text: "/work/".to_owned(),
            highlighted: Some(0),
        };
        folder_field::follow(&mut state, &drafts, FieldOwner::NewAgent);

        let text = actions::pick_new_agent_project(&mut state, &mut drafts, billing.clone());

        let Some(form) = state.ui.pages.new_agent() else {
            panic!("the page closed");
        };
        assert_eq!(text.as_deref(), Some("/work/project-2"));
        assert_eq!(drafts.folder(FieldOwner::NewAgent), "/work/project-2");
        assert_eq!(drafts.folder_draft(FieldOwner::NewAgent).highlighted, None);
        assert_eq!(form.folders, None);
        assert_eq!(form.project, Some(billing));
        assert_eq!(form.menu, None);
    }

    /// Agent 9, in the billing repository.
    fn started_summary() -> AgentSummary {
        let mut agent = summary(9, AgentStatus::Idle);
        agent.repository = Some(repo(BILLING));
        agent
    }

    /// The start's answer for agent 9, with `picked` from the page.
    fn answer_start(state: &mut AppState, picked: ProjectKey) {
        requests::apply_response(
            state,
            &mut Drafts::default(),
            Method::AgentStart,
            Purpose::Start {
                project: Some(picked),
            },
            Ok(ResponseBody::AgentStarted {
                agent: AgentId::new(9),
            }),
            MACHINE,
        );
    }

    fn add_started(state: &mut AppState) {
        let added = EventRecord {
            seq: Seq::new(1),
            event: Event::AgentAdded(started_summary()),
        };
        apply::apply(state, &mut Drafts::default(), added, MACHINE);
    }

    /// Starts agent 9 in the billing repository with `picked` from the page, its start's
    /// answer arriving before its summary or after it.
    fn start_with_pick(picked: &str, answer_first: bool) -> AppState {
        let mut state = agents();
        let picked = ProjectKey::Repository(repo(picked));
        if answer_first {
            answer_start(&mut state, picked.clone());
        }
        add_started(&mut state);
        if !answer_first {
            answer_start(&mut state, picked);
        }
        state
    }

    #[test]
    fn a_started_agent_joins_the_project_picked_on_the_page() {
        for answer_first in [true, false] {
            let mut state = start_with_pick(GATEWAY, answer_first);

            let gateway = keep(&mut state, &repo(GATEWAY));
            assert_eq!(project(&state, 9), ProjectKey::Kept(gateway));
            assert!(state.ui.picked_projects.is_empty());
        }
    }

    #[test]
    fn a_page_pick_the_rules_agree_with_is_no_choice_whichever_message_comes_first() {
        for answer_first in [true, false] {
            let state = start_with_pick(BILLING, answer_first);

            let billing = state.prefs.projects.list[0].id;
            assert_eq!(
                project(&state, 9),
                ProjectKey::Kept(billing),
                "{answer_first}"
            );
            assert!(state.prefs.projects.agents.is_empty(), "{answer_first}");
        }
    }

    #[test]
    fn a_page_pick_applies_when_a_snapshot_brings_the_agent_s_summary() {
        let mut state = agents();
        answer_start(&mut state, ProjectKey::Repository(repo(GATEWAY)));
        let mut listed: Vec<AgentSummary> = state
            .agents
            .values()
            .map(|entry| entry.summary.clone())
            .collect();
        listed.push(started_summary());

        apply::apply_catchup(
            &mut state,
            &mut Drafts::default(),
            Catchup::Snapshot(Snapshot {
                agents: listed,
                plan_usage: PlanUsage::default(),
                settings: Settings::default(),
                last_seq: None,
                profiles: Vec::new(),
                other_plan_usage: Vec::new(),
            }),
            MACHINE,
        );

        let gateway = keep(&mut state, &repo(GATEWAY));
        assert_eq!(project(&state, 9), ProjectKey::Kept(gateway));
        assert!(state.ui.picked_projects.is_empty());
    }

    #[test]
    fn a_page_pick_of_a_project_deleted_before_the_summary_keeps_no_choice() {
        let mut state = agents();
        let work = create(&mut state, "Work");
        answer_start(&mut state, ProjectKey::Kept(work));
        delete(&mut state, work);

        add_started(&mut state);

        assert_eq!(project(&state, 9), ProjectKey::Repository(repo(BILLING)));
        assert!(state.prefs.projects.agents.is_empty());
    }

    #[test]
    fn without_kept_projects_each_repository_makes_a_temporary_one() {
        let state = agents();

        assert_eq!(project(&state, 1), ProjectKey::Repository(repo(BILLING)));
        assert_eq!(project(&state, 3), ProjectKey::Repository(repo(GATEWAY)));
        assert_eq!(project(&state, 4), ProjectKey::None);
        assert_eq!(
            shown_projects(&state),
            [
                ProjectKey::Repository(repo(GATEWAY)),
                ProjectKey::Repository(repo(BILLING)),
                ProjectKey::None,
            ]
        );
        let look = look(&state, &ProjectKey::Repository(repo(BILLING)));
        assert_eq!((look.name.as_str(), look.temporary), ("billing", true));
    }

    #[test]
    fn keeping_a_temporary_project_saves_it_with_its_repository() {
        let mut state = agents();

        let id = keep(&mut state, &repo(BILLING));
        let again = keep(&mut state, &repo(BILLING));

        assert_eq!(id, again);
        assert_eq!(project(&state, 2), ProjectKey::Kept(id));
        assert_eq!(state.prefs.projects.list.len(), 1);
        assert_eq!(shown_projects(&state).first(), Some(&ProjectKey::Kept(id)));
    }

    #[test]
    fn a_folder_rule_holds_its_folder_and_a_wildcard_its_start() {
        let mut state = agents();
        let id = create(&mut state, "Work");
        add_rule(
            &mut state,
            id,
            ProjectRule::Folder("/work/project-4".to_owned()),
        );
        let other = create(&mut state, "Wildcard");
        add_rule(
            &mut state,
            other,
            ProjectRule::Folder("/work/project-*".to_owned()),
        );

        assert_eq!(project(&state, 4), ProjectKey::Kept(id));
        assert_eq!(project(&state, 3), ProjectKey::Kept(other));
    }

    #[test]
    fn one_folder_written_two_ways_goes_to_the_first_project() {
        let mut state = agents();
        let first = create(&mut state, "First");
        add_rule(
            &mut state,
            first,
            ProjectRule::Folder("/work/project-1".to_owned()),
        );
        let second = create(&mut state, "Second");
        add_rule(
            &mut state,
            second,
            ProjectRule::Folder("/work//project-1/".to_owned()),
        );

        assert_eq!(project(&state, 1), ProjectKey::Kept(first));
    }

    #[test]
    fn the_most_precise_rule_wins_whatever_the_order_of_the_projects() {
        let mut state = agents();
        let short = create(&mut state, "All work");
        add_rule(&mut state, short, ProjectRule::Folder("/work/*".to_owned()));
        let wildcard = create(&mut state, "Projects");
        add_rule(
            &mut state,
            wildcard,
            ProjectRule::Folder("/work/project-*".to_owned()),
        );
        let folder = create(&mut state, "One folder");
        add_rule(
            &mut state,
            folder,
            ProjectRule::Folder("/work/project-1".to_owned()),
        );
        let billing = create(&mut state, "Billing");
        add_rule(&mut state, billing, ProjectRule::Repository(repo(BILLING)));

        assert_eq!(project(&state, 1), ProjectKey::Kept(folder));
        assert_eq!(project(&state, 2), ProjectKey::Kept(billing));
        assert_eq!(project(&state, 3), ProjectKey::Kept(wildcard));
        assert_eq!(
            for_new_agent(&state, MACHINE, Path::new("/work/other")),
            Some(ProjectKey::Kept(short))
        );
    }

    #[test]
    fn a_wildcard_on_a_windows_folder_ignores_case_and_the_separator() {
        let mut state = agents();
        if let Some(entry) = state.agents.get_mut(&AgentId::new(4)) {
            entry.summary.folder = PathBuf::from(r"C:\Work\Calc-Parser");
        }
        let id = create(&mut state, "Calc");
        add_rule(
            &mut state,
            id,
            ProjectRule::Folder("c:/work/calc-*".to_owned()),
        );

        assert_eq!(project(&state, 4), ProjectKey::Kept(id));
        assert_eq!(project(&state, 3), ProjectKey::Repository(repo(GATEWAY)));
    }

    #[test]
    fn a_rule_typed_in_any_form_matches_the_normalized_repository() {
        let mut state = agents();
        let id = create(&mut state, "Gateway");

        add_rule(
            &mut state,
            id,
            RuleKind::Repository.rule("git@github.com:acme/api-gateway.git".to_owned()),
        );

        assert_eq!(project(&state, 3), ProjectKey::Kept(id));
    }

    #[test]
    fn a_moved_agent_stays_until_its_project_goes_and_a_move_back_leaves_no_choice() {
        let mut state = agents();
        let id = create(&mut state, "Elsewhere");

        move_agent(&mut state, AgentId::new(1), &ProjectKey::Kept(id));
        let moved = project(&state, 1);
        move_agent(
            &mut state,
            AgentId::new(1),
            &ProjectKey::Repository(repo(BILLING)),
        );
        let back = project(&state, 1);
        move_agent(&mut state, AgentId::new(2), &ProjectKey::Kept(id));
        delete(&mut state, id);

        assert_eq!(moved, ProjectKey::Kept(id));
        // Moving into the temporary project kept it, and the rules put the agent there.
        assert!(matches!(back, ProjectKey::Kept(_)));
        assert!(state.prefs.projects.agents.is_empty());
        assert!(matches!(project(&state, 2), ProjectKey::Kept(_)));
    }

    #[test]
    fn a_moved_agent_can_leave_every_project() {
        let mut state = agents();

        move_agent(&mut state, AgentId::new(1), &ProjectKey::None);

        assert_eq!(project(&state, 1), ProjectKey::None);
    }

    #[test]
    fn projects_reorder_and_a_new_one_never_takes_a_deleted_ones_id() {
        let mut state = agents();
        let first = create(&mut state, "First");
        let second = create(&mut state, "Second");

        reorder(&mut state, second, Some(first));
        delete(&mut state, first);
        let third = create(&mut state, "Third");

        let ids: Vec<ProjectId> = state
            .prefs
            .projects
            .list
            .iter()
            .map(|project| project.id)
            .collect();
        assert_eq!(ids, [second, third]);
        assert_ne!(third, first);
    }

    #[test]
    fn a_header_key_reads_back_from_its_text() {
        for key in [
            ProjectKey::Kept(ProjectId::new(3)),
            ProjectKey::Repository(repo(BILLING)),
            ProjectKey::Repository(repo("/srv/git/billing/.git")),
            ProjectKey::None,
        ] {
            assert_eq!(key.to_string().parse::<ProjectKey>(), Ok(key));
        }
        assert!("kept:x".parse::<ProjectKey>().is_err());
    }

    #[test]
    fn a_temporary_project_keeps_its_color() {
        assert_eq!(color_of(&repo(BILLING)), color_of(&repo(BILLING)));
    }
}
