//! The commands and skills that a "/" word lists in a new agent's first message. The agent has not
//! started, so they are those of another one (`field_palette`).

use cockpit_app::path_style;
use cockpit_app::state::field_palette::{self, Field, SourcePlace};
use cockpit_app::state::prompt_box::PromptField;
use cockpit_app::state::{AppState, Drafts};

use crate::composer_view::MenuRow;

pub const FIRST_MESSAGE: Field = Field::Prompt(PromptField::NewAgent);

const NO_SOURCE: &str = "No agent of this profile has run on this machine yet, so there is no list of commands. A command you type still works once the agent starts.";

/// The list over the first message, while a "/" word opens it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FormCommands {
    /// The commands, in the order `field_palette::pick` counts them, then the wait for more.
    pub rows: Vec<MenuRow>,
    /// Whose commands they are when the new agent's may differ, or why there are none.
    pub note: Option<String>,
}

/// `None` when nothing matches, as in a chat: a "/" also starts a path.
pub fn typed_commands(state: &AppState, drafts: &Drafts) -> Option<FormCommands> {
    let open = field_palette::open(drafts, FIRST_MESSAGE)?;
    let Some(source) = open.source else {
        return open.filter.query.is_empty().then(|| FormCommands {
            rows: Vec::new(),
            note: Some(NO_SOURCE.to_owned()),
        });
    };
    let mut rows: Vec<MenuRow> = field_palette::entries(state, drafts, FIRST_MESSAGE)
        .into_iter()
        .map(MenuRow::command)
        .collect();
    if field_palette::loading(state, drafts, FIRST_MESSAGE) {
        rows.push(MenuRow::Loading);
    }
    if rows.is_empty() {
        return None;
    }
    let elsewhere = match source.place {
        SourcePlace::SameFolder => None,
        SourcePlace::OtherFolder => state.agents.get(&source.agent),
    };
    let note = elsewhere.map(|entry| {
        let (_, folder) = path_style::parent_and_name(&entry.summary.folder);
        format!(
            "These are the commands of {}, in {folder}. The new agent's may differ.",
            entry.summary.title
        )
    });
    Some(FormCommands { rows, note })
}

/// Starts a "/" word at the end of the text, as the "/" button does. Returns the text to write in
/// the field.
pub fn start_word(drafts: &mut Drafts) -> String {
    let text = &mut drafts.new_agent.prompt.text;
    if !text.is_empty() && !text.ends_with(char::is_whitespace) {
        text.push(' ');
    }
    text.push('/');
    text.clone()
}

#[cfg(test)]
mod tests {
    use cockpit_app::sample;
    use cockpit_app::state::folder_field::FieldOwner;
    use cockpit_app::state::{Utf16Offset, actions};

    use super::*;
    use crate::demo;

    /// The demo's form, on the machine and the profile of its first agent, whose commands the app
    /// has.
    fn form_in(folder: &str) -> (AppState, Drafts) {
        let (mut state, mut phone, agent) = demo::opened();
        let summary = state.agents[&agent].summary.clone();
        state.agents.retain(|other, _| *other == agent);
        state.agents.get_mut(&agent).unwrap().commands = sample::commands();
        let mut drafts = Drafts::default();
        phone.open_new_agent(&mut state, &mut drafts);
        actions::with_new_agent_form(&mut state, |form| {
            form.profile = Some(summary.profile);
        });
        folder.clone_into(&mut drafts.folder_mut(FieldOwner::NewAgent).text);
        (state, drafts)
    }

    fn type_text(state: &AppState, drafts: &mut Drafts, text: &str) -> Option<FormCommands> {
        text.clone_into(&mut drafts.new_agent.prompt.text);
        let caret = Utf16Offset::end_of(text);
        field_palette::typed(state, drafts, FIRST_MESSAGE, text, caret);
        typed_commands(state, drafts)
    }

    fn names(listed: &FormCommands) -> Vec<&str> {
        let rows = listed.rows.iter();
        rows.filter_map(|row| match row {
            MenuRow::Command { name, .. } => Some(name.as_str()),
            _ => None,
        })
        .collect()
    }

    #[test]
    fn a_word_lists_the_commands_of_an_agent_in_the_folder() {
        let (state, mut drafts) = form_in("/home/dev/projects/calc-parser");

        let listed = type_text(&state, &mut drafts, "Then /rev").unwrap();
        let path = type_text(&state, &mut drafts, "Read /home");

        assert_eq!(names(&listed), ["review"]);
        assert_eq!(listed.note, None);
        assert_eq!(path, None, "nothing matches a path");
    }

    #[test]
    fn a_list_from_another_folder_says_whose_it_is() {
        let (state, mut drafts) = form_in("/srv/www");

        let listed = type_text(&state, &mut drafts, "/rev").unwrap();

        assert_eq!(names(&listed).first(), Some(&"review"));
        assert_eq!(
            listed.note.as_deref(),
            Some(
                "These are the commands of Port the chart to SVG, in calc-parser. The new agent's may differ."
            )
        );
    }

    #[test]
    fn without_another_agent_the_slash_alone_says_why_there_is_no_list() {
        let (mut state, mut drafts) = form_in("/srv/www");
        state.agents.clear();

        let slash = type_text(&state, &mut drafts, "/").unwrap();
        let word = type_text(&state, &mut drafts, "/rev");

        assert_eq!(slash.rows, []);
        assert_eq!(slash.note.as_deref(), Some(NO_SOURCE));
        assert_eq!(word, None);
    }

    #[test]
    fn the_button_starts_a_word_apart_from_the_text() {
        let started = |text: &str| {
            let mut drafts = Drafts::default();
            text.clone_into(&mut drafts.new_agent.prompt.text);
            start_word(&mut drafts)
        };

        assert_eq!(started(""), "/");
        assert_eq!(started("Fix it"), "Fix it /");
        assert_eq!(started("Fix it\n"), "Fix it\n/");
    }
}
