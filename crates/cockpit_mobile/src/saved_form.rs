//! The new agent form as the app keeps it on disk while it holds a message or a name, so that both
//! outlive the app.

use std::collections::BTreeMap;
use std::path::PathBuf;

use cockpit_app::machine::MachineId;
use cockpit_app::state::folder_field::FieldOwner;
use cockpit_app::state::pages::{self, Page};
use cockpit_app::state::projects::ProjectKey;
use cockpit_app::state::{AppState, Drafts, NewAgentForm};
use cockpit_protocol::{Effort, PermissionMode, ProfileId};
use serde::{Deserialize, Serialize};

use crate::new_agent;
use crate::saved_agent::SavedServer;
use crate::server::Server;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SavedForm {
    #[serde(flatten)]
    server: SavedServer,
    folder: String,
    name: String,
    message: String,
    #[serde(flatten)]
    choices: Choices,
}

/// What the form's menus picked.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Choices {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    effort: Option<Effort>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    mode: Option<PermissionMode>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    profile: Option<ProfileId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    project: Option<ProjectKey>,
}

/// The open form's machine and choices: with the drafts, all that `collect` reads.
pub fn choices(state: &AppState) -> Option<(MachineId, Choices)> {
    let form = state.ui.pages.new_agent()?;
    let choices = Choices {
        model: form.model.clone(),
        effort: form.effort,
        mode: form.mode,
        profile: form.profile,
        project: form.project.clone(),
    };
    Some((form.machine, choices))
}

/// What to keep of the form, or `None` when it is closed or holds no text.
pub fn collect(
    state: &AppState,
    drafts: &Drafts,
    servers: &BTreeMap<MachineId, Server>,
) -> Option<SavedForm> {
    let (machine, choices) = choices(state)?;
    if !new_agent::holds_text(drafts) {
        return None;
    }
    Some(SavedForm {
        server: SavedServer::of(machine, servers)?,
        folder: drafts.folder(FieldOwner::NewAgent).to_owned(),
        name: drafts.new_agent.name.clone(),
        message: drafts.new_agent.prompt.text.clone(),
        choices,
    })
}

/// Puts a kept form back, for the next time the user opens it. One of a server the app no longer
/// has is left out, and so is its project when the app no longer has it.
pub fn restore(
    kept: SavedForm,
    state: &mut AppState,
    drafts: &mut Drafts,
    servers: &BTreeMap<MachineId, Server>,
) {
    let Some(machine) = kept.server.among(servers) else {
        return;
    };
    let Choices {
        model,
        effort,
        mode,
        profile,
        project,
    } = kept.choices;
    let project = project.filter(|project| match project {
        ProjectKey::Kept(id) => state.prefs.projects.list.iter().any(|kept| kept.id == *id),
        ProjectKey::Repository(_) | ProjectKey::None => true,
    });
    let form = NewAgentForm {
        machine,
        model,
        effort,
        mode,
        profile,
        project,
        defaults_folder: PathBuf::from(kept.folder.trim()),
        ..NewAgentForm::default()
    };
    pages::open(state, Page::NewAgent(form));
    drafts.new_agent.name = kept.name;
    drafts.new_agent.prompt.text = kept.message;
    drafts.folder_mut(FieldOwner::NewAgent).text = kept.folder;
}

#[cfg(test)]
mod tests {
    use cockpit_app::state::{actions, projects};

    use super::*;
    use crate::phone_state::PhoneState;

    fn server(host: &str) -> Server {
        Server {
            name: host.to_owned(),
            host: format!("{host}.example.org"),
            port: 22,
            user: "ops".to_owned(),
            remote_command: "/opt/yetack/bin/yetack".to_owned(),
            confirmed: None,
        }
    }

    fn app(hosts: &[&str]) -> (AppState, PhoneState, Drafts) {
        let mut state = AppState::new();
        let servers = hosts.iter().map(|host| server(host)).collect();
        let phone = PhoneState::with_servers(&mut state, servers);
        (state, phone, Drafts::default())
    }

    /// The form of an app on `lark` alone, with a message and what the menus picked.
    fn filled() -> (AppState, PhoneState, Drafts) {
        let (mut state, mut phone, mut drafts) = app(&["lark"]);
        phone.open_new_agent(&mut state, &mut drafts);
        actions::with_new_agent_form(&mut state, |form| {
            form.model = Some("opus".to_owned());
            form.effort = Some(Effort::High);
            form.mode = Some(PermissionMode::Plan);
            form.profile = Some(ProfileId::new(2));
            form.project = Some(ProjectKey::None);
        });
        drafts.new_agent.prompt.text = "Fix the tides".to_owned();
        drafts.new_agent.name = "Tides".to_owned();
        drafts.folder_mut(FieldOwner::NewAgent).text = "/home/dev/tides".to_owned();
        (state, phone, drafts)
    }

    #[test]
    fn a_kept_form_opens_as_it_was_when_the_servers_moved() {
        let (state, phone, drafts) = filled();
        let kept = collect(&state, &drafts, &phone.servers).unwrap();

        let (mut state, mut phone, mut drafts) = app(&["heron", "lark"]);
        restore(kept.clone(), &mut state, &mut drafts, &phone.servers);
        phone.open_new_agent(&mut state, &mut drafts);

        let form = state.ui.pages.new_agent().unwrap();
        assert_eq!(form.machine, MachineId::new(2));
        assert_eq!(form.defaults_folder, PathBuf::from("/home/dev/tides"));
        assert_eq!(collect(&state, &drafts, &phone.servers), Some(kept));
    }

    #[test]
    fn a_form_without_text_and_a_cancelled_one_are_not_kept() {
        let (mut state, mut phone, mut drafts) = filled();
        phone.cancel_new_agent(&mut state);
        let cancelled = collect(&state, &drafts, &phone.servers);
        phone.open_new_agent(&mut state, &mut drafts);
        let empty = collect(&state, &drafts, &phone.servers);

        assert_eq!(cancelled, None);
        assert_eq!(empty, None);
    }

    /// The preferences, which hold the projects, are another file: it may be damaged alone.
    #[test]
    fn a_project_the_app_no_longer_has_is_not_picked_again() {
        let (mut state, phone, drafts) = filled();
        let project = ProjectKey::Kept(projects::create(&mut state, "Harbor maps"));
        actions::with_new_agent_form(&mut state, |form| form.project = Some(project.clone()));
        let kept = collect(&state, &drafts, &phone.servers).unwrap();
        let picked = |state: &AppState| state.ui.pages.new_agent().unwrap().project.clone();

        let (mut with_it, phone, mut drafts) = app(&["lark"]);
        with_it.prefs = state.prefs.clone();
        restore(kept.clone(), &mut with_it, &mut drafts, &phone.servers);
        let (mut without, phone, mut drafts) = app(&["lark"]);
        restore(kept, &mut without, &mut drafts, &phone.servers);

        assert_eq!(picked(&with_it), Some(project));
        assert_eq!(picked(&without), None);
    }

    #[test]
    fn a_form_of_a_server_no_longer_there_is_left_out() {
        let (state, phone, drafts) = filled();
        let kept = collect(&state, &drafts, &phone.servers).unwrap();

        let (mut state, phone, mut drafts) = app(&["heron"]);
        restore(kept, &mut state, &mut drafts, &phone.servers);

        assert!(state.ui.pages.new_agent().is_none());
        assert!(!new_agent::holds_text(&drafts));
    }
}
