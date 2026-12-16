//! The agent's speech hints in the window: the prompt that asks an agent to write them, where a
//! new file goes, and how the mic's menu names a file.

use std::path::{Path, PathBuf};

use cockpit_app::path_style::PathStyle;
use cockpit_app::state::speech_hints::{self, MAX_HINT_CHARS, MAX_HINTS};
use cockpit_app::state::{AppState, Drafts, Popover};
use cockpit_protocol::{AgentId, SPEECH_HINTS_FILE, SPEECH_HINTS_FOLDER};

/// The file dictation looks for, from an agent's folder up to its checkout's top folder, as the
/// window names it.
pub fn hints_file() -> String {
    format!("{SPEECH_HINTS_FOLDER}/{SPEECH_HINTS_FILE}")
}

/// Where a new hints file goes, in `folder`, where the search stops, with the separators of the
/// agent's machine.
pub fn new_file(folder: &Path) -> PathBuf {
    let style = PathStyle::of(folder);
    let hints_folder = style.join(&folder.to_string_lossy(), SPEECH_HINTS_FOLDER);
    PathBuf::from(style.join(&hints_folder, SPEECH_HINTS_FILE))
}

/// What the prompt asks of the agent.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HintsTask {
    /// No file holds the hints yet.
    Write,
    Update,
}

/// The prompt that asks an agent to write the speech hints in `file`, or to update them.
pub fn prompt(file: &Path, task: HintsTask) -> String {
    let verb = match task {
        HintsTask::Write => "Write",
        HintsTask::Update => "Update",
    };
    format!(
        "{verb} the speech hints of this project in `{file}`. Dictation in Yetack reads them to spell the project's names right.\n\
         \n\
         - List the {MAX_HINTS} names a speech-to-text model is most likely to mishear: the project's crates and packages, its tools and libraries, and the file names and identifiers people say aloud. Leave out common English words.\n\
         - Write one name per line, as it is spelled, in at most {MAX_HINT_CHARS} characters of letters, digits, spaces and `. _ - / + :`. A line that starts with `#` is a comment.\n\
         - Put the names people say most often first: dictation keeps only the first {MAX_HINTS}.\n\
         \n\
         From now on, when the project gains or loses such a name, update the file.",
        file = file.display(),
    )
}

/// `file` as the mic's menu shows it: from the folder that holds `top`, where the search stopped,
/// so that the project's folder names it.
pub fn shown_path(file: &Path, top: &Path) -> String {
    let base = top.parent().unwrap_or(top);
    file.strip_prefix(base)
        .unwrap_or(file)
        .display()
        .to_string()
}

/// Opens the mic's menu of `agent`'s speech hints, or closes it. Opening asks the daemon for them
/// again, since the agent may have written the file since.
pub fn toggle_menu(state: &mut AppState, agent: AgentId) {
    let menu = Popover::SpeechHints { agent };
    state.ui.toggle_popover(menu);
    if state.ui.popover == Some(menu) {
        speech_hints::ask_again(state, agent);
    }
}

/// Puts `prompt` at the end of `agent`'s message, a blank line after its text: the user reads it,
/// and sends it.
pub fn ask(drafts: &mut Drafts, agent: AgentId, prompt: &str) {
    let text = &mut drafts.draft_mut(agent).text;
    if !text.trim().is_empty() {
        let breaks = 2 - text.chars().rev().take_while(|&c| c == '\n').count().min(2);
        text.push_str(&"\n".repeat(breaks));
    }
    text.push_str(prompt);
    drafts.draft_written(agent);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_prompt_names_the_file_and_the_rules_the_app_reads_it_by() {
        let file = Path::new("/home/dev/calc-parser/.yetack/speech-hints.txt");

        let write = prompt(file, HintsTask::Write);
        let update = prompt(file, HintsTask::Update);

        assert!(write.starts_with(
            "Write the speech hints of this project in `/home/dev/calc-parser/.yetack/speech-hints.txt`."
        ));
        assert!(update.starts_with("Update the speech hints"));
        assert!(write.contains("List the 40 names"));
        assert!(write.contains("in at most 40 characters"));
        assert!(write.contains("keeps only the first 40"));
    }

    #[test]
    fn the_menu_names_the_file_from_its_project_folder() {
        let top = Path::new("/home/dev/calc-parser");

        // As a daemon sends them, whole, with its own separators.
        let at_top = Path::new("/home/dev/calc-parser/.yetack/speech-hints.txt");
        let below = Path::new("/home/dev/calc-parser/lexer/.yetack/speech-hints.txt");

        assert_eq!(
            shown_path(at_top, top),
            "calc-parser/.yetack/speech-hints.txt"
        );
        assert_eq!(
            shown_path(below, top),
            "calc-parser/lexer/.yetack/speech-hints.txt"
        );
        assert_eq!(hints_file(), ".yetack/speech-hints.txt");
    }

    /// The agent may have written the file since the last answer.
    #[test]
    fn opening_the_menu_asks_for_the_hints_again() {
        use cockpit_app::state::fixtures::{MACHINE, the_machine_mut};
        use cockpit_app::state::{
            ConnectionState, Purpose, apply_response, needed_requests, state_with, summary,
        };
        use cockpit_protocol::{AgentStatus, Method, Request, ResponseBody};

        let agent = AgentId::new(1);
        let mut state = state_with(vec![summary(1, AgentStatus::Idle)]);
        the_machine_mut(&mut state).connection = ConnectionState::Connected;
        state.ui.selected = Some(agent);
        let asks = |state: &mut AppState| {
            needed_requests(state)
                .iter()
                .filter(|outgoing| matches!(outgoing.request, Request::AgentSpeechHints(_)))
                .count()
        };
        let selected = asks(&mut state);
        apply_response(
            &mut state,
            &mut Drafts::default(),
            Method::AgentSpeechHints,
            Purpose::SpeechHints { agent },
            Ok(ResponseBody::SpeechHints {
                file: None,
                folder: PathBuf::from("/work/project-1"),
            }),
            MACHINE,
        );

        toggle_menu(&mut state, agent);
        let opened = asks(&mut state);
        let open = state.ui.popover;
        toggle_menu(&mut state, agent);
        let closed = asks(&mut state);

        assert_eq!((selected, opened, closed), (1, 1, 0));
        assert_eq!(open, Some(Popover::SpeechHints { agent }));
        assert_eq!(state.ui.popover, None);
    }

    /// The app on Windows may reach an agent on Linux.
    #[test]
    fn a_new_file_takes_the_separators_of_the_agents_machine() {
        let on_linux = new_file(Path::new("/home/dev/calc-parser"));
        let on_windows = new_file(Path::new(r"C:\work\calc-parser"));

        assert_eq!(
            on_linux.to_string_lossy(),
            "/home/dev/calc-parser/.yetack/speech-hints.txt"
        );
        assert_eq!(
            on_windows.to_string_lossy(),
            r"C:\work\calc-parser\.yetack\speech-hints.txt"
        );
    }

    #[test]
    fn the_prompt_goes_after_the_message_a_blank_line_apart() {
        let agent = AgentId::new(2);
        let mut drafts = Drafts::default();

        ask(&mut drafts, agent, "Write the hints.");
        let alone = drafts.draft(agent).map(|draft| draft.text.clone());
        drafts.draft_mut(agent).text = "Fix the lexer.\n".to_owned();
        ask(&mut drafts, agent, "Write the hints.");

        assert_eq!(alone.as_deref(), Some("Write the hints."));
        assert_eq!(
            drafts.draft(agent).map(|draft| draft.text.as_str()),
            Some("Fix the lexer.\n\nWrite the hints.")
        );
    }
}
