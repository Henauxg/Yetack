//! What the new agent page shows in both apps: its project menu, its recent folders, and the name
//! the agent gets without one.

use std::path::{Path, PathBuf};

use cockpit_protocol::Timestamp;

use super::app_state::{AppState, Loadable};
use super::profiles::{self, ProfileLabel};
use super::projects::{self, ProjectKey};
use super::ui_state::NewAgentForm;
use crate::machine::MachineId;
use crate::prefs::ProfileColor;

/// The project choice that lets the app pick the project from the folder.
pub const AUTOMATIC: &str = "Automatic";

/// Recent folders the page offers.
pub const RECENT_FOLDERS: usize = 6;

/// A project as the page shows it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FormProject {
    pub key: ProjectKey,
    pub name: String,
    /// `None` for "No project".
    pub color: Option<ProfileColor>,
    pub temporary: bool,
}

impl FormProject {
    fn new(state: &AppState, key: ProjectKey) -> Self {
        let look = projects::look(state, &key);
        Self {
            key,
            name: look.name,
            color: look.color,
            temporary: look.temporary,
        }
    }
}

/// The page's project menu: the project picked, the one the folder would give, and every project
/// the agent can join.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FormProjects {
    pub picked: Option<FormProject>,
    /// What "Automatic" gives, when the app can tell before the agent starts.
    pub automatic: Option<FormProject>,
    pub targets: Vec<FormProject>,
}

impl FormProjects {
    /// `folder` is the one the page's field names, empty for none.
    pub fn new(state: &AppState, form: &NewAgentForm, folder: &str) -> Self {
        let automatic = (!folder.is_empty())
            .then(|| projects::for_new_agent(state, form.machine, Path::new(folder)))
            .flatten()
            .map(|key| FormProject::new(state, key));
        Self {
            picked: form.project.clone().map(|key| FormProject::new(state, key)),
            automatic,
            targets: projects::move_targets(state)
                .into_iter()
                .map(|key| FormProject::new(state, key))
                .collect(),
        }
    }

    /// What the menu says under "Automatic".
    pub fn automatic_note(&self) -> String {
        self.automatic.as_ref().map_or_else(
            || "From the folder's rules and repository".to_owned(),
            |project| format!("{}, from the folder", project.name),
        )
    }
}

/// A recent folder of the page.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecentRow {
    pub folder: PathBuf,
    pub used: Timestamp,
    /// The profile of its last use, when the machine has several.
    pub profile: Option<ProfileLabel>,
    /// The project an agent started there joins, while none is picked.
    pub project: Option<FormProject>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecentFolders {
    pub rows: Vec<RecentRow>,
    /// The past sessions, which bring more of them, are on their way.
    pub loading: bool,
    /// The project picked, whose folders alone show.
    pub project: Option<String>,
}

impl RecentFolders {
    pub fn of(state: &AppState, form: &NewAgentForm) -> Self {
        let loading = state.machines.get(form.machine).is_none_or(|known| {
            matches!(known.sessions, Loadable::NotRequested | Loadable::Loading)
        });
        Self {
            loading,
            ..Self::known(state, form.machine, form.project.as_ref())
        }
    }

    /// The folders of `machine` that the app knows already, for a form that asks for no past
    /// session.
    pub fn known(state: &AppState, machine: MachineId, picked: Option<&ProjectKey>) -> Self {
        let rows = projects::recent_folders(state, machine, picked)
            .into_iter()
            .take(RECENT_FOLDERS)
            .map(|folder| RecentRow {
                profile: profiles::label(state, machine, folder.recent.profile),
                // Once a project is picked, every row is its own.
                project: (picked.is_none() && folder.project != ProjectKey::None)
                    .then(|| FormProject::new(state, folder.project)),
                folder: folder.recent.folder,
                used: folder.recent.used,
            })
            .collect();
        // "No project" lists every folder, under the usual label.
        let project = picked
            .filter(|key| **key != ProjectKey::None)
            .map(|key| projects::look(state, key).name);
        Self {
            rows,
            loading: false,
            project,
        }
    }

    pub fn heading(&self) -> String {
        match &self.project {
            Some(name) => format!("Recent folders in {name}"),
            None => "Recent folders".to_owned(),
        }
    }

    /// How many rows stand for the folders on their way, so that the list does not grow under a
    /// finger or the pointer.
    pub fn placeholders(&self) -> usize {
        if self.loading {
            RECENT_FOLDERS.saturating_sub(self.rows.len())
        } else {
            0
        }
    }
}

/// What the page says when the picked project has no recent folder on `machine`.
pub fn no_recent_folder(project: &str, machine: &str) -> String {
    format!("No recent folder of {project} on {machine}. Type its folder above.")
}

/// The name of an agent started without one, which its daemon gives it: after its first message,
/// else its folder.
pub fn default_name(prompt: &str, folder: &str) -> String {
    let folder = folder.trim();
    if folder.is_empty() && prompt.trim().is_empty() {
        "Its first message's first line, or its folder's name".to_owned()
    } else {
        cockpit_protocol::default_title(Some(prompt), Path::new(folder))
    }
}

#[cfg(test)]
mod tests {
    use cockpit_protocol::{AgentStatus, Repository};

    use super::*;
    use crate::state::fixtures::{MACHINE, state_with, summary, the_machine_mut};

    /// Agent 1 runs in /work/project-1, in a repository, and agent 2 in /work/project-2.
    fn two_folders() -> (AppState, NewAgentForm) {
        let mut in_repository = summary(1, AgentStatus::Idle);
        in_repository.repository = Some(Repository::from_remote("github.com/acme/tides"));
        let mut state = state_with(vec![in_repository, summary(2, AgentStatus::Idle)]);
        the_machine_mut(&mut state).sessions = Loadable::Loaded(Vec::new());
        let form = NewAgentForm {
            machine: MACHINE,
            ..NewAgentForm::default()
        };
        (state, form)
    }

    #[test]
    fn automatic_names_the_project_the_folder_gives() {
        let (state, form) = two_folders();

        let known = FormProjects::new(&state, &form, "/work/project-1");
        let unknown = FormProjects::new(&state, &form, "/work/project-2");

        assert_eq!(known.automatic_note(), "tides, from the folder");
        assert_eq!(unknown.automatic, None);
        assert_eq!(
            unknown.automatic_note(),
            "From the folder's rules and repository"
        );
        let names: Vec<&str> = known.targets.iter().map(|to| to.name.as_str()).collect();
        assert_eq!(names, ["tides", "No project"]);
    }

    #[test]
    fn a_picked_project_keeps_its_own_recent_folders() {
        let (state, mut form) = two_folders();
        let all = RecentFolders::of(&state, &form);
        form.project = all.rows.iter().find_map(|row| {
            let project = row.project.as_ref()?;
            Some(project.key.clone())
        });

        let its_own = RecentFolders::of(&state, &form);
        form.project = Some(ProjectKey::None);
        let without = RecentFolders::of(&state, &form);

        assert_eq!(
            (all.rows.len(), all.heading()),
            (2, "Recent folders".into())
        );
        assert_eq!(its_own.heading(), "Recent folders in tides");
        assert_eq!(its_own.rows.len(), 1);
        assert_eq!(its_own.rows[0].folder, Path::new("/work/project-1"));
        assert_eq!(its_own.rows[0].project, None, "the heading says it");
        assert_eq!((without.rows.len(), without.project), (2, None));
    }

    #[test]
    fn rows_stand_for_the_folders_the_sessions_will_bring() {
        let (mut state, form) = two_folders();
        let loaded = RecentFolders::of(&state, &form).placeholders();
        the_machine_mut(&mut state).sessions = Loadable::Loading;

        let loading = RecentFolders::of(&state, &form).placeholders();

        assert_eq!((loaded, loading), (0, RECENT_FOLDERS - 2));
    }

    #[test]
    fn an_agent_without_a_name_takes_its_message_else_its_folder() {
        assert_eq!(
            default_name("Fix the lexer\nsoon", "/work"),
            "Fix the lexer"
        );
        assert_eq!(default_name(" ", " /work/parser "), "parser");
        assert_eq!(
            default_name("", ""),
            "Its first message's first line, or its folder's name"
        );
    }
}
