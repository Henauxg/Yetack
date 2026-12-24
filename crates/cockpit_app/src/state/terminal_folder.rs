//! The terminal folder dialog, from the shell menu's "Change…": the folder a terminal of another
//! machine starts in. Its field is the new agent page's folder field ([`folder_field`]): it lists
//! the folders of that machine as you type.

use cockpit_protocol::AgentId;

use super::app_state::AppState;
use super::docks::Dock;
use super::drafts::Drafts;
use super::folder_field::{self, FieldOwner};
use super::machine_terminals::{self, StartFolder};
use super::requests::Outgoing;
use super::terminals;
use super::ui_state::{Dialog, TerminalFolderForm};
use crate::machine::MachineId;

/// Opens the dialog, its field on the folder the menu named.
pub fn open(
    state: &mut AppState,
    drafts: &mut Drafts,
    agent: AgentId,
    machine: MachineId,
    dock: Dock,
) {
    terminals::close_menu(state, agent);
    let start = match machine_terminals::start_folder(state, agent, machine) {
        StartFolder::Project { folder, .. } => Some(folder),
        StartFolder::Home(home) => home,
    };
    state.ui.dialog = Some(Dialog::TerminalFolder(TerminalFolderForm {
        agent,
        dock,
        machine,
        folders: None,
        error: None,
    }));
    let style = folder_field::style(state, FieldOwner::TerminalFolder);
    let text = start.map_or_else(String::new, |folder| {
        style.folder_text(&folder.to_string_lossy())
    });
    folder_field::set_text(state, drafts, FieldOwner::TerminalFolder, text);
}

/// Opens the terminal in the folder the field names, with the machine's default shell. A path
/// that is not absolute stays in the field, and the dialog says why: the daemon would refuse it.
pub fn submit(state: &mut AppState, drafts: &Drafts) -> Vec<Outgoing> {
    let typed = folder_field::typed(state, drafts, FieldOwner::TerminalFolder);
    let Some(Dialog::TerminalFolder(form)) = &mut state.ui.dialog else {
        return Vec::new();
    };
    let folder = match typed {
        Ok(folder) => folder,
        Err(error) => {
            form.error = Some(error.to_owned());
            return Vec::new();
        }
    };
    let (agent, machine, dock) = (form.agent, form.machine, form.dock);
    state.ui.dialog = None;
    machine_terminals::open(state, agent, machine, None, Some(folder), dock)
}
