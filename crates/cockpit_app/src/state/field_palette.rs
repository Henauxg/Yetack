//! The "/" palette of a text field other than the composer: a page's prompt (the new agent
//! page's first message, a scheduled task's prompt), and a quote's comment. A comment's palette
//! lists its agent's commands, and so does a task's that runs in an existing agent.
//!
//! The agent of the new agent page, or of a task's run in a new agent, has not started yet, so it
//! has no list of commands: the palette lists those of an agent of the same machine and profile.
//! A program without slash commands has no palette.
//! An agent in the page's folder has the very list the new agent will have; one in another
//! folder may lack this folder's own commands, or have some that do not work here.

use cockpit_protocol::{AgentId, Capability, HarnessKind, ProfileId, SlashCommand};

use super::actions::{self, Direction, PaletteEntry};
use super::app_state::{AgentEntry, AppState};
use super::drafts::{Drafts, Palette};
use super::folder_field::FieldOwner;
use super::prompt_box::{PromptDraft, PromptField};
use super::quotes::QuoteEditor;
use super::requests::Outgoing;
use super::tasks::{self, Place};
use super::utf16_offset::Utf16Offset;
use super::{folder_field, harnesses, profiles};
use crate::machine::MachineId;

/// The field a palette serves.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Field {
    /// A page's prompt.
    Prompt(PromptField),
    /// The open quote comment.
    Comment,
}

/// A field's text, its open palette, and the start of the "/" word Esc closed the palette on.
struct Slots<'drafts> {
    text: &'drafts mut String,
    palette: &'drafts mut Option<OpenPalette>,
    dismissed: &'drafts mut Option<usize>,
}

fn slots(drafts: &mut Drafts, field: Field) -> Option<Slots<'_>> {
    match field {
        Field::Prompt(prompt) => {
            let PromptDraft {
                text,
                palette,
                palette_dismissed,
                ..
            } = drafts.prompt_mut(prompt);
            Some(Slots {
                text,
                palette,
                dismissed: palette_dismissed,
            })
        }
        Field::Comment => {
            let QuoteEditor {
                text,
                palette,
                palette_dismissed,
                ..
            } = drafts.quote_editor.as_mut()?;
            Some(Slots {
                text,
                palette,
                dismissed: palette_dismissed,
            })
        }
    }
}

/// The field's open palette.
pub fn open(drafts: &Drafts, field: Field) -> Option<&OpenPalette> {
    match field {
        Field::Prompt(prompt) => drafts.prompt(prompt).palette.as_ref(),
        Field::Comment => drafts.quote_editor.as_ref()?.palette.as_ref(),
    }
}

/// The text the field holds.
pub fn text(drafts: &Drafts, field: Field) -> Option<&str> {
    match field {
        Field::Prompt(prompt) => Some(&drafts.prompt(prompt).text),
        Field::Comment => drafts
            .quote_editor
            .as_ref()
            .map(|editor| editor.text.as_str()),
    }
}

/// The agent whose commands the palette lists.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CommandSource {
    pub agent: AgentId,
    pub place: SourcePlace,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SourcePlace {
    /// The page's folder: its list is the new agent's.
    SameFolder,
    /// Another folder: the new agent's list may differ.
    OtherFolder,
}

/// The open palette. Its source is chosen as it opens, so that the list stays the same under the
/// highlight: a change of folder, profile or machine takes the focus out of the prompt, which
/// closes the palette.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OpenPalette {
    pub filter: Palette,
    pub source: Option<CommandSource>,
}

/// The agent whose commands the palette of `prompt` lists, its folder field holding `folder`.
/// A task that runs in an existing agent lists that agent's. Otherwise it is an agent of the
/// page's machine and profile: one in `folder` first, then one whose commands the app has, then
/// the latest one active.
pub fn source(state: &AppState, prompt: PromptField, folder: &str) -> Option<CommandSource> {
    match prompt {
        PromptField::NewAgent => {
            let form = state.ui.pages.new_agent()?;
            let profile = profiles::new_agent_profile(state, form);
            among(state, form.machine, profile, FieldOwner::NewAgent, folder)
        }
        PromptField::Task(tab) => {
            let form = tasks::form(state, tab)?;
            match form.place {
                Place::Agent => form
                    .agent
                    .filter(|agent| state.agents.contains_key(agent))
                    .map(|agent| CommandSource {
                        agent,
                        place: SourcePlace::SameFolder,
                    }),
                Place::NewAgent => {
                    let profile = tasks::form_profile(state, form);
                    among(state, form.machine, profile, FieldOwner::Task(tab), folder)
                }
            }
        }
    }
}

/// The agent of `machine` and `profile` whose commands stand for a new agent's in `folder`, which
/// the field of `owner` holds.
fn among(
    state: &AppState,
    machine: MachineId,
    profile: ProfileId,
    owner: FieldOwner,
    folder: &str,
) -> Option<CommandSource> {
    let style = folder_field::style(state, owner);
    let folder = folder.trim();
    let folder = style.is_absolute(folder).then(|| style.resolve(folder, ""));
    let in_folder = |entry: &AgentEntry| {
        folder.as_deref().is_some_and(|folder| {
            let agent_folder = style.resolve(&entry.summary.folder.to_string_lossy(), "");
            style.same_path(&agent_folder, folder)
        })
    };
    let best = state
        .agents
        .values()
        .filter(|entry| MachineId::of(entry.id()) == machine && entry.summary.profile == profile)
        .max_by_key(|entry| {
            (
                in_folder(entry),
                !entry.commands.is_empty(),
                entry.summary.last_activity_at,
            )
        })?;
    let place = if in_folder(best) {
        SourcePlace::SameFolder
    } else {
        SourcePlace::OtherFolder
    };
    Some(CommandSource {
        agent: best.id(),
        place,
    })
}

/// The agent whose commands `field`'s palette lists as it opens.
fn source_of(state: &AppState, drafts: &Drafts, field: Field) -> Option<CommandSource> {
    match field {
        Field::Prompt(prompt) => {
            let owner = match prompt {
                PromptField::NewAgent => FieldOwner::NewAgent,
                PromptField::Task(tab) => FieldOwner::Task(tab),
            };
            source(state, prompt, drafts.folder(owner))
        }
        Field::Comment => drafts.quote_editor.as_ref().map(|editor| CommandSource {
            agent: editor.agent,
            place: SourcePlace::SameFolder,
        }),
    }
}

/// The machine and the program of the agent `field`'s text goes to. `None` before one is chosen.
fn runs_in(state: &AppState, drafts: &Drafts, field: Field) -> Option<(MachineId, HarnessKind)> {
    let of_agent = |agent: AgentId| {
        let entry = state.agents.get(&agent)?;
        Some((MachineId::of(agent), entry.summary.harness))
    };
    let of_profile = |machine, profile| Some((machine, profiles::harness(state, machine, profile)));
    match field {
        Field::Prompt(PromptField::NewAgent) => {
            let form = state.ui.pages.new_agent()?;
            of_profile(form.machine, profiles::new_agent_profile(state, form))
        }
        Field::Prompt(PromptField::Task(tab)) => {
            let form = tasks::form(state, tab)?;
            match form.place {
                Place::Agent => of_agent(form.agent?),
                Place::NewAgent => of_profile(form.machine, tasks::form_profile(state, form)),
            }
        }
        Field::Comment => of_agent(drafts.quote_editor.as_ref()?.agent),
    }
}

/// Whether the agent of `field` will run in a program without commands, so that a "/" opens
/// nothing.
pub fn lacks_commands(state: &AppState, drafts: &Drafts, field: Field) -> bool {
    runs_in(state, drafts, field).is_some_and(|(machine, harness)| {
        harnesses::lacks(state, machine, harness, Capability::SlashCommands)
    })
}

/// `field`'s text changed, with the caret at `caret`. The "/" word the caret is in opens the
/// palette and filters it, unless Esc closed it on that word; anywhere else, the palette closes.
/// Only the drafts change: returns the source agent as the palette opens, for `ask_commands`.
///
/// The field's own input event writes the draft before the page script's message arrives: a
/// message whose text is no longer the draft's is stale, and changes nothing.
pub fn typed(
    state: &AppState,
    drafts: &mut Drafts,
    field: Field,
    text: &str,
    caret: Utf16Offset,
) -> Option<AgentId> {
    if let Field::Prompt(prompt) = field
        && !prompt.is_open(state)
    {
        return None;
    }
    let lacks_commands = lacks_commands(state, drafts, field);
    let source = source_of(state, drafts, field);
    let slots = slots(drafts, field)?;
    if *slots.text != text {
        return None;
    }
    let caret = caret.byte_offset(text);
    let word = actions::slash_word_at(text, caret).filter(|_| !lacks_commands);
    if *slots.dismissed != word.map(|word| word.start) {
        *slots.dismissed = None;
    }
    let Some(word) = word.filter(|word| *slots.dismissed != Some(word.start)) else {
        *slots.palette = None;
        return None;
    };
    let query = text.get(word.start + 1..caret).unwrap_or_default();
    let filter = Palette {
        query: query.to_owned(),
        word: Some(word),
        ..Palette::default()
    };
    match slots.palette {
        // A message the palette already follows keeps the highlight.
        Some(open) if open.filter.word == filter.word && open.filter.query == filter.query => None,
        Some(open) => {
            open.filter = filter;
            None
        }
        None => {
            *slots.palette = Some(OpenPalette { filter, source });
            source.map(|source| source.agent)
        }
    }
}

/// Asks for the agent's commands when the app has none and has not asked yet.
pub fn ask_commands(state: &mut AppState, agent: AgentId) -> Vec<Outgoing> {
    actions::commands_request(state, agent)
        .into_iter()
        .collect()
}

/// The commands `field`'s open palette lists, filtered by its query. The reloads are left out: the
/// composer's menu runs them, and a field only takes text.
pub fn entries<'state>(
    state: &'state AppState,
    drafts: &Drafts,
    field: Field,
) -> Vec<&'state SlashCommand> {
    let Some(open) = open(drafts, field) else {
        return Vec::new();
    };
    let commands = open
        .source
        .and_then(|source| state.agents.get(&source.agent))
        .map_or(&[][..], |entry| entry.commands.as_slice());
    let filter = &open.filter;
    let how = actions::command_match(filter);
    actions::command_entries(commands, &[], &filter.query, how)
        .into_iter()
        .filter_map(|entry| match entry {
            PaletteEntry::Command(command) => Some(command),
            PaletteEntry::Action(_) | PaletteEntry::Reload(_) => None,
        })
        .collect()
}

/// The source's commands are on their way.
pub fn loading(state: &AppState, drafts: &Drafts, field: Field) -> bool {
    open(drafts, field)
        .and_then(|open| open.source)
        .and_then(|source| state.agents.get(&source.agent))
        .is_some_and(AgentEntry::commands_loading)
}

/// The page script's message may come after a key: the palette takes its "/" word from the
/// draft, which the field's input event keeps current. A word typed further filters anew, and the
/// highlight goes back to the first entry; a word that is gone closes the palette.
fn follow_draft(drafts: &mut Drafts, field: Field) {
    let Some(slots) = slots(drafts, field) else {
        return;
    };
    let Some(start) = slots
        .palette
        .as_ref()
        .and_then(|open| open.filter.word)
        .map(|word| word.start)
    else {
        return;
    };
    let text = &*slots.text;
    let word = actions::slash_word_at(text, start + 1).filter(|word| word.start == start);
    let Some(word) = word else {
        *slots.palette = None;
        return;
    };
    if let Some(open) = slots.palette
        && open.filter.word != Some(word)
    {
        open.filter = Palette {
            query: text.get(start + 1..word.end).unwrap_or_default().to_owned(),
            word: Some(word),
            ..Palette::default()
        };
    }
}

pub fn move_highlight(state: &AppState, drafts: &mut Drafts, field: Field, direction: Direction) {
    follow_draft(drafts, field);
    let count = entries(state, drafts, field).len();
    if let Some(open) = slots(drafts, field).and_then(|slots| slots.palette.as_mut()) {
        open.filter.highlighted = actions::moved(open.filter.highlighted, count, direction);
        open.filter.moved = true;
    }
}

/// The pointer moved onto the entry at `index`: it takes the highlight.
pub fn point(state: &AppState, drafts: &mut Drafts, field: Field, index: usize) {
    let count = entries(state, drafts, field).len();
    if let Some(open) = slots(drafts, field).and_then(|slots| slots.palette.as_mut())
        && index < count
    {
        open.filter.highlighted = index;
    }
}

/// The field's text once a command took the place of its "/" word, with the caret after the
/// command.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Written {
    pub text: String,
    pub caret: Utf16Offset,
}

/// Puts the command at `index`, or the highlighted one, in place of the "/" word, and closes the
/// palette. The field follows the keyboard alone, so the caller writes the text into it. `None`
/// when no command is there.
pub fn pick(
    state: &AppState,
    drafts: &mut Drafts,
    field: Field,
    index: Option<usize>,
) -> Option<Written> {
    follow_draft(drafts, field);
    let filter = &open(drafts, field)?.filter;
    let index = index.unwrap_or(filter.highlighted);
    let word = filter.word?;
    let name = entries(state, drafts, field).get(index)?.name.clone();
    let slots = slots(drafts, field)?;
    let (text, caret) = actions::with_command_at(slots.text, word, &name)?;
    slots.text.clone_from(&text);
    *slots.palette = None;
    Some(Written { text, caret })
}

/// Esc closes the palette for the rest of its "/" word. False when it was closed.
pub fn dismiss(drafts: &mut Drafts, field: Field) -> bool {
    let Some(slots) = slots(drafts, field) else {
        return false;
    };
    let Some(open) = slots.palette.take() else {
        return false;
    };
    *slots.dismissed = open.filter.word.map(|word| word.start);
    true
}

/// The field lost the focus: the palette closes, and opens again as you type in its word.
pub fn close(drafts: &mut Drafts, field: Field) {
    if let Some(slots) = slots(drafts, field) {
        *slots.palette = None;
    }
}

/// A key the palette takes while it is open.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PaletteKey {
    Up,
    Down,
    Enter,
    Tab,
    Escape,
}

/// What a key did in the open palette.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum KeyResult {
    /// The palette took the key, and nothing else happens.
    Taken,
    /// A command took the place of the "/" word: the caller writes it into the field.
    Written(Written),
    /// Enter with no command to pick: the field does what Enter does there, such as start the
    /// agent or save the comment.
    Submit,
}

/// A key pressed in `field` while its palette is open. With no command to pick, Enter submits the
/// field, unless the commands are still on their way.
pub fn press(state: &AppState, drafts: &mut Drafts, field: Field, key: PaletteKey) -> KeyResult {
    match key {
        PaletteKey::Up => move_highlight(state, drafts, field, Direction::Up),
        PaletteKey::Down => move_highlight(state, drafts, field, Direction::Down),
        PaletteKey::Escape => {
            dismiss(drafts, field);
        }
        PaletteKey::Enter | PaletteKey::Tab => {
            if let Some(written) = pick(state, drafts, field, None) {
                return KeyResult::Written(written);
            }
            if key == PaletteKey::Enter && !loading(state, drafts, field) {
                close(drafts, field);
                return KeyResult::Submit;
            }
        }
    }
    KeyResult::Taken
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;
    use std::time::SystemTime;

    use cockpit_protocol::{AgentDetails, AgentStatus, CommandKind, ProfileId, Request, Timestamp};

    use super::*;
    use crate::state::app_state::Loadable;
    use crate::state::fixtures::{
        codex_state_on_an_older_daemon, profile_of, state_with, summary, the_machine_mut,
    };
    use crate::state::pages::{Page, PageKey, TaskTab};
    use crate::state::ui_state::NewAgentForm;

    const NEW_AGENT: Field = Field::Prompt(PromptField::NewAgent);

    fn command(name: &str) -> SlashCommand {
        SlashCommand {
            name: name.to_owned(),
            description: String::new(),
            kind: CommandKind::Skill,
        }
    }

    fn agent(id: u32) -> AgentId {
        AgentId::new(id)
    }

    /// Agent 1 in `/work/shop`, agent 2 in `/work/blog`, active later, and agent 3 of another
    /// profile in `/work/shop`, active latest of all. The new agent page is open on this
    /// machine, with the default profile.
    fn state() -> AppState {
        let mut shop = summary(1, AgentStatus::Idle);
        shop.folder = PathBuf::from("/work/shop");
        shop.last_activity_at = Some(Timestamp::from_unix_millis(1_000));
        let mut blog = summary(2, AgentStatus::Idle);
        blog.folder = PathBuf::from("/work/blog");
        blog.last_activity_at = Some(Timestamp::from_unix_millis(2_000));
        let mut other_profile = summary(3, AgentStatus::Idle);
        other_profile.folder = PathBuf::from("/work/shop");
        other_profile.profile = ProfileId::new(7);
        other_profile.last_activity_at = Some(Timestamp::from_unix_millis(3_000));
        let mut state = state_with(vec![shop, blog, other_profile]);
        state.ui.pages.open(Page::NewAgent(NewAgentForm {
            profile: Some(ProfileId::DEFAULT),
            ..NewAgentForm::default()
        }));
        for (id, name) in [(1, "review"), (2, "release-notes"), (3, "refactor")] {
            set_commands(&mut state, id, &[name]);
        }
        state
    }

    fn set_commands(state: &mut AppState, id: u32, names: &[&str]) {
        if let Some(entry) = state.agents.get_mut(&agent(id)) {
            entry.details = Loadable::Loaded(AgentDetails::default());
            entry.commands = names.iter().map(|name| command(name)).collect();
        }
    }

    /// Types `text` as the field does: its input event writes the draft, then the page script's
    /// message comes with the caret at the end.
    fn type_text(state: &AppState, drafts: &mut Drafts, text: &str) -> Option<AgentId> {
        drafts.new_agent.prompt.text = text.to_owned();
        typed(state, drafts, NEW_AGENT, text, Utf16Offset::end_of(text))
    }

    fn listed(state: &AppState, drafts: &Drafts) -> Vec<String> {
        entries(state, drafts, NEW_AGENT)
            .iter()
            .map(|command| command.name.clone())
            .collect()
    }

    #[test]
    fn a_program_without_commands_opens_no_palette() {
        let mut state = state();
        let codex = codex_state_on_an_older_daemon(Vec::new());
        state.machines = codex.machines;
        let mut drafts = Drafts::default();

        type_text(&state, &mut drafts, "/re");
        let claude_code = drafts.new_agent.prompt.palette.take().is_some();
        the_machine_mut(&mut state).profiles = vec![profile_of(HarnessKind::Codex, 0, "Main")];
        type_text(&state, &mut drafts, "/re");

        assert!(claude_code);
        assert_eq!(drafts.new_agent.prompt.palette, None);
    }

    fn highlighted(drafts: &Drafts) -> Option<usize> {
        drafts
            .new_agent
            .prompt
            .palette
            .as_ref()
            .map(|open| open.filter.highlighted)
    }

    #[test]
    fn the_source_is_an_agent_of_the_profile_in_the_folder_else_the_latest() {
        let state = state();

        let in_folder = source(&state, PromptField::NewAgent, "/work/shop/");
        let elsewhere = source(&state, PromptField::NewAgent, "/work/new");
        let untyped = source(&state, PromptField::NewAgent, "");

        assert_eq!(
            in_folder,
            Some(CommandSource {
                agent: agent(1),
                place: SourcePlace::SameFolder
            })
        );
        assert_eq!(
            elsewhere,
            Some(CommandSource {
                agent: agent(2),
                place: SourcePlace::OtherFolder
            }),
            "agent 3 is the latest, but of another profile"
        );
        assert_eq!(untyped.map(|source| source.agent), Some(agent(2)));
    }

    #[test]
    fn an_agent_with_commands_comes_before_a_later_one_without() {
        let mut state = state();
        if let Some(entry) = state.agents.get_mut(&agent(2)) {
            entry.commands.clear();
        }

        let chosen = source(&state, PromptField::NewAgent, "/work/new").map(|source| source.agent);

        assert_eq!(chosen, Some(agent(1)));
    }

    #[test]
    fn an_agent_of_another_machine_is_no_source() {
        let mut state = state();
        for entry in state.agents.values_mut() {
            entry.summary.profile = ProfileId::new(7);
        }
        let server = MachineId::new(4);
        let mut remote = summary(1, AgentStatus::Idle);
        remote.id = server.app_agent(agent(1));
        remote.folder = PathBuf::from("/work/shop");
        let remote_id = remote.id;
        state.agents.insert(remote_id, AgentEntry::new(remote));

        assert_eq!(source(&state, PromptField::NewAgent, "/work/shop"), None);
    }

    /// A Windows daemon's folders compare whatever their case, as Windows does.
    #[cfg(windows)]
    #[test]
    fn a_folder_typed_in_another_case_is_the_same_folder_on_windows() {
        use crate::state::fixtures::{here, the_machine_mut};

        let mut state = state();
        the_machine_mut(&mut state).daemon = here();
        if let Some(entry) = state.agents.get_mut(&agent(1)) {
            entry.summary.folder = PathBuf::from(r"C:\work\shop");
        }

        let chosen = source(&state, PromptField::NewAgent, r"c:\WORK\shop");

        assert_eq!(
            chosen.map(|source| source.place),
            Some(SourcePlace::SameFolder)
        );
    }

    #[test]
    fn a_slash_word_opens_the_palette_on_the_source_commands_and_a_pick_replaces_it() {
        let state = state();
        let mut drafts = Drafts::default();
        drafts.folder_mut(FieldOwner::NewAgent).text = "/work/shop".to_owned();

        type_text(&state, &mut drafts, "please /rev");
        let shown = listed(&state, &drafts);
        let written = pick(&state, &mut drafts, NEW_AGENT, None);

        assert_eq!(shown, ["review"]);
        assert_eq!(
            written,
            Some(Written {
                text: "please /review ".to_owned(),
                caret: Utf16Offset::new(15),
            })
        );
        assert_eq!(drafts.new_agent.prompt.text, "please /review ");
        assert_eq!(drafts.new_agent.prompt.palette, None);
    }

    /// The page script's message for the last letters comes after Enter: the pick follows the
    /// field's text, and the late message neither changes the text nor opens the palette again.
    #[test]
    fn a_pick_follows_the_text_typed_after_the_last_message() {
        let mut state = state();
        set_commands(&mut state, 1, &["rebase", "review"]);
        let mut drafts = Drafts::default();
        drafts.folder_mut(FieldOwner::NewAgent).text = "/work/shop".to_owned();
        type_text(&state, &mut drafts, "/re");

        drafts.new_agent.prompt.text = "/rev".to_owned();
        let written = pick(&state, &mut drafts, NEW_AGENT, None);
        let late = typed(&state, &mut drafts, NEW_AGENT, "/rev", Utf16Offset::new(4));

        assert_eq!(
            written.map(|written| written.text),
            Some("/review ".to_owned())
        );
        assert_eq!(late, None);
        assert_eq!(
            drafts.new_agent.prompt.palette, None,
            "the late message is stale"
        );
    }

    #[test]
    fn a_message_the_palette_already_follows_keeps_the_highlight() {
        let mut state = state();
        set_commands(&mut state, 1, &["rebase", "review"]);
        let mut drafts = Drafts::default();
        drafts.folder_mut(FieldOwner::NewAgent).text = "/work/shop".to_owned();
        type_text(&state, &mut drafts, "/re");
        move_highlight(&state, &mut drafts, NEW_AGENT, Direction::Down);

        typed(&state, &mut drafts, NEW_AGENT, "/re", Utf16Offset::new(3));
        let kept = highlighted(&drafts);
        type_text(&state, &mut drafts, "/reb");
        let filtered_again = highlighted(&drafts);

        assert_eq!(kept, Some(1));
        assert_eq!(filtered_again, Some(0));
    }

    /// Agent 2 does some work while the palette is open: the list stays agent 1's.
    #[test]
    fn the_source_stays_while_the_palette_is_open() {
        let mut state = state();
        let mut drafts = Drafts::default();
        drafts.folder_mut(FieldOwner::NewAgent).text = "/work/new".to_owned();
        if let Some(entry) = state.agents.get_mut(&agent(1)) {
            entry.summary.last_activity_at = Some(Timestamp::from_unix_millis(5_000));
        }
        type_text(&state, &mut drafts, "/re");
        let before = listed(&state, &drafts);

        if let Some(entry) = state.agents.get_mut(&agent(2)) {
            entry.summary.last_activity_at = Some(Timestamp::from_unix_millis(9_000));
        }

        assert_eq!(before, ["review"]);
        assert_eq!(listed(&state, &drafts), before);
    }

    #[test]
    fn the_caret_out_of_the_word_closes_the_palette_and_esc_keeps_it_closed_for_the_word() {
        let state = state();
        let mut drafts = Drafts::default();

        type_text(&state, &mut drafts, "/re");
        let dismissed = dismiss(&mut drafts, NEW_AGENT);
        type_text(&state, &mut drafts, "/rev");
        let after_escape = drafts.new_agent.prompt.palette.is_some();
        type_text(&state, &mut drafts, "/rev and ");
        type_text(&state, &mut drafts, "/rev and /re");
        let next_word = drafts.new_agent.prompt.palette.is_some();
        type_text(&state, &mut drafts, "/rev and /re then");

        assert!(dismissed);
        assert!(!after_escape, "Esc keeps it closed for its word");
        assert!(next_word, "another word opens it");
        assert_eq!(
            drafts.new_agent.prompt.palette, None,
            "the caret left the word"
        );
    }

    #[test]
    fn opening_asks_once_for_commands_the_app_does_not_have() {
        let mut state = state();
        let mut drafts = Drafts::default();
        drafts.folder_mut(FieldOwner::NewAgent).text = "/work/shop".to_owned();
        if let Some(entry) = state.agents.get_mut(&agent(1)) {
            entry.commands.clear();
        }

        let opened = type_text(&state, &mut drafts, "/r");
        let asked = opened.map(|source| ask_commands(&mut state, source));
        let filtered = type_text(&state, &mut drafts, "/re");
        let asked_again = ask_commands(&mut state, agent(1));

        assert!(matches!(
            asked.as_deref(),
            Some([Outgoing {
                request: Request::AgentCommands(params),
                ..
            }]) if params.agent == agent(1)
        ));
        assert_eq!(filtered, None, "only the opening names the source");
        assert!(asked_again.is_empty(), "once");
        assert!(loading(&state, &drafts, NEW_AGENT));
    }

    #[test]
    fn the_keys_move_the_highlight_within_the_entries() {
        let mut state = state();
        set_commands(&mut state, 1, &["review", "rebase"]);
        let mut drafts = Drafts::default();
        drafts.folder_mut(FieldOwner::NewAgent).text = "/work/shop".to_owned();
        type_text(&state, &mut drafts, "/re");

        let pressed = press(&state, &mut drafts, NEW_AGENT, PaletteKey::Down);
        let moved = highlighted(&drafts);
        point(&state, &mut drafts, NEW_AGENT, 5);
        let pointed_out = highlighted(&drafts);

        assert_eq!(pressed, KeyResult::Taken);
        assert_eq!(moved, Some(1));
        assert_eq!(
            pointed_out,
            Some(1),
            "an entry past the list changes nothing"
        );
    }

    #[test]
    fn enter_and_tab_insert_the_command_and_escape_closes_the_palette() {
        let state = state();
        let mut drafts = Drafts::default();
        drafts.folder_mut(FieldOwner::NewAgent).text = "/work/shop".to_owned();

        type_text(&state, &mut drafts, "/re");
        let entered = press(&state, &mut drafts, NEW_AGENT, PaletteKey::Enter);
        type_text(&state, &mut drafts, "/review and /re");
        let tabbed = press(&state, &mut drafts, NEW_AGENT, PaletteKey::Tab);
        type_text(&state, &mut drafts, "/review and /review /re");
        let escaped = press(&state, &mut drafts, NEW_AGENT, PaletteKey::Escape);

        assert!(matches!(entered, KeyResult::Written(Written { text, .. }) if text == "/review "));
        assert!(
            matches!(tabbed, KeyResult::Written(Written { text, .. }) if text == "/review and /review ")
        );
        assert_eq!(escaped, KeyResult::Taken);
        assert_eq!(drafts.new_agent.prompt.palette, None);
    }

    /// With no command to pick, Enter starts the agent as typed, but not while the commands are
    /// on their way, and Tab never does.
    #[test]
    fn enter_with_no_command_starts_the_agent_unless_commands_load() {
        let mut state = state();
        let mut drafts = Drafts::default();
        drafts.folder_mut(FieldOwner::NewAgent).text = "/work/shop".to_owned();

        type_text(&state, &mut drafts, "/zz");
        let tab = press(&state, &mut drafts, NEW_AGENT, PaletteKey::Tab);
        let enter = press(&state, &mut drafts, NEW_AGENT, PaletteKey::Enter);
        if let Some(entry) = state.agents.get_mut(&agent(1)) {
            entry.commands.clear();
            entry.commands_requested = true;
        }
        type_text(&state, &mut drafts, "/zz ");
        type_text(&state, &mut drafts, "/zz /re");
        let while_loading = press(&state, &mut drafts, NEW_AGENT, PaletteKey::Enter);

        assert_eq!(tab, KeyResult::Taken);
        assert_eq!(enter, KeyResult::Submit);
        assert_eq!(while_loading, KeyResult::Taken);
    }

    #[test]
    fn a_blur_closes_the_palette_and_typing_in_the_word_opens_it_again() {
        let state = state();
        let mut drafts = Drafts::default();

        type_text(&state, &mut drafts, "/re");
        close(&mut drafts, NEW_AGENT);
        let closed = drafts.new_agent.prompt.palette.is_none();
        type_text(&state, &mut drafts, "/rev");

        assert!(closed);
        assert!(
            drafts.new_agent.prompt.palette.is_some(),
            "a blur is no Esc"
        );
    }

    /// A comment on agent 2's message: its palette lists agent 2's own commands.
    fn commenting(state: &AppState, drafts: &mut Drafts, text: &str) -> Option<AgentId> {
        use crate::state::quotes::{self, Passage, QuoteAnchor, QuotePlace};
        use cockpit_protocol::ItemId;

        if drafts.quote_editor.is_none() {
            let passage = Passage {
                anchor: QuotePlace::Chat(QuoteAnchor {
                    item: ItemId::new(4),
                    start: Utf16Offset::new(0),
                    end: Utf16Offset::new(5),
                }),
                raw: "notes".to_owned(),
                text: "notes".to_owned(),
                code: false,
            };
            quotes::start(drafts, agent(2), passage);
        }
        quotes::type_comment(drafts, text.to_owned());
        typed(
            state,
            drafts,
            Field::Comment,
            text,
            Utf16Offset::end_of(text),
        )
    }

    #[test]
    fn a_comment_lists_its_agents_commands_and_takes_the_pick() {
        let mut state = state();
        state.ui.pages.close(PageKey::NewAgent);
        let mut drafts = Drafts::default();

        let asked = commenting(&state, &mut drafts, "also run /rel");
        let listed: Vec<String> = entries(&state, &drafts, Field::Comment)
            .iter()
            .map(|command| command.name.clone())
            .collect();
        let written = press(&state, &mut drafts, Field::Comment, PaletteKey::Enter);

        assert_eq!(asked, Some(agent(2)));
        assert_eq!(listed, ["release-notes"]);
        assert!(
            matches!(written, KeyResult::Written(Written { ref text, .. }) if text == "also run /release-notes ")
        );
        assert_eq!(
            drafts
                .quote_editor
                .as_ref()
                .map(|editor| editor.text.as_str()),
            Some("also run /release-notes ")
        );
        assert_eq!(open(&drafts, Field::Comment), None);
        assert_eq!(
            drafts.new_agent.prompt.palette, None,
            "the new agent page's palette stays apart"
        );
    }

    /// Enter with nothing to pick saves the comment, as it does without the palette.
    #[test]
    fn enter_in_a_comment_with_no_match_saves_it() {
        let mut state = state();
        state.ui.pages.close(PageKey::NewAgent);
        let mut drafts = Drafts::default();
        commenting(&state, &mut drafts, "see /zzz");

        let pressed = press(&state, &mut drafts, Field::Comment, PaletteKey::Enter);

        assert_eq!(pressed, KeyResult::Submit);
    }

    /// Esc closes a comment's palette for the rest of its "/" word, and a new word opens it.
    #[test]
    fn esc_in_a_comment_keeps_the_palette_closed_for_its_word() {
        let mut state = state();
        state.ui.pages.close(PageKey::NewAgent);
        let mut drafts = Drafts::default();
        commenting(&state, &mut drafts, "run /re");

        let escaped = press(&state, &mut drafts, Field::Comment, PaletteKey::Escape);
        commenting(&state, &mut drafts, "run /rel");
        let same_word = open(&drafts, Field::Comment).is_some();
        commenting(&state, &mut drafts, "run /rel then /re");

        assert_eq!(escaped, KeyResult::Taken);
        assert!(!same_word);
        assert!(open(&drafts, Field::Comment).is_some());
        assert_eq!(
            drafts.new_agent.prompt.palette_dismissed, None,
            "the new agent page's word stays apart"
        );
    }

    /// The new task page, opened with agent 2 selected: on its machine, profile and folder.
    fn task_page(state: &mut AppState, drafts: &mut Drafts) -> Field {
        state.ui.selected = Some(agent(2));
        tasks::open_new(state, drafts, SystemTime::UNIX_EPOCH);
        Field::Prompt(PromptField::Task(TaskTab::New))
    }

    /// A task's run starts a new agent: its palette lists the commands of an agent in its folder,
    /// as the new agent page's does, and the two pages keep their own palettes.
    #[test]
    fn a_task_prompt_lists_the_commands_of_an_agent_in_its_folder() {
        let mut state = state();
        let mut drafts = Drafts::default();
        let task = task_page(&mut state, &mut drafts);
        drafts.folder_mut(FieldOwner::Task(TaskTab::New)).text = "/work/shop".to_owned();
        drafts.prompt_mut(PromptField::Task(TaskTab::New)).text = "run /re".to_owned();

        let asked = typed(&state, &mut drafts, task, "run /re", Utf16Offset::new(7));
        let shown: Vec<String> = entries(&state, &drafts, task)
            .iter()
            .map(|command| command.name.clone())
            .collect();
        let written = press(&state, &mut drafts, task, PaletteKey::Enter);

        assert_eq!(asked, Some(agent(1)));
        assert_eq!(shown, ["review"]);
        assert!(
            matches!(written, KeyResult::Written(Written { ref text, .. }) if text == "run /review ")
        );
        assert_eq!(
            drafts.task(TaskTab::New).prompt.text,
            "run /review ",
            "the pick goes in the task's draft"
        );
        assert_eq!(
            drafts.new_agent.prompt.text, "",
            "the new agent page's stays"
        );
    }

    /// A task that sends its runs to an existing agent lists that agent's own commands.
    #[test]
    fn a_task_in_an_existing_agent_lists_that_agents_commands() {
        let mut state = state();
        let mut drafts = Drafts::default();
        let task = task_page(&mut state, &mut drafts);
        drafts.folder_mut(FieldOwner::Task(TaskTab::New)).text = "/work/shop".to_owned();
        tasks::with_form(&mut state, TaskTab::New, |form| form.place = Place::Agent);
        tasks::pick_agent(&mut state, TaskTab::New, agent(2));

        let found = source(&state, PromptField::Task(TaskTab::New), "/work/shop");
        drafts.prompt_mut(PromptField::Task(TaskTab::New)).text = "/re".to_owned();
        typed(&state, &mut drafts, task, "/re", Utf16Offset::new(3));
        let shown: Vec<String> = entries(&state, &drafts, task)
            .iter()
            .map(|command| command.name.clone())
            .collect();

        assert_eq!(
            found,
            Some(CommandSource {
                agent: agent(2),
                place: SourcePlace::SameFolder
            })
        );
        assert_eq!(shown, ["release-notes"]);
    }

    /// A closed task page takes no late message from the page script.
    #[test]
    fn a_closed_task_page_opens_no_palette() {
        let mut state = state();
        let mut drafts = Drafts::default();
        let task = task_page(&mut state, &mut drafts);
        state.ui.pages.close(PageKey::Task(TaskTab::New));
        drafts.prompt_mut(PromptField::Task(TaskTab::New)).text = "/re".to_owned();

        let opened = typed(&state, &mut drafts, task, "/re", Utf16Offset::new(3));

        assert_eq!(opened, None);
        assert_eq!(open(&drafts, task), None);
    }
}
