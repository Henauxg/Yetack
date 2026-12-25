//! The projects as both apps list them to edit: the desktop's Projects tab, and the phone's
//! Projects page.

use std::cmp::Reverse;
use std::collections::{BTreeMap, HashMap};

use super::app_state::AppState;
use super::projects::{self, ProjectKey, RuleKind};
use crate::format;
use crate::prefs::{ProfileColor, ProjectId, ProjectRule};

/// What stands in place of the rules of a project without one.
pub const NO_RULE: &str = "No rule: only the agents moved to it";

#[derive(Debug, Clone, PartialEq)]
pub struct ProjectCard {
    pub key: ProjectKey,
    pub name: String,
    pub color: ProfileColor,
    pub temporary: bool,
    pub rules: Vec<ProjectRule>,
    pub agents: usize,
}

impl ProjectCard {
    /// The rules on one line, `None` without any.
    pub fn summary(&self) -> Option<String> {
        let rules: Vec<&str> = self.rules.iter().map(rule_text).collect();
        (!rules.is_empty()).then(|| rules.join(" · "))
    }
}

/// The cards: the kept projects in their order, then the temporary ones by name.
pub fn cards(state: &AppState) -> Vec<ProjectCard> {
    let mut agents: HashMap<ProjectKey, usize> = HashMap::new();
    for entry in state.agents.values() {
        *agents
            .entry(projects::project_of(state, entry))
            .or_default() += 1;
    }
    let count = |key: &ProjectKey| agents.get(key).copied().unwrap_or(0);
    let mut cards: Vec<ProjectCard> = state
        .prefs
        .projects
        .list
        .iter()
        .map(|project| {
            let key = ProjectKey::Kept(project.id);
            ProjectCard {
                agents: count(&key),
                key,
                name: project.name.clone(),
                color: project.color,
                temporary: false,
                rules: project.rules.clone(),
            }
        })
        .collect();
    for key in projects::shown_projects(state) {
        let ProjectKey::Repository(repository) = &key else {
            continue;
        };
        let look = projects::look(state, &key);
        cards.push(ProjectCard {
            agents: count(&key),
            name: look.name,
            color: look.color.unwrap_or(ProfileColor::Blue),
            temporary: true,
            rules: vec![ProjectRule::Repository(repository.clone())],
            key,
        });
    }
    cards
}

pub fn rule_text(rule: &ProjectRule) -> &str {
    match rule {
        ProjectRule::Repository(repository) => repository.as_str(),
        ProjectRule::Folder(text) => text,
    }
}

pub fn kind_label(kind: RuleKind) -> &'static str {
    match kind {
        RuleKind::Repository => "Repository",
        RuleKind::Folder => "Folder",
    }
}

/// A rule the project could get, from where the agents work.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SuggestedRule {
    pub text: String,
    pub agents: usize,
}

/// The folders or the repositories of the agents, but for those the project has a rule for: the
/// ones with the most agents first.
pub fn suggested_rules(state: &AppState, id: ProjectId, kind: RuleKind) -> Vec<SuggestedRule> {
    let has: &[ProjectRule] = projects::kept(state, id).map_or(&[], |project| &project.rules);
    let mut agents: BTreeMap<String, usize> = BTreeMap::new();
    for entry in state.agents.values() {
        let text = match kind {
            RuleKind::Folder => Some(entry.summary.folder.to_string_lossy().into_owned()),
            RuleKind::Repository => entry
                .summary
                .repository
                .as_ref()
                .map(|repository| repository.as_str().to_owned()),
        };
        if let Some(text) = text.filter(|text| !has.contains(&kind.rule(text.clone()))) {
            *agents.entry(text).or_default() += 1;
        }
    }
    let mut rules: Vec<SuggestedRule> = agents
        .into_iter()
        .map(|(text, agents)| SuggestedRule { text, agents })
        .collect();
    rules.sort_by_key(|rule| Reverse(rule.agents));
    rules
}

/// What the phone asks before it deletes the project. `None` once the project is gone.
pub fn delete_question(state: &AppState, id: ProjectId) -> Option<String> {
    let name = &projects::kept(state, id)?.name;
    let agents = state
        .agents
        .values()
        .filter(|entry| projects::project_of(state, entry) == ProjectKey::Kept(id))
        .count();
    let then = match agents {
        0 => "It has no agent.".to_owned(),
        1 => "Its agent goes on running, and joins the project its folder matches, or none."
            .to_owned(),
        count => format!(
            "Its {} go on running. Each joins the project its folder matches, or none.",
            format::count(count, "agent", "agents")
        ),
    };
    Some(format!("Delete {name}? {then}"))
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use cockpit_protocol::{AgentStatus, AgentSummary, Repository};

    use super::*;
    use crate::state::{Drafts, actions, state_with, summary};

    const LEDGER: &str = "git.example.org/harbor/ledger";
    const TIDES: &str = "git.example.org/harbor/tides";

    fn agent(id: u32, folder: &str, repository: Option<&str>) -> AgentSummary {
        AgentSummary {
            folder: PathBuf::from(folder),
            repository: repository.map(Repository::from_remote),
            ..summary(id, AgentStatus::Idle)
        }
    }

    /// Two agents in the ledger's repository, which the project `Ledger` claims, one in the tides',
    /// and one in no repository.
    fn state() -> (AppState, ProjectId) {
        let mut state = state_with(vec![
            agent(1, "/work/ledger", Some(LEDGER)),
            agent(2, "/work/ledger", Some(LEDGER)),
            agent(3, "/work/tides", Some(TIDES)),
            agent(4, "/tmp/notes", None),
        ]);
        let id = projects::create(&mut state, "Ledger");
        let rule = RuleKind::Repository.rule(LEDGER.to_owned());
        projects::add_rule(&mut state, id, rule);
        (state, id)
    }

    #[test]
    fn the_kept_projects_come_first_and_each_counts_its_agents() {
        let (mut state, _) = state();
        projects::create(&mut state, "Release week");

        let cards = cards(&state);

        let shown: Vec<(&str, usize, bool, Option<String>)> = cards
            .iter()
            .map(|card| (&*card.name, card.agents, card.temporary, card.summary()))
            .collect();
        assert_eq!(
            shown,
            [
                ("Ledger", 2, false, Some(LEDGER.to_owned())),
                ("Release week", 0, false, None),
                ("tides", 1, true, Some(TIDES.to_owned())),
            ]
        );
    }

    #[test]
    fn a_rule_is_suggested_from_where_the_agents_work_unless_the_project_has_it() {
        let (state, id) = state();
        let texts = |kind| -> Vec<(String, usize)> {
            let rules = suggested_rules(&state, id, kind).into_iter();
            rules.map(|rule| (rule.text, rule.agents)).collect()
        };

        assert_eq!(
            texts(RuleKind::Folder),
            [
                ("/work/ledger".to_owned(), 2),
                ("/tmp/notes".to_owned(), 1),
                ("/work/tides".to_owned(), 1),
            ]
        );
        assert_eq!(texts(RuleKind::Repository), [(TIDES.to_owned(), 1)]);
    }

    #[test]
    fn the_new_agent_form_lets_go_of_a_deleted_project() {
        let (mut state, ledger) = state();
        let other = projects::create(&mut state, "Release week");
        actions::open_new_agent(&mut state, &mut Drafts::default());
        let picked = |state: &AppState| state.ui.pages.new_agent().unwrap().project.clone();
        actions::with_new_agent_form(&mut state, |form| {
            form.project = Some(ProjectKey::Kept(ledger));
        });

        projects::delete(&mut state, other);
        let kept = picked(&state);
        projects::delete(&mut state, ledger);

        assert_eq!(kept, Some(ProjectKey::Kept(ledger)));
        assert_eq!(picked(&state), None);
    }

    #[test]
    fn the_question_says_what_becomes_of_the_agents() {
        let (mut state, ledger) = state();
        let empty = projects::create(&mut state, "Release week");

        assert_eq!(
            delete_question(&state, ledger).as_deref(),
            Some(
                "Delete Ledger? Its 2 agents go on running. Each joins the project its folder matches, or none."
            )
        );
        assert_eq!(
            delete_question(&state, empty).as_deref(),
            Some("Delete Release week? It has no agent.")
        );
        projects::delete(&mut state, empty);
        assert_eq!(delete_question(&state, empty), None);
    }
}
