//! The notes an app shows in one list, the oldest first: the errors, what an action did, and the
//! closes that can be undone.

use super::ui_state::{NoteKind, UiState};
use crate::machine::MachineId;

/// What a note offers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NoteAction {
    /// `actions::undo_close`.
    UndoClose,
    /// `reopen_files::undo`.
    ReopenFiles,
    /// Connects the machine again, through the app's connection tasks.
    Connect(MachineId),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Note {
    /// One count for every note: a later one has a higher id.
    pub id: u32,
    pub text: String,
    pub kind: NoteKind,
    pub action: Option<NoteAction>,
}

pub fn listed(ui: &UiState) -> Vec<Note> {
    let told = ui.errors.iter().map(|note| Note {
        id: note.id,
        text: note.text.clone(),
        kind: note.kind,
        action: None,
    });
    let agent = ui.closed.iter().map(|closed| Note {
        id: closed.serial,
        text: format!("Closed {}", closed.title),
        kind: NoteKind::Info,
        action: closed.session.is_some().then_some(NoteAction::UndoClose),
    });
    let files = ui.closed_dock.iter().map(|closed| Note {
        id: closed.id,
        text: closed.text.clone(),
        kind: NoteKind::Info,
        action: Some(NoteAction::ReopenFiles),
    });
    let machines = ui.disconnected.iter().map(|gone| Note {
        id: gone.note,
        text: format!("Disconnected from {}", gone.name),
        kind: NoteKind::Info,
        action: Some(NoteAction::Connect(gone.machine)),
    });
    let mut notes: Vec<Note> = told.chain(agent).chain(files).chain(machines).collect();
    notes.sort_by_key(|note| note.id);
    notes
}

pub fn dismiss(ui: &mut UiState, id: u32) {
    ui.dismiss(id);
    ui.expire_closed(id);
    ui.closed_dock.take_if(|closed| closed.id == id);
    ui.disconnected.retain(|gone| gone.note != id);
}

#[cfg(test)]
mod tests {
    use cockpit_protocol::{AgentStatus, SessionId};

    use super::*;
    use crate::state::summary;

    #[test]
    fn the_notes_list_in_the_order_they_came_and_each_can_go() {
        let mut ui = UiState::default();
        let mut agent = summary(1, AgentStatus::Idle);
        agent.title = "Invoice export".to_owned();
        agent.session = Some(SessionId::new("session-1".to_owned()));
        ui.report("Cannot open a.pdf".to_owned());
        ui.note_closed(&agent, None, None);
        ui.inform("Copied".to_owned());

        let notes = listed(&ui);
        dismiss(&mut ui, notes[1].id);
        let left = listed(&ui);

        let shown: Vec<(&str, NoteKind, Option<NoteAction>)> = notes
            .iter()
            .map(|note| (note.text.as_str(), note.kind, note.action))
            .collect();
        assert_eq!(
            shown,
            [
                ("Cannot open a.pdf", NoteKind::Error, None),
                (
                    "Closed Invoice export",
                    NoteKind::Info,
                    Some(NoteAction::UndoClose)
                ),
                ("Copied", NoteKind::Info, None),
            ]
        );
        assert_eq!(left, [notes[0].clone(), notes[2].clone()]);
    }
}
