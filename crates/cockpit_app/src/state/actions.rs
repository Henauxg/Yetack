//! What the user's clicks and keys change, and the requests they send. The connection sends the
//! returned requests, then the ones `needed_requests` adds.

use std::cmp::Reverse;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::time::{Instant, SystemTime};

use cockpit_client::RequestError;
use cockpit_protocol::{
    AgentId, AgentParams, AgentStatus, AgentSummary, AlwaysChoiceId, Answer, AnswerParams,
    AnswerState, ApprovalAnswer, ApprovalDecision, BackgroundTaskId, COMMAND_PREFIX, Capability,
    CommandKind, Decline, Effort, EffortSource, HarnessKind, IgnoredSearch, Image, ItemBody,
    ItemId, MAX_PROMPT_IMAGE_BYTES, MAX_PROMPT_IMAGES_BYTES, McpRemoveParams, McpScope,
    McpToggleAction, McpToggleParams, MoveParams, PastSession, PathOrigin, PendingId,
    PermissionMode, Placed, PlanAnswer, PlanDecision, ProfileId, Prompt, PromptDelivery, PromptId,
    PromptParams, Question, QuestionAnswer, QueuedPromptParams, ReadFileParams, RenameParams,
    Request, Requirement, Selection, SessionId, SessionResumeParams, SetEffortParams,
    SetModeParams, SetModelParams, SlashCommand, StartParams, StopTaskParams, Timestamp,
    TranscriptItem,
};
use strum::VariantArray;

use super::app_state::{
    self, AgentEntry, AppState, FileRead, FoundAmong, IgnoredSearchRun, Loadable, MachineState,
};
use super::apply::forget_agent;
use super::docks::{Dock, PopoutId, TabKey};
use super::drafts::{
    Drafts, FolderDraft, NewAgentDraft, Palette, QuestionDraft, SlashWord, SwitcherDraft,
};
use super::folder_field::FieldOwner;
use super::model_menu::{self, ModelMenu};
use super::pages::{self, Page, PageKey};
use super::product::Product;
use super::projects::ProjectKey;
use super::reload::{self, Reload};
use super::requests::{Outgoing, Purpose, Shift, history_request};
use super::transcript::HistoryState;
use super::ui_state::{
    Block, Dialog, FilePlace, FileView, FormMenu, MovedFile, NewAgentForm, NewAgentTab,
    PaletteOrigin, Popout, Popover, Reopening, SelectionRule, TitleEdit, TitlePlace, Travel,
    ViewMode, WindowSpot, is_markdown,
};
use super::utf16_offset::Utf16Offset;
use super::{
    blocks_view, claude_defaults, composer, docks, export, file_edits, file_reread, file_tree,
    folder_field, grouping, harnesses, list_search, machine_sources, model_servers, open_file,
    past_sessions, profiles, projects, quotes, reopen_files, send_later, sending, stop_session,
    terminals, title_emoji,
};
use crate::format::{self, EFFORT_CHOICES, MODEL_CHOICES};
use crate::machine::MachineId;
use crate::path_style;
use crate::prefs::{self, EscStop, GroupBy, HiddenStatuses};

/// The commands the palette's Clear and Compact entries send to the agent as prompts.
const CLEAR_COMMAND: &str = "clear";
const COMPACT_COMMAND: &str = "compact";

const MEGABYTE: usize = 1024 * 1024;

/// Ten to the number of decimals a saved width share keeps.
const SHARE_PRECISION: f64 = 10_000.0;

/// The effort Left and Right count from while the agent runs at Claude Code's default effort,
/// which Claude Code does not report: the middle of the levels.
const DEFAULT_EFFORT: Effort = Effort::High;

/// The largest image file a prompt takes, in megabytes.
const MAX_IMAGE_MEGABYTES: usize = MAX_PROMPT_IMAGE_BYTES / MEGABYTE;

/// The most base64 text of a prompt's images together, in megabytes.
const MAX_IMAGES_MEGABYTES: usize = MAX_PROMPT_IMAGES_BYTES / MEGABYTE;

/// An image a prompt refuses for its size, which the draft does not take.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum ImageTooLarge {
    /// The image file is over the size a prompt takes.
    #[error("it is {} MB, and an image can be up to {MAX_IMAGE_MEGABYTES} MB", megabytes(*.bytes))]
    Alone { bytes: usize },
    /// With it, the prompt's images would come to `bytes` of base64, over what a request carries.
    #[error(
        "the images would come to {} MB, and a message takes at most {MAX_IMAGES_MEGABYTES} MB of images",
        megabytes(*.bytes)
    )]
    Together { bytes: usize },
}

impl ImageTooLarge {
    /// `bytes` is the image file's size.
    pub fn check(bytes: usize) -> Result<(), Self> {
        if bytes > MAX_PROMPT_IMAGE_BYTES {
            return Err(Self::Alone { bytes });
        }
        Ok(())
    }

    /// Checks `image`, and the prompt's `images` with it.
    pub fn check_added(images: &[Image], image: &Image) -> Result<(), Self> {
        Self::check(image.data.decoded_len())?;
        let bytes = images_bytes(images) + image.data.as_str().len();
        if bytes > MAX_PROMPT_IMAGES_BYTES {
            return Err(Self::Together { bytes });
        }
        Ok(())
    }

    /// The note the window shows for the image called `name`.
    pub fn note(&self, name: &str) -> String {
        format!("{name} was not attached: {self}.")
    }
}

/// The base64 text of `images` together.
fn images_bytes(images: &[Image]) -> usize {
    images.iter().map(|image| image.data.as_str().len()).sum()
}

/// Refuses a prompt whose images are over what a request carries, with the note the window
/// shows: they come from a draft that grew without [`ImageTooLarge::check_added`], such as a
/// scheduled prompt taken back to the composer.
pub fn check_images(images: &[Image]) -> Result<(), String> {
    let bytes = images_bytes(images);
    if bytes > MAX_PROMPT_IMAGES_BYTES {
        return Err(format!(
            "The images come to {} MB, and a message takes at most {MAX_IMAGES_MEGABYTES} MB of images. Remove one to send.",
            megabytes(bytes)
        ));
    }
    Ok(())
}

/// `bytes` in megabytes with one decimal, rounded up so that a size over the limit never reads
/// as the limit.
fn megabytes(bytes: usize) -> String {
    let tenths = bytes.saturating_mul(10).div_ceil(MEGABYTE);
    format!("{}.{}", tenths / 10, tenths % 10)
}

/// Which way the highlight of a list moves.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Direction {
    Up,
    Down,
}

/// Which way Left and Right move a setting of the palette.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Step {
    Previous,
    Next,
}

/// A rename the window left open, which no field shows once another agent is selected, ends
/// without saving. The stop dialog of another agent closes: its keys would type into the
/// selected agent's message.
pub fn select_agent(state: &mut AppState, agent: AgentId) {
    state
        .ui
        .title_edit
        .take_if(|edit| edit.kept_open && edit.agent != agent);
    state
        .ui
        .dialog
        .take_if(|dialog| matches!(dialog, Dialog::StopAgent(stopped) if *stopped != agent));
    let back = state.ui.selected != Some(agent);
    if back && let Some(entry) = state.agents.get(&agent) {
        crate::perf::switched(&entry.summary.title);
    }
    // The agent left keeps no more items than any other agent not looked at.
    if let Some(left) = state.ui.selected.filter(|_| back)
        && let Some(entry) = state.agents.get_mut(&left)
    {
        entry.transcript.trim(state.ui.kept_items_away(left));
    }
    state.ui.selected = Some(agent);
    state.ui.chat_new_from.clear();
    state.ui.unread.remove(&agent);
    state.ui.leave_agent();
    if back {
        state.ui.load_agent_folded = false;
        file_reread::reread(state, agent);
        if let Some(entry) = state.agents.get_mut(&agent) {
            file_tree::refresh(&mut entry.tree);
            entry.git.refresh();
        }
    }
}

/// Selects no agent. The agent left keeps no more items than any other agent not looked at.
pub fn select_none(state: &mut AppState) {
    if let Some(left) = state.ui.selected.take()
        && let Some(entry) = state.agents.get_mut(&left)
    {
        entry.transcript.trim(state.ui.kept_items_away(left));
    }
    state.ui.chat_new_from.clear();
    state.ui.leave_agent();
}

/// The chat's script says the agent's chat reached its bottom, or left it. Leaving it marks the
/// last entry seen, so that the entries after it count as new. Reaching it puts the "New" divider
/// above the first new entry, if any came.
pub fn chat_at_bottom(state: &mut AppState, agent: AgentId, at_bottom: bool) {
    let Some(entry) = state.agents.get(&agent) else {
        return;
    };
    if !at_bottom {
        let last_seen = entry.transcript.last_id();
        state.ui.chat_scrolled_up.entry(agent).or_insert(last_seen);
        return;
    }
    let Some(last_seen) = state.ui.chat_scrolled_up.remove(&agent) else {
        return;
    };
    if let Some(first) = first_new_entry(entry, last_seen) {
        state.ui.chat_new_from.insert(agent, first);
    }
}

/// The first entry after `last_seen` that a reader counts: a message, Claude's text, a tool call
/// or a card, not a notice, thinking or a turn's end.
pub fn first_new_entry(entry: &AgentEntry, last_seen: Option<ItemId>) -> Option<ItemId> {
    let mut items = entry.transcript.items_after(last_seen);
    items.find(|item| is_counted(item)).map(|item| item.id)
}

/// Whether a reader counts the item among the new entries: a top-level message, Claude's text, a
/// tool call or a card.
pub fn is_counted(item: &TranscriptItem) -> bool {
    item.parent.is_none()
        && matches!(
            item.body,
            ItemBody::UserMessage(_)
                | ItemBody::AssistantText { .. }
                | ItemBody::ToolCall(_)
                | ItemBody::Subagent(_)
                | ItemBody::Approval(_)
                | ItemBody::Question(_)
                | ItemBody::Plan(_)
        )
}

/// Where the chat's "New" divider goes: above the first new entry while scrolled up, else where
/// the chat's last trip down put it.
pub fn new_divider(state: &AppState, agent: AgentId) -> Option<ItemId> {
    let entry = state.agents.get(&agent)?;
    let scrolled_up = state.ui.chat_scrolled_up.get(&agent);
    let waiting = scrolled_up.and_then(|&last_seen| first_new_entry(entry, last_seen));
    waiting.or_else(|| state.ui.chat_new_from.get(&agent).copied())
}

/// Whether the command palette opens or closes as you type.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PaletteChange {
    Open,
    Close,
}

/// The composer's text changed, with the caret at `caret`. The "/" word the caret is in filters
/// the palette, and opens it, unless Esc closed it on that word; anywhere else, the caret closes
/// a palette opened by typing. A palette opened by the slash button has a filter field of its
/// own, so the composer's text leaves it as it is. A program without slash commands has no palette
/// to open. Only the drafts change: the caller applies the returned change with `change_palette`,
/// so that a keystroke that leaves the palette as it is leaves the rest of the state alone.
pub fn composer_input(
    state: &AppState,
    drafts: &mut Drafts,
    agent: AgentId,
    text: String,
    caret: Utf16Offset,
) -> Option<PaletteChange> {
    let caret = caret.byte_offset(&text);
    let word = slash_word_at(&text, caret).filter(|_| has_commands(state, agent));
    let dismissed = drafts.palette_dismissed.get(&agent).copied();
    if dismissed != word.map(|word| word.start) {
        drafts.palette_dismissed.remove(&agent);
    }
    let word = word.filter(|word| dismissed != Some(word.start));
    let change = match (state.ui.popover, word) {
        (Some(Popover::Palette(PaletteOrigin::Button)), _) => None,
        (popover, Some(word)) => {
            let query = text.get(word.start + 1..caret).unwrap_or_default();
            drafts.palette = Palette {
                query: query.to_owned(),
                word: Some(word),
                ..Palette::default()
            };
            let typed_open = popover == Some(Popover::Palette(PaletteOrigin::Typed));
            (!typed_open).then_some(PaletteChange::Open)
        }
        (Some(Popover::Palette(PaletteOrigin::Typed)), None) => Some(PaletteChange::Close),
        (_, None) => None,
    };
    drafts.draft_mut(agent).text = text;
    drafts.draft_typed(agent);
    change
}

/// The "/" word the caret, a byte offset, is in, after its "/": a "/" at the start of the text or
/// after a space or a line break, then the rest of the word, without a second "/". So
/// "src/lib.rs" and a path such as "/home/dev" are no command.
pub fn slash_word_at(text: &str, caret: usize) -> Option<SlashWord> {
    let before = text.get(..caret)?;
    let start = before
        .char_indices()
        .rev()
        .find(|(_, character)| character.is_whitespace())
        .map_or(0, |(offset, character)| offset + character.len_utf8());
    if caret <= start {
        return None;
    }
    let after = text.get(caret..)?;
    let end = caret + after.find(char::is_whitespace).unwrap_or(after.len());
    let word = text.get(start..end)?.strip_prefix(COMMAND_PREFIX)?;
    (!word.contains(COMMAND_PREFIX)).then_some(SlashWord { start, end })
}

/// `text` with the command in place of `word`, and the caret after it. A space follows the
/// command, the one already there or an added one.
pub(super) fn with_command_at(
    text: &str,
    word: SlashWord,
    name: &str,
) -> Option<(String, Utf16Offset)> {
    let before = text.get(..word.start)?;
    let after = text.get(word.end..)?;
    let spaced = after.starts_with(' ');
    let space = if spaced { "" } else { " " };
    let written = format!("{before}{COMMAND_PREFIX}{name}{space}{after}");
    let caret = before.len() + COMMAND_PREFIX.len_utf8() + name.len() + 1;
    let caret_units = Utf16Offset::end_of(written.get(..caret)?);
    Some((written, caret_units))
}

/// `text` without `word` and the space after it, and the caret where the word was.
fn without_word(text: &str, word: SlashWord) -> Option<(String, Utf16Offset)> {
    let before = text.get(..word.start)?;
    let after = text.get(word.end..)?;
    let after = after.strip_prefix(' ').unwrap_or(after);
    Some((format!("{before}{after}"), Utf16Offset::end_of(before)))
}

/// Opens or closes the palette as the composer's text asks.
pub fn change_palette(
    state: &mut AppState,
    agent: AgentId,
    change: PaletteChange,
) -> Vec<Outgoing> {
    match change {
        PaletteChange::Open => open_palette(state, agent, PaletteOrigin::Typed),
        PaletteChange::Close => {
            if state.ui.popover == Some(Popover::Palette(PaletteOrigin::Typed)) {
                state.ui.popover = None;
            }
            Vec::new()
        }
    }
}

/// The slash button: opens the palette, or closes the one it opened.
pub fn toggle_palette(state: &mut AppState, drafts: &mut Drafts, agent: AgentId) -> Vec<Outgoing> {
    if state.ui.popover == Some(Popover::Palette(PaletteOrigin::Button)) {
        state.ui.popover = None;
        return Vec::new();
    }
    state.ui.popover = Some(Popover::Palette(PaletteOrigin::Button));
    start_menu(state, drafts, agent)
}

/// A menu of the slash button opens: its filter starts empty, and the agent is asked for its
/// commands when it reported none yet, and its program for the models it did not list.
pub fn start_menu(state: &mut AppState, drafts: &mut Drafts, agent: AgentId) -> Vec<Outgoing> {
    drafts.palette = Palette::default();
    model_menu::opened(state, MachineId::of(agent));
    commands_request(state, agent).into_iter().collect()
}

/// Opening the palette asks for the commands when the agent reported none yet.
fn open_palette(state: &mut AppState, agent: AgentId, origin: PaletteOrigin) -> Vec<Outgoing> {
    state.ui.popover = Some(Popover::Palette(origin));
    commands_request(state, agent).into_iter().collect()
}

/// Whether the agent's program has slash commands and skills to list.
pub fn has_commands(state: &AppState, agent: AgentId) -> bool {
    !harnesses::agent_lacks(state, agent, Capability::SlashCommands)
}

/// An agent whose commands the app has not seen yet is asked for them.
pub(super) fn commands_request(state: &mut AppState, agent: AgentId) -> Option<Outgoing> {
    if !has_commands(state, agent) {
        return None;
    }
    let entry = state.agents.get_mut(&agent)?;
    if !entry.commands.is_empty() || entry.commands_requested {
        return None;
    }
    entry.commands_requested = true;
    Some(Outgoing {
        request: Request::AgentCommands(AgentParams { agent }),
        purpose: Purpose::Commands { agent },
        to: MachineId::of(agent),
    })
}

/// The agent's program lists `commands`. In the menu the user has open, the highlight stays on
/// its entry, since a command that arrives can bring a row above it. Typing's own highlight stays
/// on the best match.
pub(super) fn commands_arrived(
    state: &mut AppState,
    drafts: &mut Drafts,
    agent: AgentId,
    commands: Vec<SlashCommand>,
) {
    let highlighted = drafts.palette.highlighted;
    let best_match =
        state.ui.popover == Some(Popover::Palette(PaletteOrigin::Typed)) && highlighted == 0;
    let kept = if state.ui.selected == Some(agent) && !best_match {
        let entries = open_palette_entries(state, drafts, agent);
        entries.get(highlighted).copied().map(MenuPick::from)
    } else {
        None
    };
    if let Some(entry) = state.agents.get_mut(&agent) {
        entry.commands = commands;
    }
    if let Some(kept) = kept {
        let entries = open_palette_entries(state, drafts, agent);
        let moved_to = entries
            .into_iter()
            .position(|entry| MenuPick::from(entry) == kept);
        drafts.palette.highlighted = moved_to.unwrap_or_default();
    }
}

/// How the palette's query picks commands.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CommandMatch {
    /// The name holds the query, or the description has it from the start of a word.
    Anywhere,
    /// The name starts with the query: for a "/" word inside a message, which may be a path that
    /// Enter would otherwise turn into a command.
    NameStart,
}

/// A "/" word that does not start the message matches command names by their start alone.
pub fn command_match(palette: &Palette) -> CommandMatch {
    match palette.word {
        Some(word) if word.start > 0 => CommandMatch::NameStart,
        Some(_) | None => CommandMatch::Anywhere,
    }
}

/// How well a command matches the query, the best first.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum CommandRank {
    /// `/rev` for `review`.
    NameStart,
    /// `/arch` for `workdocs-archive`.
    NameWordStart,
    /// `/view` for `review`.
    InName,
    /// `/branch` or `the branch` for a command described as "Review the branch".
    DescriptionWordStart,
}

/// Whether `query` is in `text` from the start of a word, as `arch` is in `workdocs-archive` and
/// `review-arch` in `plugin:review-architecture`. The query may run past the word, as
/// `the branch` in "Review the branch".
fn from_a_word_start(text: &str, query: &str) -> bool {
    let mut previous: Option<char> = None;
    for (at, character) in text.char_indices() {
        let word_start = character.is_alphanumeric()
            && previous.is_none_or(|previous| !previous.is_alphanumeric());
        if word_start && text.get(at..).is_some_and(|rest| rest.starts_with(query)) {
            return true;
        }
        previous = Some(character);
    }
    false
}

/// How a command named `name` matches `query`, which `command_query` gave. A query inside a
/// description's word, as "arch" in "search", is no match.
fn command_rank(
    name: &str,
    description: &str,
    query: &str,
    how: CommandMatch,
) -> Option<CommandRank> {
    let name = name.to_lowercase();
    if name.starts_with(query) {
        return Some(CommandRank::NameStart);
    }
    if how == CommandMatch::NameStart {
        return None;
    }
    if from_a_word_start(&name, query) {
        return Some(CommandRank::NameWordStart);
    }
    if name.contains(query) {
        return Some(CommandRank::InName);
    }
    from_a_word_start(&description.to_lowercase(), query)
        .then_some(CommandRank::DescriptionWordStart)
}

/// The palette's query as the names match it: without its "/", in lowercase.
fn command_query(query: &str) -> String {
    query
        .trim_start_matches(COMMAND_PREFIX)
        .trim()
        .to_lowercase()
}

/// The commands that match `query`, which `command_query` gave, with their rank, in the list's
/// order.
fn ranked_commands<'command>(
    commands: &'command [SlashCommand],
    query: &str,
    how: CommandMatch,
) -> impl Iterator<Item = (CommandRank, &'command SlashCommand)> {
    commands.iter().filter_map(move |command| {
        let rank = command_rank(&command.name, &command.description, query, how)?;
        Some((rank, command))
    })
}

/// An entry of the palette opened by the slash button, other than a command.
#[derive(Debug, Clone, Copy, PartialEq, Eq, VariantArray)]
pub enum MenuAction {
    AttachImage,
    ClearConversation,
    CompactConversation,
    ExportConversation,
    /// Turns the header's title into a field.
    Rename,
    /// Opens the emoji picker, whose emoji starts the title.
    SetEmoji,
    /// Opens the "Send later" menu above the composer.
    SendLater,
    /// Opens the "Open file" dialog.
    OpenFile,
    CloseAgent,
    /// Shows or hides the box that times each switch of agent.
    PerformanceInfo,
    /// A setting: its row holds its choices, which Left and Right move through.
    Model,
    Effort,
    Mode,
}

/// The palette's sections, in their order.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MenuSection {
    Context,
    Model,
    Commands,
}

/// The slash button's menu, as a screen reader names it. `commands`: it lists the agent's commands
/// too, as [`has_commands`] says.
pub fn menu_name(commands: bool) -> &'static str {
    if commands {
        "Actions, commands and skills"
    } else {
        "Actions"
    }
}

/// The menu's filter, as a screen reader names it.
pub fn menu_filter_name(commands: bool) -> &'static str {
    if commands {
        "Filter actions, commands and skills"
    } else {
        "Filter actions"
    }
}

/// The filter of the slash button's menu, before anything is typed.
pub const MENU_FILTER_PLACEHOLDER: &str = "Filter actions…";
/// The commands section while the agent's commands are on their way.
pub const COMMANDS_LOADING: &str = "Loading the commands and skills";
/// The slash button's menu, when the filter matches nothing.
pub const NOTHING_MATCHES: &str = "Nothing matches.";

impl MenuSection {
    pub fn title(self) -> &'static str {
        match self {
            Self::Context => "Context",
            Self::Model => "Model",
            Self::Commands => "Commands and skills",
        }
    }
}

/// "skill" or "command", beside a command's name.
pub fn kind_label(kind: CommandKind) -> &'static str {
    match kind {
        CommandKind::Skill => "skill",
        CommandKind::Command => "command",
    }
}

impl MenuAction {
    pub fn label(self) -> &'static str {
        match self {
            Self::AttachImage => "Attach an image",
            Self::ClearConversation => "Clear conversation",
            Self::CompactConversation => "Compact conversation",
            Self::ExportConversation => "Export conversation",
            Self::Rename => "Rename",
            Self::SetEmoji => "Set emoji",
            Self::SendLater => send_later::SEND_LATER,
            Self::OpenFile => "Open file",
            Self::CloseAgent => "Close agent",
            Self::PerformanceInfo => "Performance info",
            Self::Model => "Model",
            Self::Effort => "Effort",
            Self::Mode => "Permission mode",
        }
    }

    pub fn section(self) -> MenuSection {
        match self {
            Self::AttachImage
            | Self::ClearConversation
            | Self::CompactConversation
            | Self::ExportConversation
            | Self::Rename
            | Self::SetEmoji
            | Self::SendLater
            | Self::OpenFile
            | Self::CloseAgent
            | Self::PerformanceInfo => MenuSection::Context,
            Self::Model | Self::Effort | Self::Mode => MenuSection::Model,
        }
    }

    pub fn is_setting(self) -> bool {
        self.section() == MenuSection::Model
    }

    /// The prompt Clear and Compact send to the agent, the way `/effort` changes the effort.
    pub fn prompt(self) -> Option<String> {
        let command = match self {
            Self::ClearConversation => CLEAR_COMMAND,
            Self::CompactConversation => COMPACT_COMMAND,
            Self::AttachImage
            | Self::ExportConversation
            | Self::Rename
            | Self::SetEmoji
            | Self::SendLater
            | Self::OpenFile
            | Self::CloseAgent
            | Self::PerformanceInfo
            | Self::Model
            | Self::Effort
            | Self::Mode => {
                return None;
            }
        };
        Some(format!("{COMMAND_PREFIX}{command}"))
    }

    /// An entry that sends a prompt does nothing for an exited agent, which reads none.
    pub fn needs_running_agent(self) -> bool {
        self.prompt().is_some()
    }

    /// Whether the label, or for a setting the label of a choice an agent of `harness` has, holds
    /// the lowercase `query`. The names of the models only the program knows are left out.
    fn matches(self, harness: HarnessKind, query: &str) -> bool {
        let words: Vec<&str> = match self {
            Self::Model if harness == HarnessKind::ClaudeCode => {
                MODEL_CHOICES.iter().map(|choice| choice.label).collect()
            }
            Self::Effort => effort_words(harness)
                .iter()
                .flat_map(|&effort| {
                    [
                        format::effort_label(effort),
                        format::effort_short_label(effort),
                    ]
                })
                .collect(),
            Self::Mode => format::mode_choices(harness)
                .iter()
                .map(|&mode| format::mode_label(harness, mode))
                .collect(),
            Self::Model
            | Self::AttachImage
            | Self::ClearConversation
            | Self::CompactConversation
            | Self::ExportConversation
            | Self::Rename
            | Self::SetEmoji
            | Self::SendLater
            | Self::OpenFile
            | Self::CloseAgent
            | Self::PerformanceInfo => Vec::new(),
        };
        let mut words = words.into_iter().chain([self.label()]);
        words.any(|word| word.to_lowercase().contains(query))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PaletteEntry<'command> {
    Action(MenuAction),
    Command(&'command SlashCommand),
    /// Listed among the commands, whether Claude Code lists it or not.
    Reload(Reload),
}

impl PaletteEntry<'_> {
    pub fn section(self) -> MenuSection {
        match self {
            Self::Action(action) => action.section(),
            Self::Command(_) | Self::Reload(_) => MenuSection::Commands,
        }
    }
}

/// The palette's entries, in order. Opened by typing `/`, it lists the matching commands alone;
/// opened by the slash button, the matching actions first. The commands come best match first,
/// each rank in the list's order, and the reloads the agent's program has last in their rank.
pub fn palette_entries<'entry>(
    state: &AppState,
    entry: &'entry AgentEntry,
    query: &str,
    how: CommandMatch,
    origin: PaletteOrigin,
) -> Vec<PaletteEntry<'entry>> {
    let mut entries = Vec::new();
    if origin == PaletteOrigin::Button {
        entries.extend(matching_actions(MenuAction::VARIANTS, entry, query));
    }
    let reloads = reload::offered(state, entry.id());
    entries.extend(command_entries(&entry.commands, &reloads, query, how));
    entries
}

/// The actions among `actions` that match the menu's `query`, in their order. An ACP agent has no
/// row for the app's settings: its program's own have their menus beside the prompt. It has one to
/// compact the conversation only when its program lists the command, since another would take it for
/// a text.
pub fn matching_actions<'command>(
    actions: &[MenuAction],
    entry: &AgentEntry,
    query: &str,
) -> Vec<PaletteEntry<'command>> {
    let query = query.trim().to_lowercase();
    let harness = entry.summary.harness;
    let compacts = entry
        .commands
        .iter()
        .any(|command| command.name == COMPACT_COMMAND);
    let offered = |action: &MenuAction| match action {
        MenuAction::CompactConversation => compacts,
        action => !action.is_setting(),
    };
    actions
        .iter()
        .copied()
        .filter(|action| harness != HarnessKind::Acp || offered(action))
        .filter(|action| action.matches(harness, &query))
        .map(PaletteEntry::Action)
        .collect()
}

/// The commands and reloads that match `query`, best match first, each rank in the list's order,
/// and the reloads last in their rank.
pub fn command_entries<'command>(
    commands: &'command [SlashCommand],
    reloads: &[Reload],
    query: &str,
    how: CommandMatch,
) -> Vec<PaletteEntry<'command>> {
    let query = command_query(query);
    // A command of Claude Code's named as a reload would only send a prompt it ignores.
    let mut ranked: Vec<(CommandRank, PaletteEntry)> = ranked_commands(commands, &query, how)
        .filter(|(_, command)| command.name.parse::<Reload>().is_err())
        .map(|(rank, command)| (rank, PaletteEntry::Command(command)))
        .collect();
    let reloads = reloads.iter().filter_map(|&reload| {
        // By its name alone: its description would match most queries.
        let rank = command_rank(reload.name(), "", &query, how)?;
        Some((rank, PaletteEntry::Reload(reload)))
    });
    ranked.extend(reloads);
    ranked.sort_by_key(|(rank, _)| *rank);
    ranked.into_iter().map(|(_, entry)| entry).collect()
}

/// The open palette's entries.
fn open_palette_entries<'state>(
    state: &'state AppState,
    drafts: &Drafts,
    agent: AgentId,
) -> Vec<PaletteEntry<'state>> {
    let (Some(Popover::Palette(origin)), Some(entry)) =
        (state.ui.popover, state.agents.get(&agent))
    else {
        return Vec::new();
    };
    let how = command_match(&drafts.palette);
    palette_entries(state, entry, &drafts.palette.query, how, origin)
}

/// Whether the open palette lists any entry.
pub fn palette_has_entries(state: &AppState, drafts: &Drafts, agent: AgentId) -> bool {
    !open_palette_entries(state, drafts, agent).is_empty()
}

pub fn palette_move(state: &AppState, drafts: &mut Drafts, agent: AgentId, direction: Direction) {
    let count = open_palette_entries(state, drafts, agent).len();
    drafts.palette.highlighted = moved(drafts.palette.highlighted, count, direction);
    drafts.palette.moved = true;
}

/// The pointer moved onto the entry at `index`: it takes the highlight. Left and Right still
/// change a setting only after Up or Down. An entry of a list the filter has since narrowed
/// changes nothing.
pub fn palette_point(state: &AppState, drafts: &mut Drafts, agent: AgentId, index: usize) {
    if index < open_palette_entries(state, drafts, agent).len() {
        drafts.palette.highlighted = index;
    }
}

/// The menu's own filter changed: the highlight goes back to the first entry.
pub fn palette_filter(drafts: &mut Drafts, query: String) {
    drafts.palette = Palette {
        query,
        ..Palette::default()
    };
}

/// What a pick in the palette asks for: requests, and what only the window can do.
#[must_use]
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Picked {
    pub requests: Vec<Outgoing>,
    pub window: Option<WindowAction>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WindowAction {
    /// Opens the file chooser of the composer's attach button.
    ChooseImages,
    /// Copies the text to the clipboard.
    Copy(String),
    /// Gives the composer the focus, for a command's arguments.
    FocusComposer,
}

/// Acts on the entry at `index`, or on the highlighted one. A command goes at the start of the
/// draft, ready for its arguments, and the rest of the text stays. A setting changes with Left and
/// Right, not here.
pub fn palette_pick(
    state: &mut AppState,
    drafts: &mut Drafts,
    agent: AgentId,
    index: Option<usize>,
) -> Picked {
    let index = index.unwrap_or(drafts.palette.highlighted);
    let entries = open_palette_entries(state, drafts, agent);
    let Some(entry) = entries.get(index).copied().map(MenuPick::from) else {
        return Picked::default();
    };
    pick_entry(state, drafts, agent, entry)
}

/// An entry of the palette, apart from the agent's list of commands.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MenuPick {
    Action(MenuAction),
    /// A command's name.
    Command(String),
    Reload(Reload),
}

impl From<PaletteEntry<'_>> for MenuPick {
    fn from(entry: PaletteEntry<'_>) -> Self {
        match entry {
            PaletteEntry::Action(action) => Self::Action(action),
            PaletteEntry::Command(command) => Self::Command(command.name.clone()),
            PaletteEntry::Reload(reload) => Self::Reload(reload),
        }
    }
}

/// Acts on a palette's entry, as `palette_pick` does.
pub fn pick_entry(
    state: &mut AppState,
    drafts: &mut Drafts,
    agent: AgentId,
    entry: MenuPick,
) -> Picked {
    let action = match entry {
        MenuPick::Action(action) => action,
        MenuPick::Reload(reload) => {
            let requests: Vec<Outgoing> = reload::start(state, agent, reload).into_iter().collect();
            // The request stands in for the "/" word typed; the rest of the message stays.
            let word = drafts.palette.word.filter(|_| !requests.is_empty());
            let draft = drafts.draft_mut(agent);
            if let Some((text, caret)) = word.and_then(|word| without_word(&draft.text, word)) {
                draft.text = text;
                drafts.draft_written_at(agent, caret);
            }
            state.ui.popover = None;
            return Picked {
                requests,
                window: Some(WindowAction::FocusComposer),
            };
        }
        MenuPick::Command(name) => return insert_command(state, drafts, agent, &name),
    };
    let Some(entry) = state.agents.get(&agent) else {
        return Picked::default();
    };
    let exited = entry.summary.status == AgentStatus::Exited;
    if action.is_setting() || (exited && action.needs_running_agent()) {
        return Picked::default();
    }
    let picked = match action {
        MenuAction::AttachImage => Picked {
            requests: Vec::new(),
            window: Some(WindowAction::ChooseImages),
        },
        MenuAction::ClearConversation | MenuAction::CompactConversation => {
            let prompts = action.prompt().map(|text| prompt_request(agent, text));
            Picked {
                requests: prompts.into_iter().collect(),
                window: None,
            }
        }
        MenuAction::ExportConversation => {
            let markdown = export::conversation_markdown(state, entry);
            let note = if export::is_complete(entry) {
                "Copied the conversation to the clipboard as Markdown."
            } else {
                "Copied the conversation to the clipboard as Markdown, without the older messages the window has not loaded. Scroll to the top of the conversation to load them, then export again."
            };
            state.ui.inform(note.to_owned());
            Picked {
                requests: Vec::new(),
                window: Some(WindowAction::Copy(markdown)),
            }
        }
        MenuAction::Rename => {
            start_rename(state, drafts, agent);
            Picked::default()
        }
        MenuAction::SetEmoji => {
            state.ui.popover = Some(Popover::TitleEmoji);
            return Picked::default();
        }
        MenuAction::SendLater => {
            send_later::open(state, agent, SystemTime::now());
            return Picked::default();
        }
        MenuAction::OpenFile => {
            open_file::open(state, drafts);
            Picked::default()
        }
        MenuAction::CloseAgent => Picked {
            requests: request_close(state, drafts, agent),
            window: None,
        },
        MenuAction::PerformanceInfo => {
            state.ui.perf_info = !state.ui.perf_info;
            let label = MenuAction::PerformanceInfo.label();
            let note = if state.ui.perf_info {
                format!(
                    "{label} is on: the box at the bottom right times each switch of agent. Pick \"{label}\" again to hide it."
                )
            } else {
                format!("{label} is off.")
            };
            state.ui.inform(note);
            Picked::default()
        }
        MenuAction::Model | MenuAction::Effort | MenuAction::Mode => Picked::default(),
    };
    state.ui.popover = None;
    picked
}

/// Tab in a palette opened by typing: as `palette_pick`, but a reload is written into the draft
/// as a command, for Enter to send.
pub fn palette_complete(state: &mut AppState, drafts: &mut Drafts, agent: AgentId) -> Picked {
    let highlighted = open_palette_entries(state, drafts, agent)
        .get(drafts.palette.highlighted)
        .copied();
    match highlighted {
        Some(PaletteEntry::Reload(reload)) => insert_command(state, drafts, agent, reload.name()),
        _ => palette_pick(state, drafts, agent, None),
    }
}

/// Writes the command `name` into the draft and closes the palette. A command picked while typing
/// replaces its "/" word; one from the slash button's menu goes at the start.
fn insert_command(state: &mut AppState, drafts: &mut Drafts, agent: AgentId, name: &str) -> Picked {
    let word = drafts.palette.word;
    let draft = drafts.draft_mut(agent);
    match word.and_then(|word| with_command_at(&draft.text, word, name)) {
        Some((text, caret)) => {
            draft.text = text;
            drafts.draft_written_at(agent, caret);
        }
        None => {
            draft.text = with_command(&draft.text, name);
            drafts.draft_written(agent);
        }
    }
    state.ui.popover = None;
    Picked {
        requests: Vec::new(),
        window: Some(WindowAction::FocusComposer),
    }
}

/// Starts the agent's title with `emoji`, in place of the emoji it starts with, or removes that
/// emoji for `None`. The rename shows it wherever the title shows, Claude Code's resume list
/// included.
pub fn set_title_emoji(state: &mut AppState, agent: AgentId, emoji: Option<&str>) -> Vec<Outgoing> {
    state.ui.popover = None;
    let Some(entry) = state.agents.get(&agent) else {
        return Vec::new();
    };
    let title = title_emoji::with_emoji(&entry.summary.title, emoji);
    // A title of an emoji alone has nothing left without it, and the daemon refuses it empty.
    if title.is_empty() || title == entry.summary.title {
        return Vec::new();
    }
    vec![Outgoing::action(
        agent,
        Request::AgentRename(RenameParams { agent, title }),
    )]
}

/// Turns the header's title into a field holding it.
pub fn start_rename(state: &mut AppState, drafts: &mut Drafts, agent: AgentId) {
    start_rename_at(state, drafts, agent, TitlePlace::Header);
}

/// Turns the title of the agent's sidebar row into a field holding it. The branch card goes: the
/// field replaces the row with no mouseleave that would hide it.
pub fn start_rename_in_sidebar(state: &mut AppState, drafts: &mut Drafts, agent: AgentId) {
    state.ui.branch_card = None;
    start_rename_at(state, drafts, agent, TitlePlace::Sidebar);
}

/// An edit of the same agent moves to `place`: the new field starts from the text typed so far,
/// which stays in the drafts.
fn start_rename_at(state: &mut AppState, drafts: &mut Drafts, agent: AgentId, place: TitlePlace) {
    let Some(entry) = state.agents.get(&agent) else {
        return;
    };
    let moving = state
        .ui
        .title_edit
        .as_ref()
        .is_some_and(|edit| edit.agent == agent);
    if !moving {
        drafts.title.clone_from(&entry.summary.title);
    }
    state.ui.title_edit = Some(TitleEdit {
        agent,
        title: drafts.title.clone(),
        place,
        select_all: !moving,
        kept_open: false,
    });
    state.ui.popover = None;
}

/// The window lost the focus while a title field had it, which keeps the edit open, or the field
/// took the focus back.
pub fn set_title_kept_open(state: &mut AppState, kept_open: bool) {
    if let Some(edit) = &mut state.ui.title_edit {
        edit.kept_open = kept_open;
    }
}

/// F2: renames the selected agent in its sidebar row, or moves an open title field to the other
/// place. An agent the filter hides has no row: its title field opens in the header.
pub fn rename_key(state: &mut AppState, drafts: &mut Drafts) {
    let (agent, wanted) = match &state.ui.title_edit {
        Some(edit) => match edit.place {
            TitlePlace::Header => (edit.agent, TitlePlace::Sidebar),
            TitlePlace::Sidebar => (edit.agent, TitlePlace::Header),
        },
        None => match state.ui.selected {
            Some(agent) => (agent, TitlePlace::Sidebar),
            None => return,
        },
    };
    let place = if has_row(state, agent) {
        wanted
    } else {
        TitlePlace::Header
    };
    start_rename_at(state, drafts, agent, place);
}

/// The filter hid the row whose title is being edited, as when the agent's status changed: the
/// edit moves to the header with the text typed so far, as F2 opens it for an agent without a row.
pub fn follow_hidden_title_edit(state: &mut AppState, drafts: &mut Drafts) {
    let in_row = state
        .ui
        .title_edit
        .as_ref()
        .filter(|edit| edit.place == TitlePlace::Sidebar)
        .map(|edit| edit.agent);
    if let Some(agent) = in_row
        && !has_row(state, agent)
    {
        start_rename_at(state, drafts, agent, TitlePlace::Header);
    }
}

fn has_row(state: &AppState, agent: AgentId) -> bool {
    state
        .sidebar_agents()
        .iter()
        .any(|entry| entry.id() == agent)
}

/// Only the drafts change, so that typing a title does not render the transcript again.
pub fn rename_text(state: &AppState, drafts: &mut Drafts, text: String) {
    if state.ui.title_edit.is_some() {
        drafts.title = text;
    }
}

/// A title field left the focus: the edit ends when it is still at that field's place. A field
/// that leaves the page as the edit moves to the other place must not end it.
pub fn finish_rename_at(
    state: &mut AppState,
    drafts: &mut Drafts,
    place: TitlePlace,
) -> Vec<Outgoing> {
    let here = state
        .ui
        .title_edit
        .as_ref()
        .is_some_and(|edit| edit.place == place);
    if !here {
        return Vec::new();
    }
    finish_rename(state, drafts)
}

/// Ends the title edit, and renames the agent when the title changed and is not empty. Esc ends
/// it with the overlays instead, which renames nothing.
pub fn finish_rename(state: &mut AppState, drafts: &mut Drafts) -> Vec<Outgoing> {
    let Some(edit) = state.ui.title_edit.take() else {
        return Vec::new();
    };
    let typed = std::mem::take(&mut drafts.title);
    rename(state, edit.agent, &typed)
}

/// Gives the agent the title typed, unless it is empty or the one it has.
pub fn rename(state: &AppState, agent: AgentId, typed: &str) -> Vec<Outgoing> {
    let title = typed.trim();
    let unchanged = state
        .agents
        .get(&agent)
        .is_none_or(|entry| entry.summary.title == title);
    if title.is_empty() || unchanged {
        return Vec::new();
    }
    vec![Outgoing::action(
        agent,
        Request::AgentRename(RenameParams {
            agent,
            title: title.to_owned(),
        }),
    )]
}

/// A prompt the app writes itself: a failure shows as a note, and no draft comes back.
fn prompt_request(agent: AgentId, text: String) -> Outgoing {
    let prompt = Prompt {
        text,
        images: Vec::new(),
    };
    Outgoing::action(
        agent,
        Request::AgentPrompt(PromptParams {
            agent,
            prompt,
            delivery: PromptDelivery::Steer,
        }),
    )
}

/// The levels the menu's filter finds the effort by.
fn effort_words(harness: HarnessKind) -> &'static [Effort] {
    match harness {
        HarnessKind::ClaudeCode => &EFFORT_CHOICES,
        HarnessKind::Codex => Effort::VARIANTS,
        HarnessKind::Acp => &[],
    }
}

/// A choice of a setting row of the palette.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SettingChoice {
    pub label: String,
    /// The longer label, or what the mode does.
    pub title: String,
    pub chosen: bool,
}

/// What a setting row says in place of its choices, `None` when it has some.
pub fn setting_note(
    state: &AppState,
    summary: &AgentSummary,
    action: MenuAction,
) -> Option<String> {
    if !action.is_setting() || !setting_choices(state, summary, action).is_empty() {
        return None;
    }
    let note = ModelMenu::of_agent(state, summary).listing_note();
    Some(note.unwrap_or_else(|| {
        if action == MenuAction::Effort {
            "This model has no levels".to_owned()
        } else {
            format!("{} lists no model", Product::from(summary.harness).name())
        }
    }))
}

/// The choices of a setting row, for the agent of `summary`. Empty for an action.
pub fn setting_choices(
    state: &AppState,
    summary: &AgentSummary,
    action: MenuAction,
) -> Vec<SettingChoice> {
    match action {
        MenuAction::Model => {
            let menu = ModelMenu::of_agent(state, summary);
            let current = summary
                .model
                .as_deref()
                .and_then(|model| menu.chosen(model));
            let choices = menu.models.iter().map(|choice| SettingChoice {
                label: choice.label.clone(),
                title: choice.label.clone(),
                chosen: current == Some(choice),
            });
            choices.collect()
        }
        MenuAction::Effort => {
            let menu = ModelMenu::of_agent(state, summary);
            let efforts = menu.efforts(summary.model.as_deref());
            let choices = efforts.into_iter().map(|effort| SettingChoice {
                label: format::effort_short_label(effort).to_owned(),
                title: format::effort_label(effort).to_owned(),
                chosen: summary.effort == Some(effort),
            });
            choices.collect()
        }
        MenuAction::Mode => {
            let choices = model_menu::modes(summary.harness, Some(summary.mode))
                .into_iter()
                .map(|mode| SettingChoice {
                    label: format::mode_label(summary.harness, mode).to_owned(),
                    title: format::mode_description(summary.harness, mode).to_owned(),
                    chosen: summary.mode == mode,
                });
            choices.collect()
        }
        MenuAction::AttachImage
        | MenuAction::ClearConversation
        | MenuAction::CompactConversation
        | MenuAction::ExportConversation
        | MenuAction::Rename
        | MenuAction::SetEmoji
        | MenuAction::SendLater
        | MenuAction::OpenFile
        | MenuAction::CloseAgent
        | MenuAction::PerformanceInfo => Vec::new(),
    }
}

/// Sets the setting of `action` to its choice at `index`, as the composer's menus do.
pub fn choose_setting(
    state: &AppState,
    agent: AgentId,
    action: MenuAction,
    index: usize,
) -> Vec<Outgoing> {
    let Some(entry) = state.agents.get(&agent) else {
        return Vec::new();
    };
    let summary = &entry.summary;
    let requests = match action {
        MenuAction::Model => ModelMenu::of_agent(state, summary)
            .models
            .get(index)
            .map(|choice| set_model(agent, choice.model.clone())),
        MenuAction::Effort => ModelMenu::of_agent(state, summary)
            .efforts(summary.model.as_deref())
            .get(index)
            .map(|&effort| set_effort(agent, effort)),
        MenuAction::Mode => model_menu::modes(summary.harness, Some(summary.mode))
            .get(index)
            .map(|&mode| set_mode(agent, mode)),
        MenuAction::AttachImage
        | MenuAction::ClearConversation
        | MenuAction::CompactConversation
        | MenuAction::ExportConversation
        | MenuAction::Rename
        | MenuAction::SetEmoji
        | MenuAction::SendLater
        | MenuAction::OpenFile
        | MenuAction::CloseAgent
        | MenuAction::PerformanceInfo => None,
    };
    requests.unwrap_or_default()
}

/// Left and Right on the highlighted setting, once Up or Down moved the highlight to it: its
/// previous or next choice. An unknown effort counts from the default level, and one the menu
/// lacks from above the last. Nothing moves past the first or the last. `None` when the keys are
/// not the setting's: they move the filter's caret then.
pub fn palette_step(
    state: &AppState,
    drafts: &Drafts,
    agent: AgentId,
    step: Step,
) -> Option<Vec<Outgoing>> {
    if !drafts.palette.moved {
        return None;
    }
    let highlighted = open_palette_entries(state, drafts, agent)
        .get(drafts.palette.highlighted)
        .copied();
    let (Some(PaletteEntry::Action(action)), Some(entry)) = (highlighted, state.agents.get(&agent))
    else {
        return None;
    };
    if !action.is_setting() {
        return None;
    }
    let choices = setting_choices(state, &entry.summary, action);
    let direction = match step {
        Step::Previous => Direction::Up,
        Step::Next => Direction::Down,
    };
    let current = choices
        .iter()
        .position(|choice| choice.chosen)
        .or_else(|| unlisted_value_choice(state, &entry.summary, action));
    let next = match current {
        Some(above) if above >= choices.len() && direction == Direction::Down => above,
        Some(current) => moved(current, choices.len(), direction),
        None => 0,
    };
    if current == Some(next) {
        return Some(Vec::new());
    }
    Some(choose_setting(state, agent, action, next))
}

/// The choice a setting counts from when the agent's value is none of the choices: the default
/// level for an unknown effort, and the place after the last for a level above those of the menu. A
/// model counts from its first choice, and a mode is always one of the choices.
fn unlisted_value_choice(
    state: &AppState,
    summary: &AgentSummary,
    action: MenuAction,
) -> Option<usize> {
    match action {
        MenuAction::Effort => {
            let menu = ModelMenu::of_agent(state, summary);
            let efforts = menu.efforts(summary.model.as_deref());
            if summary.effort > efforts.last().copied() {
                return Some(efforts.len());
            }
            efforts.iter().position(|&effort| effort == DEFAULT_EFFORT)
        }
        MenuAction::Model
        | MenuAction::Mode
        | MenuAction::AttachImage
        | MenuAction::ClearConversation
        | MenuAction::CompactConversation
        | MenuAction::ExportConversation
        | MenuAction::Rename
        | MenuAction::SetEmoji
        | MenuAction::SendLater
        | MenuAction::OpenFile
        | MenuAction::CloseAgent
        | MenuAction::PerformanceInfo => None,
    }
}

/// `text` starting with the command, in place of the `/word` it starts with, if any.
fn with_command(text: &str, name: &str) -> String {
    let rest = match text.strip_prefix(COMMAND_PREFIX) {
        Some(typed) => typed.trim_start_matches(|character: char| !character.is_whitespace()),
        None => text,
    };
    format!("{COMMAND_PREFIX}{name} {}", rest.trim_start())
}

/// An index moved by one, staying within `count` items.
pub(super) fn moved(index: usize, count: usize, direction: Direction) -> usize {
    let last = count.saturating_sub(1);
    match direction {
        Direction::Down => index.saturating_add(1).min(last),
        Direction::Up => index.saturating_sub(1).min(last),
    }
}

/// Adds the image to the draft, unless it is over the size a prompt takes.
pub fn add_image(drafts: &mut Drafts, agent: AgentId, image: Image) -> Result<(), ImageTooLarge> {
    let images = drafts
        .draft(agent)
        .map_or(&[][..], |draft| draft.images.as_slice());
    ImageTooLarge::check_added(images, &image)?;
    drafts.draft_mut(agent).images.push(image);
    Ok(())
}

pub fn remove_image(drafts: &mut Drafts, agent: AgentId, index: usize) {
    let images = &mut drafts.draft_mut(agent).images;
    if index < images.len() {
        images.remove(index);
    }
}

/// Sends the draft. `typed` is the composer's text as the key event saw it, which may hold a last
/// keystroke the draft has not received yet. A working agent reads the prompt at its next step,
/// or after its turn with `PromptDelivery::Queue`. A text of `/reload-skills` or
/// `/reload-plugins` alone sends the reload instead, and the draft keeps its images and quotes.
pub fn send_prompt(
    state: &mut AppState,
    drafts: &mut Drafts,
    agent: AgentId,
    typed: Option<String>,
    delivery: PromptDelivery,
) -> Vec<Outgoing> {
    let text = typed
        .as_deref()
        .or_else(|| drafts.draft(agent).map(|draft| draft.text.as_str()));
    let reload = text
        .and_then(reload::typed)
        .filter(|reload| reload::offered(state, agent).contains(reload));
    if let Some(reload) = reload {
        let Some(request) = reload::start(state, agent, reload) else {
            return Vec::new();
        };
        drafts.draft_mut(agent).text.clear();
        drafts.draft_written(agent);
        state.ui.popover = None;
        return vec![request];
    }
    let exited = state
        .agents
        .get(&agent)
        .is_none_or(|entry| entry.summary.status == AgentStatus::Exited);
    if exited {
        return Vec::new();
    }
    // A comment still being written goes with the message.
    if drafts
        .quote_editor
        .as_ref()
        .is_some_and(|editor| editor.agent == agent)
    {
        quotes::commit(drafts, state.prefs.chat.comments);
    }
    let draft = drafts.draft_mut(agent);
    if let Some(typed) = typed {
        draft.text = typed;
    }
    if draft.is_empty() {
        return Vec::new();
    }
    if let Err(note) = check_images(&draft.images) {
        state.ui.report(note);
        return Vec::new();
    }
    let draft = std::mem::take(draft);
    drafts.draft_written(agent);
    state.ui.popover = None;
    // The script reports the bottom once its jump got there: what arrived before is not new.
    state.ui.chat_scrolled_up.remove(&agent);
    state.ui.chat_new_from.remove(&agent);
    state.ui.jump_chat();
    let prompt = Prompt {
        text: quotes::message(&draft.quotes, &draft.text),
        images: draft.images.clone(),
    };
    // Shown at once: the daemon's echo takes a round trip, long to a server. A message steered to
    // a busy agent waits in the app first, and leaves later.
    let hold = state.prefs.chat.steer_hold.duration();
    let Some(sent) = sending::start(
        state,
        agent,
        &prompt,
        delivery,
        &draft,
        hold,
        Instant::now(),
    ) else {
        return Vec::new();
    };
    vec![Outgoing {
        request: Request::AgentPrompt(PromptParams {
            agent,
            prompt,
            delivery,
        }),
        purpose: Purpose::Prompt {
            agent,
            draft,
            sending: sent,
        },
        to: MachineId::of(agent),
    }]
}

/// The Stop of the dialog that Esc opens: it keeps the dialog's choice of asking again, then
/// stops the agent's turn.
pub fn stop_from_dialog(state: &mut AppState, agent: AgentId, esc_stop: EscStop) -> Vec<Outgoing> {
    state.ui.close_dialog();
    state.prefs.chat.esc_stop = esc_stop;
    interrupt(state, agent)
}

/// Closes a stop dialog once its agent has nothing left to stop: no turn, or no `claude`.
pub fn follow_stop_dialog(state: &mut AppState) {
    let done = match state.ui.dialog {
        Some(Dialog::StopAgent(agent)) => {
            !has_turn(state, agent) || composer::stop_refusal(state, agent).is_some()
        }
        Some(Dialog::StopSession(agent)) => !state
            .agents
            .get(&agent)
            .is_some_and(|entry| stop_session::can_stop(&entry.summary)),
        _ => false,
    };
    if done {
        state.ui.close_dialog();
    }
}

/// Only a working agent, or one waiting for you, has a turn to stop.
pub fn has_turn(state: &AppState, agent: AgentId) -> bool {
    state.agents.get(&agent).is_some_and(|entry| {
        matches!(
            profiles::turn_status(&entry.summary),
            AgentStatus::Working | AgentStatus::NeedsYou
        )
    })
}

/// Stops the current turn, when the agent has one.
pub fn interrupt(state: &AppState, agent: AgentId) -> Vec<Outgoing> {
    if !has_turn(state, agent) {
        return Vec::new();
    }
    vec![Outgoing::action(
        agent,
        Request::AgentInterrupt(AgentParams { agent }),
    )]
}

fn answer(agent: AgentId, pending: PendingId, answer: Answer) -> Vec<Outgoing> {
    let request = Request::AgentAnswer(AnswerParams {
        agent,
        pending: pending.clone(),
        answer,
    });
    vec![Outgoing {
        purpose: Purpose::Answer { agent, pending },
        ..Outgoing::action(agent, request)
    }]
}

pub fn answer_approval(
    agent: AgentId,
    pending: PendingId,
    decision: ApprovalDecision,
) -> Vec<Outgoing> {
    let approval = ApprovalAnswer {
        decision,
        message: None,
        always: None,
    };
    answer(agent, pending, Answer::Approval(approval))
}

/// Allows the request by one of its program's own "always" answers.
pub fn answer_always(agent: AgentId, pending: PendingId, always: AlwaysChoiceId) -> Vec<Outgoing> {
    let approval = ApprovalAnswer {
        decision: ApprovalDecision::Allow,
        message: None,
        always: Some(always),
    };
    answer(agent, pending, Answer::Approval(approval))
}

pub fn answer_plan(agent: AgentId, pending: PendingId, decision: PlanDecision) -> Vec<Outgoing> {
    let plan = PlanAnswer {
        decision,
        message: None,
    };
    answer(agent, pending, Answer::Plan(plan))
}

fn question_draft<'drafts>(
    drafts: &'drafts mut Drafts,
    question: &Question,
) -> &'drafts mut QuestionDraft {
    let draft = drafts.questions.entry(question.pending.clone());
    draft.or_insert_with(|| QuestionDraft::untouched(question))
}

/// Picks an option. In a single-choice question, a pick replaces the previous one, and picking the
/// same option again clears it, but the first pick of the proposed option keeps it. A new pick, or
/// one that keeps, shows the next question. In a multiple-choice question, a pick toggles.
pub fn pick_option(drafts: &mut Drafts, question: &Question, asked: usize, option: usize) {
    let Some(selection) = question.questions.get(asked).map(|asked| asked.selection) else {
        return;
    };
    let single = selection == Selection::Single;
    let draft = question_draft(drafts, question);
    let keeps_proposed = draft.first_pick(asked) && single;
    let Some(picks) = draft.picks.get_mut(asked) else {
        return;
    };
    if picks.remove(&option) && !keeps_proposed {
        return;
    }
    if single {
        picks.clear();
    }
    picks.insert(option);
    if single && asked + 1 < question.questions.len() {
        draft.show(asked + 1);
    }
}

/// Sets an "Other" text. In a single-choice question, a text replaces the pick.
pub fn set_other_answer(drafts: &mut Drafts, question: &Question, asked: usize, text: String) {
    let single = question
        .questions
        .get(asked)
        .is_some_and(|asked| asked.selection == Selection::Single);
    let draft = question_draft(drafts, question);
    if single
        && !text.trim().is_empty()
        && let Some(picks) = draft.picks.get_mut(asked)
    {
        picks.clear();
    }
    if let Some(other) = draft.other.get_mut(asked) {
        *other = text;
    }
}

/// The question on screen: the draft's, within the card's questions.
pub fn shown_question(question: &Question, draft: &QuestionDraft) -> usize {
    draft.shown.min(question.questions.len().saturating_sub(1))
}

/// Shows the question at `asked`, as a click on its tab does.
pub fn show_question(drafts: &mut Drafts, question: &Question, asked: usize) {
    if asked < question.questions.len() {
        question_draft(drafts, question).show(asked);
    }
}

/// The first question after the one on screen that `stops` holds for, given its index and whether
/// it lacks an answer. After the last question, the search goes on from the first, where an optional
/// question does not count as lacking one.
fn next_where(
    question: &Question,
    draft: &QuestionDraft,
    stops: impl Fn(usize, bool) -> bool,
) -> Option<usize> {
    let shown = shown_question(question, draft);
    let unanswered = |asked: usize| !draft.has_answer(asked);
    let needs_one = |asked: usize| {
        let asked = question.questions.get(asked);
        asked.is_some_and(|asked| asked.requirement == Requirement::Required)
    };
    let after =
        (shown + 1..question.questions.len()).find(|&asked| stops(asked, unanswered(asked)));
    after.or_else(|| (0..shown).find(|&asked| stops(asked, needs_one(asked) && unanswered(asked))))
}

/// The question the phone's "Next" shows: the next one without an answer, else the one after the
/// question on screen.
pub fn next_question(question: &Question, draft: &QuestionDraft) -> Option<usize> {
    let after = shown_question(question, draft) + 1;
    next_where(question, draft, |_, unanswered| unanswered)
        .or_else(|| (after < question.questions.len()).then_some(after))
}

/// What Enter does on a question card.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QuestionEnter {
    Send,
    /// Shows the question at this index.
    Show(usize),
}

/// Enter goes to the next question that lacks an answer or was not on screen yet, and sends once
/// there is none: a proposed answer does not go unread. It never sends a card without any answer:
/// only its button does.
pub fn question_enter(question: &Question, draft: &QuestionDraft) -> Option<QuestionEnter> {
    let stops = |asked: usize, unanswered: bool| unanswered || !draft.was_shown(asked);
    if let Some(next) = next_where(question, draft, stops) {
        return Some(QuestionEnter::Show(next));
    }
    let answers = question_answers(question, draft)?;
    let given = answers.iter().any(|answer| !answer.is_empty());
    given.then_some(QuestionEnter::Send)
}

/// One answer per question, or `None` while a question that needs one has neither a pick nor an
/// "Other" text. A single-choice question with a pick sends the pick alone.
pub fn question_answers(question: &Question, draft: &QuestionDraft) -> Option<Vec<QuestionAnswer>> {
    let mut answers = Vec::with_capacity(question.questions.len());
    for (index, asked) in question.questions.iter().enumerate() {
        let picks = draft.picks.get(index);
        let selected: Vec<String> = asked
            .options
            .iter()
            .enumerate()
            .filter(|(option, _)| picks.is_some_and(|picks| picks.contains(option)))
            .map(|(_, option)| option.label.clone())
            .collect();
        let replaced = asked.selection == Selection::Single && !selected.is_empty();
        let other = draft
            .other
            .get(index)
            .map(|text| text.trim())
            .filter(|text| !text.is_empty() && !replaced)
            .map(str::to_owned);
        let answer = QuestionAnswer { selected, other };
        if asked.requirement == Requirement::Required && answer.is_empty() {
            return None;
        }
        answers.push(answer);
    }
    Some(answers)
}

/// The agent's question `item`, while it waits for its answer.
pub fn waiting_question(entry: &AgentEntry, item: ItemId) -> Option<&Question> {
    match &entry.transcript.get(item)?.body {
        ItemBody::Question(question) if question.answer == AnswerState::Waiting => Some(question),
        _ => None,
    }
}

pub fn submit_question(
    state: &AppState,
    drafts: &Drafts,
    agent: AgentId,
    item: ItemId,
) -> Vec<Outgoing> {
    let Some(question) = state
        .agents
        .get(&agent)
        .and_then(|entry| waiting_question(entry, item))
    else {
        return Vec::new();
    };
    let Some(answers) = question_answers(question, &drafts.question(question)) else {
        return Vec::new();
    };
    answer(
        agent,
        question.pending.clone(),
        Answer::Question { answers },
    )
}

/// Refuses the agent's question whole, when its program takes a refusal.
pub fn decline_question(state: &AppState, agent: AgentId, item: ItemId) -> Vec<Outgoing> {
    let question = state
        .agents
        .get(&agent)
        .and_then(|entry| waiting_question(entry, item))
        .filter(|question| question.decline == Decline::Offered);
    question.map_or_else(Vec::new, |question| {
        answer(agent, question.pending.clone(), Answer::Decline)
    })
}

/// Enter on a question card. `None` when it does nothing.
pub fn enter_on_question(
    state: &AppState,
    drafts: &mut Drafts,
    agent: AgentId,
    item: ItemId,
) -> Option<Vec<Outgoing>> {
    let question = state
        .agents
        .get(&agent)
        .and_then(|entry| waiting_question(entry, item))?;
    let enter = question_enter(question, &drafts.question(question))?;
    match enter {
        QuestionEnter::Send => Some(submit_question(state, drafts, agent, item)),
        QuestionEnter::Show(next) => {
            show_question(drafts, question, next);
            Some(Vec::new())
        }
    }
}

/// Left and Right: shows the question before or after the one on screen.
pub fn step_question(
    state: &AppState,
    drafts: &mut Drafts,
    agent: AgentId,
    item: ItemId,
    step: Step,
) {
    let Some(question) = state
        .agents
        .get(&agent)
        .and_then(|entry| waiting_question(entry, item))
    else {
        return;
    };
    let shown = shown_question(question, &drafts.question(question));
    let next = match step {
        Step::Next => shown.checked_add(1),
        Step::Previous => shown.checked_sub(1),
    };
    if let Some(next) = next {
        show_question(drafts, question, next);
    }
}

/// The 1 to 9 keys: picks an option of the question on screen.
pub fn pick_by_number(
    state: &AppState,
    drafts: &mut Drafts,
    agent: AgentId,
    item: ItemId,
    number: usize,
) {
    let Some(question) = state
        .agents
        .get(&agent)
        .and_then(|entry| waiting_question(entry, item))
    else {
        return;
    };
    let asked = shown_question(question, &drafts.question(question));
    if let Some(option) = number.checked_sub(1) {
        let exists = question
            .questions
            .get(asked)
            .is_some_and(|asked| option < asked.options.len());
        if exists {
            pick_option(drafts, question, asked, option);
        }
    }
}

pub fn cancel_queued(state: &mut AppState, agent: AgentId, prompt: PromptId) -> Vec<Outgoing> {
    let request = Request::AgentCancelQueued(QueuedPromptParams { agent, prompt });
    queued_request(state, agent, prompt, request)
}

/// Sends a queued prompt now, for the agent to read at its next step.
pub fn send_queued(state: &mut AppState, agent: AgentId, prompt: PromptId) -> Vec<Outgoing> {
    let request = Request::AgentSendQueued(QueuedPromptParams { agent, prompt });
    queued_request(state, agent, prompt, request)
}

/// `request` about the queued `prompt`, unless one is on its way.
fn queued_request(
    state: &mut AppState,
    agent: AgentId,
    prompt: PromptId,
    request: Request,
) -> Vec<Outgoing> {
    let pending = send_later::Pending::Queued { agent, prompt };
    if !state.ui.pending.insert(pending) {
        return Vec::new();
    }
    vec![Outgoing {
        request,
        purpose: Purpose::Pending { pending },
        to: MachineId::of(agent),
    }]
}

/// Opens the file view on `path`, at `line` when a link names one, in its tab, in the mode
/// `opening_mode` picks. The text is read again, since it may have changed, and the text of the
/// file shown before is dropped: files can be large. The place shown before goes into the
/// history that Back goes through.
pub fn open_file(state: &mut AppState, agent: AgentId, path: PathBuf, line: Option<u32>) {
    open_place(state, agent, path, line, Arrival::Opened);
}

/// Goes back to the place the file view showed before, or forward again after a Back, in the
/// mode it had, with the commit it showed. A file whose tab was closed opens again. The terminal
/// is no place: Back over it shows the file under it.
pub fn travel_files(state: &mut AppState, agent: AgentId, travel: Travel) {
    let dock = state.ui.active_files_dock(agent);
    let covered = match dock {
        Dock::Side => terminals::side_terminal(state, agent).is_some(),
        Dock::Bottom => !terminals::bottom_shows_file(state, agent),
        Dock::Window(id) => state.ui.window_terminal.contains_key(&id),
    };
    if travel == Travel::Back && covered {
        uncover_file(state, agent, dock);
        return;
    }
    let elsewhere: Vec<PathBuf> = state
        .ui
        .docks_of(agent)
        .into_iter()
        .filter(|&other| other != dock)
        .flat_map(|other| docks::file_tabs_in(state, agent, other))
        .collect();
    let Some(view) = state.ui.file_view_in_mut(agent, dock) else {
        return;
    };
    let here = view.to_place();
    let (from, to) = match travel {
        Travel::Back => (&mut view.back, &mut view.forward),
        Travel::Forward => (&mut view.forward, &mut view.back),
    };
    // A file whose tab is in another dock is no step of this one.
    from.retain(|place| !elsewhere.contains(&place.path));
    let Some(place) = from.pop() else {
        return;
    };
    to.push(here);
    // The same place at another commit or mode shows at once: its text is the one shown.
    if place.path == view.path && place.line == view.line {
        if let Some(mode) = place.mode {
            view.mode = mode;
            view.mode_settled = true;
        }
        view.take_place_commit(place.commit);
        uncover_file(state, agent, dock);
        state.ui.popover = None;
        state.ui.badge = None;
        return;
    }
    open_place(
        state,
        agent,
        place.path,
        place.line,
        Arrival::Travelled(place.mode),
    );
    if let Some(view) = state.ui.file_view_mut(agent) {
        view.take_place_commit(place.commit);
    }
}

/// Shows the file of `dock` over the terminal there.
fn uncover_file(state: &mut AppState, agent: AgentId, dock: Dock) {
    state.ui.pages.hide_in(dock);
    match dock {
        Dock::Side => {
            state.ui.side_terminal.remove(&agent);
        }
        Dock::Bottom => {
            state.ui.bottom_picks_file.insert(agent);
        }
        Dock::Window(id) => {
            state.ui.window_terminal.remove(&id);
        }
    }
}

/// Back or Forward in the selected agent's file view.
pub fn travel_selected(state: &mut AppState, travel: Travel) {
    if let Some(agent) = state.ui.selected {
        travel_files(state, agent, travel);
    }
}

/// How a place comes to show in the file view.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Arrival {
    /// A file opened: the place shown before becomes a step of the history.
    Opened,
    /// Back or Forward, which set the history themselves, with the place's settled mode.
    Travelled(Option<ViewMode>),
}

/// As [`open_file`], for a place that comes as `arrival` says. A file opens in the dock that holds
/// its tab, else in the side dock. Back and Forward stay in the dock they act on.
fn open_place(
    state: &mut AppState,
    agent: AgentId,
    path: PathBuf,
    line: Option<u32>,
    arrival: Arrival,
) {
    let Some(entry) = state.agents.get(&agent) else {
        return;
    };
    let path = file_edits::relative_path(&entry.summary.folder, &path);
    let dock = match arrival {
        Arrival::Opened => docks::dock_of_file(state, agent, &path),
        Arrival::Travelled(_) => state.ui.active_files_dock(agent),
    };
    open_place_in(state, agent, path, line, arrival, dock);
}

/// Opens `path` in `dock`'s file view, and creates the view when the dock has none.
fn open_place_in(
    state: &mut AppState,
    agent: AgentId,
    path: PathBuf,
    line: Option<u32>,
    arrival: Arrival,
    dock: Dock,
) {
    let others = state.ui.shown_elsewhere(agent, dock);
    let Some(entry) = state.agents.get_mut(&agent) else {
        return;
    };
    // The side dock may list the changed files. The other docks list only the files opened there.
    let changed_paths = match dock {
        Dock::Side if state.ui.shown.changed_tabs => entry.changed_paths(),
        Dock::Side | Dock::Bottom | Dock::Window(_) => Vec::new(),
    };
    // The changed files cover the whole session, and the loaded messages an edit that just
    // finished.
    let changed = entry.has_changed(&path)
        || !file_edits::edits_for(&entry.transcript, &entry.summary.folder, &path).is_empty();
    let shown_mode = state.ui.file_view_in(agent, dock).map(|view| view.mode);
    let mode = match arrival {
        Arrival::Travelled(Some(mode)) => mode,
        Arrival::Travelled(None) | Arrival::Opened => {
            opening_mode(&path, line, changed, shown_mode)
        }
    };
    // Keep the text of the files the other docks show. Drop the text this dock showed.
    entry.files.retain(|kept, _| others.contains(kept));
    entry.file_freshness.retain(|kept, _| others.contains(kept));
    entry.files.insert(path.clone(), Loadable::NotRequested);
    let shown = state.ui.file_views.contains_key(&(agent, dock));
    let view = state.ui.file_views.entry((agent, dock)).or_insert_with(|| {
        let mut view = FileView::new(path.clone(), line, mode);
        if dock == Dock::Side {
            view.closed = state.ui.closed_files.remove(&agent).unwrap_or_default();
        }
        view
    });
    if shown && arrival == Arrival::Opened && (view.path != path || view.line != line) {
        view.remember_place();
    }
    view.closed.remove(&path);
    if !changed_paths.contains(&path) && !view.opened.contains(&path) {
        view.opened.push(path.clone());
    }
    view.path = path;
    view.line = line;
    view.mode = mode;
    view.mode_settled = matches!(arrival, Arrival::Travelled(Some(_)));
    state.ui.pressed_dock.insert(agent, dock);
    uncover_file(state, agent, dock);
    if let Dock::Window(id) = dock {
        show_in_window(state, agent, id);
    }
    state.ui.popover = None;
    state.ui.badge = None;
}

/// Shows `place` in `dock`, in its own mode when that was settled.
pub(super) fn show_place_in(state: &mut AppState, agent: AgentId, place: FilePlace, dock: Dock) {
    open_place_in(state, agent, place.path, place.line, Arrival::Opened, dock);
    if let Some(view) = state.ui.file_view_in_mut(agent, dock) {
        if let Some(mode) = place.mode {
            view.mode = mode;
            view.mode_settled = true;
        }
        view.take_place_commit(place.commit);
    }
}

/// A file's tab, or its row in the list of open files. The file under the terminal's tab shows
/// as it was: opening it again would read it again and reset its mode, its line and its scroll.
pub fn show_file(state: &mut AppState, agent: AgentId, path: PathBuf) {
    let dock = docks::dock_of_file(state, agent, &path);
    if state
        .ui
        .file_view_in(agent, dock)
        .is_some_and(|view| view.path == path)
    {
        state.ui.pressed_dock.insert(agent, dock);
        uncover_file(state, agent, dock);
        if let Dock::Window(id) = dock {
            show_in_window(state, agent, id);
        }
        state.ui.popover = None;
    } else {
        open_file(state, agent, path, None);
    }
}

/// The mode a file opens in, given the mode of the file shown before it, if any:
/// - with a `line` to mark, the whole file;
/// - a markdown file, rendered, unless the agent changed it: then rendered only when the file
///   shown before was;
/// - a file the agent changed, its diff;
/// - any other file, the whole file.
fn opening_mode(
    path: &Path,
    line: Option<u32>,
    changed: bool,
    shown_mode: Option<ViewMode>,
) -> ViewMode {
    if line.is_some() {
        ViewMode::WholeFile
    } else if is_markdown(path) && (!changed || shown_mode == Some(ViewMode::Preview)) {
        ViewMode::Preview
    } else if changed {
        ViewMode::Diff
    } else {
        ViewMode::WholeFile
    }
}

/// Opens `choice`, one of the files that end with `name`, in the tab of `name`.
pub fn pick_file(
    state: &mut AppState,
    agent: AgentId,
    name: &Path,
    choice: PathBuf,
    line: Option<u32>,
) {
    if let Some(view) = state.ui.file_view_mut(agent) {
        view.opened.retain(|opened| opened != name);
    }
    open_file(state, agent, choice, line);
    let changed = state
        .agents
        .get(&agent)
        .is_some_and(|entry| entry.has_changed(name));
    let Some(view) = state.ui.file_view_mut(agent) else {
        return;
    };
    // The list of choices is no place to go back to.
    if view.back.last().is_some_and(|place| place.path == name) {
        view.back.pop();
    }
    // The choices of a changed file are where the agent may have moved it.
    if changed {
        view.moved = Some(MovedFile {
            from: name.to_owned(),
            to: view.path.clone(),
        });
    }
}

/// Opens `choice`, one of the files git ignores that end with `name`. The bar says it is ignored.
pub fn pick_ignored_file(
    state: &mut AppState,
    agent: AgentId,
    name: &Path,
    choice: PathBuf,
    line: Option<u32>,
) {
    pick_file(state, agent, name, choice, line);
    let shown = state.ui.file_view(agent).map(|view| view.path.clone());
    if let (Some(shown), Some(entry)) = (shown, state.agents.get_mut(&agent)) {
        entry.ignored_files.insert(shown);
    }
}

/// Searches the files git ignores for `path`, a name that no file was found for, as far as
/// `level` goes.
pub fn search_ignored(
    state: &mut AppState,
    agent: AgentId,
    path: &Path,
    level: IgnoredSearch,
) -> Vec<Outgoing> {
    let Some(Loadable::Loaded(FileRead::NotFound(not_found))) = state
        .agents
        .get_mut(&agent)
        .and_then(|entry| entry.files.get_mut(path))
    else {
        return Vec::new();
    };
    if not_found.search.is_some() {
        return Vec::new();
    }
    let Some(since) = Timestamp::from_system_time(SystemTime::now()) else {
        return Vec::new();
    };
    not_found.searches = not_found.searches.wrapping_add(1);
    let run = IgnoredSearchRun {
        level,
        since,
        number: not_found.searches,
    };
    not_found.search = Some(run);
    vec![Outgoing {
        request: Request::AgentReadFile(ReadFileParams {
            agent,
            path: path.to_owned(),
            ignored: level,
            origin: PathOrigin::Text,
        }),
        purpose: Purpose::ReadFile {
            agent,
            path: path.to_owned(),
            search: Some(run),
        },
        to: MachineId::of(agent),
    }]
}

/// Stops waiting for the search of the files git ignores for `path`. The daemon ends it at its
/// time limit, and its answer is dropped. A lookup the agent's changes asked for runs now.
pub fn stop_search(state: &mut AppState, agent: AgentId, path: &Path) {
    let Some(held) = state
        .agents
        .get_mut(&agent)
        .and_then(|entry| entry.files.get_mut(path))
    else {
        return;
    };
    match held {
        Loadable::Loaded(FileRead::NotFound(not_found)) if not_found.look_again => {
            *held = Loadable::NotRequested;
        }
        Loadable::Loaded(FileRead::NotFound(not_found)) => not_found.search = None,
        _ => {}
    }
}

/// Whether the view waits for the answer of the search `run` of `path`.
pub fn waits_for_search(
    state: &AppState,
    agent: AgentId,
    path: &Path,
    run: IgnoredSearchRun,
) -> bool {
    matches!(
        held_file(state, agent, path),
        Some(Loadable::Loaded(FileRead::NotFound(not_found))) if not_found.search == Some(run)
    )
}

/// Whether the agent changed files while the search for `path` ran.
pub fn looks_again(state: &AppState, agent: AgentId, path: &Path) -> bool {
    matches!(
        held_file(state, agent, path),
        Some(Loadable::Loaded(FileRead::NotFound(not_found))) if not_found.look_again
    )
}

fn held_file<'state>(
    state: &'state AppState,
    agent: AgentId,
    path: &Path,
) -> Option<&'state Loadable<FileRead>> {
    state.agents.get(&agent)?.files.get(path)
}

/// The search of the files git ignores for `path` failed: the view shows what it found before,
/// and a note says why.
pub fn search_failed(state: &mut AppState, agent: AgentId, path: &Path, message: &str) {
    stop_search(state, agent, path);
    state.ui.report(format!(
        "The search of the git-ignored files failed: {message}"
    ));
}

/// Puts a question in the agent's message: where is the file named `path`, which the file view did
/// not find.
pub fn ask_where_file_is(state: &AppState, drafts: &mut Drafts, agent: AgentId, path: &Path) {
    let Some(entry) = state.agents.get(&agent) else {
        return;
    };
    let name = file_edits::shown_path(&entry.summary.folder, path);
    let draft = drafts.draft_mut(agent);
    if !draft.text.is_empty() && !draft.text.ends_with(char::is_whitespace) {
        draft.text.push(' ');
    }
    draft
        .text
        .push_str(&format!("Where is {name}? Give me its full path."));
    drafts.draft_written(agent);
}

/// Closes a tab, which `reopen_files` can bring back.
pub fn close_tab(state: &mut AppState, agent: AgentId, path: &Path) {
    reopen_files::keeping(state, agent, |state| drop_tab(state, agent, path));
}

/// Takes a tab out of its dock. When it is the shown one, the tab after it shows, or the one
/// before it for the last tab; without the only tab, the file view closes.
pub(super) fn drop_tab(state: &mut AppState, agent: AgentId, path: &Path) {
    let Some(entry) = state.agents.get(&agent) else {
        return;
    };
    let changed = entry.changed_paths();
    let dock = docks::dock_of_file(state, agent, path);
    let tabs = docks::file_tabs_in(state, agent, dock);
    let Some(index) = tabs.iter().position(|tab| tab == path) else {
        return;
    };
    docks::forget_tab(state, agent, &TabKey::File(path.to_owned()));
    // A changed file stays closed in the side dock, which holds the changed files, wherever its
    // tab was.
    if changed.iter().any(|changed| changed == path) {
        match state.ui.file_view_in_mut(agent, Dock::Side) {
            Some(side) => side.closed.insert(path.to_owned()),
            None => state
                .ui
                .closed_files
                .entry(agent)
                .or_default()
                .insert(path.to_owned()),
        };
    }
    let Some(view) = state.ui.file_view_in_mut(agent, dock) else {
        return;
    };
    view.opened.retain(|opened| opened != path);
    if view.path != path {
        return;
    }
    let after = tabs.get(index + 1);
    let before = index.checked_sub(1).and_then(|before| tabs.get(before));
    let side_terminal = state.ui.side_terminal.get(&agent).copied();
    let picks_file = state.ui.bottom_picks_file.contains(&agent);
    let next = after.or(before).cloned();
    keeping_window_shown(state, dock, |state| match next {
        Some(next) => open_place_in(state, agent, next, None, Arrival::Opened, dock),
        None => close_file_view(state, agent, dock),
    });
    // A file closed behind a terminal's tab leaves the terminal shown.
    if let Some(terminal) = side_terminal {
        state.ui.side_terminal.insert(agent, terminal);
    }
    if !picks_file {
        state.ui.bottom_picks_file.remove(&agent);
    }
}

/// Moves the tab of `path` to `to`, before the tab `before` or at the end, and shows it there. When
/// `to` is the other dock, the file leaves its old dock. A changed file then stays closed in the
/// side dock while its tab is in the bottom dock.
pub fn move_file(
    state: &mut AppState,
    agent: AgentId,
    path: &Path,
    to: Dock,
    before: Option<&TabKey>,
) {
    let tab = TabKey::File(path.to_owned());
    let from = docks::dock_of_file(state, agent, path);
    if from != to {
        let pinned = docks::is_pinned(state, agent, &tab);
        // A file shown when it moves keeps its place, its mode and its text.
        let shown = state
            .ui
            .file_view_in(agent, from)
            .filter(|view| view.path == path)
            .map(|view| (view.line, view.mode, view.mode_settled));
        let text = state.agents.get(&agent).and_then(|entry| {
            let text = entry.files.get(path).cloned()?;
            Some((text, entry.file_freshness.get(path).cloned()))
        });
        drop_tab(state, agent, path);
        if let Some(view) = state.ui.file_view_in_mut(agent, from) {
            view.back.retain(|place| place.path != path);
            view.forward.retain(|place| place.path != path);
        }
        let line = shown.and_then(|(line, _, _)| line);
        open_place_in(state, agent, path.to_owned(), line, Arrival::Opened, to);
        if let Some((_, mode, settled)) = shown
            && let Some(view) = state.ui.file_view_in_mut(agent, to)
        {
            view.mode = mode;
            view.mode_settled = settled;
        }
        if let Some((Loadable::Loaded(read), freshness)) = text
            && let Some(entry) = state.agents.get_mut(&agent)
        {
            entry.files.insert(path.to_owned(), Loadable::Loaded(read));
            if let Some(freshness) = freshness {
                entry.file_freshness.insert(path.to_owned(), freshness);
            }
        }
        if pinned {
            docks::toggle_pin(state, agent, &tab);
        }
    }
    docks::move_tab(state, agent, &tab, to, before);
}

/// The pop-out window `id` shows `agent`'s tab, and comes to the front. A file that comes back on
/// screen there reads again.
fn show_in_window(state: &mut AppState, agent: AgentId, id: PopoutId) {
    state.ui.pages.hide_in(Dock::Window(id));
    if let Some(popout) = state.ui.popouts.get_mut(&id)
        && popout.shown != Some(agent)
    {
        popout.shown = Some(agent);
        file_reread::shown_again(state, agent, Dock::Window(id));
    }
    state.ui.raise_window(id);
}

/// Runs `change` on tabs of `dock`. When `dock` is a pop-out window, it goes on showing the agent
/// it showed, while that agent keeps tabs there: closing another agent's tab does not switch it.
pub fn keeping_window_shown(state: &mut AppState, dock: Dock, change: impl FnOnce(&mut AppState)) {
    let Dock::Window(id) = dock else {
        change(state);
        return;
    };
    let shown = state.ui.popouts.get(&id).and_then(|popout| popout.shown);
    change(state);
    if let Some(shown) = shown
        && let Some(popout) = state.ui.popouts.get_mut(&id)
        && popout.agents.contains(&shown)
    {
        popout.shown = Some(shown);
    }
}

/// Moves the file tab `path` into a window of its own, and returns the window.
pub fn pop_out_file(state: &mut AppState, agent: AgentId, path: &Path) -> Option<PopoutId> {
    move_file_to_window(state, agent, path, None)
}

/// Moves the file tab `path` into the pop-out window `window`, or into a new one with `None`, and
/// returns the window. The tab keeps the main window's dock it goes back to. The main window's
/// file actions stay on the dock the user pressed in.
pub fn move_file_to_window(
    state: &mut AppState,
    agent: AgentId,
    path: &Path,
    window: Option<PopoutId>,
) -> Option<PopoutId> {
    let from = docks::dock_of_file(state, agent, path);
    let tab = TabKey::File(path.to_owned());
    if !docks::file_tabs_in(state, agent, from)
        .iter()
        .any(|shown| shown == path)
        || window.is_some_and(|window| from == Dock::Window(window))
        || window.is_some_and(|window| !state.ui.popouts.contains_key(&window))
    {
        return None;
    }
    let back_to = match from {
        Dock::Window(left) => {
            let left = state.ui.popouts.get_mut(&left);
            let back = left
                .as_ref()
                .map_or(Dock::Side, |left| left.back_of(agent, &tab));
            if let Some(left) = left {
                left.back_to.remove(&(agent, tab.clone()));
            }
            back
        }
        Dock::Side | Dock::Bottom => from,
    };
    let id = window.unwrap_or_else(|| {
        state.ui.popout_serial = state.ui.popout_serial.wrapping_add(1);
        PopoutId::new(state.ui.popout_serial)
    });
    let popout = state.ui.popouts.entry(id).or_insert_with(|| Popout {
        agents: Vec::new(),
        shown: Some(agent),
        back_to: BTreeMap::new(),
        opens_at: None,
    });
    if !popout.agents.contains(&agent) {
        popout.agents.push(agent);
    }
    popout.back_to.insert((agent, tab), back_to);
    popout.shown = Some(agent);
    let pressed = state.ui.pressed_dock.get(&agent).copied();
    move_file(state, agent, path, Dock::Window(id), None);
    match pressed {
        Some(dock) => state.ui.pressed_dock.insert(agent, dock),
        None => state.ui.pressed_dock.remove(&agent),
    };
    Some(id)
}

/// Where a dragged file tab lands.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TabDrop {
    /// In `dock`, before the tab `before`, or last. In a pop-out window that has no group for the
    /// agent yet, its group goes before the group of `group_before`, or last.
    Dock {
        dock: Dock,
        before: Option<TabKey>,
        group_before: Option<AgentId>,
    },
    /// Back in the main window's dock it came from, as "Move to the main window" puts it, and the
    /// main window shows its agent.
    Home,
    /// In a new window at `spot`, or where the system puts it: the tab was dropped outside every
    /// window.
    NewWindow(Option<WindowSpot>),
}

/// Puts the dragged file tab `path` where `drop` says, in any window.
pub fn drop_file(state: &mut AppState, agent: AgentId, path: &Path, drop: TabDrop) {
    let tab = TabKey::File(path.to_owned());
    let from = docks::dock_of_file(state, agent, path);
    match drop {
        TabDrop::Dock {
            dock: Dock::Window(id),
            before,
            group_before,
        } => {
            let Some(joined) = state
                .ui
                .popouts
                .get(&id)
                .map(|popout| popout.agents.contains(&agent))
            else {
                return;
            };
            if from != Dock::Window(id)
                && move_file_to_window(state, agent, path, Some(id)).is_none()
            {
                return;
            }
            docks::move_tab(state, agent, &tab, Dock::Window(id), before.as_ref());
            if !joined && let Some(popout) = state.ui.popouts.get_mut(&id) {
                popout.agents.retain(|kept| *kept != agent);
                let at = group_before
                    .and_then(|next| popout.agents.iter().position(|kept| *kept == next))
                    .unwrap_or(popout.agents.len());
                popout.agents.insert(at, agent);
            }
        }
        TabDrop::Dock { dock, before, .. } if state.ui.selected == Some(agent) => {
            if let Dock::Window(left) = from
                && let Some(popout) = state.ui.popouts.get_mut(&left)
            {
                popout.back_to.remove(&(agent, tab));
            }
            move_file(state, agent, path, dock, before.as_ref());
        }
        // The main window's docks are the shown agent's: another agent's tab goes back to its
        // own, and the main window shows that agent.
        TabDrop::Home | TabDrop::Dock { .. } => {
            move_file_to_main(state, agent, path);
            if state.ui.selected != Some(agent) {
                select_agent(state, agent);
            }
        }
        TabDrop::NewWindow(spot) => {
            if let Some(id) = move_file_to_window(state, agent, path, None)
                && let Some(popout) = state.ui.popouts.get_mut(&id)
            {
                popout.opens_at = spot;
            }
        }
    }
}

/// Moves the file tab `path` from its pop-out window back to the main window's dock it came from.
/// A window left without tabs closes, as `close_file_view` does.
pub fn move_file_to_main(state: &mut AppState, agent: AgentId, path: &Path) {
    let Dock::Window(id) = docks::dock_of_file(state, agent, path) else {
        return;
    };
    let tab = TabKey::File(path.to_owned());
    let Some(popout) = state.ui.popouts.get_mut(&id) else {
        return;
    };
    let back_to = popout.back_of(agent, &tab);
    popout.back_to.remove(&(agent, tab));
    move_file(state, agent, path, back_to, None);
}

/// Closes the pop-out window `id`: each tab goes back to the main window's dock it came from, in
/// its order, and each dock shows the file the window showed of its agent. Its app pages close, and
/// so does the menu it draws.
pub fn close_popout(state: &mut AppState, id: PopoutId) {
    let Some(popout) = state.ui.popouts.get(&id).cloned() else {
        return;
    };
    if state.ui.popover_window() == Some(id) {
        state.ui.popover = None;
    }
    pages::leave_closing_window(state, id);
    let dock = Dock::Window(id);
    for agent in popout.agents.iter().copied() {
        let shown = state
            .ui
            .file_view_in(agent, dock)
            .map(|view| view.path.clone());
        let tabs = docks::tabs(state, agent, dock);
        let mut shown_next = None;
        for (index, tab) in tabs.iter().enumerate() {
            let back_to = popout.back_of(agent, tab);
            match tab {
                TabKey::File(path) if Some(path) == shown.as_ref() => {
                    shown_next = Some((back_to, tabs.get(index + 1).cloned()));
                }
                TabKey::File(path) => move_file(state, agent, path, back_to, None),
                TabKey::Terminal(_) => docks::move_tab(state, agent, tab, back_to, None),
            }
        }
        // The shown file moves last, so that its dock shows it, and goes back to its place.
        if let (Some(path), Some((back_to, next))) = (shown, shown_next) {
            move_file(state, agent, &path, back_to, next.as_ref());
        }
    }
    forget_popout(state, id);
}

/// The agent's tabs left the pop-out window `id`: the window forgets the agent, and closes once it
/// holds no tab.
pub(super) fn leave_window(state: &mut AppState, agent: AgentId, id: PopoutId) {
    let Some(popout) = state.ui.popouts.get_mut(&id) else {
        return;
    };
    popout.agents.retain(|kept| *kept != agent);
    popout.back_to.retain(|(owner, _), _| *owner != agent);
    let next = popout
        .agents
        .first()
        .copied()
        .filter(|_| popout.shown == Some(agent));
    if popout.shown == Some(agent) {
        popout.shown = next;
    }
    let empty = popout.agents.is_empty() && state.ui.pages.in_window(id).is_empty();
    state.ui.file_views.remove(&(agent, Dock::Window(id)));
    docks::forget_window(state, agent, id);
    if let Some(next) = next {
        file_reread::shown_again(state, next, Dock::Window(id));
    }
    if empty {
        forget_popout(state, id);
    }
}

/// Drops the pop-out window `id`, whose tabs left.
pub(super) fn forget_popout(state: &mut AppState, id: PopoutId) {
    let Some(popout) = state.ui.popouts.remove(&id) else {
        return;
    };
    let dock = Dock::Window(id);
    for agent in popout.agents {
        state.ui.file_views.remove(&(agent, dock));
        docks::forget_window(state, agent, id);
    }
    state.ui.pages.hide_in(dock);
    state.ui.window_terminal.remove(&id);
    state.ui.pressed_dock.retain(|_, pressed| *pressed != dock);
}

/// Forgets `agent` in every pop-out window, as when it closes: a window left without tabs closes.
pub fn forget_in_windows(state: &mut AppState, agent: AgentId) {
    let windows: Vec<PopoutId> = state
        .ui
        .popouts
        .iter()
        .filter(|(_, popout)| popout.agents.contains(&agent))
        .map(|(&id, _)| id)
        .collect();
    for id in windows {
        leave_window(state, agent, id);
    }
}

/// Shows the text the daemon read for `requested` at `found`. When the daemon looked a name up and
/// found the file elsewhere, the view moves to it. A file the view no longer shows is not kept.
/// A file found among the files git ignores is marked so.
pub fn show_read_file(
    state: &mut AppState,
    agent: AgentId,
    requested: &Path,
    found: &Path,
    read: FileRead,
    now: Option<Timestamp>,
    among: FoundAmong,
) {
    let Some(entry) = state.agents.get_mut(&agent) else {
        return;
    };
    let Some(old) = entry.files.remove(requested) else {
        return;
    };
    let mut freshness = entry.file_freshness.remove(requested).unwrap_or_default();
    file_reread::arrived(&mut freshness, old.loaded(), &read, now);
    let folder = &entry.summary.folder;
    let found = file_edits::relative_path(folder, found);
    if among == FoundAmong::IgnoredFiles {
        entry.ignored_files.insert(found.clone());
    }
    // The daemon looks a changed file up only where the agent may have moved it. A name looked up
    // before the details said the agent changed it may be found anywhere.
    let looked_where_moved = freshness.origin == PathOrigin::Changed;
    entry.file_freshness.insert(found.clone(), freshness);
    let moved = (found != requested && looked_where_moved).then(|| MovedFile {
        from: requested.to_owned(),
        to: found.clone(),
    });
    let view = state
        .ui
        .file_views
        .iter_mut()
        .find(|((owner, _), view)| *owner == agent && view.path == requested)
        .map(|(_, view)| view);
    if let Some(view) = view {
        if moved.is_some() {
            view.moved = moved;
        }
        // A read again keeps the mode the user may have chosen since the first, and so does a
        // place whose mode settled.
        let first = old.loaded().is_none();
        let changed = matches!(&read, FileRead::Text { edits, .. } if !edits.is_empty());
        if first && view.line.is_none() && changed && !view.mode_settled {
            view.mode = opening_mode(&found, None, changed, Some(view.mode));
        }
        // The found file takes the tab of the name asked for.
        for opened in &mut view.opened {
            if opened == requested {
                opened.clone_from(&found);
            }
        }
        let mut seen: BTreeSet<PathBuf> = BTreeSet::new();
        view.opened.retain(|opened| seen.insert(opened.clone()));
        view.path = found.clone();
        view.mode_settled = true;
        // A link by name opened again added the place it now shows. Drop that step, or Back
        // would stay on the same place.
        if view.repeats_last_step() {
            view.back.pop();
        }
    }
    entry.files.insert(found, Loadable::Loaded(read));
}

/// Closes the files of `agent`'s `dock`. The changed ones stay closed when the side dock's view
/// opens again.
pub fn close_file_view(state: &mut AppState, agent: AgentId, dock: Dock) {
    if let Some(view) = state.ui.file_views.remove(&(agent, dock))
        && dock == Dock::Side
    {
        let mut closed = view.closed;
        if let Some(entry) = state.agents.get(&agent) {
            closed.extend(entry.changed_paths());
        }
        state.ui.closed_files.insert(agent, closed);
    }
    if dock == Dock::Bottom {
        state.ui.bottom_picks_file.remove(&agent);
    }
    docks::forget_files(state, agent, dock);
    state.ui.badge = None;
    state.ui.popover.take_if(|popover| match popover {
        Popover::FileList => true,
        Popover::TabMenu { agent: shown, .. } | Popover::FileHistory { agent: shown, .. } => {
            *shown == agent
        }
        _ => false,
    });
    let others = state.ui.shown_elsewhere(agent, dock);
    if let Some(entry) = state.agents.get_mut(&agent) {
        entry.files.retain(|kept, _| others.contains(kept));
        entry.file_freshness.retain(|kept, _| others.contains(kept));
        if others.is_empty() {
            entry.git.forget_files();
        }
    }
    // An agent whose last tab left a pop-out window leaves the window, which closes once empty.
    if let Dock::Window(id) = dock
        && docks::tabs(state, agent, dock).is_empty()
        && state.ui.pages.agent_tabs(dock, agent).is_empty()
    {
        leave_window(state, agent, id);
    }
}

/// The side dock's "×": closes its files, and hides its terminals.
pub fn close_file_panel(state: &mut AppState, agent: AgentId) {
    reopen_files::closing_dock(state, agent, |state| {
        terminals::hide_dock(state, agent, Dock::Side);
        close_file_view(state, agent, Dock::Side);
    });
}

/// The bottom dock's "×": closes its files, and hides its terminals.
pub fn close_bottom_dock(state: &mut AppState, agent: AgentId) {
    reopen_files::closing_dock(state, agent, |state| {
        terminals::hide_dock(state, agent, Dock::Bottom);
        close_file_view(state, agent, Dock::Bottom);
    });
}

pub fn set_view_mode(state: &mut AppState, agent: AgentId, mode: ViewMode) {
    if let Some(view) = state.ui.file_view_mut(agent) {
        let left_commit = view.shown_commit().is_some();
        view.mode = mode;
        view.mode_settled = true;
        view.commit = None;
        // As the commit bar's Back: the step the commit added would lead here again.
        if left_commit && view.repeats_last_step() {
            view.back.pop();
        }
    }
}

/// Wraps the file view's long lines, or lets them scroll sideways again. The choice is saved, and
/// holds for every agent.
pub fn toggle_wrap(state: &mut AppState) {
    state.prefs.file_view.wrap = !state.prefs.file_view.wrap;
}

/// Keeps the file view's width, as a share of the window's, where the splitter left it. The page
/// sends it: a share outside 0 to 1 is ignored.
pub fn set_file_view_share(state: &mut AppState, share: f64) {
    if !prefs::is_share(share) {
        tracing::warn!("ignored a file view width of {share} of the window");
        return;
    }
    // Four decimals place the splitter within a fraction of a pixel and keep the file readable.
    let rounded = (share * SHARE_PRECISION).round() / SHARE_PRECISION;
    state.prefs.file_view.width_share = Some(rounded);
}

pub fn reset_file_view_share(state: &mut AppState) {
    state.prefs.file_view.width_share = None;
}

/// Keeps the sidebar's width, in pixels, where its splitter left it. The page sends it: a width
/// the style sheet's bounds would not give is ignored.
pub fn set_sidebar_width(state: &mut AppState, width: f64) {
    let rounded = width.round();
    let bounds = f64::from(prefs::MIN_SIDEBAR_WIDTH)..=f64::from(prefs::MAX_SIDEBAR_WIDTH);
    if !bounds.contains(&rounded) {
        tracing::warn!("ignored a sidebar width of {width} pixels");
        return;
    }
    // Within the bounds, the cast keeps the value.
    state.prefs.sidebar.width = Some(rounded as u16);
}

pub fn reset_sidebar_width(state: &mut AppState) {
    state.prefs.sidebar.width = None;
}

/// Moves `block` just above `before`, or below the others with `None`. Every agent's blocks and
/// badges follow the order, which the preferences keep.
pub fn drop_block(state: &mut AppState, block: Block, before: Option<Block>) {
    let mut order = state.prefs.blocks.order();
    order.retain(|other| *other != block);
    let at = before
        .and_then(|before| order.iter().position(|other| *other == before))
        .unwrap_or(order.len());
    order.insert(at, block);
    state.prefs.blocks.set_order(&order);
}

/// Moves `block` past the next block up or down among `shown`, the blocks the agent shows, as
/// Alt+Up and Alt+Down on its head do. A block the agent does not show keeps its place.
pub fn step_block(state: &mut AppState, block: Block, direction: Direction, shown: &[Block]) {
    let Some(at) = shown.iter().position(|other| *other == block) else {
        return;
    };
    let neighbour = match direction {
        Direction::Up => at.checked_sub(1).and_then(|to| shown.get(to)),
        Direction::Down => shown.get(at + 1),
    };
    let Some(&neighbour) = neighbour else {
        return;
    };
    let mut order = state.prefs.blocks.order();
    order.retain(|other| *other != block);
    let Some(next_to) = order.iter().position(|other| *other == neighbour) else {
        return;
    };
    let to = match direction {
        Direction::Up => next_to,
        Direction::Down => next_to + 1,
    };
    order.insert(to, block);
    state.prefs.blocks.set_order(&order);
}

/// Folds or unfolds a floating block, or opens its badge's popover while the blocks show as
/// badges. Opening the MCP servers asks Claude Code for their status. A block the agent's program
/// has no use for does nothing.
pub fn toggle_block(state: &mut AppState, agent: AgentId, block: Block) -> Vec<Outgoing> {
    if !blocks_view::has_block(state, agent, block) {
        return Vec::new();
    }
    let opening = if blocks_view::shows_badges(state, agent) {
        let opening = state.ui.badge != Some(block);
        state.ui.badge = opening.then_some(block);
        opening
    } else {
        state.ui.fold_block(block);
        state.ui.open_blocks.contains(&block)
    };
    if opening && block == Block::Mcp {
        ask_mcp_status(state, agent)
    } else {
        Vec::new()
    }
}

/// Asks Claude Code for the status of the agent's MCP servers, as they come on screen. An agent
/// that exited has none.
pub fn ask_mcp_status(state: &AppState, agent: AgentId) -> Vec<Outgoing> {
    let Some(entry) = state
        .agents
        .get(&agent)
        .filter(|entry| entry.summary.status != AgentStatus::Exited)
    else {
        return Vec::new();
    };
    vec![Outgoing {
        request: Request::AgentMcpStatus(AgentParams { agent }),
        purpose: Purpose::McpStatus {
            agent,
            details_seq: entry.details_seq,
        },
        to: MachineId::of(agent),
    }]
}

/// Opens or closes the usage card. Opening it asks Claude Code for the context usage now. Codex
/// tells it by itself, and refuses the request.
pub fn toggle_usage(state: &mut AppState, agent: AgentId) -> Vec<Outgoing> {
    state.ui.toggle_popover(Popover::Usage);
    let opened = state.ui.popover == Some(Popover::Usage);
    let Some(entry) = state
        .agents
        .get_mut(&agent)
        .filter(|entry| opened && entry.summary.status != AgentStatus::Exited)
        .filter(|entry| entry.summary.harness == HarnessKind::ClaudeCode)
    else {
        return Vec::new();
    };
    entry.context_loading = true;
    vec![Outgoing {
        request: Request::AgentContextUsage(AgentParams { agent }),
        purpose: Purpose::ContextUsage {
            agent,
            details_seq: entry.details_seq,
        },
        to: MachineId::of(agent),
    }]
}

/// The task that stops the running call `item` of `agent`. `None` when the agent's program cannot
/// stop one call.
pub fn call_task(state: &AppState, agent: AgentId, item: ItemId) -> Option<BackgroundTaskId> {
    if harnesses::agent_lacks(state, agent, Capability::StopTask) {
        return None;
    }
    let task = state.agents.get(&agent)?.call_task(item)?;
    Some(task.id.clone())
}

pub fn stop_task(agent: AgentId, task: BackgroundTaskId) -> Vec<Outgoing> {
    vec![Outgoing::action(
        agent,
        Request::AgentStopTask(StopTaskParams { agent, task }),
    )]
}

pub fn mcp_toggle(agent: AgentId, server: String, action: McpToggleAction) -> Vec<Outgoing> {
    vec![Outgoing::action(
        agent,
        Request::AgentMcpToggle(McpToggleParams {
            agent,
            server,
            action,
        }),
    )]
}

pub fn mcp_remove(agent: AgentId, server: String, scope: McpScope) -> Vec<Outgoing> {
    vec![Outgoing::action(
        agent,
        Request::McpRemove(McpRemoveParams {
            agent,
            server,
            scope,
        }),
    )]
}

/// Hides a server from every agent's view, or shows it again. The daemon keeps the setting.
/// The setting is the selected agent's machine's.
pub fn set_mcp_hidden(state: &mut AppState, server: &str, hidden: bool) -> Vec<Outgoing> {
    let Some(machine) = state.selected_machine() else {
        return Vec::new();
    };
    let Some(known) = state.machines.get_mut(machine) else {
        return Vec::new();
    };
    let settings = &mut known.settings;
    if hidden {
        settings.hidden_mcp_servers.insert(server.to_owned());
    } else {
        settings.hidden_mcp_servers.remove(server);
    }
    vec![Outgoing {
        request: Request::SettingsSet(settings.clone()),
        purpose: Purpose::Action,
        to: machine,
    }]
}

pub fn set_model(agent: AgentId, model: String) -> Vec<Outgoing> {
    vec![Outgoing::action(
        agent,
        Request::AgentSetModel(SetModelParams { agent, model }),
    )]
}

pub fn set_effort(agent: AgentId, effort: Effort) -> Vec<Outgoing> {
    vec![Outgoing::action(
        agent,
        Request::AgentSetEffort(SetEffortParams { agent, effort }),
    )]
}

pub fn set_mode(agent: AgentId, mode: PermissionMode) -> Vec<Outgoing> {
    vec![Outgoing::action(
        agent,
        Request::AgentSetMode(SetModeParams { agent, mode }),
    )]
}

pub fn load_older(state: &mut AppState, agent: AgentId) -> Vec<Outgoing> {
    let Some(entry) = state.agents.get_mut(&agent) else {
        return Vec::new();
    };
    if !entry.transcript.history().can_load_older() {
        return Vec::new();
    }
    entry.transcript.set_history(HistoryState::LoadingOlder);
    vec![history_request(agent, entry.transcript.loaded_from())]
}

/// After a failed history request: `needed_requests` asks again.
pub fn retry_history(state: &mut AppState, agent: AgentId) {
    if let Some(entry) = state.agents.get_mut(&agent) {
        entry.transcript.set_history(HistoryState::NotLoaded);
    }
}

/// Opens or closes the agent switcher.
pub fn toggle_switcher(state: &mut AppState, drafts: &mut Drafts) {
    let open = state.ui.dialog == Some(Dialog::Switcher);
    state.ui.popover = None;
    state.ui.dialog = (!open).then_some(Dialog::Switcher);
    drafts.switcher = SwitcherDraft::default();
}

/// Moves `agent` just above `before`, or to the bottom of the list. Grouped by machine, the
/// sidebar shows the new order at once, with the positions the daemon then sends in its events;
/// without a connection nothing moves, and a refused move puts the agents back only where no
/// later move took them. Otherwise the app keeps the order itself.
pub fn move_agent(state: &mut AppState, agent: AgentId, before: Option<AgentId>) -> Vec<Outgoing> {
    if state.prefs.sidebar.group_by != GroupBy::Machine {
        grouping::move_in_app_order(state, agent, before);
        return Vec::new();
    }
    if !state.reaches_agent(agent) {
        let error = RequestError::NotConnected;
        state.ui.report(format!("The agent was not moved: {error}"));
        return Vec::new();
    }
    // Each machine keeps its own order: the list holds the agent's machine alone, and a row of
    // another machine stands for the top or the bottom of it.
    let machine = MachineId::of(agent);
    let list: Vec<Placed> = state
        .agents_in_order()
        .iter()
        .filter(|entry| MachineId::of(entry.id()) == machine)
        .map(|entry| entry.summary.place())
        .collect();
    let before = match before {
        Some(row) if MachineId::of(row) < machine => list.first().map(|first| first.agent),
        Some(row) if MachineId::of(row) > machine => None,
        before => before,
    };
    let moved = cockpit_protocol::move_agent(&list, agent, before);
    let mut shifts = Vec::with_capacity(moved.len());
    for place in moved {
        if let Some(entry) = state.agents.get_mut(&place.agent) {
            shifts.push(Shift {
                agent: place.agent,
                from: entry.summary.position,
                to: place.position,
            });
            entry.summary.position = place.position;
        }
    }
    if shifts.is_empty() {
        return Vec::new();
    }
    vec![Outgoing {
        request: Request::AgentMove(MoveParams { agent, before }),
        purpose: Purpose::Move { shifts },
        to: MachineId::of(agent),
    }]
}

/// Drops a dragged sidebar row just above the row of `before_row`, or at the end of the project
/// group `end`, or below the last row when both are `None`. Hidden agents keep their places: a
/// drop below a last row lands just under it. Grouped by project, a drop in another group moves
/// the agent to that project.
///
/// Split by machine, the row stays among its machine's rows:
/// - a drop on the rows of a machine listed above lands at the top of them;
/// - a drop on the rows of a machine listed below, or at the group's end, lands at the bottom.
pub fn drop_agent(
    state: &mut AppState,
    agent: AgentId,
    before_row: Option<AgentId>,
    end: Option<&ProjectKey>,
) -> Vec<Outgoing> {
    let by_project = state.prefs.sidebar.group_by == GroupBy::Project;
    let target = match (end, before_row) {
        _ if !by_project => None,
        (Some(end), _) => Some(end.clone()),
        (None, Some(row)) => state
            .agents
            .get(&row)
            .map(|entry| projects::project_of(state, entry)),
        (None, None) => None,
    };
    let split = grouping::splits_by_machine(state);
    let machine = MachineId::of(agent);
    // The rows the agent can land among, from top to bottom, the agent left out.
    let among: Vec<AgentId> = state
        .sidebar_agents()
        .iter()
        .filter(|entry| {
            target
                .as_ref()
                .is_none_or(|target| projects::project_of(state, entry) == *target)
        })
        .map(|entry| entry.id())
        .filter(|id| *id != agent && (!split || MachineId::of(*id) == machine))
        .collect();
    let before_row = match (before_row, among.first()) {
        (Some(row), Some(&first)) if split && MachineId::of(row) != machine => {
            (MachineId::of(row) < machine).then_some(first)
        }
        (before_row, _) => before_row,
    };
    let before = match before_row {
        Some(row) => Some(row),
        None => {
            let last = among.last().copied();
            match last {
                Some(last) => below_in_order(state, last, agent),
                None if target.is_some() => None,
                None => return Vec::new(),
            }
        }
    };
    let outgoing = move_agent(state, agent, before);
    if let Some(target) = target {
        let current = state
            .agents
            .get(&agent)
            .map(|entry| projects::project_of(state, entry));
        if current.as_ref() != Some(&target) {
            projects::move_agent(state, agent, &target);
        }
    }
    outgoing
}

/// Folds a machine's rows under its header in the sidebar, or unfolds them.
pub fn toggle_machine(state: &mut AppState, machine: MachineId) {
    let folded = &mut state.ui.folded_machines;
    if !folded.remove(&machine) {
        folded.insert(machine);
    }
}

/// Alt+Up and Alt+Down: the selected agent goes one row up or down among the rows the sidebar
/// shows.
pub fn move_selected(state: &mut AppState, direction: Direction) -> Vec<Outgoing> {
    let Some(agent) = state.ui.selected else {
        return Vec::new();
    };
    let shown: Vec<AgentId> = state
        .sidebar_agents()
        .iter()
        .map(|entry| entry.id())
        .collect();
    let Some(index) = shown.iter().position(|id| *id == agent) else {
        return Vec::new();
    };
    let before = match direction {
        Direction::Up => {
            let Some(above) = index.checked_sub(1).and_then(|above| shown.get(above)) else {
                return Vec::new();
            };
            Some(*above)
        }
        Direction::Down => {
            let Some(below) = shown.get(index + 1) else {
                return Vec::new();
            };
            below_in_order(state, *below, agent)
        }
    };
    move_agent(state, agent, before)
}

/// The agent just below `row` in the whole order, leaving `moving` out: the one `moving` goes
/// above to land just below `row`. `None` when `row` is the last.
fn below_in_order(state: &AppState, row: AgentId, moving: AgentId) -> Option<AgentId> {
    let order: Vec<AgentId> = state
        .sidebar_order()
        .iter()
        .map(|entry| entry.id())
        .filter(|id| *id != moving)
        .collect();
    let index = order.iter().position(|id| *id == row)?;
    order.get(index + 1).copied()
}

/// Shows or hides the agents of `status` in the sidebar. The selection stays.
pub fn toggle_status(state: &mut AppState, status: AgentStatus) {
    let hidden = &mut state.prefs.sidebar.hidden;
    hidden.set(status, !hidden.contains(status));
}

/// Shows only the agents of `status`, hiding the other statuses.
pub fn show_only_status(state: &mut AppState, status: AgentStatus) {
    state.prefs.sidebar.hidden = HiddenStatuses::all_but(status);
}

/// Shows only the agents marked to handle, among the statuses shown, or all of them again.
pub fn toggle_to_handle_only(state: &mut AppState) {
    let sidebar = &mut state.prefs.sidebar;
    sidebar.to_handle_only = !sidebar.to_handle_only;
}

/// Shows every agent in the sidebar again.
pub fn show_all_agents(state: &mut AppState) {
    let sidebar = &mut state.prefs.sidebar;
    sidebar.hidden = HiddenStatuses::default();
    sidebar.to_handle_only = false;
    state
        .ui
        .popover
        .take_if(|popover| *popover == Popover::ShownStatuses);
}

/// Whether a closed agent's conversation can be opened again: its harness keeps past sessions.
pub fn can_reopen(state: &AppState, summary: &AgentSummary) -> bool {
    let machine = MachineId::of(summary.id);
    !harnesses::lacks(state, machine, summary.harness, Capability::PastSessions)
}

/// What closing the agent would lose, as the confirmation says it, or `None` when nothing would
/// be lost and the agent closes at once.
pub fn close_warning(state: &AppState, entry: &AgentEntry, drafts: &Drafts) -> Option<String> {
    let mut losses = Vec::new();
    match profiles::turn_status(&entry.summary) {
        AgentStatus::Working => losses.push("is working"),
        AgentStatus::NeedsYou => losses.push("waits for your answer"),
        AgentStatus::Idle if model_servers::waits(&entry.summary) => {
            losses.push("has a message that waits for its model");
        }
        AgentStatus::Idle | AgentStatus::Exited => {}
    }
    if drafts
        .draft(entry.id())
        .is_some_and(|draft| !draft.is_empty())
    {
        losses.push("holds a message you have not sent");
    }
    if entry.summary.turns > 0 && !can_reopen(state, &entry.summary) {
        losses.push("cannot be opened again once closed");
    }
    if losses.is_empty() {
        return None;
    }
    Some(format!("{} {}.", entry.summary.title, losses.join(" and ")))
}

/// The question before the agent closes: what that would lose, and where its session stays.
pub fn close_question(state: &AppState, agent: AgentId, drafts: &Drafts) -> Option<String> {
    let entry = state.agents.get(&agent)?;
    let question = match close_warning(state, entry, drafts) {
        Some(warning) => format!("{warning} Close it?"),
        None => format!("Close {}?", entry.summary.title),
    };
    Some(if can_reopen(state, &entry.summary) {
        format!("{question} Its session stays in Resume a session.")
    } else {
        question
    })
}

/// Closes the agent, after asking when it works, waits for you, or holds a draft.
pub fn request_close(state: &mut AppState, drafts: &mut Drafts, agent: AgentId) -> Vec<Outgoing> {
    let Some(entry) = state.agents.get(&agent) else {
        return Vec::new();
    };
    if close_warning(state, entry, drafts).is_some() {
        state.ui.popover = None;
        state.ui.dialog = Some(Dialog::CloseAgent(agent));
        return Vec::new();
    }
    close_agent(state, drafts, agent)
}

/// Closes the agent: it leaves the sidebar at once, with its drafts and file view, and the undo
/// note offers it back. The selection goes to the next row, or to the one above for the last.
pub fn close_agent(state: &mut AppState, drafts: &mut Drafts, agent: AgentId) -> Vec<Outgoing> {
    let ids = |entries: Vec<&AgentEntry>| -> Vec<AgentId> {
        entries.iter().map(|entry| entry.id()).collect()
    };
    let order = ids(state.sidebar_order());
    let before = order.iter().skip_while(|id| **id != agent).nth(1).copied();
    let rows = ids(state.sidebar_agents());
    let neighbour = rows.iter().position(|id| *id == agent).and_then(|index| {
        let above = index.checked_sub(1).and_then(|above| rows.get(above));
        rows.get(index + 1).or(above).copied()
    });
    let project = projects::moved_to(state, agent);
    let Some(entry) = forget_agent(state, drafts, agent) else {
        return Vec::new();
    };
    state.ui.closing.insert(agent);
    state.ui.note_closed(&entry.summary, before, project);
    if !can_reopen(state, &entry.summary)
        && let Some(closed) = &mut state.ui.closed
    {
        closed.session = None;
    }
    if state.ui.selected == Some(agent) {
        match neighbour.filter(|_| state.ui.selection == SelectionRule::FirstRow) {
            Some(next) => select_agent(state, next),
            None => {
                state.ui.leave_agent();
                state.ui.selected = None;
                state.fix_selection();
            }
        }
    }
    vec![Outgoing {
        request: Request::AgentClose(AgentParams { agent }),
        purpose: Purpose::Close {
            entry: Box::new(entry),
        },
        to: MachineId::of(agent),
    }]
}

/// Brings the agent of the undo note back from its session, to the place and the project it left.
pub fn undo_close(state: &mut AppState) -> Vec<Outgoing> {
    let Some(closed) = state.ui.closed.take() else {
        return Vec::new();
    };
    let Some(session) = closed.session else {
        return Vec::new();
    };
    let machine = MachineId::of(closed.agent);
    // The daemon answers with the agent that already has the session, which keeps its own place
    // and project.
    let shared = state.agents.values().any(|entry| {
        MachineId::of(entry.id()) == machine
            && app_state::own_session(&entry.summary) == Some(&session)
            && entry.summary.profile == closed.profile
    });
    if !shared {
        state.ui.reopening = Some(Reopening {
            session: session.clone(),
            machine,
            profile: closed.profile,
            before: closed.before,
            project: closed.project,
        });
    }
    vec![Outgoing {
        request: Request::SessionsResume(SessionResumeParams {
            session,
            profile: closed.profile,
        }),
        purpose: Purpose::Reopen,
        to: machine,
    }]
}

/// Agents whose title or folder holds the query, the ones that wait for you first: the switcher
/// finds an agent, so it ranks by attention rather than in the sidebar's order.
pub fn filtered_agents<'state>(state: &'state AppState, query: &str) -> Vec<&'state AgentEntry> {
    let query = query.to_lowercase();
    state
        .agents_by_attention()
        .into_iter()
        .filter(|entry| {
            entry.summary.title.to_lowercase().contains(&query)
                || entry
                    .summary
                    .folder
                    .to_string_lossy()
                    .to_lowercase()
                    .contains(&query)
        })
        .collect()
}

/// Only the drafts change, so that typing in the switcher does not render the transcript again.
pub fn switcher_query(drafts: &mut Drafts, query: String) {
    drafts.switcher = SwitcherDraft {
        query,
        highlighted: 0,
    };
}

pub fn switcher_move(state: &AppState, drafts: &mut Drafts, direction: Direction) {
    let switcher = &mut drafts.switcher;
    let count = filtered_agents(state, &switcher.query).len();
    switcher.highlighted = moved(switcher.highlighted, count, direction);
}

/// The pointer moved onto the agent at `index` of the filtered list: it takes the highlight, as
/// the keys do. A row of a list the query has since narrowed changes nothing.
pub fn switcher_point(state: &AppState, drafts: &mut Drafts, index: usize) {
    if index < filtered_agents(state, &drafts.switcher.query).len() {
        drafts.switcher.highlighted = index;
    }
}

/// Opens the agent at `index` of the filtered list, or the highlighted one.
pub fn switcher_pick(state: &mut AppState, drafts: &Drafts, index: Option<usize>) {
    if state.ui.dialog != Some(Dialog::Switcher) {
        return;
    }
    let index = index.unwrap_or(drafts.switcher.highlighted);
    let Some(agent) = filtered_agents(state, &drafts.switcher.query)
        .get(index)
        .map(|entry| entry.id())
    else {
        return;
    };
    state.ui.dialog = None;
    select_agent(state, agent);
}

/// The model a new agent starts with when there is no agent to copy or its model is not one the
/// menu offers.
const NEW_AGENT_MODEL: &str = format::OPUS.alias;

/// The permission mode a new agent starts with when there is no agent to copy or its mode is not
/// one the page carries over.
const NEW_AGENT_MODE: PermissionMode = PermissionMode::Auto;

/// The model a new agent of `harness` starts with when it copies none. The others take the one of
/// their own settings.
fn starting_model(harness: HarnessKind) -> Option<String> {
    match harness {
        HarnessKind::ClaudeCode => Some(NEW_AGENT_MODEL.to_owned()),
        HarnessKind::Codex | HarnessKind::Acp => None,
    }
}

/// Opens the new agent page as a copy of the selected agent, else of the last agent started
/// (`AppState::copied_agent`): on its machine, its project when it was picked by hand, its
/// model, effort and permission mode (`copy_choices`). The selected agent's folder and profile
/// follow too (`opening_folder`, `profiles::new_agent_profile`). A machine that does not answer
/// gives way to this computer and its last used folder. The past sessions are listed again, since
/// sessions end and start while the app runs. A new agent page already open shows, with what its
/// fields hold.
pub fn open_new_agent(state: &mut AppState, drafts: &mut Drafts) {
    if state.ui.pages.new_agent().is_some() {
        pages::show(state, PageKey::NewAgent);
        return;
    }
    let selected = state.selected().map(AgentEntry::id);
    let copied = state.copied_agent();
    let machine = copied
        .map(|summary| MachineId::of(summary.id))
        .filter(|machine| {
            state
                .machines
                .get(*machine)
                .is_some_and(MachineState::is_connected)
        })
        .or_else(|| state.machines.first());
    // No machine can start an agent.
    let Some(machine) = machine else {
        return;
    };
    let folder = opening_folder(state, selected, machine);
    // A project picked by hand, which the folder alone would not give again.
    let project = copied
        .filter(|summary| MachineId::of(summary.id) == machine)
        .and_then(|summary| projects::moved_to(state, summary.id));
    let mut form = NewAgentForm {
        machine,
        selected,
        project,
        defaults_folder: PathBuf::from(folder.trim()),
        ..NewAgentForm::default()
    };
    copy_choices(state, copied, &mut form);
    if let Some(known) = state.machines.get_mut(machine) {
        if known.sessions != Loadable::Loading {
            known.sessions = Loadable::NotRequested;
        }
        known.sign_ins.refresh();
        claude_defaults::forget_failures(known);
    }
    pages::open(state, Page::NewAgent(form));
    drafts.new_agent = NewAgentDraft::default();
    *drafts.folder_mut(FieldOwner::NewAgent) = FolderDraft {
        text: folder,
        highlighted: None,
    };
}

/// Gives `form` the model, the effort and the permission mode of the agent it copies. The model and
/// the effort come only from an agent of the same program, and but for Claude Code of the same
/// profile, since another login may have other models. A mode Claude Code's menu does not offer is
/// left out, and so is Plan, which is usually for a while.
fn copy_choices(state: &AppState, copied: Option<&AgentSummary>, form: &mut NewAgentForm) {
    let profile = profiles::new_agent_profile(state, form);
    let harness = profiles::harness(state, form.machine, profile);
    let same_models = copied.filter(|summary| match harness {
        HarnessKind::ClaudeCode => summary.harness == harness,
        HarnessKind::Codex | HarnessKind::Acp => {
            MachineId::of(summary.id) == form.machine && summary.profile == profile
        }
    });
    form.model = same_models
        .and_then(|summary| summary.model.as_deref())
        .and_then(|model| match harness {
            HarnessKind::ClaudeCode => format::model_alias(model),
            HarnessKind::Codex | HarnessKind::Acp => Some(model),
        })
        .map(str::to_owned)
        .or_else(|| starting_model(harness));
    form.effort = same_models
        .filter(|summary| summary.effort_source == EffortSource::Chosen)
        .and_then(|summary| summary.effort);
    let mode = copied.map(|summary| summary.mode).filter(|mode| {
        let offered = format::mode_choices(HarnessKind::ClaudeCode).contains(mode);
        offered && *mode != PermissionMode::Plan
    });
    form.mode = Some(mode.unwrap_or(NEW_AGENT_MODE));
}

/// A field of the new agent page's "Start in a folder" tab.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StartField {
    Folder,
    Message,
}

/// The field that takes the focus when the "Start in a folder" tab shows: the folder field while
/// it is empty, else the first message.
pub fn start_focus(drafts: &Drafts) -> StartField {
    if drafts.folder(FieldOwner::NewAgent).trim().is_empty() {
        StartField::Folder
    } else {
        StartField::Message
    }
}

pub fn with_new_agent_form(state: &mut AppState, change: impl FnOnce(&mut NewAgentForm)) {
    if let Some(form) = state.ui.pages.new_agent_mut() {
        change(form);
    }
}

/// Changes the page's profile, or the machine it follows. A model or an effort of one harness
/// means nothing to another: both start again when the change ends in another harness. A profile of
/// the same harness keeps those it has too.
pub(super) fn change_new_agent_profile(
    state: &mut AppState,
    change: impl FnOnce(&mut NewAgentForm),
) {
    let runs = |state: &AppState| {
        let form = state.ui.pages.new_agent()?;
        let profile = profiles::new_agent_profile(state, form);
        let harness = profiles::harness(state, form.machine, profile);
        Some((form.machine, profile, harness))
    };
    let before = runs(state);
    with_new_agent_form(state, change);
    let after = runs(state);
    let Some((machine, profile, harness)) = after.filter(|_| after != before) else {
        return;
    };
    let same_harness = before.is_some_and(|(.., before)| before == harness);
    let menu = ModelMenu::of(state, machine, profile);
    with_new_agent_form(state, |form| {
        if same_harness {
            (form.model, form.effort) = menu.kept(form.model.take(), form.effort);
        } else {
            form.model = starting_model(harness);
            form.effort = None;
            form.mode = harnesses::accepted_mode(harness, form.mode);
        }
    });
}

pub fn start_agent(state: &mut AppState, drafts: &Drafts) -> Vec<Outgoing> {
    let Some(form) = state.ui.pages.new_agent() else {
        return Vec::new();
    };
    if drafts.folder(FieldOwner::NewAgent).trim().is_empty()
        || form.starting
        || form.tab != NewAgentTab::Start
    {
        return Vec::new();
    }
    let folder = match folder_field::typed(state, drafts, FieldOwner::NewAgent) {
        Ok(folder) => folder,
        Err(error) => {
            with_new_agent_form(state, |form| form.error = Some(error.to_owned()));
            return Vec::new();
        }
    };
    let Some(form) = state.ui.pages.new_agent() else {
        return Vec::new();
    };
    let profile = profiles::new_agent_profile(state, form);
    let machine = form.machine;
    let project = form.project.clone();
    let prompt = &drafts.new_agent.prompt;
    if let Err(note) = check_images(&prompt.images) {
        state.ui.report(note);
        return Vec::new();
    }
    let text = prompt.text.trim();
    let name = drafts.new_agent.name.trim();
    let params = StartParams {
        folder,
        title: (!name.is_empty()).then(|| name.to_owned()),
        model: form.model.clone(),
        effort: form.effort,
        mode: form.mode,
        prompt: (!text.is_empty() || !prompt.images.is_empty()).then(|| Prompt {
            text: text.to_owned(),
            images: prompt.images.clone(),
        }),
        profile,
    };
    with_new_agent_form(state, |form| {
        form.starting = true;
        form.error = None;
    });
    vec![Outgoing {
        request: Request::AgentStart(params),
        purpose: Purpose::Start { project },
        to: machine,
    }]
}

/// The folder `machine` last used, as the folder field shows it, else its source's default
/// folder, else nothing.
fn last_folder(state: &AppState, machine: MachineId) -> String {
    state
        .recent_folders(machine)
        .first()
        .map(|recent| path_style::shown(&recent.folder))
        .or_else(|| machine_sources::default_folder(state, machine).map(str::to_owned))
        .unwrap_or_default()
}

/// The folder the new agent page shows on `machine` until you type: the folder of the agent
/// `selected` when the page opened, when it runs there, else the machine's last used folder.
fn opening_folder(state: &AppState, selected: Option<AgentId>, machine: MachineId) -> String {
    selected
        .filter(|agent| MachineId::of(*agent) == machine)
        .and_then(|agent| state.agents.get(&agent))
        .map_or_else(
            || last_folder(state, machine),
            |entry| path_style::shown(&entry.summary.folder),
        )
}

/// Starts the new agent on `machine`, whose folders and sessions the page then lists. A
/// machine that does not answer cannot be picked.
///
/// The folder field takes `machine`'s opening folder while it holds the previous machine's, or
/// nothing: a folder you typed stays. Returns the field's new text.
pub fn pick_new_agent_machine(
    state: &mut AppState,
    drafts: &mut Drafts,
    machine: MachineId,
) -> Option<String> {
    if !state
        .machines
        .get(machine)
        .is_some_and(MachineState::is_connected)
    {
        return None;
    }
    let form = state.ui.pages.new_agent()?;
    let previous = form.machine;
    if previous == machine {
        with_new_agent_form(state, |form| form.menu = None);
        return None;
    }
    let selected = form.selected;
    // A picked project puts its latest folder on each machine, as its pick did.
    let project = form.project.clone();
    let project_folder = |state: &AppState, machine: MachineId| {
        let project = project.as_ref()?;
        let folder = projects::folder_for_pick(state, machine, "", project)?;
        Some(path_style::shown(&folder))
    };
    let folder = drafts.folder(FieldOwner::NewAgent);
    let follows = folder.trim().is_empty()
        || folder == opening_folder(state, selected, previous)
        || machine_sources::default_folder(state, previous)
            .is_some_and(|source_folder| source_folder == folder)
        || project_folder(state, previous).is_some_and(|picked| picked == folder);
    let new_folder = follows.then(|| {
        project_folder(state, machine).unwrap_or_else(|| opening_folder(state, selected, machine))
    });
    if let Some(text) = &new_folder {
        let draft = drafts.folder_mut(FieldOwner::NewAgent);
        draft.text.clone_from(text);
        draft.highlighted = None;
    }
    change_new_agent_profile(state, |form| {
        form.machine = machine;
        form.folders = None;
        form.profile = None;
        form.menu = None;
        form.defaults_folder = claude_defaults::field_folder(drafts);
    });
    // Its sessions and sign-ins are asked again, as when the page opens.
    if let Some(known) = state.machines.get_mut(machine) {
        if known.sessions != Loadable::Loading {
            known.sessions = Loadable::NotRequested;
        }
        known.sign_ins.refresh();
    }
    new_folder
}

/// Picks the new agent's project. The folder field takes the project's latest recent folder,
/// unless it already names one of its folders, and the list under the field then closes, as on
/// a click on a recent folder. Returns the field's new text.
pub fn pick_new_agent_project(
    state: &mut AppState,
    drafts: &mut Drafts,
    project: ProjectKey,
) -> Option<String> {
    let form = state.ui.pages.new_agent()?;
    let new_folder = projects::folder_for_pick(
        state,
        form.machine,
        drafts.folder(FieldOwner::NewAgent),
        &project,
    )
    .map(|folder| path_style::shown(&folder));
    if let Some(text) = &new_folder {
        folder_field::pick(state, drafts, FieldOwner::NewAgent, text.clone());
    }
    with_new_agent_form(state, |form| {
        form.project = Some(project);
        form.menu = None;
    });
    claude_defaults::take_folder(state, drafts);
    new_folder
}

/// Picks the new agent's model, `None` for the default one, and closes the menu. The page asks for
/// the defaults of the folder the field names now.
pub fn pick_new_agent_model(state: &mut AppState, drafts: &Drafts, model: Option<String>) {
    let Some(form) = state.ui.pages.new_agent() else {
        return;
    };
    let profile = profiles::new_agent_profile(state, form);
    let efforts = ModelMenu::of(state, form.machine, profile).efforts(model.as_deref());
    with_new_agent_form(state, |form| {
        form.model = model;
        // The model may lack the effort picked for another.
        form.effort = form.effort.filter(|effort| efforts.contains(effort));
        form.menu = None;
    });
    claude_defaults::take_folder(state, drafts);
}

/// Opens one of the new agent page's menus, or closes it when it is open. The model menu asks
/// for the defaults of the folder the field names now.
pub fn toggle_new_agent_menu(state: &mut AppState, drafts: &Drafts, menu: FormMenu) {
    let mut opens = false;
    with_new_agent_form(state, |form| {
        opens = form.menu != Some(menu);
        form.menu = opens.then_some(menu);
    });
    if opens && menu == FormMenu::Model {
        claude_defaults::take_folder(state, drafts);
    }
}

/// The past sessions the "Resume a session" tab lists: those no agent runs, of `profile` when
/// it is one the daemon has, whose title or folder holds the query, or whose id it is, newest
/// first. A session's title is its first prompt unless it was named.
pub fn resumable_sessions<'state>(
    state: &'state AppState,
    query: &str,
    profile: Option<ProfileId>,
) -> Vec<&'state PastSession> {
    let machine = state
        .ui
        .pages
        .new_agent()
        .map(|form| form.machine)
        .or_else(|| state.machines.first());
    let Some(machine) = machine else {
        return Vec::new();
    };
    let profile = profile.filter(|&id| profiles::profile(state, machine, id).is_some());
    let running: BTreeSet<&SessionId> = state
        .agents
        .values()
        .filter_map(|entry| app_state::own_session(&entry.summary))
        .collect();
    let mut sessions: Vec<&PastSession> = state
        .machines
        .get(machine)
        .into_iter()
        .flat_map(|known| known.sessions.loaded())
        .flatten()
        .filter(|session| !running.contains(&session.id))
        .filter(|session| profile.is_none_or(|id| session.profile == id))
        .filter(|session| {
            list_search::matches(query, &[&session.title, &session.folder.to_string_lossy()])
                || session.id.as_str() == query.trim()
        })
        .collect();
    sessions.sort_by_key(|session| Reverse(session.last_activity));
    sessions
}

/// Only the drafts change, so that typing a search does not render the transcript again.
/// `past_sessions::typed` follows when the state must change too.
pub fn session_query(drafts: &mut Drafts, query: String, now: Instant) {
    drafts.new_agent.sessions.type_query(query);
    drafts.new_agent.session_typed_at = Some(now);
}

/// The sessions the "Resume a session" tab lists: those of the page's profile that its search
/// finds.
pub fn listed_sessions<'state>(
    state: &'state AppState,
    drafts: &Drafts,
) -> Vec<&'state PastSession> {
    let profile = profiles::resume_profile(state);
    resumable_sessions(state, &drafts.new_agent.sessions.query, profile)
}

pub fn session_move(state: &AppState, drafts: &mut Drafts, direction: Direction) {
    let count = past_sessions::view(state, drafts).rows().len();
    drafts.new_agent.sessions.step(count, direction);
}

/// The pointer moved onto the session at `index` of the listed ones: it takes the highlight, so
/// that one row only shows its Resume button. A row of a list the query has since narrowed
/// changes nothing.
pub fn session_point(state: &AppState, drafts: &mut Drafts, index: usize) {
    let count = past_sessions::view(state, drafts).rows().len();
    drafts.new_agent.sessions.point(index, count);
}

/// Resumes the session at `index` of the listed ones, or the highlighted one.
pub fn session_pick(state: &mut AppState, drafts: &Drafts, index: Option<usize>) -> Vec<Outgoing> {
    if state.ui.pages.new_agent().is_none() {
        return Vec::new();
    }
    let index = index.unwrap_or(drafts.new_agent.sessions.highlighted);
    let view = past_sessions::view(state, drafts);
    let Some((session, profile)) = view
        .rows()
        .get(index)
        .map(|session| (session.id.clone(), session.profile))
    else {
        return Vec::new();
    };
    resume_session(state, session, profile)
}

/// Resumes a session of the profile's folder.
pub fn resume_session(
    state: &mut AppState,
    session: SessionId,
    profile: ProfileId,
) -> Vec<Outgoing> {
    let mut machine = state.machines.first();
    let mut project = None;
    if let Some(form) = state.ui.pages.new_agent_mut() {
        if form.starting {
            return Vec::new();
        }
        form.starting = true;
        machine = Some(form.machine);
        project = form.project.clone();
    }
    let Some(machine) = machine else {
        return Vec::new();
    };
    vec![Outgoing {
        request: Request::SessionsResume(SessionResumeParams {
            session: session.clone(),
            profile,
        }),
        purpose: Purpose::ResumeSession {
            project,
            session,
            profile,
        },
        to: machine,
    }]
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::time::SystemTime;

    use cockpit_client::RequestError;
    use cockpit_protocol::{
        AgentDetails, AskedQuestion, Base64, ChangedFile, CommandKind, CommitHash,
        CredentialSource, Decline, EditTexts, ErrorBody, ErrorCode, FileEdit, FreeText,
        HarnessInfo, HistoryPage, ImageMediaType, Method, ModelServerLogin, ModelWait, NoticeKind,
        OlderItems, Position, Profile, QuestionOption, Repository, Requirement, ResponseBody,
        SessionUse, Timestamp, ToolCall, ToolCallStatus, TranscriptItem, UserMessage,
    };

    use super::*;
    use crate::daemon_label::DaemonLabel;
    use crate::prefs::{CommentPlacement, ProjectSplit};
    use crate::state::app_state::ConnectionState;
    use crate::state::fixtures::{
        MACHINE, acp_state, acp_state_with_a_waiting_subagent, codex_state_on_an_older_daemon, ids,
        placed, profile_of, state_with, summary, the_machine, the_machine_mut,
    };
    use crate::state::grouping::GroupKey;
    use crate::state::requests::{apply_response, needed_requests};
    use crate::state::transcript::KEPT_ITEMS_AWAY;
    use crate::state::ui_state::{BranchCard, ClosedAgent, MAX_FILE_HISTORY, NoteKind};
    use crate::state::{chat_rows, git, work_runs};

    const AGENT: u32 = 1;

    #[test]
    fn the_blocks_keep_the_messages_last_until_one_moves() {
        use Block::{Mcp, Messages, Running, Tasks};
        let mut state = state_with(Vec::new());
        let order = |state: &AppState| state.prefs.blocks.order();
        assert_eq!(order(&state), [Tasks, Running, Mcp, Messages]);

        drop_block(&mut state, Messages, Some(Tasks));
        assert_eq!(order(&state), [Messages, Tasks, Running, Mcp]);
        drop_block(&mut state, Tasks, None);
        assert_eq!(order(&state), [Messages, Running, Mcp, Tasks]);

        let all = [Messages, Running, Mcp, Tasks];
        step_block(&mut state, Tasks, Direction::Down, &all);
        step_block(&mut state, Messages, Direction::Up, &all);
        assert_eq!(order(&state), [Messages, Running, Mcp, Tasks]);
        step_block(&mut state, Mcp, Direction::Up, &all);
        assert_eq!(order(&state), [Messages, Mcp, Running, Tasks]);
    }

    #[test]
    fn a_step_passes_the_next_block_shown() {
        use Block::{Mcp, Messages, Running, Tasks};
        let mut state = state_with(Vec::new());
        // Nothing runs in the background: Running does not show.
        let shown = |state: &AppState| -> Vec<Block> {
            let mut order = state.prefs.blocks.order();
            order.retain(|block| *block != Running);
            order
        };
        let step = |state: &mut AppState, block: Block, direction: Direction| {
            let blocks = shown(state);
            step_block(state, block, direction, &blocks);
        };

        step(&mut state, Tasks, Direction::Down);
        assert_eq!(state.prefs.blocks.order(), [Running, Mcp, Tasks, Messages]);
        step(&mut state, Tasks, Direction::Up);
        assert_eq!(state.prefs.blocks.order(), [Running, Tasks, Mcp, Messages]);
        step(&mut state, Running, Direction::Up);
        assert_eq!(state.prefs.blocks.order(), [Running, Tasks, Mcp, Messages]);
    }

    /// Agents 3, 2 and 1 from the top, 1024 apart, with agent 2 selected.
    fn ordered() -> AppState {
        let mut state = state_with(vec![
            placed(1, AgentStatus::Idle, 1024),
            placed(2, AgentStatus::Working, 2048),
            placed(3, AgentStatus::NeedsYou, 3072),
        ]);
        the_machine_mut(&mut state).connection = ConnectionState::Connected;
        state.ui.selected = Some(AgentId::new(2));
        state
    }

    fn sidebar(state: &AppState) -> Vec<u32> {
        ids(&state.sidebar_agents())
    }

    fn sent_move(requests: &[Outgoing]) -> Option<MoveParams> {
        requests
            .iter()
            .find_map(|outgoing| match &outgoing.request {
                Request::AgentMove(params) => Some(*params),
                _ => None,
            })
    }

    fn agent() -> AgentId {
        AgentId::new(AGENT)
    }

    fn state(status: AgentStatus) -> AppState {
        let mut state = state_with(vec![summary(AGENT, status)]);
        the_machine_mut(&mut state).connection = ConnectionState::Connected;
        state.ui.selected = Some(agent());
        state
    }

    fn command(name: &str, description: &str) -> SlashCommand {
        SlashCommand {
            name: name.to_owned(),
            description: description.to_owned(),
            kind: CommandKind::Command,
        }
    }

    fn with_commands(state: &mut AppState, commands: Vec<SlashCommand>) {
        if let Some(entry) = state.agents.get_mut(&agent()) {
            entry.details = Loadable::Loaded(AgentDetails::default());
            entry.commands = commands;
        }
    }

    fn question(selection: Selection) -> Question {
        let options = ["Keep", "Rewrite", "Drop"]
            .into_iter()
            .map(|label| QuestionOption {
                label: label.to_owned(),
                description: String::new(),
            })
            .collect();
        Question {
            pending: PendingId::new("request-7".to_owned()),
            questions: vec![AskedQuestion {
                header: "Fixtures".to_owned(),
                text: "What should happen to the fixtures?".to_owned(),
                options,
                selection,
                requirement: Requirement::Required,
                free_text: FreeText::Accepted,
                default_answer: None,
            }],
            answer: AnswerState::Waiting,
            decline: Decline::Unavailable,
        }
    }

    fn with_question(state: &mut AppState, question: Question) -> ItemId {
        let item = ItemId::new(4);
        if let Some(entry) = state.agents.get_mut(&agent()) {
            entry.transcript.append(TranscriptItem {
                id: item,
                parent: None,
                body: ItemBody::Question(question),
            });
        }
        item
    }

    /// Types in the composer as the window does: the drafts, then the palette when it changes.
    fn type_text(state: &mut AppState, drafts: &mut Drafts, text: &str) -> Vec<Outgoing> {
        let caret = Utf16Offset::end_of(text);
        match composer_input(state, drafts, agent(), text.to_owned(), caret) {
            Some(change) => change_palette(state, agent(), change),
            None => Vec::new(),
        }
    }

    #[test]
    fn a_slash_word_opens_the_palette_and_asks_for_missing_commands() {
        let mut state = state(AgentStatus::Idle);
        let mut drafts = Drafts::default();
        with_commands(&mut state, Vec::new());

        let requests = type_text(&mut state, &mut drafts, "/rev");

        assert_eq!(
            state.ui.popover,
            Some(Popover::Palette(PaletteOrigin::Typed))
        );
        assert_eq!(drafts.palette.query, "rev");
        assert_eq!(
            requests.first().map(|outgoing| outgoing.request.method()),
            Some(Method::AgentCommands)
        );

        type_text(&mut state, &mut drafts, "/review the branch");
        assert_eq!(state.ui.popover, None);
    }

    #[test]
    fn the_commands_load_while_their_request_is_on_its_way() {
        let mut state = state(AgentStatus::Idle);
        let mut drafts = Drafts::default();
        let loading = |state: &AppState| state.agents[&agent()].commands_loading();
        with_commands(&mut state, Vec::new());
        let with_no_commands = loading(&state);

        let first = toggle_palette(&mut state, &mut drafts, agent());
        let while_asked = loading(&state);
        toggle_palette(&mut state, &mut drafts, agent());
        let second = toggle_palette(&mut state, &mut drafts, agent());
        apply_response(
            &mut state,
            &mut drafts,
            Method::AgentCommands,
            Purpose::Commands { agent: agent() },
            Ok(ResponseBody::Commands {
                commands: vec![command("review", "")],
            }),
            MACHINE,
        );

        assert_eq!(
            (with_no_commands, while_asked, loading(&state)),
            (false, true, false)
        );
        // The palette opened again while the request was on its way asks nothing more.
        assert_eq!((first.len(), second.len()), (1, 0));
        assert_eq!(state.agents[&agent()].commands.len(), 1);
    }

    /// The commands of an ACP program arrive after the menu opened, and bring the row that compacts
    /// the conversation: Enter still picks the row the highlight was on.
    #[test]
    fn the_highlight_stays_on_its_row_when_the_commands_arrive() {
        let mut state = acp_state("example-agent acp", vec![summary(AGENT, AgentStatus::Idle)]);
        the_machine_mut(&mut state).connection = ConnectionState::Connected;
        state.ui.selected = Some(agent());
        with_commands(&mut state, Vec::new());
        let mut drafts = Drafts::default();
        let highlighted = |state: &AppState, drafts: &Drafts| {
            let entries = open_palette_entries(state, drafts, agent());
            entries
                .get(drafts.palette.highlighted)
                .copied()
                .map(MenuPick::from)
        };
        let export = Some(MenuPick::Action(MenuAction::ExportConversation));
        toggle_palette(&mut state, &mut drafts, agent());
        let row = open_palette_entries(&state, &drafts, agent())
            .into_iter()
            .position(|entry| Some(MenuPick::from(entry)) == export);
        palette_point(
            &state,
            &mut drafts,
            agent(),
            row.expect("a row that exports"),
        );

        apply_response(
            &mut state,
            &mut drafts,
            Method::AgentCommands,
            Purpose::Commands { agent: agent() },
            Ok(ResponseBody::Commands {
                commands: vec![command(COMPACT_COMMAND, "")],
            }),
            MACHINE,
        );

        assert_eq!(highlighted(&state, &drafts), export);
    }

    /// Appends a notice with the id `id` to the agent's transcript.
    fn append_notice(state: &mut AppState, id: u32) {
        if let Some(entry) = state.agents.get_mut(&agent()) {
            entry.transcript.append(TranscriptItem {
                id: ItemId::new(id),
                parent: None,
                body: ItemBody::Notice {
                    text: format!("notice {id}"),
                    detail: None,
                    kind: NoticeKind::Plain,
                },
            });
        }
    }

    /// Appends an item with the id `id` and the body `body` to the agent's transcript.
    fn append(state: &mut AppState, id: u32, body: ItemBody) {
        if let Some(entry) = state.agents.get_mut(&agent()) {
            entry.transcript.append(TranscriptItem {
                id: ItemId::new(id),
                parent: None,
                body,
            });
        }
    }

    fn text(markdown: &str) -> ItemBody {
        ItemBody::AssistantText {
            markdown: markdown.to_owned(),
            sent_at: None,
        }
    }

    #[test]
    fn new_entries_count_messages_text_tool_calls_and_cards_only() {
        let mut state = state(AgentStatus::Working);
        append_notice(&mut state, 1);
        chat_at_bottom(&mut state, agent(), false);
        append_notice(&mut state, 2);
        append(&mut state, 3, text("Reading the lexer."));
        append(
            &mut state,
            4,
            ItemBody::Thinking {
                text: "Hmm.".to_owned(),
            },
        );
        append(
            &mut state,
            5,
            ItemBody::UserMessage(UserMessage {
                text: "Also the docs".to_owned(),
                images: Vec::new(),
                sent_at: None,
                origin: None,
            }),
        );
        append(
            &mut state,
            6,
            ItemBody::Question(question(Selection::Single)),
        );

        let last_seen = state.ui.chat_scrolled_up[&agent()];
        let entry = &state.agents[&agent()];
        let chat = chat_rows::chat_units(&state, entry);
        let count = work_runs::waiting_units(&state, entry, &chat.rows, &chat.units);

        assert_eq!(first_new_entry(entry, last_seen), Some(ItemId::new(3)));
        assert_eq!(count, 3);
    }

    #[test]
    fn the_new_divider_stays_above_the_first_new_entry_until_a_send_or_a_switch() {
        let mut state = state(AgentStatus::Idle);
        let mut drafts = Drafts::default();
        append_notice(&mut state, 1);
        let divider = |state: &AppState| new_divider(state, agent());
        chat_at_bottom(&mut state, agent(), false);
        let nothing_new = divider(&state);
        append_notice(&mut state, 2);
        append(&mut state, 3, text("Done."));
        let scrolled_up = divider(&state);
        chat_at_bottom(&mut state, agent(), true);
        let back_down = divider(&state);

        type_text(&mut state, &mut drafts, "Thanks");
        send_prompt(
            &mut state,
            &mut drafts,
            agent(),
            None,
            PromptDelivery::Steer,
        );
        let after_send = divider(&state);
        chat_at_bottom(&mut state, agent(), false);
        append(&mut state, 4, text("More."));
        chat_at_bottom(&mut state, agent(), true);
        let again = divider(&state);
        select_agent(&mut state, agent());

        assert_eq!(nothing_new, None);
        assert_eq!(scrolled_up, Some(ItemId::new(3)));
        assert_eq!(back_down, Some(ItemId::new(3)));
        assert_eq!(after_send, None);
        assert_eq!(again, Some(ItemId::new(4)));
        assert_eq!(divider(&state), None);
    }

    /// The script reports the bottom only once its jump got there, after the send.
    #[test]
    fn a_send_while_scrolled_up_leaves_no_divider_above_what_arrived_meanwhile() {
        let mut state = state(AgentStatus::Idle);
        let mut drafts = Drafts::default();
        append_notice(&mut state, 1);
        chat_at_bottom(&mut state, agent(), false);
        append(&mut state, 2, text("Done."));

        type_text(&mut state, &mut drafts, "Thanks");
        send_prompt(
            &mut state,
            &mut drafts,
            agent(),
            None,
            PromptDelivery::Steer,
        );
        let jump_shown = state.ui.chat_scrolled_up.contains_key(&agent());
        chat_at_bottom(&mut state, agent(), true);

        assert!(!jump_shown);
        assert_eq!(new_divider(&state, agent()), None);
    }

    #[test]
    fn a_send_takes_the_chat_to_its_bottom_and_an_empty_one_does_not() {
        let mut state = state(AgentStatus::Idle);
        let mut drafts = Drafts::default();
        chat_at_bottom(&mut state, agent(), false);

        send_prompt(
            &mut state,
            &mut drafts,
            agent(),
            None,
            PromptDelivery::Steer,
        );
        let after_empty = state.ui.chat_jumps;
        type_text(&mut state, &mut drafts, "Thanks");
        send_prompt(
            &mut state,
            &mut drafts,
            agent(),
            None,
            PromptDelivery::Steer,
        );

        assert_eq!(after_empty, 0);
        assert_eq!(state.ui.chat_jumps, 1);
    }

    #[test]
    fn leaving_the_bottom_of_the_chat_marks_the_last_entry_seen() {
        let mut state = state(AgentStatus::Working);
        let marked = |state: &AppState| state.ui.chat_scrolled_up.get(&agent()).copied();
        chat_at_bottom(&mut state, agent(), false);
        let empty = marked(&state);
        chat_at_bottom(&mut state, agent(), true);
        let back = marked(&state);

        append_notice(&mut state, 5);
        chat_at_bottom(&mut state, agent(), false);
        append_notice(&mut state, 6);
        chat_at_bottom(&mut state, agent(), false);

        assert_eq!(empty, Some(None));
        assert_eq!(back, None);
        // A second report while still scrolled up keeps the first mark.
        assert_eq!(marked(&state), Some(Some(ItemId::new(5))));
    }

    #[test]
    fn typing_changes_the_rest_of_the_state_only_to_open_or_close_the_palette() {
        let mut state = state(AgentStatus::Idle);
        let mut drafts = Drafts::default();
        with_commands(&mut state, vec![command("review", "")]);

        let plain = composer_input(
            &state,
            &mut drafts,
            agent(),
            "Run the te".to_owned(),
            Utf16Offset::new(10),
        );
        let opening = composer_input(
            &state,
            &mut drafts,
            agent(),
            "/re".to_owned(),
            Utf16Offset::new(3),
        );
        change_palette(&mut state, agent(), PaletteChange::Open);
        let filtering = composer_input(
            &state,
            &mut drafts,
            agent(),
            "/rev".to_owned(),
            Utf16Offset::new(4),
        );
        let closing = composer_input(
            &state,
            &mut drafts,
            agent(),
            "/rev the".to_owned(),
            Utf16Offset::new(8),
        );

        assert_eq!(
            (plain, opening, filtering, closing),
            (
                None,
                Some(PaletteChange::Open),
                None,
                Some(PaletteChange::Close)
            )
        );
        assert_eq!(
            drafts.draft(agent()).map(|draft| draft.text.as_str()),
            Some("/rev the")
        );
    }

    #[test]
    fn erasing_the_slash_closes_a_palette_opened_by_typing() {
        let mut state = state(AgentStatus::Idle);
        let mut drafts = Drafts::default();
        with_commands(&mut state, vec![command("review", "")]);

        type_text(&mut state, &mut drafts, "/");
        let opened = state.ui.popover;
        type_text(&mut state, &mut drafts, "");
        let erased = state.ui.popover;
        type_text(&mut state, &mut drafts, "/re");
        type_text(&mut state, &mut drafts, "re");
        let slash_erased = state.ui.popover;

        assert_eq!(opened, Some(Popover::Palette(PaletteOrigin::Typed)));
        assert_eq!((erased, slash_erased), (None, None));
    }

    #[test]
    fn a_palette_opened_by_the_button_stays_open_while_typing_until_a_pick() {
        let mut state = state(AgentStatus::Idle);
        let mut drafts = Drafts::default();
        with_commands(&mut state, vec![command("review", "")]);
        let button = Some(Popover::Palette(PaletteOrigin::Button));

        toggle_palette(&mut state, &mut drafts, agent());
        for text in ["", "Run the", "/re", ""] {
            type_text(&mut state, &mut drafts, text);
            assert_eq!(state.ui.popover, button, "after typing {text:?}");
        }
        // Its own filter field filters it, not the composer's text.
        assert_eq!(drafts.palette.query, "");

        let picked = palette_pick(&mut state, &mut drafts, agent(), None);
        assert_eq!(picked.window, Some(WindowAction::ChooseImages));
        assert_eq!(state.ui.popover, None);
    }

    #[test]
    fn the_slash_button_takes_over_a_palette_opened_by_typing() {
        let mut state = state(AgentStatus::Idle);
        let mut drafts = Drafts::default();
        with_commands(&mut state, vec![command("review", "")]);
        type_text(&mut state, &mut drafts, "/re");

        toggle_palette(&mut state, &mut drafts, agent());
        let opened = state.ui.popover;
        toggle_palette(&mut state, &mut drafts, agent());

        assert_eq!(opened, Some(Popover::Palette(PaletteOrigin::Button)));
        assert_eq!(state.ui.popover, None);
    }

    #[test]
    fn commands_filter_with_prefix_matches_first() {
        let commands = vec![
            command("compact", "Summarize to free context"),
            command("context", "Show what fills the context"),
            command("review", "Review the branch"),
        ];

        let names = |query: &str, how: CommandMatch| -> Vec<&str> {
            filtered_commands(&commands, query, how)
                .iter()
                .map(|command| command.name.as_str())
                .collect()
        };

        assert_eq!(
            names("/con", CommandMatch::Anywhere),
            ["context", "compact"]
        );
        assert_eq!(names("/con", CommandMatch::NameStart), ["context"]);
        assert_eq!(names("/branch", CommandMatch::Anywhere), ["review"]);
        assert!(names("/branch", CommandMatch::NameStart).is_empty());
    }

    #[test]
    fn a_word_of_the_name_matches_before_the_description() {
        let commands = vec![
            command("deep-research", "Research a topic"),
            command("find-notes", "Search the notes"),
            command("plugin:review-architecture", "Evaluate a crate"),
            command("workdocs-archive", "Copy the docs into the store"),
            command("archive", "Archive the session"),
            command("plugin:search", "Find a plugin"),
        ];
        let names = |query: &str, how: CommandMatch| -> Vec<&str> {
            filtered_commands(&commands, query, how)
                .iter()
                .map(|command| command.name.as_str())
                .collect()
        };

        assert_eq!(
            names("/arch", CommandMatch::Anywhere),
            [
                "archive",
                "plugin:review-architecture",
                "workdocs-archive",
                "deep-research",
                "plugin:search"
            ]
        );
        assert_eq!(names("/arch", CommandMatch::NameStart), ["archive"]);
        assert_eq!(names("/ARCH", CommandMatch::Anywhere).len(), 5);
        assert_eq!(
            names("/docs-arch", CommandMatch::Anywhere),
            ["workdocs-archive"]
        );
        assert_eq!(
            names(" the docs ", CommandMatch::Anywhere),
            ["workdocs-archive"]
        );
        assert_eq!(names("/", CommandMatch::Anywhere).len(), commands.len());
        assert_eq!(
            names("/review-arch", CommandMatch::Anywhere),
            ["plugin:review-architecture"]
        );
        assert_eq!(
            names("/sea", CommandMatch::Anywhere),
            ["plugin:search", "deep-research", "find-notes"]
        );
    }

    #[test]
    fn a_slash_word_starts_the_text_or_follows_a_space_or_a_line_break() {
        let word = |text: &'static str, caret: usize| {
            slash_word_at(text, caret).and_then(|word| text.get(word.start..word.end))
        };

        assert_eq!(word("/rev", 4), Some("/rev"));
        assert_eq!(word("please run /rev", 15), Some("/rev"));
        assert_eq!(word("first line\n/rev", 15), Some("/rev"));
        // A "/" inside a word, and a path, are no command.
        assert_eq!(word("open src/lib.rs", 15), None);
        assert_eq!(word("look in /home", 13), Some("/home"));
        assert_eq!(word("look in /home/dev", 17), None);
        // The word the caret is in counts, up to the next space.
        assert_eq!(word("/rev the branch", 2), Some("/rev"));
        assert_eq!(word("/rev the branch", 8), None);
        assert_eq!(word("/rev ", 5), None);
        // A caret just before the "/" is not in the word.
        assert_eq!(word("fix /mcp", 4), None);
        assert_eq!(word("/rev", 0), None);
    }

    #[test]
    fn a_slash_word_mid_message_opens_the_palette_filtered_by_it() {
        let mut state = state(AgentStatus::Idle);
        let mut drafts = Drafts::default();
        with_commands(
            &mut state,
            vec![command("review", ""), command("compact", "")],
        );
        let palette = Some(Popover::Palette(PaletteOrigin::Typed));

        type_text(&mut state, &mut drafts, "please run /rev");
        let opened = (state.ui.popover, drafts.palette.query.clone());
        type_text(&mut state, &mut drafts, "please run /rev ");
        let after_space = state.ui.popover;
        type_text(
            &mut state,
            &mut drafts,
            "please run /rev now and look in src/",
        );
        let inside_a_word = state.ui.popover;
        type_text(
            &mut state,
            &mut drafts,
            "please run /rev now and look in /home/",
        );
        let a_path = state.ui.popover;

        assert_eq!(opened, (palette, "rev".to_owned()));
        assert_eq!((after_space, inside_a_word, a_path), (None, None, None));
    }

    #[test]
    fn a_pick_replaces_only_the_slash_word_and_puts_the_caret_after_the_command() {
        let mut state = state(AgentStatus::Idle);
        let mut drafts = Drafts::default();
        with_commands(&mut state, vec![command("review", "")]);
        let mut pick = |text: &str, caret: usize| {
            let caret = Utf16Offset::new(caret);
            let change = composer_input(&state, &mut drafts, agent(), text.to_owned(), caret);
            if let Some(change) = change {
                change_palette(&mut state, agent(), change);
            }
            let _ = palette_pick(&mut state, &mut drafts, agent(), None);
            let text = drafts.draft(agent()).map(|draft| draft.text.clone());
            (text.unwrap_or_default(), drafts.written_caret(agent()))
        };

        // In the middle of the message, before a space: the space stays, the caret goes after it.
        let middle = pick("please run /rev now", 15);
        // At the end: a space follows the command.
        let end = pick("please run /rev", 15);
        // Before a line break: a space goes in before it.
        let line_break = pick("/re\nthen the docs", 3);

        let at = |units| Some(Utf16Offset::new(units));
        assert_eq!(middle, ("please run /review now".to_owned(), at(19)));
        assert_eq!(end, ("please run /review ".to_owned(), at(19)));
        assert_eq!(line_break, ("/review \nthen the docs".to_owned(), at(8)));
    }

    #[test]
    fn the_caret_counts_utf16_units_as_the_page_does() {
        let mut state = state(AgentStatus::Idle);
        let mut drafts = Drafts::default();
        with_commands(&mut state, vec![command("review", "")]);
        // "é" is one UTF-16 unit and two bytes; "🙂" is two units and four bytes.
        let text = "café 🙂 /re";
        let caret = Utf16Offset::end_of(text);

        let change = composer_input(&state, &mut drafts, agent(), text.to_owned(), caret);
        if let Some(change) = change {
            change_palette(&mut state, agent(), change);
        }
        let query = drafts.palette.query.clone();
        let _ = palette_pick(&mut state, &mut drafts, agent(), None);

        let written = drafts.draft(agent()).map(|draft| draft.text.clone());
        assert_eq!(query, "re");
        assert_eq!(written.as_deref(), Some("café 🙂 /review "));
        assert_eq!(
            drafts.written_caret(agent()),
            Some(Utf16Offset::end_of("café 🙂 /review "))
        );
    }

    #[test]
    fn picking_from_the_palette_fills_the_composer() {
        let mut state = state(AgentStatus::Idle);
        with_commands(
            &mut state,
            vec![command("compact", ""), command("context", "")],
        );
        let mut drafts = Drafts::default();
        type_text(&mut state, &mut drafts, "/c");

        palette_move(&state, &mut drafts, agent(), Direction::Down);
        palette_move(&state, &mut drafts, agent(), Direction::Down);
        let picked = palette_pick(&mut state, &mut drafts, agent(), None);

        assert_eq!(
            drafts.draft(agent()).map(|draft| draft.text.as_str()),
            Some("/context ")
        );
        assert_eq!(picked.window, Some(WindowAction::FocusComposer));
        assert_eq!(state.ui.popover, None);
    }

    #[test]
    fn the_pointer_moves_the_palette_highlight_within_the_listed_entries() {
        let mut state = state(AgentStatus::Idle);
        with_commands(
            &mut state,
            vec![
                command("compact", ""),
                command("context", ""),
                command("review", ""),
            ],
        );
        let mut drafts = Drafts::default();
        type_text(&mut state, &mut drafts, "/");

        palette_point(&state, &mut drafts, agent(), 2);
        assert_eq!(drafts.palette.highlighted, 2);
        palette_move(&state, &mut drafts, agent(), Direction::Up);
        assert_eq!(drafts.palette.highlighted, 1);

        // An entry the narrowed list no longer has: the pointer was on the old list.
        type_text(&mut state, &mut drafts, "/c");
        palette_point(&state, &mut drafts, agent(), 2);
        assert_eq!(drafts.palette.highlighted, 0);
        palette_point(&state, &mut drafts, agent(), 1);
        let picked = palette_pick(&mut state, &mut drafts, agent(), None);

        assert_eq!(
            drafts.draft(agent()).map(|draft| draft.text.as_str()),
            Some("/context ")
        );
        assert_eq!(picked.window, Some(WindowAction::FocusComposer));
    }

    #[test]
    fn a_command_picked_from_the_slash_button_keeps_the_draft() {
        let mut state = state(AgentStatus::Idle);
        let mut drafts = Drafts::default();
        with_commands(&mut state, vec![command("review", "")]);
        let mut pick_on = |text: &str| {
            type_text(&mut state, &mut drafts, text);
            toggle_palette(&mut state, &mut drafts, agent());
            drafts.palette.query = "review".to_owned();
            let _ = palette_pick(&mut state, &mut drafts, agent(), None);
            drafts.draft(agent()).map(|draft| draft.text.clone())
        };

        assert_eq!(
            pick_on("check the parser\nthen the lexer").as_deref(),
            Some("/review check the parser\nthen the lexer")
        );
        assert_eq!(
            pick_on("/rev the branch").as_deref(),
            Some("/review the branch")
        );
        assert_eq!(pick_on("").as_deref(), Some("/review "));
    }

    #[test]
    fn a_running_call_stops_alone_only_where_the_program_can_stop_a_task() {
        use cockpit_protocol::{BackgroundTask, BackgroundTaskKind, BackgroundTaskStatus};

        let call = ItemId::new(1);
        let stops = |mut state: AppState| {
            let entry = state.agents.get_mut(&agent()).unwrap();
            entry.transcript.append(TranscriptItem {
                id: call,
                parent: None,
                body: ItemBody::ToolCall(ToolCall {
                    tool: "Shell".to_owned(),
                    summary: "cargo test".to_owned(),
                    kind: None,
                    input: serde_json::Value::Null,
                    status: ToolCallStatus::Running,
                    output: None,
                    exit_code: None,
                    edit: None,
                }),
            });
            entry.details = Loadable::Loaded(AgentDetails {
                background_tasks: vec![BackgroundTask {
                    id: BackgroundTaskId::new("task-1".to_owned()),
                    kind: BackgroundTaskKind::Command,
                    description: "cargo test".to_owned(),
                    status: BackgroundTaskStatus::Running,
                    started_at: Timestamp::from_unix_millis(0),
                    ended_at: None,
                    tool_calls: 0,
                    call: Some(call),
                }],
                ..AgentDetails::default()
            });
            call_task(&state, agent(), call).is_some()
        };
        let working = || vec![summary(1, AgentStatus::Working)];

        assert!(stops(state_with(working())));
        assert!(!stops(codex_state_on_an_older_daemon(working())));
    }

    #[test]
    fn a_program_without_commands_opens_its_menu_on_the_actions_alone() {
        let mut state = codex_state_on_an_older_daemon(vec![summary(1, AgentStatus::Idle)]);
        state.ui.selected = Some(agent());
        let mut drafts = Drafts::default();
        let slash = "/reload-skills".to_owned();
        let caret = Utf16Offset::end_of(&slash);

        let typed = composer_input(&state, &mut drafts, agent(), slash, caret);
        let sent = send_prompt(
            &mut state,
            &mut drafts,
            agent(),
            None,
            PromptDelivery::Steer,
        );
        let asked = toggle_palette(&mut state, &mut drafts, agent());
        let entries = open_palette_entries(&state, &drafts, agent());

        assert_eq!(typed, None);
        assert!(
            matches!(
                sent.as_slice(),
                [Outgoing {
                    request: Request::AgentPrompt(_),
                    ..
                }]
            ),
            "Codex gets it as text"
        );
        assert!(asked.is_empty());
        assert_eq!(entries.len(), MenuAction::VARIANTS.len());
        assert!(entries.contains(&PaletteEntry::Action(MenuAction::CompactConversation)));
    }

    /// Opens the palette with the slash button, filtered by `query` as if typed in its field.
    fn open_menu(state: &mut AppState, drafts: &mut Drafts, query: &str) {
        if state.ui.popover != Some(Popover::Palette(PaletteOrigin::Button)) {
            toggle_palette(state, drafts, agent());
        }
        palette_filter(drafts, query.to_owned());
    }

    /// The entries as the palette names them.
    fn entry_names(commands: &[SlashCommand], query: &str, origin: PaletteOrigin) -> Vec<String> {
        let mut entry = AgentEntry::new(summary(1, AgentStatus::Idle));
        entry.commands = commands.to_vec();
        let state = AppState::new();
        let entries = palette_entries(&state, &entry, query, CommandMatch::Anywhere, origin);
        let names = entries.into_iter().map(|entry| match entry {
            PaletteEntry::Action(action) => action.label().to_owned(),
            PaletteEntry::Command(command) => format!("/{}", command.name),
            PaletteEntry::Reload(reload) => format!("/{}", reload.name()),
        });
        names.collect()
    }

    /// Claude Code's commands the typed palette lists, the best matches first.
    fn filtered_commands<'command>(
        commands: &'command [SlashCommand],
        query: &str,
        how: CommandMatch,
    ) -> Vec<&'command SlashCommand> {
        let entries = command_entries(commands, Reload::VARIANTS, query, how);
        let commands = entries.into_iter().filter_map(|entry| match entry {
            PaletteEntry::Command(command) => Some(command),
            PaletteEntry::Action(_) | PaletteEntry::Reload(_) => None,
        });
        commands.collect()
    }

    fn sent(requests: &[Outgoing]) -> Vec<&Request> {
        requests.iter().map(|outgoing| &outgoing.request).collect()
    }

    fn event(event: cockpit_protocol::Event) -> cockpit_protocol::EventRecord {
        cockpit_protocol::EventRecord {
            seq: cockpit_protocol::Seq::new(1),
            event,
        }
    }

    /// `ordered()` with every agent idle and its own session.
    fn idle_ordered() -> AppState {
        let mut state = ordered();
        for entry in state.agents.values_mut() {
            entry.summary.status = AgentStatus::Idle;
            entry.summary.session = Some(SessionId::new(format!("session-{}", entry.id().get())));
        }
        state
    }

    fn sent_close(requests: &[Outgoing]) -> Option<AgentId> {
        match &requests.first()?.request {
            Request::AgentClose(params) => Some(params.agent),
            _ => None,
        }
    }

    #[test]
    fn an_idle_agent_closes_at_once_and_the_next_row_is_selected() {
        let mut state = idle_ordered();
        let mut drafts = Drafts::default();
        open_file(
            &mut state,
            AgentId::new(2),
            PathBuf::from("src/lib.rs"),
            None,
        );

        let requests = request_close(&mut state, &mut drafts, AgentId::new(2));

        assert_eq!(sent_close(&requests), Some(AgentId::new(2)));
        assert_eq!(sidebar(&state), [3, 1]);
        assert_eq!(state.ui.selected, Some(AgentId::new(1)));
        assert_eq!(state.ui.file_view(AgentId::new(2)), None);
        assert_eq!(state.ui.dialog, None);
        let closed = state.ui.closed.clone().unwrap();
        assert_eq!(closed.title, "Agent 2");
        assert_eq!(closed.before, Some(AgentId::new(1)));
    }

    #[test]
    fn closing_the_last_row_selects_the_one_above() {
        let mut state = idle_ordered();
        state.ui.selected = Some(AgentId::new(1));

        request_close(&mut state, &mut Drafts::default(), AgentId::new(1));

        assert_eq!(state.ui.selected, Some(AgentId::new(2)));
    }

    #[test]
    fn closing_an_agent_drops_its_branch_card() {
        let mut state = idle_ordered();
        let card = |agent| BranchCard {
            agent: AgentId::new(agent),
            x: 268,
            y: 140,
        };
        state.ui.branch_card = Some(card(2));

        request_close(&mut state, &mut Drafts::default(), AgentId::new(3));
        let other_closed = state.ui.branch_card;
        request_close(&mut state, &mut Drafts::default(), AgentId::new(2));

        assert_eq!(other_closed, Some(card(2)));
        assert_eq!(state.ui.branch_card, None);
    }

    /// The rename's field replaces the row without a mouseleave, which would keep the card.
    #[test]
    fn a_rename_in_the_sidebar_drops_the_branch_card() {
        let mut state = idle_ordered();
        state.ui.branch_card = Some(BranchCard {
            agent: AgentId::new(2),
            x: 268,
            y: 140,
        });

        start_rename_in_sidebar(&mut state, &mut Drafts::default(), AgentId::new(2));

        assert_eq!(state.ui.branch_card, None);
    }

    #[test]
    fn a_working_waiting_or_drafted_agent_asks_first() {
        let mut state = ordered();
        let mut drafts = Drafts::default();
        drafts.draft_mut(AgentId::new(3)).text = "One more thing".to_owned();
        let warning = |state: &AppState, drafts: &Drafts, agent: u32| {
            close_warning(state, &state.agents[&AgentId::new(agent)], drafts)
        };

        let working = warning(&state, &drafts, 2);
        let waiting_with_draft = warning(&state, &drafts, 3);
        let idle = warning(&state, &drafts, 1);
        let asked = request_close(&mut state, &mut drafts, AgentId::new(2));
        let shown = sidebar(&state);
        let confirmed = close_agent(&mut state, &mut drafts, AgentId::new(2));

        assert_eq!(working.as_deref(), Some("Agent 2 is working."));
        assert_eq!(
            waiting_with_draft.as_deref(),
            Some("Agent 3 waits for your answer and holds a message you have not sent.")
        );
        assert_eq!(idle, None);
        assert!(asked.is_empty());
        assert_eq!(shown, [3, 2, 1], "nothing closed before the answer");
        assert_eq!(sent_close(&confirmed), Some(AgentId::new(2)));
        assert_eq!(state.ui.dialog, None);
        assert_eq!(sidebar(&state), [3, 1]);
    }

    /// The daemon alone holds its text.
    #[test]
    fn an_agent_whose_message_waits_for_its_model_asks_first() {
        let mut state = idle_ordered();
        let agent = AgentId::new(2);
        let since = Timestamp::from_unix_millis(1_000);
        let summary = &mut state.agents.get_mut(&agent).unwrap().summary;
        summary.model_wait = Some(ModelWait::Starting { since });

        let sent = request_close(&mut state, &mut Drafts::default(), agent);

        assert!(sent.is_empty());
        assert_eq!(state.ui.dialog, Some(Dialog::CloseAgent(agent)));
    }

    #[test]
    fn a_closing_agent_stays_off_until_the_daemon_removes_it() {
        let mut state = idle_ordered();
        let mut drafts = Drafts::default();
        let late = state.agents[&AgentId::new(2)].summary.clone();
        request_close(&mut state, &mut drafts, AgentId::new(2));

        let alert = crate::state::apply::apply(
            &mut state,
            &mut drafts,
            event(cockpit_protocol::Event::AgentUpdated(late)),
            MACHINE,
        );
        let before_removal = sidebar(&state);
        crate::state::apply::apply(
            &mut state,
            &mut drafts,
            event(cockpit_protocol::Event::AgentRemoved {
                agent: AgentId::new(2),
            }),
            MACHINE,
        );

        assert_eq!(alert, None);
        assert_eq!(before_removal, [3, 1]);
        assert!(state.ui.closing.is_empty());
    }

    #[test]
    fn a_refused_close_brings_the_agent_back_unless_the_daemon_has_none() {
        let mut drafts = Drafts::default();
        let refused = |code| {
            Err(RequestError::Failed(ErrorBody::new(
                code,
                "refused".to_owned(),
            )))
        };
        let mut failed = idle_ordered();
        let mut gone = idle_ordered();

        for (state, code) in [
            (&mut failed, ErrorCode::Internal),
            (&mut gone, ErrorCode::NotFound),
        ] {
            let requests = request_close(state, &mut drafts, AgentId::new(2));
            for outgoing in requests {
                let method = outgoing.request.method();
                apply_response(
                    state,
                    &mut drafts,
                    method,
                    outgoing.purpose,
                    refused(code),
                    MACHINE,
                );
            }
        }

        assert_eq!(sidebar(&failed), [3, 2, 1]);
        assert_eq!(failed.ui.closed, None);
        assert_eq!(failed.ui.errors.len(), 1);
        assert_eq!(sidebar(&gone), [3, 1]);
        assert!(gone.ui.errors.is_empty());
        assert!(failed.ui.closing.is_empty() && gone.ui.closing.is_empty());
    }

    #[test]
    fn undo_brings_the_session_back_to_its_place() {
        let mut state = idle_ordered();
        let mut drafts = Drafts::default();
        let mut back = state.agents[&AgentId::new(2)].summary.clone();
        request_close(&mut state, &mut drafts, AgentId::new(2));
        crate::state::apply::apply(
            &mut state,
            &mut drafts,
            event(cockpit_protocol::Event::AgentRemoved {
                agent: AgentId::new(2),
            }),
            MACHINE,
        );

        let undone = undo_close(&mut state);
        // The daemon starts a new agent from the session, on top of the list.
        back.id = AgentId::new(4);
        back.position = cockpit_protocol::Position::new(4096);
        crate::state::apply::apply(
            &mut state,
            &mut drafts,
            event(cockpit_protocol::Event::AgentAdded(back)),
            MACHINE,
        );
        apply_response(
            &mut state,
            &mut drafts,
            Method::SessionsResume,
            Purpose::Reopen,
            Ok(ResponseBody::AgentStarted {
                agent: AgentId::new(4),
            }),
            MACHINE,
        );
        let moved = needed_requests(&mut state);

        assert!(matches!(
            undone.first().map(|outgoing| &outgoing.request),
            Some(Request::SessionsResume(params)) if params.session.as_str() == "session-2"
        ));
        assert_eq!(
            sent_move(&moved),
            Some(MoveParams {
                agent: AgentId::new(4),
                before: Some(AgentId::new(1)),
            })
        );
        assert_eq!(sidebar(&state), [3, 4, 1]);
        assert_eq!(state.ui.selected, Some(AgentId::new(4)));
        assert_eq!(state.ui.reopening, None);
        assert!(
            undo_close(&mut state).is_empty(),
            "the note went with the undo"
        );
    }

    #[test]
    fn undo_leaves_the_open_agent_selected_where_only_the_user_selects() {
        let mut state = idle_ordered();
        state.ui.selection = SelectionRule::Explicit;
        let mut drafts = Drafts::default();
        let mut back = state.agents[&AgentId::new(2)].summary.clone();
        close_agent(&mut state, &mut drafts, AgentId::new(2));
        select_agent(&mut state, AgentId::new(1));

        undo_close(&mut state);
        back.id = AgentId::new(4);
        crate::state::apply::apply(
            &mut state,
            &mut drafts,
            event(cockpit_protocol::Event::AgentAdded(back)),
            MACHINE,
        );
        apply_response(
            &mut state,
            &mut drafts,
            Method::SessionsResume,
            Purpose::Reopen,
            Ok(ResponseBody::AgentStarted {
                agent: AgentId::new(4),
            }),
            MACHINE,
        );

        assert!(state.agents.contains_key(&AgentId::new(4)));
        assert_eq!(state.ui.selected, Some(AgentId::new(1)));
    }

    #[test]
    fn the_close_question_says_what_is_lost_and_where_the_session_stays() {
        let mut state = idle_ordered();
        let agent = AgentId::new(2);
        let title = state.agents[&agent].summary.title.clone();

        let idle = close_question(&state, agent, &Drafts::default());
        state.agents.get_mut(&agent).unwrap().summary.status = AgentStatus::Working;
        let working = close_question(&state, agent, &Drafts::default());

        let stays = "Its session stays in Resume a session.";
        assert_eq!(idle, Some(format!("Close {title}? {stays}")));
        assert_eq!(
            working,
            Some(format!("{title} is working. Close it? {stays}"))
        );
    }

    #[test]
    fn undo_brings_the_session_back_to_its_row_in_the_apps_order() {
        let undone = |group_by| {
            let mut state = idle_ordered();
            let mut drafts = Drafts::default();
            state.prefs.sidebar.group_by = group_by;
            move_agent(&mut state, AgentId::new(2), None);
            let before_close = sidebar(&state);
            let mut back = state.agents[&AgentId::new(1)].summary.clone();
            request_close(&mut state, &mut drafts, AgentId::new(1));
            crate::state::apply::apply(
                &mut state,
                &mut drafts,
                event(cockpit_protocol::Event::AgentRemoved {
                    agent: AgentId::new(1),
                }),
                MACHINE,
            );

            undo_close(&mut state);
            back.id = AgentId::new(4);
            crate::state::apply::apply(
                &mut state,
                &mut drafts,
                event(cockpit_protocol::Event::AgentAdded(back)),
                MACHINE,
            );
            apply_response(
                &mut state,
                &mut drafts,
                Method::SessionsResume,
                Purpose::Reopen,
                Ok(ResponseBody::AgentStarted {
                    agent: AgentId::new(4),
                }),
                MACHINE,
            );
            needed_requests(&mut state);
            (before_close, sidebar(&state))
        };

        for group_by in [GroupBy::None, GroupBy::Project] {
            let (before_close, after_undo) = undone(group_by);

            assert_eq!(before_close, [3, 1, 2], "{group_by:?}");
            assert_eq!(after_undo, [3, 4, 2], "{group_by:?}");
        }
    }

    #[test]
    fn undo_leaves_another_profiles_agent_with_the_session_alone() {
        let mut state = idle_ordered();
        let mut drafts = Drafts::default();
        let closed = AgentId::new(3);
        let work_profile = ProfileId::new(2);
        if let Some(entry) = state.agents.get_mut(&closed) {
            entry.summary.session = Some(SessionId::new("session-1".to_owned()));
            entry.summary.profile = work_profile;
        }
        let work = ProjectKey::Kept(projects::create(&mut state, "Work"));
        projects::move_agent(&mut state, closed, &work);
        let mut back = state.agents[&closed].summary.clone();
        let project = |state: &AppState, agent| projects::project_of(state, &state.agents[&agent]);
        let other_project = project(&state, AgentId::new(1));
        request_close(&mut state, &mut drafts, closed);
        crate::state::apply::apply(
            &mut state,
            &mut drafts,
            event(cockpit_protocol::Event::AgentRemoved { agent: closed }),
            MACHINE,
        );

        undo_close(&mut state);
        let before_answer = needed_requests(&mut state);
        back.id = AgentId::new(4);
        crate::state::apply::apply(
            &mut state,
            &mut drafts,
            event(cockpit_protocol::Event::AgentAdded(back)),
            MACHINE,
        );
        needed_requests(&mut state);

        assert_eq!(sent_move(&before_answer), None);
        assert_eq!(project(&state, AgentId::new(1)), other_project);
        assert_eq!(project(&state, AgentId::new(4)), work);
    }

    #[test]
    fn a_fork_without_its_own_session_closes_without_undo() {
        let mut state = idle_ordered();
        let mut drafts = Drafts::default();
        let fork = AgentId::new(3);
        if let Some(entry) = state.agents.get_mut(&fork) {
            entry.summary.session = Some(SessionId::new("session-1".to_owned()));
            entry.summary.session_use = SessionUse::Fork;
        }
        let source =
            |state: &AppState| projects::project_of(state, &state.agents[&AgentId::new(1)]);
        let source_project = source(&state);
        request_close(&mut state, &mut drafts, fork);
        crate::state::apply::apply(
            &mut state,
            &mut drafts,
            event(cockpit_protocol::Event::AgentRemoved { agent: fork }),
            MACHINE,
        );
        let closed_session = state
            .ui
            .closed
            .as_ref()
            .and_then(|closed| closed.session.clone());

        let undone = undo_close(&mut state);

        assert_eq!(
            closed_session, None,
            "undoing would bring back its source's session"
        );
        assert!(undone.is_empty(), "{undone:?}");
        assert_eq!(source(&state), source_project);
    }

    #[test]
    fn undo_of_an_agent_whose_fork_is_listed_brings_it_back_to_its_place() {
        let mut state = idle_ordered();
        let mut drafts = Drafts::default();
        let closed = AgentId::new(1);
        let fork = AgentId::new(3);
        let session = state.agents[&closed].summary.session.clone();
        if let Some(entry) = state.agents.get_mut(&fork) {
            entry.summary.session.clone_from(&session);
            entry.summary.session_use = SessionUse::Fork;
        }
        let work = ProjectKey::Kept(projects::create(&mut state, "Work"));
        projects::move_agent(&mut state, closed, &work);
        let mut back = state.agents[&closed].summary.clone();
        request_close(&mut state, &mut drafts, closed);
        crate::state::apply::apply(
            &mut state,
            &mut drafts,
            event(cockpit_protocol::Event::AgentRemoved { agent: closed }),
            MACHINE,
        );

        undo_close(&mut state);
        back.id = AgentId::new(4);
        crate::state::apply::apply(
            &mut state,
            &mut drafts,
            event(cockpit_protocol::Event::AgentAdded(back)),
            MACHINE,
        );
        needed_requests(&mut state);

        assert_eq!(
            projects::project_of(&state, &state.agents[&AgentId::new(4)]),
            work,
            "the fork does not count as holding the session"
        );
    }

    #[test]
    fn undo_leaves_an_agent_that_already_runs_the_session_in_its_place() {
        let mut state = idle_ordered();
        let mut drafts = Drafts::default();
        let closed = AgentId::new(1);
        let work = ProjectKey::Kept(projects::create(&mut state, "Work"));
        projects::move_agent(&mut state, closed, &work);
        let mut resumed = state.agents[&closed].summary.clone();
        request_close(&mut state, &mut drafts, closed);
        crate::state::apply::apply(
            &mut state,
            &mut drafts,
            event(cockpit_protocol::Event::AgentRemoved { agent: closed }),
            MACHINE,
        );
        // Another window resumes the session before this one's undo.
        resumed.id = AgentId::new(4);
        crate::state::apply::apply(
            &mut state,
            &mut drafts,
            event(cockpit_protocol::Event::AgentAdded(resumed)),
            MACHINE,
        );
        let project =
            |state: &AppState| projects::project_of(state, &state.agents[&AgentId::new(4)]);
        let resumed_project = project(&state);

        undo_close(&mut state);
        needed_requests(&mut state);

        assert_eq!(state.ui.reopening, None);
        assert_eq!(project(&state), resumed_project);
        assert_ne!(resumed_project, work);
    }

    #[test]
    fn undo_brings_the_session_back_to_the_project_it_was_moved_to() {
        let mut state = idle_ordered();
        let mut drafts = Drafts::default();
        let work = ProjectKey::Kept(projects::create(&mut state, "Work"));
        projects::move_agent(&mut state, AgentId::new(2), &work);
        let mut back = state.agents[&AgentId::new(2)].summary.clone();
        request_close(&mut state, &mut drafts, AgentId::new(2));
        crate::state::apply::apply(
            &mut state,
            &mut drafts,
            event(cockpit_protocol::Event::AgentRemoved {
                agent: AgentId::new(2),
            }),
            MACHINE,
        );

        undo_close(&mut state);
        back.id = AgentId::new(4);
        crate::state::apply::apply(
            &mut state,
            &mut drafts,
            event(cockpit_protocol::Event::AgentAdded(back)),
            MACHINE,
        );
        apply_response(
            &mut state,
            &mut drafts,
            Method::SessionsResume,
            Purpose::Reopen,
            Ok(ResponseBody::AgentStarted {
                agent: AgentId::new(4),
            }),
            MACHINE,
        );
        needed_requests(&mut state);

        let entry = &state.agents[&AgentId::new(4)];
        assert_eq!(projects::project_of(&state, entry), work);
    }

    #[test]
    fn an_agent_without_a_session_closes_without_undo() {
        let mut state = idle_ordered();
        if let Some(entry) = state.agents.get_mut(&AgentId::new(2)) {
            entry.summary.session = None;
        }

        request_close(&mut state, &mut Drafts::default(), AgentId::new(2));

        assert!(state.ui.closed.is_some());
        assert!(undo_close(&mut state).is_empty());
    }

    #[test]
    fn the_menu_filter_matches_actions_settings_and_commands() {
        let commands = vec![
            command("compact", "Summarize to free context"),
            command("context", "Show what fills the context"),
            command("review", "Review the branch"),
        ];
        let menu = |query| entry_names(&commands, query, PaletteOrigin::Button);

        assert_eq!(
            menu(""),
            [
                "Attach an image",
                "Clear conversation",
                "Compact conversation",
                "Export conversation",
                "Rename",
                "Set emoji",
                "Send later",
                "Open file",
                "Close agent",
                "Performance info",
                "Model",
                "Effort",
                "Permission mode",
                "/compact",
                "/context",
                "/review",
                "/reload-skills",
                "/reload-plugins",
            ]
        );
        assert_eq!(
            menu("con"),
            [
                "Clear conversation",
                "Compact conversation",
                "Export conversation",
                "/context",
                "/compact",
            ]
        );
        // A setting matches by the label of one of its choices too.
        assert_eq!(menu("sonnet"), ["Model"]);
        assert_eq!(menu("x-high"), ["Effort"]);
        assert_eq!(menu("plan"), ["Permission mode"]);
        assert_eq!(menu("REVIEW"), ["/review"]);
        assert_eq!(
            entry_names(&commands, "", PaletteOrigin::Typed),
            [
                "/compact",
                "/context",
                "/review",
                "/reload-skills",
                "/reload-plugins"
            ]
        );
    }

    #[test]
    fn send_later_in_the_menu_opens_its_menu_above_the_composer() {
        let mut state = state(AgentStatus::Exited);
        let mut drafts = Drafts::default();
        open_menu(&mut state, &mut drafts, "send later");

        let picked = palette_pick(&mut state, &mut drafts, agent(), None);

        assert_eq!(picked, Picked::default());
        assert_eq!(
            state.ui.popover,
            Some(Popover::SendLater { agent: agent() }),
            "the daemon resumes an exited agent to send it"
        );
    }

    #[test]
    fn set_emoji_in_the_menu_opens_the_picker_whose_pick_renames_the_agent() {
        let mut state = state(AgentStatus::Idle);
        let mut drafts = Drafts::default();
        open_menu(&mut state, &mut drafts, "emoji");

        let picked = palette_pick(&mut state, &mut drafts, agent(), None);
        let opened = state.ui.popover;
        let renamed = set_title_emoji(&mut state, agent(), Some("🐛"));

        assert_eq!(picked, Picked::default());
        assert_eq!(opened, Some(Popover::TitleEmoji));
        assert_eq!(state.ui.popover, None, "a pick closes the picker");
        assert_eq!(
            sent(&renamed),
            [&Request::AgentRename(RenameParams {
                agent: agent(),
                title: "🐛 Agent 1".to_owned()
            })]
        );
    }

    #[test]
    fn an_emoji_pick_that_changes_nothing_or_empties_the_title_renames_nothing() {
        let mut state = state(AgentStatus::Idle);
        let titled = |state: &mut AppState, title: &str| {
            if let Some(entry) = state.agents.get_mut(&agent()) {
                entry.summary.title = title.to_owned();
            }
        };

        titled(&mut state, "🐛 Agent 1");
        let same = set_title_emoji(&mut state, agent(), Some("🐛"));
        titled(&mut state, "🐛");
        let emptied = set_title_emoji(&mut state, agent(), None);

        assert!(same.is_empty());
        assert!(emptied.is_empty());
    }

    #[test]
    fn up_and_down_move_through_actions_then_commands_and_stop_at_the_ends() {
        let mut state = state(AgentStatus::Idle);
        let mut drafts = Drafts::default();
        with_commands(
            &mut state,
            vec![command("review", ""), command("compact", "")],
        );
        open_menu(&mut state, &mut drafts, "");
        let mut press = |direction, times| {
            for _ in 0..times {
                palette_move(&state, &mut drafts, agent(), direction);
            }
            drafts.palette.highlighted
        };

        let up_at_the_top = press(Direction::Up, 1);
        let on_the_first_command = press(Direction::Down, 13);
        let at_the_bottom = press(Direction::Down, 5);
        let back_on_the_settings = press(Direction::Up, 5);

        assert_eq!(
            (
                up_at_the_top,
                on_the_first_command,
                at_the_bottom,
                back_on_the_settings
            ),
            (0, 13, 16, 11)
        );
    }

    #[test]
    fn clear_and_compact_send_their_command_as_a_prompt_and_keep_the_draft() {
        let mut state = state(AgentStatus::Working);
        let mut drafts = Drafts::default();
        type_text(&mut state, &mut drafts, "half-written message");
        let mut pick = |query: &str| {
            open_menu(&mut state, &mut drafts, query);
            let picked = palette_pick(&mut state, &mut drafts, agent(), None);
            assert_eq!(picked.window, None);
            assert_eq!(state.ui.popover, None);
            picked.requests
        };

        let clear = pick("clear");
        let compact = pick("compact");

        let prompt = |text: &str| {
            Request::AgentPrompt(PromptParams {
                agent: agent(),
                prompt: Prompt {
                    text: text.to_owned(),
                    images: Vec::new(),
                },
                delivery: PromptDelivery::Steer,
            })
        };
        assert_eq!(sent(&clear), [&prompt("/clear")]);
        assert_eq!(sent(&compact), [&prompt("/compact")]);
        assert_eq!(
            drafts.draft(agent()).map(|draft| draft.text.as_str()),
            Some("half-written message")
        );
    }

    fn reload_skills() -> Request {
        Request::AgentReloadSkills(AgentParams { agent: agent() })
    }

    fn reload_plugins() -> Request {
        Request::AgentReloadPlugins(AgentParams { agent: agent() })
    }

    #[test]
    fn a_reload_typed_alone_sends_its_request_and_keeps_the_images() {
        let mut state = state(AgentStatus::Working);
        let mut drafts = Drafts::default();
        let image = Image {
            media_type: ImageMediaType::Png,
            data: Base64::new("aGVsbG8=".to_owned()),
        };
        drafts.draft_mut(agent()).images.push(image.clone());
        let writes = drafts.composer_writes(agent());

        let requests = send_prompt(
            &mut state,
            &mut drafts,
            agent(),
            Some(" /reload-skills\n".to_owned()),
            PromptDelivery::Steer,
        );

        assert_eq!(sent(&requests), [&reload_skills()]);
        let draft = drafts.draft(agent()).cloned().unwrap_or_default();
        assert_eq!((draft.text.as_str(), draft.images), ("", vec![image]));
        assert_eq!(drafts.composer_writes(agent()), writes + 1);
    }

    #[test]
    fn a_reload_with_more_text_goes_to_claude_as_a_message() {
        let mut state = state(AgentStatus::Idle);
        let mut drafts = Drafts::default();

        let requests = send_prompt(
            &mut state,
            &mut drafts,
            agent(),
            Some("/reload-skills please".to_owned()),
            PromptDelivery::Steer,
        );

        assert!(matches!(
            sent(&requests).as_slice(),
            [Request::AgentPrompt(_)]
        ));
    }

    #[test]
    fn a_reload_picked_while_typing_sends_its_request_and_drops_its_word() {
        let mut state = state(AgentStatus::Idle);
        with_commands(
            &mut state,
            vec![command("review", ""), command("compact", "")],
        );
        let mut drafts = Drafts::default();
        type_text(&mut state, &mut drafts, "check this /reload-pl");

        let picked = palette_pick(&mut state, &mut drafts, agent(), None);

        assert_eq!(sent(&picked.requests), [&reload_plugins()]);
        assert_eq!(
            drafts.draft(agent()).map(|draft| draft.text.as_str()),
            Some("check this ")
        );
        assert_eq!(picked.window, Some(WindowAction::FocusComposer));
        assert_eq!(state.ui.popover, None);
    }

    #[test]
    fn the_menu_offers_both_reloads_once_whatever_claude_code_lists() {
        let mut state = state(AgentStatus::Idle);
        with_commands(
            &mut state,
            vec![
                command("reload-skills", "Claude Code's own"),
                command("review", ""),
            ],
        );
        let mut drafts = Drafts::default();
        let commands = state
            .agents
            .get(&agent())
            .map(|entry| entry.commands.clone())
            .unwrap_or_default();
        open_menu(&mut state, &mut drafts, "reload");

        let picked = palette_pick(&mut state, &mut drafts, agent(), None);

        assert_eq!(
            entry_names(&commands, "/re", PaletteOrigin::Typed),
            ["/review", "/reload-skills", "/reload-plugins"]
        );
        assert_eq!(
            entry_names(&[], "plugins", PaletteOrigin::Typed),
            ["/reload-plugins"]
        );
        assert_eq!(sent(&picked.requests), [&reload_skills()]);
        assert_eq!(state.ui.popover, None);
    }

    #[test]
    fn an_exited_agent_says_why_it_cannot_reload_and_keeps_the_draft() {
        let mut state = state(AgentStatus::Exited);
        let mut drafts = Drafts::default();
        drafts.draft_mut(agent()).text = "/reload-skills".to_owned();
        open_menu(&mut state, &mut drafts, "reload-plugins");

        let picked = palette_pick(&mut state, &mut drafts, agent(), None);
        let typed = send_prompt(
            &mut state,
            &mut drafts,
            agent(),
            None,
            PromptDelivery::Steer,
        );

        assert!(picked.requests.is_empty() && typed.is_empty());
        let notes: Vec<&str> = state
            .ui
            .errors
            .iter()
            .map(|note| note.text.as_str())
            .collect();
        assert_eq!(
            notes,
            [
                "Reload plugins needs the agent's process to run: resume the agent first.",
                "Reload skills needs the agent's process to run: resume the agent first.",
            ]
        );
        assert_eq!(
            drafts.draft(agent()).map(|draft| draft.text.as_str()),
            Some("/reload-skills")
        );
    }

    #[test]
    fn an_exited_agent_gets_no_clear_and_the_menu_stays_open() {
        let mut state = state(AgentStatus::Exited);
        let mut drafts = Drafts::default();
        open_menu(&mut state, &mut drafts, "clear");

        let picked = palette_pick(&mut state, &mut drafts, agent(), None);

        assert_eq!(picked, Picked::default());
        assert_eq!(
            state.ui.popover,
            Some(Popover::Palette(PaletteOrigin::Button))
        );
    }

    #[test]
    fn export_copies_the_conversation_and_says_what_it_left_out() {
        let mut state = state(AgentStatus::Idle);
        let mut drafts = Drafts::default();
        let mut export = |older_items| {
            if let Some(entry) = state.agents.get_mut(&agent()) {
                entry.transcript.merge_page(HistoryPage {
                    items: vec![TranscriptItem {
                        id: ItemId::new(1),
                        parent: None,
                        body: ItemBody::AssistantText {
                            markdown: "Done.".to_owned(),
                            sent_at: None,
                        },
                    }],
                    older_items,
                    ancestors: Vec::new(),
                });
            }
            open_menu(&mut state, &mut drafts, "export");
            let picked = palette_pick(&mut state, &mut drafts, agent(), None);
            let note = state
                .ui
                .errors
                .last()
                .map(|note| (note.kind, note.text.clone()));
            (picked, note)
        };

        let (whole, whole_note) = export(OlderItems::None);
        let (part, part_note) = export(OlderItems::Exist);

        let copied = "# Agent 1\n\n## Claude\n\nDone.\n".to_owned();
        assert_eq!(whole.window, Some(WindowAction::Copy(copied.clone())));
        assert!(whole.requests.is_empty());
        assert_eq!(
            whole_note,
            Some((
                NoteKind::Info,
                "Copied the conversation to the clipboard as Markdown.".to_owned()
            ))
        );
        assert_eq!(part.window, Some(WindowAction::Copy(copied)));
        // The note says how to load the older messages.
        assert!(part_note.is_some_and(|(_, text)| {
            text.contains("without the older messages") && text.contains("Scroll to the top")
        }));
    }

    #[test]
    fn rename_from_the_menu_opens_the_title_field_and_saves_a_changed_title() {
        let mut state = state(AgentStatus::Exited);
        let mut drafts = Drafts::default();
        open_menu(&mut state, &mut drafts, "rename");

        let picked = palette_pick(&mut state, &mut drafts, agent(), None);
        let opened = state.ui.title_edit.clone();
        let typed_from = drafts.title.clone();
        rename_text(&state, &mut drafts, "  Cart total ".to_owned());
        let saved = finish_rename(&mut state, &mut drafts);
        let again = finish_rename(&mut state, &mut drafts);

        assert_eq!(picked, Picked::default());
        assert_eq!(state.ui.popover, None);
        assert_eq!(
            opened,
            Some(TitleEdit {
                agent: agent(),
                title: "Agent 1".to_owned(),
                place: TitlePlace::Header,
                select_all: true,
                kept_open: false,
            })
        );
        assert_eq!(typed_from, "Agent 1");
        assert_eq!(
            sent(&saved),
            [&Request::AgentRename(RenameParams {
                agent: agent(),
                title: "Cart total".to_owned()
            })]
        );
        assert!(again.is_empty(), "the field closed with the first save");
        assert_eq!(state.ui.title_edit, None);
    }

    #[test]
    fn f2_renames_in_the_sidebar_and_moves_the_field_with_its_text() {
        let mut state = state(AgentStatus::Idle);
        let mut drafts = Drafts::default();
        let place = |state: &AppState| state.ui.title_edit.as_ref().map(|edit| edit.place);

        rename_key(&mut state, &mut drafts);
        let opened = state.ui.title_edit.clone();
        rename_text(&state, &mut drafts, "Cart total".to_owned());
        rename_key(&mut state, &mut drafts);
        let in_header = place(&state);
        // The row's field leaves the page as the edit moves: its blur does not end the edit.
        let stale_blur = finish_rename_at(&mut state, &mut drafts, TitlePlace::Sidebar);
        rename_key(&mut state, &mut drafts);
        let back = state.ui.title_edit.clone();
        let typed = drafts.title.clone();
        let saved = finish_rename_at(&mut state, &mut drafts, TitlePlace::Sidebar);

        assert_eq!(
            opened,
            Some(TitleEdit {
                agent: agent(),
                title: "Agent 1".to_owned(),
                place: TitlePlace::Sidebar,
                select_all: true,
                kept_open: false,
            })
        );
        assert_eq!(in_header, Some(TitlePlace::Header));
        assert!(stale_blur.is_empty());
        assert_eq!(
            back.map(|edit| (edit.title, edit.place, edit.select_all)),
            Some(("Cart total".to_owned(), TitlePlace::Sidebar, false)),
            "the field that opens starts from the typed text, the caret at its end"
        );
        assert_eq!(typed, "Cart total");
        assert_eq!(
            sent(&saved),
            [&Request::AgentRename(RenameParams {
                agent: agent(),
                title: "Cart total".to_owned()
            })]
        );
        assert_eq!(state.ui.title_edit, None);
    }

    /// A status hides and shows again on its own. "Show all" clears the statuses and the marked
    /// agents only, and closes the list of what shows.
    #[test]
    fn a_status_hides_and_show_all_brings_every_agent_back() {
        let mut state = state(AgentStatus::Idle);

        toggle_status(&mut state, AgentStatus::Exited);
        toggle_status(&mut state, AgentStatus::Working);
        toggle_status(&mut state, AgentStatus::Working);
        let one_hidden = state.prefs.sidebar.hidden;
        toggle_to_handle_only(&mut state);
        state.ui.popover = Some(Popover::ShownStatuses);
        show_all_agents(&mut state);

        assert_eq!(one_hidden, [AgentStatus::Exited].into_iter().collect());
        assert!(!state.prefs.sidebar.hides_any());
        assert_eq!(state.ui.popover, None);
    }

    #[test]
    fn showing_one_status_hides_the_others() {
        let mut state = state(AgentStatus::Idle);

        show_only_status(&mut state, AgentStatus::Idle);

        let hidden = state.prefs.sidebar.hidden;
        assert!(!hidden.contains(AgentStatus::Idle));
        assert!(hidden.contains(AgentStatus::Working));
        assert!(hidden.contains(AgentStatus::NeedsYou));
        assert!(hidden.contains(AgentStatus::Exited));
    }

    #[test]
    fn f2_on_an_agent_the_filter_hides_opens_the_headers_field() {
        let mut state = state(AgentStatus::Idle);
        show_only_status(&mut state, AgentStatus::Working);

        rename_key(&mut state, &mut Drafts::default());

        assert_eq!(
            state.ui.title_edit.map(|edit| edit.place),
            Some(TitlePlace::Header)
        );
    }

    /// Gives the selected agent `AGENT` five more items than an agent away keeps.
    fn agent_holding_more_than_kept_away() -> AppState {
        let mut state = state_with(vec![
            summary(AGENT, AgentStatus::Working),
            summary(2, AgentStatus::Idle),
        ]);
        let held = u32::try_from(KEPT_ITEMS_AWAY).unwrap() + 5;
        let page = HistoryPage {
            items: (1..=held)
                .map(|id| TranscriptItem {
                    id: ItemId::new(id),
                    parent: None,
                    body: ItemBody::Notice {
                        text: "compacted".to_owned(),
                        detail: None,
                        kind: NoticeKind::Plain,
                    },
                })
                .collect(),
            older_items: OlderItems::None,
            ancestors: Vec::new(),
        };
        state
            .agents
            .get_mut(&agent())
            .unwrap()
            .transcript
            .merge_page(page);
        state.ui.selected = Some(agent());
        state
    }

    #[test]
    fn the_agent_left_keeps_as_many_items_as_any_agent_away() {
        let mut state = agent_holding_more_than_kept_away();

        select_agent(&mut state, agent());
        let while_looked_at = state.agents[&agent()].transcript.items().count();
        select_agent(&mut state, AgentId::new(2));

        let left = &state.agents[&agent()].transcript;
        assert_eq!(while_looked_at, KEPT_ITEMS_AWAY + 5);
        assert_eq!(left.items().count(), KEPT_ITEMS_AWAY);
        assert_eq!(left.first_id(), Some(ItemId::new(6)));
        assert_eq!(left.history(), &HistoryState::Loaded { has_older: true });
    }

    #[test]
    fn an_agent_left_for_no_agent_keeps_as_many_items_as_any_agent_away() {
        let mut state = agent_holding_more_than_kept_away();

        select_none(&mut state);

        assert_eq!(state.ui.selected, None);
        let left = &state.agents[&agent()].transcript;
        assert_eq!(left.items().count(), KEPT_ITEMS_AWAY);
    }

    /// The chat goes back to the place of an agent left scrolled up, which can be among its
    /// oldest items.
    #[test]
    fn the_agent_left_scrolled_up_keeps_the_items_the_reader_was_at() {
        let mut state = agent_holding_more_than_kept_away();
        state
            .ui
            .chat_scrolled_up
            .insert(agent(), Some(ItemId::new(300)));

        select_agent(&mut state, AgentId::new(2));

        let left = &state.agents[&agent()].transcript;
        assert_eq!(left.items().count(), KEPT_ITEMS_AWAY + 5);
        assert_eq!(left.first_id(), Some(ItemId::new(1)));
    }

    /// A notification selects another agent without a click in the window, which would have
    /// saved the edit: a hidden edit would then take the first Esc meant to stop that agent.
    #[test]
    fn selecting_another_agent_cancels_a_rename_the_window_left_open() {
        let mut state = state_with(vec![
            summary(AGENT, AgentStatus::Idle),
            summary(2, AgentStatus::Working),
        ]);
        state.ui.selected = Some(agent());
        let mut drafts = Drafts::default();
        let renamed = |state: &mut AppState, drafts: &mut Drafts, kept_open: bool| {
            select_agent(state, agent());
            start_rename(state, drafts, agent());
            rename_text(state, drafts, "Half typ".to_owned());
            set_title_kept_open(state, kept_open);
            select_agent(state, AgentId::new(2));
            state.ui.title_edit.as_ref().map(|edit| edit.agent)
        };

        let left_open = renamed(&mut state, &mut drafts, true);
        let after_left_open = finish_rename(&mut state, &mut drafts);
        let focused = renamed(&mut state, &mut drafts, false);
        select_agent(&mut state, agent());
        start_rename(&mut state, &mut drafts, agent());
        set_title_kept_open(&mut state, true);
        select_agent(&mut state, agent());

        assert_eq!(left_open, None);
        assert!(after_left_open.is_empty(), "nothing is renamed");
        assert_eq!(
            focused,
            Some(agent()),
            "the blur of a field that had the focus saves it"
        );
        assert_eq!(
            state.ui.title_edit.map(|edit| edit.agent),
            Some(agent()),
            "the same agent keeps its edit"
        );
    }

    #[test]
    fn an_empty_or_unchanged_title_or_escape_renames_nothing() {
        let mut state = state(AgentStatus::Idle);
        let mut drafts = Drafts::default();
        let mut saved = |state: &mut AppState, text: &str| {
            start_rename(state, &mut drafts, agent());
            rename_text(state, &mut drafts, text.to_owned());
            finish_rename(state, &mut drafts)
        };

        let empty = saved(&mut state, "   ");
        let unchanged = saved(&mut state, "Agent 1");
        let mut drafts = Drafts::default();
        start_rename(&mut state, &mut drafts, agent());
        rename_text(&state, &mut drafts, "Typed, then Esc".to_owned());
        let closed = state.ui.close_overlays();
        let after_escape = finish_rename(&mut state, &mut drafts);

        assert!(empty.is_empty());
        assert!(unchanged.is_empty());
        assert!(closed);
        assert!(after_escape.is_empty());
    }

    #[test]
    fn left_and_right_change_the_highlighted_setting() {
        let mut state = state(AgentStatus::Idle);
        let mut drafts = Drafts::default();
        if let Some(entry) = state.agents.get_mut(&agent()) {
            entry.summary.model = Some("claude-opus-5-5".to_owned());
            entry.summary.effort = Some(Effort::High);
        }
        let mut step = |query: &str, step| {
            open_menu(&mut state, &mut drafts, query);
            // Up on the first entry keeps it highlighted, as moved to.
            palette_move(&state, &mut drafts, agent(), Direction::Up);
            palette_step(&state, &drafts, agent(), step).unwrap_or_default()
        };

        let next_effort = step("effort", Step::Next);
        let before_opus = step("model", Step::Previous);
        let after_opus = step("model", Step::Next);
        let next_mode = step("permission", Step::Next);
        // Left and Right on an action change nothing.
        let on_an_action = step("export", Step::Next);

        assert_eq!(
            sent(&next_effort),
            [&Request::AgentSetEffort(SetEffortParams {
                agent: agent(),
                effort: Effort::Xhigh,
            })]
        );
        assert_eq!(
            sent(&before_opus),
            [&Request::AgentSetModel(SetModelParams {
                agent: agent(),
                model: "fable".to_owned(),
            })]
        );
        assert_eq!(
            sent(&after_opus),
            [&Request::AgentSetModel(SetModelParams {
                agent: agent(),
                model: "sonnet".to_owned(),
            })]
        );
        assert_eq!(
            sent(&next_mode),
            [&Request::AgentSetMode(SetModeParams {
                agent: agent(),
                mode: PermissionMode::AcceptEdits,
            })]
        );
        assert!(on_an_action.is_empty());
    }

    #[test]
    fn an_unknown_effort_counts_from_the_default_level() {
        let mut state = state(AgentStatus::Idle);
        let mut drafts = Drafts::default();
        open_menu(&mut state, &mut drafts, "effort");
        palette_move(&state, &mut drafts, agent(), Direction::Up);

        let lower = palette_step(&state, &drafts, agent(), Step::Previous).unwrap_or_default();
        let higher = palette_step(&state, &drafts, agent(), Step::Next).unwrap_or_default();
        let summary = &state.agents[&agent()].summary;

        assert_eq!(
            sent(&lower),
            [&Request::AgentSetEffort(SetEffortParams {
                agent: agent(),
                effort: Effort::Medium,
            })]
        );
        assert_eq!(
            sent(&higher),
            [&Request::AgentSetEffort(SetEffortParams {
                agent: agent(),
                effort: Effort::Xhigh,
            })]
        );
        assert!(
            setting_choices(&state, summary, MenuAction::Effort)
                .iter()
                .all(|choice| !choice.chosen)
        );
        assert_eq!(
            state.ui.popover,
            Some(Popover::Palette(PaletteOrigin::Button))
        );
    }

    /// Codex has levels above those of the menu, and a client can set them.
    #[test]
    fn a_level_the_menu_lacks_counts_above_its_last() {
        for level in [Effort::Ultra, Effort::Persistent] {
            let mut state = state(AgentStatus::Idle);
            let mut drafts = Drafts::default();
            if let Some(entry) = state.agents.get_mut(&agent()) {
                entry.summary.effort = Some(level);
            }
            open_menu(&mut state, &mut drafts, "effort");
            palette_move(&state, &mut drafts, agent(), Direction::Up);

            let lower = palette_step(&state, &drafts, agent(), Step::Previous).unwrap_or_default();
            let higher = palette_step(&state, &drafts, agent(), Step::Next);

            assert_eq!(
                sent(&lower),
                [&Request::AgentSetEffort(SetEffortParams {
                    agent: agent(),
                    effort: Effort::Max,
                })]
            );
            assert_eq!(higher, Some(Vec::new()), "{level:?} stays");
        }
    }

    #[test]
    fn the_menus_filter_finds_a_level_that_codex_alone_has() {
        let shows_effort = |harness| {
            let mut summary = summary(1, AgentStatus::Idle);
            summary.harness = harness;
            let entry = AgentEntry::new(summary);
            let entries = matching_actions(MenuAction::VARIANTS, &entry, "ultra");
            entries.contains(&PaletteEntry::Action(MenuAction::Effort))
        };

        assert!(shows_effort(HarnessKind::Codex));
        assert!(!shows_effort(HarnessKind::ClaudeCode));
    }

    #[test]
    fn an_acp_agent_compacts_only_when_its_program_lists_the_command() {
        let compacts = |harness, commands: &[&str]| {
            let mut summary = summary(1, AgentStatus::Idle);
            summary.harness = harness;
            let mut entry = AgentEntry::new(summary);
            entry.commands = commands.iter().map(|name| command(name, "")).collect();
            let entries = matching_actions(MenuAction::VARIANTS, &entry, "");
            entries.contains(&PaletteEntry::Action(MenuAction::CompactConversation))
        };

        assert!(compacts(HarnessKind::Acp, &["review", "compact"]));
        assert!(!compacts(HarnessKind::Acp, &["review", "compact-notes"]));
        assert!(!compacts(HarnessKind::Acp, &[]));
        assert!(compacts(HarnessKind::ClaudeCode, &[]));
        assert!(compacts(HarnessKind::Codex, &[]));
    }

    /// The app does not know this agent's models, and Codex would fail each turn on one of Claude.
    #[test]
    fn the_arrow_keys_give_a_codex_agent_no_claude_model() {
        let mut state = state(AgentStatus::Idle);
        let mut drafts = Drafts::default();
        if let Some(entry) = state.agents.get_mut(&agent()) {
            entry.summary.harness = HarnessKind::Codex;
            entry.summary.model = Some("gpt-example".to_owned());
        }
        open_menu(&mut state, &mut drafts, "model");
        palette_move(&state, &mut drafts, agent(), Direction::Up);

        for step in [Step::Previous, Step::Next] {
            let requests = palette_step(&state, &drafts, agent(), step);

            assert_eq!(requests, Some(Vec::new()));
        }
    }

    /// Typing "eff" highlights Effort: Left to fix a typo must move the caret, not send
    /// `/effort` to Claude.
    #[test]
    fn left_and_right_change_a_setting_only_once_up_or_down_moved_to_it() {
        let mut state = state(AgentStatus::Idle);
        let mut drafts = Drafts::default();
        if let Some(entry) = state.agents.get_mut(&agent()) {
            entry.summary.effort = Some(Effort::High);
        }
        open_menu(&mut state, &mut drafts, "eff");

        let typed = palette_step(&state, &drafts, agent(), Step::Previous);
        palette_move(&state, &mut drafts, agent(), Direction::Up);
        let moved_to = palette_step(&state, &drafts, agent(), Step::Previous);
        palette_filter(&mut drafts, "effo".to_owned());
        let typed_again = palette_step(&state, &drafts, agent(), Step::Previous);
        palette_move(&state, &mut drafts, agent(), Direction::Up);
        open_menu(&mut state, &mut drafts, "export");
        palette_move(&state, &mut drafts, agent(), Direction::Up);
        let on_an_action = palette_step(&state, &drafts, agent(), Step::Next);

        assert_eq!(typed, None);
        assert_eq!(
            moved_to.as_deref().map(sent),
            Some(vec![&Request::AgentSetEffort(SetEffortParams {
                agent: agent(),
                effort: Effort::Medium,
            })])
        );
        assert_eq!(typed_again, None);
        assert_eq!(on_an_action, None);
    }

    #[test]
    fn the_composer_takes_the_draft_only_when_the_app_changes_it() {
        let mut state = state(AgentStatus::Idle);
        let mut drafts = Drafts::default();
        with_commands(&mut state, vec![command("compact", "")]);

        type_text(&mut state, &mut drafts, "/co");
        let after_typing = drafts.composer_writes(agent());
        let _ = palette_pick(&mut state, &mut drafts, agent(), None);
        let after_pick = drafts.composer_writes(agent());
        send_prompt(
            &mut state,
            &mut drafts,
            agent(),
            None,
            PromptDelivery::Steer,
        );
        let after_send = drafts.composer_writes(agent());

        assert_eq!((after_typing, after_pick, after_send), (0, 1, 2));
    }

    #[test]
    fn sending_takes_the_typed_text_and_clears_the_draft() {
        let mut state = state(AgentStatus::Working);
        let mut drafts = Drafts::default();
        type_text(&mut state, &mut drafts, "Also cover the edge ca");

        let requests = send_prompt(
            &mut state,
            &mut drafts,
            agent(),
            Some("Also cover the edge case ".to_owned()),
            PromptDelivery::Queue,
        );

        let Some(Outgoing {
            request: Request::AgentPrompt(params),
            ..
        }) = requests.first()
        else {
            panic!("expected a prompt, got {requests:?}");
        };
        assert_eq!(params.prompt.text, "Also cover the edge case");
        assert_eq!(params.delivery, PromptDelivery::Queue);
        assert!(drafts.draft(agent()).is_some_and(|draft| draft.is_empty()));
    }

    #[test]
    fn sending_quotes_the_passages_and_takes_the_comment_still_being_written() {
        let mut state = state(AgentStatus::Idle);
        let mut drafts = Drafts::default();
        let passage = |item: u32, text: &str| quotes::Passage {
            anchor: quotes::QuotePlace::Chat(quotes::QuoteAnchor {
                item: ItemId::new(item),
                start: Utf16Offset::new(0),
                end: Utf16Offset::end_of(text),
            }),
            raw: text.to_owned(),
            text: text.to_owned(),
            code: false,
        };
        quotes::start(&mut drafts, agent(), passage(3, "keep one cache per host"));
        quotes::type_comment(&mut drafts, "Per host limits too?".to_owned());
        quotes::commit(&mut drafts, CommentPlacement::Beside);
        quotes::start(&mut drafts, agent(), passage(5, "drop it on read"));
        quotes::type_comment(&mut drafts, "And on a timer?".to_owned());

        let requests = send_prompt(
            &mut state,
            &mut drafts,
            agent(),
            Some("Then go ahead.".to_owned()),
            PromptDelivery::Steer,
        );

        let Some(Outgoing {
            request: Request::AgentPrompt(params),
            ..
        }) = requests.first()
        else {
            panic!("expected a prompt, got {requests:?}");
        };
        assert_eq!(
            params.prompt.text,
            "> keep one cache per host\n\nPer host limits too?\n\n> drop it on read\n\nAnd on a timer?\n\nThen go ahead."
        );
        assert_eq!(drafts.quote_editor, None);
        assert!(drafts.draft(agent()).is_some_and(|draft| draft.is_empty()));
    }

    #[test]
    fn an_empty_draft_or_an_exited_agent_sends_nothing() {
        let mut drafts = Drafts::default();
        let mut idle = state(AgentStatus::Idle);
        let typed = Some("  ".to_owned());
        assert!(
            send_prompt(
                &mut idle,
                &mut drafts,
                agent(),
                typed,
                PromptDelivery::Steer
            )
            .is_empty()
        );

        let mut exited = state(AgentStatus::Exited);
        let typed = Some("hello".to_owned());
        assert!(
            send_prompt(
                &mut exited,
                &mut drafts,
                agent(),
                typed,
                PromptDelivery::Steer
            )
            .is_empty()
        );
    }

    #[test]
    fn an_image_over_five_megabytes_is_refused_with_a_note() {
        let png = |bytes: usize| Image {
            media_type: ImageMediaType::Png,
            data: Base64::encode(&vec![0; bytes]),
        };
        let limit = 5 * 1024 * 1024;
        let mut drafts = Drafts::default();

        let at_limit = add_image(&mut drafts, agent(), png(limit));
        let over = add_image(&mut drafts, agent(), png(limit + 1));

        assert_eq!(at_limit, Ok(()));
        assert_eq!(over, Err(ImageTooLarge::Alone { bytes: limit + 1 }));
        assert_eq!(
            ImageTooLarge::check(7_654_321).map_err(|too_large| too_large.note("shot.png")),
            Err(
                "shot.png was not attached: it is 7.3 MB, and an image can be up to 5 MB."
                    .to_owned()
            )
        );
        let images = drafts.draft(agent()).map(|draft| draft.images.len());
        assert_eq!(images, Some(1));
    }

    /// An image of 6 MiB of base64, under the 5 MiB a file may be.
    fn heavy_image() -> Image {
        Image {
            media_type: ImageMediaType::Png,
            data: Base64::new("A".repeat(6 * MEGABYTE)),
        }
    }

    /// Two such images fit a message; a third would pass the 12 MiB a request carries.
    #[test]
    fn images_over_twelve_megabytes_together_are_refused_with_a_note() {
        let mut drafts = Drafts::default();

        let first = add_image(&mut drafts, agent(), heavy_image());
        let second = add_image(&mut drafts, agent(), heavy_image());
        let third = add_image(&mut drafts, agent(), heavy_image());

        assert_eq!((first, second), (Ok(()), Ok(())));
        assert_eq!(
            third.map_err(|too_large| too_large.note("shot.png")),
            Err("shot.png was not attached: the images would come to 18.0 MB, and a message takes at most 12 MB of images.".to_owned())
        );
        let images = drafts.draft(agent()).map(|draft| draft.images.len());
        assert_eq!(images, Some(2));
    }

    /// A draft can grow past the limit without an add, as a scheduled prompt taken back does: the
    /// send refuses it, says why, and keeps the draft.
    #[test]
    fn a_message_with_too_many_images_is_not_sent() {
        let mut state = state(AgentStatus::Idle);
        let mut drafts = Drafts::default();
        drafts.draft_mut(agent()).images = vec![heavy_image(), heavy_image(), heavy_image()];

        let sent = send_prompt(
            &mut state,
            &mut drafts,
            agent(),
            None,
            PromptDelivery::Steer,
        );

        assert!(sent.is_empty());
        assert_eq!(
            drafts.draft(agent()).map(|draft| draft.images.len()),
            Some(3)
        );
        assert_eq!(
            state.ui.errors.last().map(|note| note.text.as_str()),
            Some(
                "The images come to 18.0 MB, and a message takes at most 12 MB of images. Remove one to send."
            )
        );
    }

    #[test]
    fn a_first_message_with_too_many_images_starts_nothing() {
        let mut state = state(AgentStatus::Idle);
        let mut drafts = Drafts::default();
        open_new_agent(&mut state, &mut drafts);
        drafts.new_agent.prompt.images = vec![heavy_image(), heavy_image(), heavy_image()];

        let started = start_agent(&mut state, &drafts);

        assert!(started.is_empty());
        assert_eq!(
            state.ui.pages.new_agent().map(|form| form.starting),
            Some(false)
        );
        assert!(!state.ui.errors.is_empty());
    }

    #[test]
    fn the_stop_button_stops_a_working_or_waiting_agent() {
        assert_eq!(interrupt(&state(AgentStatus::Working), agent()).len(), 1);
        assert_eq!(interrupt(&state(AgentStatus::NeedsYou), agent()).len(), 1);
        assert!(interrupt(&state(AgentStatus::Idle), agent()).is_empty());
    }

    #[test]
    fn a_single_choice_question_keeps_one_pick() {
        let mut drafts = Drafts::default();
        let question = question(Selection::Single);

        pick_option(&mut drafts, &question, 0, 0);
        pick_option(&mut drafts, &question, 0, 2);

        let answers = question_answers(&question, &drafts.question(&question));
        assert_eq!(
            answers,
            Some(vec![QuestionAnswer {
                selected: vec!["Drop".to_owned()],
                other: None,
            }])
        );
    }

    #[test]
    fn a_multiple_choice_question_toggles_and_takes_other_text() {
        let mut drafts = Drafts::default();
        let question = question(Selection::Multiple);

        pick_option(&mut drafts, &question, 0, 0);
        pick_option(&mut drafts, &question, 0, 1);
        pick_option(&mut drafts, &question, 0, 0);
        set_other_answer(&mut drafts, &question, 0, " Ask the owner ".to_owned());

        let answers = question_answers(&question, &drafts.question(&question));
        assert_eq!(
            answers,
            Some(vec![QuestionAnswer {
                selected: vec!["Rewrite".to_owned()],
                other: Some("Ask the owner".to_owned()),
            }])
        );
    }

    #[test]
    fn a_question_is_sent_only_once_answered() {
        let mut state = state(AgentStatus::NeedsYou);
        let mut drafts = Drafts::default();
        let item = with_question(&mut state, question(Selection::Single));

        assert!(submit_question(&state, &drafts, agent(), item).is_empty());

        pick_by_number(&state, &mut drafts, agent(), item, 2);
        let requests = submit_question(&state, &drafts, agent(), item);

        let Some(Outgoing {
            request: Request::AgentAnswer(params),
            ..
        }) = requests.first()
        else {
            panic!("expected an answer, got {requests:?}");
        };
        assert_eq!(
            params.answer,
            Answer::Question {
                answers: vec![QuestionAnswer {
                    selected: vec!["Rewrite".to_owned()],
                    other: None,
                }]
            }
        );
    }

    #[test]
    fn a_number_past_the_options_picks_nothing() {
        let mut state = state(AgentStatus::NeedsYou);
        let mut drafts = Drafts::default();
        let item = with_question(&mut state, question(Selection::Single));

        pick_by_number(&state, &mut drafts, agent(), item, 9);

        assert!(submit_question(&state, &drafts, agent(), item).is_empty());
    }

    /// Three questions: "Fixtures" and "Tests", one choice each, then "Notes", any choice.
    fn three_questions() -> Question {
        let mut question = question(Selection::Single);
        let mut tests = question.questions[0].clone();
        tests.header = "Tests".to_owned();
        let mut notes = question.questions[0].clone();
        notes.header = "Notes".to_owned();
        notes.selection = Selection::Multiple;
        question.questions.extend([tests, notes]);
        question
    }

    fn shown(drafts: &Drafts, question: &Question) -> usize {
        shown_question(question, &drafts.question(question))
    }

    #[test]
    fn a_single_choice_pick_shows_the_next_question_and_the_numbers_follow_it() {
        let mut state = state(AgentStatus::NeedsYou);
        let mut drafts = Drafts::default();
        let question = three_questions();
        let item = with_question(&mut state, question.clone());

        pick_by_number(&state, &mut drafts, agent(), item, 1);
        assert_eq!(shown(&drafts, &question), 1);
        pick_by_number(&state, &mut drafts, agent(), item, 2);
        assert_eq!(shown(&drafts, &question), 2);
        // A multiple-choice pick stays on its question.
        pick_by_number(&state, &mut drafts, agent(), item, 3);
        pick_by_number(&state, &mut drafts, agent(), item, 1);
        assert_eq!(shown(&drafts, &question), 2);

        let answers = question_answers(&question, &drafts.question(&question));
        let picked: Vec<Vec<String>> = answers
            .unwrap()
            .into_iter()
            .map(|answer| answer.selected)
            .collect();
        assert_eq!(
            picked,
            [
                vec!["Keep".to_owned()],
                vec!["Rewrite".to_owned()],
                vec!["Keep".to_owned(), "Drop".to_owned()],
            ]
        );
    }

    #[test]
    fn enter_shows_the_next_question_without_an_answer_then_sends() {
        let mut state = state(AgentStatus::NeedsYou);
        let mut drafts = Drafts::default();
        let question = three_questions();
        let item = with_question(&mut state, question.clone());
        show_question(&mut drafts, &question, 1);
        pick_option(&mut drafts, &question, 1, 0);

        // From "Notes", the next question without an answer is "Fixtures", round the end.
        assert_eq!(
            enter_on_question(&state, &mut drafts, agent(), item),
            Some(Vec::new())
        );
        assert_eq!(shown(&drafts, &question), 0);

        pick_option(&mut drafts, &question, 0, 0);
        pick_option(&mut drafts, &question, 2, 0);
        let sent = enter_on_question(&state, &mut drafts, agent(), item);

        assert!(matches!(
            sent.as_deref(),
            Some([Outgoing {
                request: Request::AgentAnswer(_),
                ..
            }])
        ));
    }

    #[test]
    fn an_optional_question_can_be_left_empty() {
        let mut state = state(AgentStatus::NeedsYou);
        let mut drafts = Drafts::default();
        let mut question = three_questions();
        question.questions[0].requirement = Requirement::Optional;
        question.questions[2].requirement = Requirement::Optional;
        let item = with_question(&mut state, question.clone());
        let enter = |drafts: &mut Drafts| {
            let sent = enter_on_question(&state, drafts, agent(), item);
            (
                sent.map(|requests| requests.len()),
                shown(drafts, &question),
            )
        };

        assert_eq!(enter(&mut drafts), (Some(0), 1), "past the empty one");
        assert_eq!(enter(&mut drafts), (Some(0), 2));
        assert_eq!(enter(&mut drafts), (Some(0), 1), "back to the required one");
        pick_option(&mut drafts, &question, 1, 0);
        assert_eq!(enter(&mut drafts), (Some(1), 2), "the first stays empty");

        let answers = question_answers(&question, &drafts.question(&question));
        let empty: Vec<bool> = answers
            .unwrap()
            .iter()
            .map(QuestionAnswer::is_empty)
            .collect();
        assert_eq!(empty, [true, false, true]);
    }

    #[test]
    fn a_card_starts_with_what_its_program_proposes_and_sends_it() {
        let mut state = state(AgentStatus::NeedsYou);
        let drafts = Drafts::default();
        let proposed = |selected: &[&str], other: Option<&str>| QuestionAnswer {
            selected: selected.iter().map(|&label| label.to_owned()).collect(),
            other: other.map(str::to_owned),
        };
        let mut question = three_questions();
        question.questions[0].default_answer = Some(proposed(&["Rewrite"], None));
        question.questions[1].default_answer = Some(proposed(&[], Some("Ask the owner")));
        question.questions[2].default_answer = Some(proposed(&["Keep", "Drop"], Some("Later")));
        let item = with_question(&mut state, question.clone());

        let pressed = submit_question(&state, &drafts, agent(), item);

        let answer = Answer::Question {
            answers: vec![
                proposed(&["Rewrite"], None),
                proposed(&[], Some("Ask the owner")),
                proposed(&["Keep", "Drop"], Some("Later")),
            ],
        };
        assert!(matches!(
            pressed.as_slice(),
            [Outgoing { request: Request::AgentAnswer(params), .. }]
                if params.answer == answer
        ));
    }

    /// Three questions, each with an answer its program proposes.
    fn three_proposals() -> Question {
        let mut question = three_questions();
        for asked in &mut question.questions {
            asked.default_answer = Some(QuestionAnswer {
                selected: vec!["Rewrite".to_owned()],
                other: None,
            });
        }
        question
    }

    #[test]
    fn enter_shows_every_question_before_it_sends_proposed_answers() {
        let mut state = state(AgentStatus::NeedsYou);
        let question = three_proposals();
        let item = with_question(&mut state, question.clone());
        let enter = |drafts: &mut Drafts| {
            let sent = enter_on_question(&state, drafts, agent(), item);
            (
                sent.map(|requests| requests.len()),
                shown(drafts, &question),
            )
        };

        let mut in_order = Drafts::default();
        assert_eq!(enter(&mut in_order), (Some(0), 1));
        assert_eq!(enter(&mut in_order), (Some(0), 2));
        show_question(&mut in_order, &question, 0);
        assert_eq!(enter(&mut in_order), (Some(1), 0), "all were shown");

        let mut from_the_last = Drafts::default();
        show_question(&mut from_the_last, &question, 2);
        assert_eq!(enter(&mut from_the_last), (Some(0), 1), "round the end");
        assert_eq!(enter(&mut from_the_last), (Some(1), 1));
    }

    #[test]
    fn the_first_pick_of_a_proposed_option_keeps_it_and_moves_on() {
        let mut state = state(AgentStatus::NeedsYou);
        let mut drafts = Drafts::default();
        let question = three_proposals();
        let item = with_question(&mut state, question.clone());
        let picks = |drafts: &Drafts, asked: usize| drafts.question(&question).picks[asked].clone();

        pick_by_number(&state, &mut drafts, agent(), item, 2);
        assert_eq!(picks(&drafts, 0), BTreeSet::from([1]));
        assert_eq!(shown(&drafts, &question), 1);
        pick_option(&mut drafts, &question, 0, 1);
        assert_eq!(picks(&drafts, 0), BTreeSet::new(), "the second clears it");

        pick_option(&mut drafts, &question, 1, 0);
        pick_option(&mut drafts, &question, 1, 1);
        pick_option(&mut drafts, &question, 1, 1);
        assert_eq!(picks(&drafts, 1), BTreeSet::new(), "picked by the user");

        pick_option(&mut drafts, &question, 2, 1);
        assert_eq!(picks(&drafts, 2), BTreeSet::new(), "any choice toggles");
    }

    #[test]
    fn next_goes_past_answered_questions_and_else_to_the_one_after() {
        let mut drafts = Drafts::default();
        let mut question = three_proposals();
        let next = |drafts: &Drafts, question: &Question| {
            next_question(question, &drafts.question(question))
        };

        assert_eq!(next(&drafts, &question), Some(1), "all have an answer");
        show_question(&mut drafts, &question, 2);
        assert_eq!(next(&drafts, &question), None);

        question.pending = PendingId::new("request-8".to_owned());
        question.questions[2].default_answer = None;
        assert_eq!(next(&drafts, &question), Some(2));
    }

    #[test]
    fn what_the_user_changes_leaves_the_other_defaults() {
        let mut drafts = Drafts::default();
        let mut question = three_questions();
        for asked in &mut question.questions {
            asked.requirement = Requirement::Optional;
            asked.default_answer = Some(QuestionAnswer {
                selected: vec!["Keep".to_owned()],
                other: None,
            });
        }

        pick_option(&mut drafts, &question, 0, 0);
        pick_option(&mut drafts, &question, 0, 0);
        set_other_answer(&mut drafts, &question, 1, "Ask the owner".to_owned());

        let answers = question_answers(&question, &drafts.question(&question)).unwrap();
        let given: Vec<(&[String], Option<&str>)> = answers
            .iter()
            .map(|answer| (answer.selected.as_slice(), answer.other.as_deref()))
            .collect();
        assert_eq!(
            given,
            [
                (&[][..], None),
                (&[][..], Some("Ask the owner")),
                (&["Keep".to_owned()][..], None),
            ]
        );
    }

    /// A daemon can propose what the card has no place for.
    #[test]
    fn a_proposal_the_question_does_not_take_is_left_out() {
        let mut question = question(Selection::Single);
        question.questions[0].free_text = FreeText::Refused;
        question.questions[0].default_answer = Some(QuestionAnswer {
            selected: vec!["Burn".to_owned()],
            other: Some("Ask the owner".to_owned()),
        });
        let mut both = question.clone();
        both.questions[0].default_answer = Some(QuestionAnswer {
            selected: vec!["Drop".to_owned(), "Keep".to_owned()],
            other: None,
        });

        let none = QuestionDraft::untouched(&question);
        let one = QuestionDraft::untouched(&both);

        assert!(!none.has_answer(0));
        assert_eq!(one.picks, [BTreeSet::from([0])]);
    }

    /// Enter in an empty message would answer the agent without a word from the user.
    #[test]
    fn enter_sends_no_card_without_an_answer() {
        let mut state = state(AgentStatus::NeedsYou);
        let mut drafts = Drafts::default();
        let mut question = question(Selection::Single);
        question.questions[0].requirement = Requirement::Optional;
        let item = with_question(&mut state, question);

        let entered = enter_on_question(&state, &mut drafts, agent(), item);
        let pressed = submit_question(&state, &drafts, agent(), item);

        assert_eq!(entered, None);
        assert_eq!(pressed.len(), 1);
    }

    #[test]
    fn only_a_question_that_offers_it_can_be_declined() {
        let mut state = state(AgentStatus::NeedsYou);
        let mut offered = question(Selection::Single);
        offered.decline = Decline::Offered;
        let asked = with_question(&mut state, question(Selection::Single));
        let refused = decline_question(&state, agent(), asked);
        let asked = with_question(&mut state, offered);
        let declined = decline_question(&state, agent(), asked);

        assert!(refused.is_empty());
        assert!(matches!(
            declined.as_slice(),
            [Outgoing { request: Request::AgentAnswer(params), .. }]
                if params.answer == Answer::Decline
        ));
    }

    #[test]
    fn left_and_right_move_between_questions_and_stop_at_the_ends() {
        let mut state = state(AgentStatus::NeedsYou);
        let mut drafts = Drafts::default();
        let question = three_questions();
        let item = with_question(&mut state, question.clone());

        step_question(&state, &mut drafts, agent(), item, Step::Previous);
        assert_eq!(shown(&drafts, &question), 0);
        for _ in 0..3 {
            step_question(&state, &mut drafts, agent(), item, Step::Next);
        }
        assert_eq!(shown(&drafts, &question), 2);
        step_question(&state, &mut drafts, agent(), item, Step::Previous);
        assert_eq!(shown(&drafts, &question), 1);
    }

    #[test]
    fn a_single_choice_question_sends_either_its_pick_or_its_other_text() {
        let mut drafts = Drafts::default();
        let question = question(Selection::Single);
        let sent = |drafts: &Drafts| {
            question_answers(&question, &drafts.question(&question))
                .and_then(|answers| answers.into_iter().next())
        };

        pick_option(&mut drafts, &question, 0, 1);
        set_other_answer(&mut drafts, &question, 0, "Ask the owner".to_owned());
        assert_eq!(
            sent(&drafts),
            Some(QuestionAnswer {
                selected: Vec::new(),
                other: Some("Ask the owner".to_owned()),
            })
        );

        pick_option(&mut drafts, &question, 0, 2);
        assert_eq!(
            sent(&drafts),
            Some(QuestionAnswer {
                selected: vec!["Drop".to_owned()],
                other: None,
            })
        );
    }

    #[test]
    fn opening_a_link_shows_the_whole_file_at_its_line() {
        let mut state = state(AgentStatus::Idle);

        open_file(
            &mut state,
            agent(),
            PathBuf::from("/work/project-1/src/lib.rs"),
            Some(12),
        );

        assert_eq!(
            state.ui.file_view(agent()),
            Some(&FileView {
                opened: vec![PathBuf::from("src/lib.rs")],
                ..FileView::new(PathBuf::from("src/lib.rs"), Some(12), ViewMode::WholeFile)
            })
        );
    }

    #[test]
    fn a_markdown_file_opens_rendered() {
        let mut state = state(AgentStatus::Idle);

        open_file(&mut state, agent(), PathBuf::from("docs/notes.md"), None);

        let view = state.ui.file_view(agent()).unwrap();
        assert_eq!(view.mode, ViewMode::Preview);
    }

    #[test]
    fn the_opening_mode_follows_the_line_the_edits_and_the_shown_mode() {
        let readme = Path::new("README.md");
        let lib = Path::new("src/lib.rs");
        let preview = Some(ViewMode::Preview);
        let diff = Some(ViewMode::Diff);
        let (changed, unchanged) = (true, false);

        assert_eq!(
            opening_mode(readme, Some(4), unchanged, preview),
            ViewMode::WholeFile
        );
        assert_eq!(
            opening_mode(readme, None, unchanged, diff),
            ViewMode::Preview
        );
        assert_eq!(opening_mode(readme, None, changed, diff), ViewMode::Diff);
        assert_eq!(opening_mode(readme, None, changed, None), ViewMode::Diff);
        assert_eq!(
            opening_mode(readme, None, changed, preview),
            ViewMode::Preview
        );
        assert_eq!(opening_mode(lib, None, changed, preview), ViewMode::Diff);
        assert_eq!(
            opening_mode(lib, None, unchanged, preview),
            ViewMode::WholeFile
        );
    }

    #[test]
    fn tabs_close_one_by_one_and_the_last_closes_the_view() {
        let mut state = state(AgentStatus::Idle);
        let changed = |path: &str| ChangedFile {
            path: PathBuf::from(format!("/work/project-1/{path}")),
            lines_added: 1,
            lines_removed: 0,
        };
        state.agents.get_mut(&agent()).unwrap().details = Loadable::Loaded(AgentDetails {
            changed_files: vec![changed("a.rs"), changed("b.rs")],
            ..AgentDetails::default()
        });
        let tabs = |state: &AppState| -> (Vec<String>, String) {
            let entry = &state.agents[&agent()];
            let view = state.ui.file_view(agent()).unwrap();
            let names = view.tabs(&entry.changed_paths());
            let names = names.iter().map(|tab| tab.display().to_string()).collect();
            (names, view.path.display().to_string())
        };
        let path = |name: &str| PathBuf::from(name);

        open_file(&mut state, agent(), path("c.rs"), None);
        assert_eq!(
            tabs(&state),
            (
                vec!["a.rs".into(), "b.rs".into(), "c.rs".into()],
                "c.rs".into()
            )
        );

        // The shown last tab gives way to the one before it.
        close_tab(&mut state, agent(), Path::new("c.rs"));
        assert_eq!(
            tabs(&state),
            (vec!["a.rs".into(), "b.rs".into()], "b.rs".into())
        );

        // A changed file's tab stays closed until the file opens again.
        close_tab(&mut state, agent(), Path::new("a.rs"));
        assert_eq!(tabs(&state), (vec!["b.rs".into()], "b.rs".into()));
        open_file(&mut state, agent(), path("a.rs"), None);
        assert_eq!(
            tabs(&state),
            (vec!["a.rs".into(), "b.rs".into()], "a.rs".into())
        );

        // The shown first tab gives way to the one after it.
        close_tab(&mut state, agent(), Path::new("a.rs"));
        assert_eq!(tabs(&state), (vec!["b.rs".into()], "b.rs".into()));

        close_tab(&mut state, agent(), Path::new("b.rs"));
        assert_eq!(state.ui.file_view(agent()), None);
        assert!(state.agents[&agent()].files.is_empty());
    }

    #[test]
    fn back_and_forward_go_through_the_files_shown_and_a_new_file_ends_the_way_forward() {
        let mut state = state(AgentStatus::Idle);
        let shown = |state: &AppState| -> Option<(String, Option<u32>, ViewMode)> {
            state
                .ui
                .file_view(agent())
                .map(|view| (view.path.display().to_string(), view.line, view.mode))
        };
        let path = PathBuf::from;
        open_file(&mut state, agent(), path("a.md"), None);
        set_view_mode(&mut state, agent(), ViewMode::WholeFile);
        open_file(&mut state, agent(), path("b.rs"), Some(7));
        // A tab switch is a step too, and a jump to another line of the same file.
        show_file(&mut state, agent(), path("c.rs"));
        open_file(&mut state, agent(), path("c.rs"), Some(3));

        travel_files(&mut state, agent(), Travel::Back);
        let back_once = shown(&state);
        travel_files(&mut state, agent(), Travel::Back);
        travel_files(&mut state, agent(), Travel::Back);
        let back_thrice = shown(&state);
        travel_files(&mut state, agent(), Travel::Back);
        let at_the_start = shown(&state);
        travel_files(&mut state, agent(), Travel::Forward);
        let forward = shown(&state);
        open_file(&mut state, agent(), path("d.rs"), None);
        travel_files(&mut state, agent(), Travel::Forward);
        let forward_after_a_new_file = shown(&state);

        let place = |path: &str, line, mode| Some((path.to_owned(), line, mode));
        assert_eq!(back_once, place("c.rs", None, ViewMode::WholeFile));
        // The mode the user chose comes back with the file.
        assert_eq!(back_thrice, place("a.md", None, ViewMode::WholeFile));
        assert_eq!(at_the_start, back_thrice);
        assert_eq!(forward, place("b.rs", Some(7), ViewMode::WholeFile));
        assert_eq!(
            forward_after_a_new_file,
            place("d.rs", None, ViewMode::WholeFile)
        );
    }

    #[test]
    fn back_opens_again_a_file_whose_tab_closed_and_keeps_the_latest_places_only() {
        let mut state = state(AgentStatus::Idle);
        let path = PathBuf::from;
        open_file(&mut state, agent(), path("a.rs"), None);
        open_file(&mut state, agent(), path("b.rs"), None);
        close_tab(&mut state, agent(), Path::new("a.rs"));

        travel_files(&mut state, agent(), Travel::Back);
        let view = state.ui.file_view(agent());
        let reopened = view.map(|view| (view.path.clone(), view.opened.clone()));
        for index in 0..=MAX_FILE_HISTORY {
            open_file(
                &mut state,
                agent(),
                PathBuf::from(format!("{index}.rs")),
                None,
            );
        }
        let kept = state.ui.file_view(agent()).map(|view| view.back.len());

        assert_eq!(
            reopened,
            Some((path("a.rs"), vec![path("b.rs"), path("a.rs")]))
        );
        assert_eq!(kept, Some(MAX_FILE_HISTORY));
    }

    /// The agent edited cart.rs, which opens in its diff: the whole file the user chose comes
    /// back with Back, though the read again finds the edits.
    #[test]
    fn back_keeps_the_mode_chosen_for_an_edited_file() {
        let mut state = state(AgentStatus::Idle);
        let full = PathBuf::from("/work/project-1/src/cart.rs");
        let edited = |state: &mut AppState| {
            read_answer(
                state,
                "src/cart.rs",
                Ok(ResponseBody::File {
                    path: Some(full.clone()),
                    text: "let total = 2;\n".to_owned(),
                    edits: Some(vec![FileEdit {
                        path: full.clone(),
                        old_text: "let total = 1;".to_owned(),
                        new_text: "let total = 2;".to_owned(),
                        texts: EditTexts::Kept,
                    }]),
                    ignored: false,
                }),
            );
        };
        open_file(&mut state, agent(), full.clone(), None);
        edited(&mut state);
        set_view_mode(&mut state, agent(), ViewMode::WholeFile);
        open_file(&mut state, agent(), PathBuf::from("src/main.rs"), None);

        travel_files(&mut state, agent(), Travel::Back);
        edited(&mut state);

        let mode = state.ui.file_view(agent()).map(|view| view.mode);
        assert_eq!(mode, Some(ViewMode::WholeFile));
    }

    /// `lexer.rs:4` names a file the daemon finds in src/: the link clicked again shows the
    /// same place, and adds no step.
    #[test]
    fn a_link_by_name_clicked_twice_adds_one_step() {
        let mut state = state(AgentStatus::Idle);
        let found = |state: &mut AppState| {
            read_answer(
                state,
                "lexer.rs",
                Ok(ResponseBody::File {
                    path: Some(PathBuf::from("/work/project-1/src/lexer.rs")),
                    text: "pub fn lex() {}\n".to_owned(),
                    edits: Some(Vec::new()),
                    ignored: false,
                }),
            );
        };
        open_file(&mut state, agent(), PathBuf::from("x.rs"), None);
        open_file(&mut state, agent(), PathBuf::from("lexer.rs"), Some(4));
        found(&mut state);
        open_file(&mut state, agent(), PathBuf::from("lexer.rs"), Some(4));
        found(&mut state);

        let back = state.ui.file_view(agent()).map(|view| {
            let paths: Vec<PathBuf> = view.back.iter().map(|place| place.path.clone()).collect();
            paths
        });
        assert_eq!(back, Some(vec![PathBuf::from("x.rs")]));
    }

    #[test]
    fn a_commit_shown_is_a_step_back_and_forward_bring_back() {
        let mut state = state(AgentStatus::Idle);
        let hash = CommitHash::new(&"a1".repeat(20)).unwrap();
        open_file(&mut state, agent(), PathBuf::from("a.rs"), None);
        git::show_commit(&mut state, agent(), Some(hash.clone()));
        let commit = |state: &AppState| {
            state
                .ui
                .file_view(agent())
                .map(|view| view.shown_commit().cloned())
        };

        travel_files(&mut state, agent(), Travel::Back);
        let back = commit(&state);
        travel_files(&mut state, agent(), Travel::Forward);
        let forward = commit(&state);

        assert_eq!(back, Some(None));
        assert_eq!(forward, Some(Some(hash)));
    }

    /// The commit bar's own "Back" button leaves the commit: Back then goes to the file before.
    #[test]
    fn leaving_a_commit_by_its_bar_undoes_its_step() {
        let mut state = state(AgentStatus::Idle);
        let hash = CommitHash::new(&"a1".repeat(20)).unwrap();
        open_file(&mut state, agent(), PathBuf::from("x.rs"), None);
        open_file(&mut state, agent(), PathBuf::from("a.rs"), None);
        git::show_commit(&mut state, agent(), Some(hash));
        git::show_commit(&mut state, agent(), None);

        travel_files(&mut state, agent(), Travel::Back);

        let shown = state.ui.file_view(agent()).map(|view| view.path.clone());
        assert_eq!(shown, Some(PathBuf::from("x.rs")));
    }

    /// a.rs shows a commit, b.rs shows; Back then Forward leave a.rs's commit for its tab.
    #[test]
    fn a_travel_keeps_the_commit_of_another_file() {
        let mut state = state(AgentStatus::Idle);
        let hash = CommitHash::new(&"a1".repeat(20)).unwrap();
        open_file(&mut state, agent(), PathBuf::from("a.rs"), None);
        git::show_commit(&mut state, agent(), Some(hash.clone()));
        show_file(&mut state, agent(), PathBuf::from("b.rs"));
        travel_files(&mut state, agent(), Travel::Back);
        travel_files(&mut state, agent(), Travel::Forward);

        show_file(&mut state, agent(), PathBuf::from("a.rs"));

        let shown = state
            .ui
            .file_view(agent())
            .and_then(|view| view.shown_commit().cloned());
        assert_eq!(shown, Some(hash));
    }

    /// cart.rs, left before its read came, comes back in the mode its read picks: its diff.
    #[test]
    fn a_place_left_before_its_read_picks_its_mode_again() {
        let mut state = state(AgentStatus::Idle);
        let full = PathBuf::from("/work/project-1/src/cart.rs");
        open_file(&mut state, agent(), full.clone(), None);
        open_file(&mut state, agent(), PathBuf::from("src/main.rs"), None);

        travel_files(&mut state, agent(), Travel::Back);
        read_answer(
            &mut state,
            "src/cart.rs",
            Ok(ResponseBody::File {
                path: Some(full.clone()),
                text: "let total = 2;\n".to_owned(),
                edits: Some(vec![FileEdit {
                    path: full,
                    old_text: "let total = 1;".to_owned(),
                    new_text: "let total = 2;".to_owned(),
                    texts: EditTexts::Kept,
                }]),
                ignored: false,
            }),
        );

        let mode = state.ui.file_view(agent()).map(|view| view.mode);
        assert_eq!(mode, Some(ViewMode::Diff));
    }

    /// Back from a commit to its own file shows the text read already, with no read again.
    #[test]
    fn back_within_one_file_reads_it_no_more() {
        let mut state = state(AgentStatus::Idle);
        let hash = CommitHash::new(&"a1".repeat(20)).unwrap();
        open_file(&mut state, agent(), PathBuf::from("a.rs"), None);
        read_answer(
            &mut state,
            "a.rs",
            Ok(ResponseBody::File {
                path: Some(PathBuf::from("/work/project-1/a.rs")),
                text: "fn a() {}\n".to_owned(),
                edits: Some(Vec::new()),
                ignored: false,
            }),
        );
        git::show_commit(&mut state, agent(), Some(hash));

        travel_files(&mut state, agent(), Travel::Back);

        let text = state.agents[&agent()].files.get(Path::new("a.rs"));
        assert!(matches!(text, Some(Loadable::Loaded(_))));
    }

    fn cart_read(state: &mut AppState, edited: bool) {
        let full = PathBuf::from("/work/project-1/src/cart.rs");
        let edits = edited.then(|| FileEdit {
            path: full.clone(),
            old_text: "let total = 1;".to_owned(),
            new_text: "let total = 2;".to_owned(),
            texts: EditTexts::Kept,
        });
        read_answer(
            state,
            "src/cart.rs",
            Ok(ResponseBody::File {
                path: Some(full),
                text: "let total = 2;\n".to_owned(),
                edits: Some(edits.into_iter().collect()),
                ignored: false,
            }),
        );
    }

    /// Leaving a commit by a mode button, as by the commit bar's Back, undoes its step.
    #[test]
    fn leaving_a_commit_by_a_mode_button_undoes_its_step() {
        let mut state = state(AgentStatus::Idle);
        let hash = CommitHash::new(&"a1".repeat(20)).unwrap();
        open_file(&mut state, agent(), PathBuf::from("x.rs"), None);
        open_file(&mut state, agent(), PathBuf::from("src/cart.rs"), None);
        cart_read(&mut state, true);
        git::show_commit(&mut state, agent(), Some(hash));
        set_view_mode(&mut state, agent(), ViewMode::Diff);

        travel_files(&mut state, agent(), Travel::Back);

        let shown = state.ui.file_view(agent()).map(|view| view.path.clone());
        assert_eq!(shown, Some(PathBuf::from("x.rs")));
    }

    /// The whole file chosen comes back within the file, though the file opened again since
    /// and its read, on its way, finds the edits.
    #[test]
    fn a_mode_brought_back_within_the_file_holds_against_the_read_on_its_way() {
        let mut state = state(AgentStatus::Idle);
        let hash = CommitHash::new(&"a1".repeat(20)).unwrap();
        open_file(&mut state, agent(), PathBuf::from("src/cart.rs"), None);
        cart_read(&mut state, true);
        set_view_mode(&mut state, agent(), ViewMode::WholeFile);
        git::show_commit(&mut state, agent(), Some(hash));
        open_file(&mut state, agent(), PathBuf::from("src/cart.rs"), None);

        travel_files(&mut state, agent(), Travel::Back);
        cart_read(&mut state, true);

        let mode = state.ui.file_view(agent()).map(|view| view.mode);
        assert_eq!(mode, Some(ViewMode::WholeFile));
    }

    /// cart.rs read with no edits shows the whole file; edited since, it comes back with Back in
    /// the mode its read settled.
    #[test]
    fn a_mode_its_read_settled_comes_back() {
        let mut state = state(AgentStatus::Idle);
        open_file(&mut state, agent(), PathBuf::from("src/cart.rs"), None);
        cart_read(&mut state, false);
        open_file(&mut state, agent(), PathBuf::from("src/main.rs"), None);

        travel_files(&mut state, agent(), Travel::Back);
        cart_read(&mut state, true);

        let mode = state.ui.file_view(agent()).map(|view| view.mode);
        assert_eq!(mode, Some(ViewMode::WholeFile));
    }

    #[test]
    fn back_to_another_file_brings_its_commit() {
        let mut state = state(AgentStatus::Idle);
        let hash = CommitHash::new(&"a1".repeat(20)).unwrap();
        open_file(&mut state, agent(), PathBuf::from("a.rs"), None);
        git::show_commit(&mut state, agent(), Some(hash.clone()));
        open_file(&mut state, agent(), PathBuf::from("b.rs"), None);
        if let Some(view) = state.ui.file_view_mut(agent()) {
            view.commit = None;
        }

        travel_files(&mut state, agent(), Travel::Back);

        let shown = state
            .ui
            .file_view(agent())
            .map(|view| (view.path.clone(), view.shown_commit().cloned()));
        assert_eq!(shown, Some((PathBuf::from("a.rs"), Some(hash))));
    }

    #[test]
    fn the_same_place_or_commit_shown_again_adds_no_step() {
        let mut state = state(AgentStatus::Idle);
        let hash = CommitHash::new(&"a1".repeat(20)).unwrap();
        open_file(&mut state, agent(), PathBuf::from("a.rs"), Some(3));
        open_file(&mut state, agent(), PathBuf::from("a.rs"), Some(3));
        git::show_commit(&mut state, agent(), Some(hash.clone()));
        git::show_commit(&mut state, agent(), Some(hash.clone()));
        open_file(&mut state, agent(), PathBuf::from("b.rs"), None);
        open_file(&mut state, agent(), PathBuf::from("c.rs"), None);

        let back = state.ui.file_view(agent()).map(|view| {
            let steps: Vec<(PathBuf, Option<CommitHash>)> = view
                .back
                .iter()
                .map(|place| (place.path.clone(), place.commit.clone()))
                .collect();
            steps
        });

        // a.rs once without the commit, once with it; b.rs carries none of a.rs's.
        assert_eq!(
            back,
            Some(vec![
                (PathBuf::from("a.rs"), None),
                (PathBuf::from("a.rs"), Some(hash)),
                (PathBuf::from("b.rs"), None),
            ])
        );
    }

    /// A link to mod.rs, which several folders hold, lists them; the pick takes the name's tab,
    /// and Back goes to the file before the link, without the list or the name's tab.
    #[test]
    fn back_after_a_pick_skips_the_list_of_choices() {
        let mut state = state(AgentStatus::Idle);
        open_file(&mut state, agent(), PathBuf::from("x.rs"), None);
        open_file(&mut state, agent(), PathBuf::from("mod.rs"), None);
        pick_file(
            &mut state,
            agent(),
            Path::new("mod.rs"),
            PathBuf::from("src/a/mod.rs"),
            None,
        );

        travel_files(&mut state, agent(), Travel::Back);

        let view = state.ui.file_view(agent());
        let shown = view.map(|view| (view.path.clone(), view.opened.contains(&"mod.rs".into())));
        assert_eq!(shown, Some((PathBuf::from("x.rs"), false)));
    }

    /// The loaded messages may not reach back to the edits: the daemon's answer brings them.
    #[test]
    fn a_file_changed_before_the_loaded_messages_shows_its_diff() {
        let mut state = state(AgentStatus::Idle);
        let full = PathBuf::from("/work/project-1/src/cart.rs");
        state.agents.get_mut(&agent()).unwrap().details = Loadable::Loaded(AgentDetails {
            changed_files: vec![ChangedFile {
                path: full.clone(),
                lines_added: 1,
                lines_removed: 1,
            }],
            ..AgentDetails::default()
        });
        let edit = FileEdit {
            path: full.clone(),
            old_text: "let total = 1;".to_owned(),
            new_text: "let total = 2;".to_owned(),
            texts: EditTexts::Kept,
        };

        open_file(&mut state, agent(), full.clone(), None);
        read_answer(
            &mut state,
            "src/cart.rs",
            Ok(ResponseBody::File {
                path: Some(full),
                text: "let total = 2;\n".to_owned(),
                edits: Some(vec![edit.clone()]),
                ignored: false,
            }),
        );

        assert_eq!(state.ui.file_view(agent()).unwrap().mode, ViewMode::Diff);
        let shown = state.agents[&agent()].files.get(Path::new("src/cart.rs"));
        let read = FileRead::Text {
            text: "let total = 2;\n".to_owned(),
            edits: vec![edit],
        };
        assert_eq!(shown, Some(&Loadable::Loaded(read)));
    }

    #[test]
    fn edits_in_the_first_answer_turn_the_view_to_the_diff() {
        let mut state = state(AgentStatus::Idle);
        let full = PathBuf::from("/work/project-1/src/cart.rs");

        open_file(&mut state, agent(), full.clone(), None);
        assert_eq!(
            state.ui.file_view(agent()).unwrap().mode,
            ViewMode::WholeFile
        );
        read_answer(
            &mut state,
            "src/cart.rs",
            Ok(ResponseBody::File {
                path: Some(full.clone()),
                text: "let total = 2;\n".to_owned(),
                edits: Some(vec![FileEdit {
                    path: full,
                    old_text: "let total = 1;".to_owned(),
                    new_text: "let total = 2;".to_owned(),
                    texts: EditTexts::Kept,
                }]),
                ignored: false,
            }),
        );

        assert_eq!(state.ui.file_view(agent()).unwrap().mode, ViewMode::Diff);
    }

    #[test]
    fn on_windows_a_file_is_changed_whatever_the_case_of_its_path() {
        let mut state = state(AgentStatus::Idle);
        let entry = state.agents.get_mut(&agent()).unwrap();
        entry.summary.folder = PathBuf::from(r"C:\work\project-1");
        entry.details = Loadable::Loaded(AgentDetails {
            changed_files: vec![ChangedFile {
                path: PathBuf::from(r"C:\work\project-1\src\cart.rs"),
                lines_added: 1,
                lines_removed: 0,
            }],
            ..AgentDetails::default()
        });

        let entry = &state.agents[&agent()];
        assert!(entry.has_changed(Path::new(r"src\Cart.rs")));
        assert!(!entry.has_changed(Path::new(r"src\carts.rs")));
    }

    #[test]
    fn a_daemon_that_predates_the_edits_leaves_those_of_the_loaded_messages() {
        let mut state = state(AgentStatus::Idle);
        let full = PathBuf::from("/work/project-1/src/cart.rs");
        let edit = FileEdit {
            path: full.clone(),
            old_text: "let total = 1;".to_owned(),
            new_text: "let total = 2;".to_owned(),
            texts: EditTexts::Kept,
        };
        let entry = state.agents.get_mut(&agent()).unwrap();
        entry.transcript.append(TranscriptItem {
            id: ItemId::new(1),
            parent: None,
            body: ItemBody::ToolCall(ToolCall {
                tool: "Edit".to_owned(),
                summary: "src/cart.rs".to_owned(),
                kind: None,
                input: serde_json::Value::Null,
                status: ToolCallStatus::Done,
                output: None,
                exit_code: None,
                edit: Some(edit.clone()),
            }),
        });

        open_file(&mut state, agent(), full.clone(), None);
        read_answer(
            &mut state,
            "src/cart.rs",
            Ok(ResponseBody::File {
                path: Some(full),
                text: "let total = 2;\n".to_owned(),
                edits: None,
                ignored: false,
            }),
        );

        let shown = state.agents[&agent()].files.get(Path::new("src/cart.rs"));
        let read = FileRead::Text {
            text: "let total = 2;\n".to_owned(),
            edits: vec![edit],
        };
        assert_eq!(shown, Some(&Loadable::Loaded(read)));
    }

    #[test]
    fn on_windows_a_link_with_slashes_opens_the_changed_files_tab() {
        let mut state = state(AgentStatus::Idle);
        let entry = state.agents.get_mut(&agent()).unwrap();
        entry.summary.folder = PathBuf::from(r"C:\work\project-1");
        entry.details = Loadable::Loaded(AgentDetails {
            changed_files: vec![ChangedFile {
                path: PathBuf::from(r"C:\work\project-1\src\a.rs"),
                lines_added: 1,
                lines_removed: 0,
            }],
            ..AgentDetails::default()
        });

        open_file(&mut state, agent(), PathBuf::from("src/a.rs"), None);

        let changed = state.agents[&agent()].changed_paths();
        let view = state.ui.file_view(agent()).unwrap();
        assert_eq!(view.tabs(&changed), [PathBuf::from(r"src\a.rs")]);
    }

    #[test]
    fn a_picked_file_takes_the_tab_of_the_name() {
        let mut state = state(AgentStatus::Idle);
        let picked = PathBuf::from("/work/project-1_review/src/b/widget.ts");

        open_file(&mut state, agent(), PathBuf::from("widget.ts"), Some(3));
        pick_file(
            &mut state,
            agent(),
            Path::new("widget.ts"),
            picked.clone(),
            Some(3),
        );

        let view = state.ui.file_view(agent()).unwrap();
        assert_eq!(view.tabs(&[]), [picked]);
        assert_eq!(view.line, Some(3));
    }

    #[test]
    fn only_the_shown_file_keeps_its_text() {
        let mut state = state(AgentStatus::Idle);
        let read = |state: &mut AppState, path: &str| {
            apply_response(
                state,
                &mut Drafts::default(),
                Method::AgentReadFile,
                Purpose::ReadFile {
                    agent: agent(),
                    path: PathBuf::from(path),
                    search: None,
                },
                Ok(ResponseBody::File {
                    path: Some(PathBuf::from(format!("/work/project-1/{path}"))),
                    text: format!("text of {path}"),
                    edits: Some(Vec::new()),
                    ignored: false,
                }),
                MACHINE,
            );
        };
        open_file(&mut state, agent(), PathBuf::from("a.rs"), None);
        read(&mut state, "a.rs");

        open_file(&mut state, agent(), PathBuf::from("b.rs"), None);
        read(&mut state, "c.rs");
        let held: Vec<PathBuf> = state.agents[&agent()].files.keys().cloned().collect();
        assert_eq!(held, [PathBuf::from("b.rs")]);

        close_file_view(&mut state, agent(), Dock::Side);
        assert!(state.agents[&agent()].files.is_empty());
    }

    fn read_answer(state: &mut AppState, path: &str, result: Result<ResponseBody, RequestError>) {
        apply_response(
            state,
            &mut Drafts::default(),
            Method::AgentReadFile,
            Purpose::ReadFile {
                agent: agent(),
                path: PathBuf::from(path),
                search: None,
            },
            result,
            MACHINE,
        );
    }

    #[test]
    fn a_file_opened_from_the_agent_map_shows_over_the_map() {
        let mut state = state(AgentStatus::Working);
        state.ui.selected = Some(agent());
        crate::state::agent_map::open_on_agent(&mut state, agent());
        let map = PageKey::AgentMap(agent());

        open_file(&mut state, agent(), PathBuf::from("src/lexer.rs"), Some(12));

        assert!(state.ui.file_view(agent()).is_some());
        assert!(state.ui.pages.contains(&map), "the map keeps its tab");
        assert_ne!(pages::shown_page(&state, Dock::Side), Some(map));
    }

    #[test]
    fn an_image_the_daemon_read_shows_in_the_view() {
        let mut state = state(AgentStatus::Idle);
        let image = Image {
            media_type: ImageMediaType::Jpeg,
            data: Base64::new("aGVsbG8=".to_owned()),
        };
        open_file(
            &mut state,
            agent(),
            PathBuf::from("shots/sheet05.jpg"),
            None,
        );

        read_answer(
            &mut state,
            "shots/sheet05.jpg",
            Ok(ResponseBody::Image {
                path: PathBuf::from("/work/project-1/shots/sheet05.jpg"),
                image: image.clone(),
                ignored: false,
            }),
        );

        assert_eq!(
            state.agents[&agent()].files[Path::new("shots/sheet05.jpg")],
            Loadable::Loaded(FileRead::Image(image))
        );
    }

    #[test]
    fn a_pdf_the_daemon_read_keeps_its_bytes() {
        let mut state = state(AgentStatus::Idle);
        open_file(&mut state, agent(), PathBuf::from("docs/report.pdf"), None);

        read_answer(
            &mut state,
            "docs/report.pdf",
            Ok(ResponseBody::Pdf {
                path: PathBuf::from("/work/project-1/docs/report.pdf"),
                data: Base64::new("JVBERi0=".to_owned()),
                ignored: false,
            }),
        );

        assert_eq!(
            state.agents[&agent()].files[Path::new("docs/report.pdf")],
            Loadable::Loaded(FileRead::Pdf(Arc::from(&b"%PDF-"[..])))
        );
    }

    #[test]
    fn a_pdf_not_in_base64_fails_to_read() {
        let mut state = state(AgentStatus::Idle);
        open_file(&mut state, agent(), PathBuf::from("docs/report.pdf"), None);

        read_answer(
            &mut state,
            "docs/report.pdf",
            Ok(ResponseBody::Pdf {
                path: PathBuf::from("/work/project-1/docs/report.pdf"),
                data: Base64::new("not base64!".to_owned()),
                ignored: false,
            }),
        );

        let read = &state.agents[&agent()].files[Path::new("docs/report.pdf")];
        let Loadable::Failed(message) = read else {
            panic!("{read:?}");
        };
        // The PDF card makes a sentence of it, as of the daemon's failures.
        assert!(!format::sentence(message).ends_with(".."), "{message}");
    }

    #[test]
    fn a_name_the_daemon_found_elsewhere_moves_the_view_to_the_file() {
        let mut state = state(AgentStatus::Idle);
        let name = "register-parcel.component.ts";
        let found = "/work/project-1_parcel/front/src/app/register-parcel.component.ts";
        open_file(&mut state, agent(), PathBuf::from(name), Some(249));

        read_answer(
            &mut state,
            name,
            Ok(ResponseBody::File {
                path: Some(PathBuf::from(found)),
                text: "export class RegisterParcel {}\n".to_owned(),
                edits: Some(Vec::new()),
                ignored: false,
            }),
        );

        let view = state.ui.file_view(agent()).unwrap();
        assert_eq!(
            (view.path.as_path(), view.line),
            (Path::new(found), Some(249))
        );
        let held: Vec<&PathBuf> = state.agents[&agent()].files.keys().collect();
        assert_eq!(held, [&PathBuf::from(found)]);
    }

    /// A daemon that predates the path in its answer reads only the path asked for.
    #[test]
    fn an_answer_without_its_path_shows_the_path_asked_for() {
        let mut state = state(AgentStatus::Idle);
        open_file(&mut state, agent(), PathBuf::from("src/main.rs"), None);

        read_answer(
            &mut state,
            "src/main.rs",
            Ok(ResponseBody::File {
                path: None,
                text: "fn main() {}\n".to_owned(),
                edits: None,
                ignored: false,
            }),
        );

        let view = state.ui.file_view(agent()).unwrap();
        assert_eq!(view.path, Path::new("src/main.rs"));
        let shown = state.agents[&agent()].files.get(Path::new("src/main.rs"));
        let text = "fn main() {}\n";
        assert_eq!(shown, Some(&Loadable::Loaded(FileRead::unedited(text))));
    }

    #[test]
    fn several_matches_wait_for_a_pick_and_a_miss_says_why() {
        let mut state = state(AgentStatus::Idle);
        let matches = vec![
            PathBuf::from("/work/project-1/src/a/widget.ts"),
            PathBuf::from("/work/project-1_review/src/b/widget.ts"),
        ];
        let missing = "cache.rs is not in the agent's folder or in the files it read or changed";
        let shown = |state: &AppState, path: &str| {
            state.agents[&agent()].files.get(Path::new(path)).cloned()
        };

        open_file(&mut state, agent(), PathBuf::from("widget.ts"), None);
        read_answer(
            &mut state,
            "widget.ts",
            Ok(ResponseBody::FileMatches {
                matches: matches.clone(),
            }),
        );
        assert_eq!(
            shown(&state, "widget.ts"),
            Some(Loadable::Loaded(FileRead::Choices(matches)))
        );

        open_file(&mut state, agent(), PathBuf::from("cache.rs"), None);
        let error = ErrorBody::new(ErrorCode::NotFound, missing.to_owned());
        read_answer(&mut state, "cache.rs", Err(RequestError::Failed(error)));
        assert_eq!(
            shown(&state, "cache.rs"),
            Some(Loadable::Loaded(FileRead::Missing(missing.to_owned())))
        );

        open_file(&mut state, agent(), PathBuf::from("image.png"), None);
        let error = ErrorBody::new(ErrorCode::FileUnreadable, "not text".to_owned());
        read_answer(&mut state, "image.png", Err(RequestError::Failed(error)));
        assert_eq!(
            shown(&state, "image.png"),
            Some(Loadable::Failed("not text".to_owned()))
        );
    }

    /// The agent wrote `flake.nix`, then moved it into `hosts/nixos/`.
    fn with_changed_flake(state: &mut AppState) {
        state.agents.get_mut(&agent()).unwrap().details = Loadable::Loaded(AgentDetails {
            changed_files: vec![ChangedFile {
                path: PathBuf::from("/work/project-1/flake.nix"),
                lines_added: 16,
                lines_removed: 0,
            }],
            ..AgentDetails::default()
        });
    }

    fn read_origins(state: &mut AppState) -> Vec<(PathBuf, PathOrigin)> {
        let requests = needed_requests(state).into_iter();
        let reads = requests.filter_map(|outgoing| match outgoing.request {
            Request::AgentReadFile(params) => Some((params.path, params.origin)),
            _ => None,
        });
        reads.collect()
    }

    #[test]
    fn a_changed_file_found_elsewhere_shows_where_it_may_have_moved() {
        let mut state = state(AgentStatus::Idle);
        state.ui.selected = Some(agent());
        with_changed_flake(&mut state);

        open_file(&mut state, agent(), PathBuf::from("flake.nix"), None);
        let changed = read_origins(&mut state);
        let found = ResponseBody::File {
            path: Some(PathBuf::from("/work/project-1/hosts/nixos/flake.nix")),
            text: "{ }\n".to_owned(),
            edits: Some(Vec::new()),
            ignored: false,
        };
        read_answer(&mut state, "flake.nix", Ok(found));
        let view = state.ui.file_view(agent()).unwrap();
        assert_eq!(view.path, Path::new("hosts/nixos/flake.nix"));
        assert_eq!(view.moved_from(), Some(Path::new("flake.nix")));

        open_file(&mut state, agent(), PathBuf::from("README.md"), None);
        let named = read_origins(&mut state);

        assert_eq!(changed, [(PathBuf::from("flake.nix"), PathOrigin::Changed)]);
        assert_eq!(named, [(PathBuf::from("README.md"), PathOrigin::Text)]);
        assert_eq!(state.ui.file_view(agent()).unwrap().moved_from(), None);
    }

    #[test]
    fn a_pick_among_the_namesakes_of_a_changed_file_shows_where_it_may_have_moved() {
        let mut state = state(AgentStatus::Idle);
        with_changed_flake(&mut state);
        let mut pick = |name: &str, choice: &str| {
            open_file(&mut state, agent(), PathBuf::from(name), None);
            pick_file(
                &mut state,
                agent(),
                Path::new(name),
                PathBuf::from(choice),
                None,
            );
            let view = state.ui.file_view(agent()).unwrap();
            view.moved_from().map(Path::to_owned)
        };

        let changed = pick("flake.nix", "/work/project-1/hosts/nixos/flake.nix");
        let named = pick("widget.ts", "/work/project-1/src/a/widget.ts");

        assert_eq!(changed, Some(PathBuf::from("flake.nix")));
        assert_eq!(named, None);
    }

    /// A tab kept from before a restart reads its file before the details say the agent changed
    /// it: the lookup goes by name, whichever of the two answers comes first.
    #[test]
    fn a_changed_file_looked_up_by_name_before_the_details_came_is_asked_again() {
        let matches = ResponseBody::FileMatches {
            matches: vec![
                PathBuf::from("/work/project-1/hosts/nixos/flake.nix"),
                PathBuf::from("/work/project-1_review/flake.nix"),
            ],
        };
        let mut asked = Vec::new();
        for details_first in [false, true] {
            let mut state = state(AgentStatus::Idle);
            open_file(&mut state, agent(), PathBuf::from("flake.nix"), None);
            let by_name = read_origins(&mut state);
            if details_first {
                with_changed_flake(&mut state);
            }
            read_answer(&mut state, "flake.nix", Ok(matches.clone()));
            with_changed_flake(&mut state);
            asked.push((by_name, read_origins(&mut state)));
        }

        let by_name = vec![(PathBuf::from("flake.nix"), PathOrigin::Text)];
        let changed = vec![(PathBuf::from("flake.nix"), PathOrigin::Changed)];
        assert_eq!(
            asked,
            [(by_name.clone(), changed.clone()), (by_name, changed)]
        );
    }

    /// A name looked up before the details came finds one file elsewhere: nothing says that is
    /// where the agent may have moved it, as the lookup went through more than its checkout.
    #[test]
    fn a_file_found_by_name_is_not_shown_as_where_a_changed_file_moved() {
        let mut state = state(AgentStatus::Idle);
        open_file(&mut state, agent(), PathBuf::from("flake.nix"), None);
        read_origins(&mut state);
        with_changed_flake(&mut state);
        let found = ResponseBody::File {
            path: Some(PathBuf::from("/work/project-1_review/flake.nix")),
            text: "{ }\n".to_owned(),
            edits: Some(Vec::new()),
            ignored: false,
        };

        read_answer(&mut state, "flake.nix", Ok(found));

        let view = state.ui.file_view(agent()).unwrap();
        assert_eq!(view.path, Path::new("/work/project-1_review/flake.nix"));
        assert_eq!(view.moved_from(), None);
    }

    #[test]
    fn a_move_shows_at_once_and_sends_the_request() {
        let mut state = ordered();

        let requests = move_agent(&mut state, AgentId::new(1), Some(AgentId::new(3)));

        assert_eq!(sidebar(&state), [1, 3, 2]);
        assert_eq!(
            sent_move(&requests),
            Some(MoveParams {
                agent: AgentId::new(1),
                before: Some(AgentId::new(3)),
            })
        );
        assert!(move_agent(&mut state, AgentId::new(1), Some(AgentId::new(3))).is_empty());
    }

    /// Two refused moves of one agent would leave it where the first one put it: the second
    /// puts back the position the first gave.
    #[test]
    fn a_move_while_disconnected_leaves_the_order_and_says_why() {
        let mut state = ordered();
        the_machine_mut(&mut state).connection = ConnectionState::Connecting { attempt: 2 };

        let dropped = drop_agent(&mut state, AgentId::new(1), Some(AgentId::new(3)), None);
        let pressed = move_selected(&mut state, Direction::Up);

        assert!(dropped.is_empty());
        assert!(pressed.is_empty());
        assert_eq!(sidebar(&state), [3, 2, 1]);
        let notes: Vec<&str> = state
            .ui
            .errors
            .iter()
            .map(|note| note.text.as_str())
            .collect();
        assert_eq!(
            notes,
            [
                "The agent was not moved: not connected to the daemon",
                "The agent was not moved: not connected to the daemon"
            ]
        );
    }

    #[test]
    fn a_refused_move_puts_the_agents_back_unless_an_event_moved_them() {
        let mut state = ordered();
        let mut drafts = Drafts::default();
        let refused = || {
            Err(RequestError::Failed(ErrorBody::new(
                ErrorCode::NotFound,
                "no agent 3".to_owned(),
            )))
        };

        let first = move_agent(&mut state, AgentId::new(1), Some(AgentId::new(3)));
        for outgoing in first {
            apply_response(
                &mut state,
                &mut drafts,
                Method::AgentMove,
                outgoing.purpose,
                refused(),
                MACHINE,
            );
        }
        let after_refusal = sidebar(&state);
        let second = move_agent(&mut state, AgentId::new(1), Some(AgentId::new(2)));
        if let Some(entry) = state.agents.get_mut(&AgentId::new(1)) {
            entry.summary.position = Position::new(9000);
        }
        for outgoing in second {
            apply_response(
                &mut state,
                &mut drafts,
                Method::AgentMove,
                outgoing.purpose,
                refused(),
                MACHINE,
            );
        }

        assert_eq!(after_refusal, [3, 2, 1]);
        assert_eq!(sidebar(&state), [1, 3, 2], "the event's position stays");
        assert_eq!(state.ui.errors.len(), 2);
    }

    #[test]
    fn a_row_dropped_below_the_last_one_goes_to_the_bottom() {
        let mut state = ordered();

        let to_bottom = drop_agent(&mut state, AgentId::new(3), None, None);
        let to_top = drop_agent(&mut state, AgentId::new(1), Some(AgentId::new(2)), None);

        assert_eq!(sent_move(&to_bottom).and_then(|params| params.before), None);
        assert_eq!(
            sent_move(&to_top).and_then(|params| params.before),
            Some(AgentId::new(2))
        );
        assert_eq!(sidebar(&state), [1, 2, 3]);
    }

    /// Agents 1 to 3 on this computer, and 1 and 2 of devbox's daemon, all connected.
    fn two_machines() -> (AppState, MachineId) {
        let devbox = MachineId::new(1);
        let mut state = ordered();
        let mut known = MachineState::new(DaemonLabel::ssh("devbox".to_owned()));
        known.connection = ConnectionState::Connected;
        state.machines.insert(devbox, known);
        for (id, position) in [(1, 1024), (2, 2048)] {
            let mut remote = placed(id, AgentStatus::Idle, position);
            remote.id = devbox.app_agent(AgentId::new(id));
            state.agents.insert(remote.id, AgentEntry::new(remote));
        }
        (state, devbox)
    }

    #[test]
    fn undo_on_a_server_leaves_this_computers_agent_with_the_session_alone() {
        let (mut state, devbox) = two_machines();
        let mut drafts = Drafts::default();
        let session = SessionId::new("shared".to_owned());
        let local = AgentId::new(1);
        let closed = devbox.app_agent(AgentId::new(2));
        for agent in [local, closed] {
            if let Some(entry) = state.agents.get_mut(&agent) {
                entry.summary.session = Some(session.clone());
            }
        }
        let work = ProjectKey::Kept(projects::create(&mut state, "Work"));
        projects::move_agent(&mut state, closed, &work);
        let project = |state: &AppState| projects::project_of(state, &state.agents[&local]);
        let local_project = project(&state);
        request_close(&mut state, &mut drafts, closed);
        crate::state::apply::apply(
            &mut state,
            &mut drafts,
            event(cockpit_protocol::Event::AgentRemoved {
                agent: AgentId::new(2),
            }),
            devbox,
        );

        undo_close(&mut state);
        let waits = state.ui.reopening.is_some();
        let moves = needed_requests(&mut state);

        assert!(waits, "the local agent cannot answer for the server");
        assert_eq!(sent_move(&moves), None);
        assert_eq!(project(&state), local_project);
        assert!(state.ui.reopening.is_some());
    }

    #[test]
    fn the_sidebar_heads_each_machine_with_its_own_rows_in_order() {
        let (state, devbox) = two_machines();
        let ids = |rows: &[&AgentEntry]| -> Vec<AgentId> {
            rows.iter().map(|entry| entry.id()).collect()
        };

        let groups = state.sidebar_groups();

        let keys: Vec<GroupKey> = groups.iter().map(|group| group.key.clone()).collect();
        assert_eq!(
            keys,
            [GroupKey::Machine(MACHINE), GroupKey::Machine(devbox)]
        );
        assert_eq!(
            ids(&groups[0].rows),
            [AgentId::new(3), AgentId::new(2), AgentId::new(1)]
        );
        assert_eq!(
            ids(&groups[1].rows),
            [
                devbox.app_agent(AgentId::new(2)),
                devbox.app_agent(AgentId::new(1))
            ]
        );
        let alone: Vec<GroupKey> = ordered()
            .sidebar_groups()
            .into_iter()
            .map(|group| group.key)
            .collect();
        assert_eq!(
            alone,
            [GroupKey::Machine(MACHINE)],
            "this computer alone has its panel too"
        );
    }

    #[test]
    fn an_agent_dropped_by_another_machines_row_goes_to_its_own_machines_end() {
        let (mut state, devbox) = two_machines();
        let first_on_devbox = devbox.app_agent(AgentId::new(2));
        let last_on_devbox = devbox.app_agent(AgentId::new(1));

        let below = drop_agent(&mut state, AgentId::new(3), Some(first_on_devbox), None);
        let above = drop_agent(&mut state, last_on_devbox, Some(AgentId::new(1)), None);

        let moved = |outgoing: &[Outgoing]| match outgoing.first().map(|outgoing| &outgoing.request)
        {
            Some(Request::AgentMove(params)) => Some(params.before),
            _ => None,
        };
        assert_eq!(moved(&below), Some(None), "below this computer's last row");
        assert_eq!(
            moved(&above),
            Some(Some(first_on_devbox)),
            "above devbox's first row"
        );
    }

    /// Split by machine, in the app's order this computer's agents 1, 2 and 3 alternate with
    /// devbox's 1 and 2. The sidebar lists this computer's 1, 2 and 3, then devbox's 1 and 2.
    fn split_by_machine() -> (AppState, [AgentId; 5]) {
        let (mut state, devbox) = two_machines();
        state.prefs.sidebar.group_by = GroupBy::Project;
        state.prefs.sidebar.project_split = ProjectSplit::ByMachine;
        let there = |id| devbox.app_agent(AgentId::new(id));
        let here = AgentId::new;
        for agent in [here(1), there(1), here(2), there(2), here(3)] {
            grouping::move_in_app_order(&mut state, agent, None);
        }
        let rows = [here(1), here(2), here(3), there(1), there(2)];
        assert_eq!(shown_ids(&state), rows);
        (state, rows)
    }

    fn shown_ids(state: &AppState) -> Vec<AgentId> {
        state
            .sidebar_agents()
            .iter()
            .map(|entry| entry.id())
            .collect()
    }

    #[test]
    fn split_by_machine_a_drop_on_a_machine_below_puts_the_row_at_its_machines_bottom() {
        let (mut state, [a1, a2, a3, d1, d2]) = split_by_machine();

        drop_agent(&mut state, a1, Some(d2), None);

        assert_eq!(shown_ids(&state), [a2, a3, a1, d1, d2]);
    }

    #[test]
    fn split_by_machine_a_drop_on_a_machine_above_puts_the_row_at_its_machines_top() {
        let (mut state, [a1, a2, a3, d1, d2]) = split_by_machine();

        drop_agent(&mut state, d2, Some(a3), None);

        assert_eq!(shown_ids(&state), [a1, a2, a3, d2, d1]);
    }

    #[test]
    fn split_by_machine_a_drop_at_the_groups_end_puts_the_row_at_its_machines_bottom() {
        let (mut state, [a1, a2, a3, d1, d2]) = split_by_machine();

        drop_agent(&mut state, a1, None, Some(&ProjectKey::None));

        assert_eq!(shown_ids(&state), [a2, a3, a1, d1, d2]);
    }

    /// Selects devbox's agent 2, in `/srv/shop`.
    fn devbox_selected(state: &mut AppState, devbox: MachineId) {
        let shop = devbox.app_agent(AgentId::new(2));
        if let Some(entry) = state.agents.get_mut(&shop) {
            entry.summary.folder = PathBuf::from("/srv/shop");
        }
        state.ui.selected = Some(shop);
    }

    /// This computer's agent 3 started last.
    #[test]
    fn the_new_agent_page_opens_where_the_selected_agent_runs() {
        let (mut state, devbox) = two_machines();
        devbox_selected(&mut state, devbox);
        if let Some(entry) = state.agents.get_mut(&AgentId::new(3)) {
            entry.summary.started_at = Timestamp::from_unix_millis(90_000);
        }
        let mut drafts = Drafts::default();

        open_new_agent(&mut state, &mut drafts);
        let asked = crate::state::needed_requests(&mut state);

        assert!(matches!(
            state.ui.pages.new_agent(),
            Some(form) if form.machine == devbox
        ));
        assert_eq!(drafts.folder(FieldOwner::NewAgent), "/srv/shop");
        assert!(
            asked
                .iter()
                .any(|outgoing| outgoing.request == Request::SessionsList && outgoing.to == devbox),
            "the page lists devbox's past sessions: {asked:?}"
        );
    }

    #[test]
    fn without_a_selection_the_new_agent_page_opens_where_the_last_agent_started() {
        let (mut state, devbox) = two_machines();
        if let Some(entry) = state.agents.get_mut(&devbox.app_agent(AgentId::new(2))) {
            entry.summary.started_at = Timestamp::from_unix_millis(90_000);
            entry.summary.folder = PathBuf::from("/srv/shop");
        }
        state.ui.selected = None;
        let mut drafts = Drafts::default();

        open_new_agent(&mut state, &mut drafts);

        assert!(matches!(
            state.ui.pages.new_agent(),
            Some(form) if form.machine == devbox
        ));
        assert_eq!(drafts.folder(FieldOwner::NewAgent), "/srv/shop");
    }

    /// Devbox's agent 1 started after the selected agent 2, so devbox last used its folder.
    #[test]
    fn the_folder_follows_the_machine_picked_unless_it_was_typed() {
        let (mut state, devbox) = two_machines();
        devbox_selected(&mut state, devbox);
        if let Some(entry) = state.agents.get_mut(&devbox.app_agent(AgentId::new(1))) {
            entry.summary.started_at = Timestamp::from_unix_millis(90_000);
        }
        let mut drafts = Drafts::default();
        open_new_agent(&mut state, &mut drafts);

        let to_this = pick_new_agent_machine(&mut state, &mut drafts, MACHINE);
        let this_folder = drafts.folder(FieldOwner::NewAgent).to_owned();
        let back = pick_new_agent_machine(&mut state, &mut drafts, devbox);
        drafts.folder_mut(FieldOwner::NewAgent).text = "/srv/typed".to_owned();
        let typed = pick_new_agent_machine(&mut state, &mut drafts, MACHINE);

        assert!(this_folder.starts_with("/work/project-"), "{this_folder}");
        assert_eq!(to_this, Some(this_folder));
        assert_eq!(back.as_deref(), Some("/srv/shop"));
        assert_eq!(typed, None);
        assert_eq!(drafts.folder(FieldOwner::NewAgent), "/srv/typed");
    }

    #[test]
    fn a_pick_closes_the_machine_dropdown_even_on_the_machine_picked_already() {
        let (mut state, devbox) = two_machines();
        let mut drafts = Drafts::default();
        open_new_agent(&mut state, &mut drafts);
        let open_menu = |state: &mut AppState| {
            with_new_agent_form(state, |form| form.menu = Some(FormMenu::Machine));
        };
        let menu = |state: &AppState| state.ui.pages.new_agent().and_then(|form| form.menu);

        open_menu(&mut state);
        pick_new_agent_machine(&mut state, &mut drafts, devbox);
        let after_a_change = menu(&state);
        open_menu(&mut state);
        pick_new_agent_machine(&mut state, &mut drafts, devbox);

        assert_eq!((after_a_change, menu(&state)), (None, None));
    }

    /// A click on a notification selects another agent and leaves the page open. Devbox's
    /// agent 1 started after the agent selected at opening, so devbox last used its folder.
    #[test]
    fn the_folder_still_follows_the_machine_after_another_agent_is_selected() {
        let (mut state, devbox) = two_machines();
        devbox_selected(&mut state, devbox);
        if let Some(entry) = state.agents.get_mut(&devbox.app_agent(AgentId::new(1))) {
            entry.summary.started_at = Timestamp::from_unix_millis(90_000);
        }
        let mut drafts = Drafts::default();
        open_new_agent(&mut state, &mut drafts);
        select_agent(&mut state, AgentId::new(1));

        let to_this = pick_new_agent_machine(&mut state, &mut drafts, MACHINE);
        let back = pick_new_agent_machine(&mut state, &mut drafts, devbox);

        assert!(to_this.is_some_and(|folder| folder.starts_with("/work/project-")));
        assert_eq!(back.as_deref(), Some("/srv/shop"));
    }

    /// This computer's agent 1 runs in billing's `/work/project-1`, devbox's in `/srv/billing`.
    #[test]
    fn a_machine_switch_puts_the_picked_project_s_folder_on_the_new_machine() {
        let (mut state, devbox) = two_machines();
        devbox_selected(&mut state, devbox);
        let billing = Repository::from_remote("github.com/acme/billing");
        for agent in [AgentId::new(1), devbox.app_agent(AgentId::new(1))] {
            if let Some(entry) = state.agents.get_mut(&agent) {
                entry.summary.repository = Some(billing.clone());
            }
        }
        if let Some(entry) = state.agents.get_mut(&devbox.app_agent(AgentId::new(1))) {
            entry.summary.folder = PathBuf::from("/srv/billing");
        }
        let mut drafts = Drafts::default();
        open_new_agent(&mut state, &mut drafts);

        let picked =
            pick_new_agent_project(&mut state, &mut drafts, ProjectKey::Repository(billing));
        let switched = pick_new_agent_machine(&mut state, &mut drafts, MACHINE);

        assert_eq!(picked.as_deref(), Some("/srv/billing"));
        assert_eq!(switched.as_deref(), Some("/work/project-1"));
    }

    /// "No project" starts the agent where you say: the field stays, and every folder lists.
    /// Devbox's `/srv/shop` is in billing, so another pick would leave it.
    #[test]
    fn picking_no_project_leaves_the_folder_and_the_list() {
        let (mut state, devbox) = two_machines();
        devbox_selected(&mut state, devbox);
        if let Some(entry) = state.agents.get_mut(&devbox.app_agent(AgentId::new(2))) {
            entry.summary.repository = Some(Repository::from_remote("github.com/acme/billing"));
        }
        let mut drafts = Drafts::default();
        open_new_agent(&mut state, &mut drafts);
        let every = projects::recent_folders(&state, devbox, None).len();

        let picked = pick_new_agent_project(&mut state, &mut drafts, ProjectKey::None);

        assert_eq!(picked, None);
        assert_eq!(drafts.folder(FieldOwner::NewAgent), "/srv/shop");
        assert_eq!(
            projects::recent_folders(&state, devbox, Some(&ProjectKey::None)).len(),
            every
        );
    }

    #[test]
    fn the_new_agent_page_opens_on_this_computer_when_the_agent_s_machine_does_not_answer() {
        let (mut state, devbox) = two_machines();
        devbox_selected(&mut state, devbox);
        if let Some(known) = state.machines.get_mut(devbox) {
            known.connection = ConnectionState::Connecting { attempt: 2 };
        }
        let mut drafts = Drafts::default();

        open_new_agent(&mut state, &mut drafts);

        assert!(matches!(
            state.ui.pages.new_agent(),
            Some(form) if form.machine == MACHINE
        ));
        assert!(
            drafts
                .folder(FieldOwner::NewAgent)
                .starts_with("/work/project-")
        );
    }

    #[test]
    fn a_new_agent_starts_on_the_machine_picked_with_its_default_profile() {
        let (mut state, devbox) = two_machines();
        let mut drafts = Drafts::default();
        open_new_agent(&mut state, &mut drafts);
        drafts.folder_mut(FieldOwner::NewAgent).text = "/srv/shop".to_owned();

        pick_new_agent_machine(&mut state, &mut drafts, devbox);
        let asked = crate::state::needed_requests(&mut state);
        let started = start_agent(&mut state, &drafts);

        assert!(
            asked
                .iter()
                .any(|outgoing| outgoing.request == Request::SessionsList && outgoing.to == devbox),
            "the page lists devbox's past sessions"
        );
        let [
            Outgoing {
                request: Request::AgentStart(params),
                to,
                ..
            },
        ] = started.as_slice()
        else {
            panic!("expected a start, got {started:?}");
        };
        assert_eq!(*to, devbox);
        assert_eq!(params.profile, ProfileId::DEFAULT);
    }

    #[test]
    fn a_machine_picked_for_a_new_agent_is_asked_for_its_sign_ins() {
        let (mut state, devbox) = two_machines();
        let mut drafts = Drafts::default();
        if let Some(known) = state.machines.get_mut(devbox) {
            known.profiles = vec![Profile {
                id: ProfileId::DEFAULT,
                name: "Default".to_owned(),
                folder: PathBuf::from("/home/dev/.claude"),
                credentials: CredentialSource::SignIn,
                harness: HarnessKind::ClaudeCode,
                program: None,
                model_server: None,
                model_server_login: ModelServerLogin::Placeholder,
            }];
            known.sign_ins.checked_at = Some(SystemTime::UNIX_EPOCH);
        }
        open_new_agent(&mut state, &mut drafts);

        pick_new_agent_machine(&mut state, &mut drafts, devbox);
        let asked = crate::state::needed_requests(&mut state);

        assert!(
            asked
                .iter()
                .any(|outgoing| outgoing.request == Request::ProfilesList && outgoing.to == devbox),
            "{asked:?}"
        );
    }

    #[test]
    fn a_machine_that_does_not_answer_cannot_be_picked() {
        let (mut state, devbox) = two_machines();
        let mut drafts = Drafts::default();
        open_new_agent(&mut state, &mut drafts);
        if let Some(known) = state.machines.get_mut(devbox) {
            known.connection = ConnectionState::Connecting { attempt: 2 };
        }

        pick_new_agent_machine(&mut state, &mut drafts, devbox);

        assert!(matches!(
            state.ui.pages.new_agent(),
            Some(form) if form.machine == MACHINE
        ));
    }

    #[test]
    fn a_servers_agent_is_followed_while_this_computer_does_not_answer() {
        let (mut state, devbox) = two_machines();
        let remote = devbox.app_agent(AgentId::new(2));
        the_machine_mut(&mut state).connection = ConnectionState::Connecting { attempt: 3 };
        state.ui.selected = Some(remote);

        let asked = crate::state::needed_requests(&mut state);
        let hidden = set_mcp_hidden(&mut state, "notes", true);

        assert!(asked.iter().any(|outgoing| matches!(
            &outgoing.request,
            Request::AgentHistory(params) if params.agent == remote
        )));
        assert_eq!(hidden.first().map(|outgoing| outgoing.to), Some(devbox));
        assert!(
            state
                .machines
                .get(devbox)
                .unwrap()
                .settings
                .hidden_mcp_servers
                .contains("notes")
        );
        assert!(the_machine(&state).settings.hidden_mcp_servers.is_empty());
    }

    #[test]
    fn a_closed_servers_agent_comes_back_on_its_machine() {
        let (mut state, devbox) = two_machines();
        let remote = devbox.app_agent(AgentId::new(2));
        state.ui.closed = Some(ClosedAgent {
            serial: 1,
            agent: remote,
            title: "Release notes".to_owned(),
            session: Some(SessionId::new("session-9".to_owned())),
            profile: ProfileId::DEFAULT,
            before: None,
            project: None,
        });

        let reopened = undo_close(&mut state);

        assert_eq!(reopened.first().map(|outgoing| outgoing.to), Some(devbox));
    }

    #[test]
    fn a_machine_folds_and_unfolds() {
        let (mut state, devbox) = two_machines();

        toggle_machine(&mut state, devbox);
        let folded = state.ui.folded_machines.contains(&devbox);
        toggle_machine(&mut state, devbox);

        assert!(folded);
        assert!(state.ui.folded_machines.is_empty());
    }

    #[test]
    fn alt_arrows_move_the_selected_agent_one_row() {
        let mut state = ordered();

        let up = move_selected(&mut state, Direction::Up);
        let after_up = sidebar(&state);
        let at_top = move_selected(&mut state, Direction::Up);
        move_selected(&mut state, Direction::Down);
        let down = move_selected(&mut state, Direction::Down);

        assert_eq!(
            sent_move(&up).and_then(|params| params.before),
            Some(AgentId::new(3))
        );
        assert_eq!(after_up, [2, 3, 1]);
        assert!(at_top.is_empty());
        assert_eq!(sent_move(&down).and_then(|params| params.before), None);
        assert_eq!(sidebar(&state), [3, 1, 2]);
    }

    /// Agents 3, 2 and 1 from the top, with agent 2 working and the sidebar showing idle agents.
    #[test]
    fn moves_go_past_the_rows_the_filter_hides_and_leave_them_in_place() {
        let mut state = ordered();
        if let Some(entry) = state.agents.get_mut(&AgentId::new(3)) {
            entry.summary.status = AgentStatus::Idle;
        }
        show_only_status(&mut state, AgentStatus::Idle);
        state.ui.selected = Some(AgentId::new(3));

        let down = move_selected(&mut state, Direction::Down);
        let after_down = ids(&state.agents_in_order());
        let dropped = drop_agent(&mut state, AgentId::new(1), None, None);
        state.ui.selected = Some(AgentId::new(2));
        let hidden = move_selected(&mut state, Direction::Up);

        assert_eq!(sent_move(&down).and_then(|params| params.before), None);
        assert_eq!(after_down, [2, 1, 3]);
        assert_eq!(
            sent_move(&dropped).and_then(|params| params.before),
            None,
            "below the last row it shows"
        );
        assert_eq!(ids(&state.agents_in_order()), [2, 3, 1]);
        assert!(hidden.is_empty(), "the hidden selected agent stays");
    }

    #[test]
    fn the_splitter_keeps_a_share_of_the_window_and_double_click_resets_it() {
        let mut state = state(AgentStatus::Idle);
        let default = state.prefs.file_view.share();

        set_file_view_share(&mut state, 0.437_512_3);
        assert_eq!(state.prefs.file_view.width_share, Some(0.4375));

        for refused in [0.0, 1.0, -0.2, f64::NAN, f64::INFINITY] {
            set_file_view_share(&mut state, refused);
            assert_eq!(state.prefs.file_view.share(), 0.4375, "{refused}");
        }

        reset_file_view_share(&mut state);
        assert_eq!(state.prefs.file_view.width_share, None);
        assert_eq!(state.prefs.file_view.share(), default);
    }

    #[test]
    fn the_sidebar_splitter_keeps_a_width_and_double_click_resets_it() {
        let mut state = state(AgentStatus::Idle);

        set_sidebar_width(&mut state, 311.6);
        assert_eq!(state.prefs.sidebar.width, Some(312));

        for refused in [199.4, 480.6, -5.0, 1e9, f64::NAN, f64::INFINITY] {
            set_sidebar_width(&mut state, refused);
            assert_eq!(state.prefs.sidebar.width, Some(312), "{refused}");
        }

        reset_sidebar_width(&mut state);
        assert_eq!(state.prefs.sidebar.width, None);
        assert_eq!(state.prefs.sidebar.width(), prefs::DEFAULT_SIDEBAR_WIDTH);
    }

    #[test]
    fn blocks_fold_when_floating_and_open_as_badges_beside_the_file_view() {
        let mut state = state(AgentStatus::Idle);

        let requests = toggle_block(&mut state, agent(), Block::Mcp);
        assert!(state.ui.open_blocks.contains(&Block::Mcp));
        assert_eq!(
            requests.first().map(|outgoing| outgoing.request.method()),
            Some(Method::AgentMcpStatus)
        );

        toggle_block(&mut state, agent(), Block::Tasks);
        assert!(!state.ui.open_blocks.contains(&Block::Tasks));

        open_file(&mut state, agent(), PathBuf::from("a.rs"), None);
        toggle_block(&mut state, agent(), Block::Running);
        assert_eq!(state.ui.badge, Some(Block::Running));
        toggle_block(&mut state, agent(), Block::Running);
        assert_eq!(state.ui.badge, None);
    }

    #[test]
    fn hiding_a_server_sends_the_new_settings() {
        let mut state = state(AgentStatus::Idle);

        let requests = set_mcp_hidden(&mut state, "search", true);

        assert!(
            the_machine(&state)
                .settings
                .hidden_mcp_servers
                .contains("search")
        );
        assert_eq!(
            requests.first().map(|outgoing| &outgoing.request),
            Some(&Request::SettingsSet(the_machine(&state).settings.clone()))
        );
    }

    #[test]
    fn the_switcher_filters_and_opens_the_highlighted_agent() {
        let mut state = state_with(vec![
            summary(1, AgentStatus::Idle),
            summary(2, AgentStatus::Working),
            summary(3, AgentStatus::Idle),
        ]);
        let mut drafts = Drafts::default();
        toggle_switcher(&mut state, &mut drafts);
        switcher_query(&mut drafts, "project".to_owned());

        switcher_move(&state, &mut drafts, Direction::Down);
        switcher_move(&state, &mut drafts, Direction::Down);
        switcher_move(&state, &mut drafts, Direction::Down);
        switcher_pick(&mut state, &drafts, None);

        assert_eq!(state.ui.selected, Some(AgentId::new(3)));
        assert_eq!(state.ui.dialog, None);
    }

    #[test]
    fn the_pointer_moves_the_switcher_highlight_within_the_listed_agents() {
        let mut state = state_with(vec![
            summary(1, AgentStatus::Idle),
            summary(2, AgentStatus::Working),
            summary(3, AgentStatus::Idle),
        ]);
        let mut drafts = Drafts::default();
        toggle_switcher(&mut state, &mut drafts);

        switcher_point(&state, &mut drafts, 2);
        assert_eq!(drafts.switcher.highlighted, 2);
        switcher_move(&state, &mut drafts, Direction::Up);
        assert_eq!(drafts.switcher.highlighted, 1);

        // A row the narrowed list no longer has: the pointer was on the old list.
        switcher_query(&mut drafts, "project-3".to_owned());
        switcher_point(&state, &mut drafts, 2);
        assert_eq!(drafts.switcher.highlighted, 0);

        switcher_pick(&mut state, &drafts, None);
        assert_eq!(state.ui.selected, Some(AgentId::new(3)));
    }

    #[test]
    fn a_new_agent_takes_the_name_typed_and_a_blank_one_lets_the_daemon_name_it() {
        let title_with = |name: &str| {
            let mut state = state(AgentStatus::Idle);
            let mut drafts = Drafts::default();
            open_new_agent(&mut state, &mut drafts);
            drafts.new_agent.name = name.to_owned();
            match start_agent(&mut state, &drafts).first() {
                Some(Outgoing {
                    request: Request::AgentStart(params),
                    ..
                }) => params.title.clone(),
                other => panic!("expected a start, got {other:?}"),
            }
        };

        assert_eq!(
            title_with("  Lexer columns "),
            Some("Lexer columns".to_owned())
        );
        assert_eq!(title_with("   "), None);
        assert_eq!(title_with(""), None);
    }

    #[test]
    fn starting_an_agent_sends_the_form_once() {
        let mut state = state(AgentStatus::Idle);
        let mut drafts = Drafts::default();
        open_new_agent(&mut state, &mut drafts);
        drafts.new_agent.prompt.text = "Fix the flaky test".to_owned();
        with_new_agent_form(&mut state, |form| form.mode = Some(PermissionMode::Plan));

        let first = start_agent(&mut state, &drafts);
        let second = start_agent(&mut state, &drafts);

        let Some(Outgoing {
            request: Request::AgentStart(params),
            ..
        }) = first.first()
        else {
            panic!("expected a start, got {first:?}");
        };
        assert_eq!(params.folder, PathBuf::from("/work/project-1"));
        assert_eq!(params.mode, Some(PermissionMode::Plan));
        assert_eq!(
            params.prompt.as_ref().map(|prompt| prompt.text.as_str()),
            Some("Fix the flaky test")
        );
        assert!(second.is_empty());
    }

    /// The daemon takes only an absolute folder: a relative one stays in the field, and the page
    /// says why, rather than the daemon's refusal arriving as a note.
    #[test]
    fn start_agent_keeps_a_relative_folder_in_the_field() {
        let mut state = state(AgentStatus::Idle);
        let mut drafts = Drafts::default();
        open_new_agent(&mut state, &mut drafts);

        let cases = [
            ("~sam", folder_field::WHOLE_PATH),
            ("work/shop", folder_field::WHOLE_PATH),
            ("~", folder_field::HOME_UNKNOWN),
        ];
        for (relative, error) in cases {
            drafts.folder_mut(FieldOwner::NewAgent).text = relative.to_owned();

            let started = start_agent(&mut state, &drafts);

            assert!(started.is_empty(), "{relative}: {started:?}");
            let form = state.ui.pages.new_agent().expect("the page is open");
            assert_eq!(form.error.as_deref(), Some(error), "{relative}");
            assert!(!form.starting, "{relative}");
            assert_eq!(drafts.folder(FieldOwner::NewAgent), relative);
        }
    }

    #[test]
    fn start_agent_expands_the_home_folder() {
        let mut state = state(AgentStatus::Idle);
        the_machine_mut(&mut state).home = Some(PathBuf::from("/home/dev"));
        let mut drafts = Drafts::default();
        open_new_agent(&mut state, &mut drafts);
        drafts.folder_mut(FieldOwner::NewAgent).text = "~/shop".to_owned();

        let started = start_agent(&mut state, &drafts);

        let [
            Outgoing {
                request: Request::AgentStart(params),
                ..
            },
        ] = started.as_slice()
        else {
            panic!("expected a start, got {started:?}");
        };
        assert_eq!(params.folder, PathBuf::from("/home/dev/shop"));
    }

    /// A first message of images alone still goes, as the composer's would.
    #[test]
    fn the_first_message_carries_its_images() {
        let mut state = state(AgentStatus::Idle);
        let mut drafts = Drafts::default();
        open_new_agent(&mut state, &mut drafts);
        let image = Image {
            media_type: ImageMediaType::Png,
            data: Base64::encode(b"screenshot"),
        };
        drafts.new_agent.prompt.images = vec![image.clone()];

        let started = start_agent(&mut state, &drafts);

        let prompt = started
            .first()
            .and_then(|outgoing| match &outgoing.request {
                Request::AgentStart(params) => params.prompt.clone(),
                _ => None,
            });
        assert_eq!(
            prompt,
            Some(Prompt {
                text: String::new(),
                images: vec![image]
            })
        );
    }

    #[test]
    fn the_new_agent_form_copies_the_selected_agent_else_the_last_one_started() {
        // The last agent started has the lower id, so that the order of the ids cannot pass for
        // the order of the starts.
        let mut older = summary(2, AgentStatus::Idle);
        older.model = Some("claude-haiku-4-5".to_owned());
        older.effort = Some(Effort::Low);
        older.mode = PermissionMode::Default;
        let mut last = summary(1, AgentStatus::Exited);
        last.model = Some("claude-opus-5-5[1m]".to_owned());
        last.effort = Some(Effort::Xhigh);
        last.mode = PermissionMode::AcceptEdits;
        last.started_at = Timestamp::from_unix_millis(90_000);
        let mut state = state_with(vec![last, older]);
        let opened = |state: &mut AppState| {
            open_new_agent(state, &mut Drafts::default());
            let opened = match state.ui.pages.new_agent() {
                Some(form) => (form.model.clone(), form.effort, form.mode),
                None => panic!("expected the new agent page"),
            };
            pages::close(state, PageKey::NewAgent);
            opened
        };

        let unselected = opened(&mut state);
        state.ui.selected = Some(AgentId::new(2));
        let selected = opened(&mut state);

        assert_eq!(
            unselected,
            (
                Some("opus".to_owned()),
                Some(Effort::Xhigh),
                Some(PermissionMode::AcceptEdits)
            )
        );
        assert_eq!(
            selected,
            (
                Some("haiku".to_owned()),
                Some(Effort::Low),
                Some(PermissionMode::Default)
            )
        );
    }

    /// A Codex agent of the profile Side selected, beside the Claude Code profile Main.
    fn with_codex_agent() -> AppState {
        let mut codex = summary(1, AgentStatus::Idle);
        codex.harness = HarnessKind::Codex;
        codex.profile = ProfileId::new(1);
        codex.model = Some("gpt-example".to_owned());
        codex.effort = Some(Effort::Ultra);
        codex.mode = PermissionMode::Auto;
        codex.session = Some(SessionId::new("thread-1".to_owned()));
        let mut state = state_with(vec![codex]);
        let known = the_machine_mut(&mut state);
        known.connection = ConnectionState::Connected;
        known.profiles = vec![
            profile_of(HarnessKind::ClaudeCode, 0, "Main"),
            profile_of(HarnessKind::Codex, 1, "Side"),
        ];
        state.ui.selected = Some(AgentId::new(1));
        state
    }

    fn form_choices(state: &AppState) -> (Option<String>, Option<Effort>, Option<PermissionMode>) {
        match state.ui.pages.new_agent() {
            Some(form) => (form.model.clone(), form.effort, form.mode),
            None => panic!("expected the new agent page"),
        }
    }

    /// A Codex agent on "opus" fails its first turn, and Claude Code refuses "ultra". Codex has no
    /// plan mode.
    #[test]
    fn the_new_agent_form_gives_each_harness_choices_it_takes() {
        let mut state = with_codex_agent();
        let mut drafts = Drafts::default();
        open_new_agent(&mut state, &mut drafts);
        let copied = form_choices(&state);

        profiles::pick_new_agent_profile(&mut state, &mut drafts, ProfileId::DEFAULT);
        let claude = form_choices(&state);
        with_new_agent_form(&mut state, |form| {
            form.effort = Some(Effort::Max);
            form.mode = Some(PermissionMode::Plan);
        });
        profiles::pick_new_agent_profile(&mut state, &mut drafts, ProfileId::DEFAULT);
        let same = form_choices(&state);
        profiles::pick_new_agent_profile(&mut state, &mut drafts, ProfileId::new(1));
        let codex = form_choices(&state);

        let auto = Some(PermissionMode::Auto);
        let opus = Some("opus".to_owned());
        let model = Some("gpt-example".to_owned());
        assert_eq!(copied, (model, Some(Effort::Ultra), auto));
        assert_eq!(claude, (opus.clone(), None, auto));
        assert_eq!(same, (opus, Some(Effort::Max), Some(PermissionMode::Plan)));
        assert_eq!(codex, (None, None, Some(PermissionMode::Default)));
    }

    /// Two logins to Codex may have other models, and a model may lack a level another has.
    #[test]
    fn the_new_agent_form_keeps_a_model_only_for_a_profile_that_has_it() {
        let mut state = model_menu::tests::listed_state();
        if let Some(entry) = state.agents.get_mut(&AgentId::new(1)) {
            entry.summary.effort = Some(Effort::Ultra);
            entry.summary.effort_source = EffortSource::Chosen;
        }
        let lab = profile_of(HarnessKind::Codex, 2, "Lab");
        the_machine_mut(&mut state).profiles.push(lab);
        let mut drafts = Drafts::default();
        open_new_agent(&mut state, &mut drafts);
        let copied = form_choices(&state);

        profiles::pick_new_agent_profile(&mut state, &mut drafts, ProfileId::new(1));
        let same = form_choices(&state);
        profiles::pick_new_agent_profile(&mut state, &mut drafts, ProfileId::new(2));
        let other = form_choices(&state);

        let mode = Some(PermissionMode::Default);
        let large = Some("model-large".to_owned());
        assert_eq!(copied, (large, Some(Effort::Ultra), mode));
        assert_eq!(same, copied);
        assert_eq!(other, (None, None, mode));
    }

    #[test]
    fn a_machine_whose_profile_has_another_harness_takes_its_own_choices() {
        let mut state = with_codex_agent();
        let devbox = MachineId::new(1);
        let mut known = MachineState::new(DaemonLabel::ssh("devbox".to_owned()));
        known.connection = ConnectionState::Connected;
        known.profiles = vec![profile_of(HarnessKind::ClaudeCode, 0, "Main")];
        state.machines.insert(devbox, known);
        let mut drafts = Drafts::default();
        open_new_agent(&mut state, &mut drafts);

        pick_new_agent_machine(&mut state, &mut drafts, devbox);

        assert_eq!(
            form_choices(&state),
            (Some("opus".to_owned()), None, Some(PermissionMode::Auto))
        );
    }

    /// An older daemon lists no past session of Codex, so nothing brings the conversation back.
    #[test]
    fn closing_an_agent_that_cannot_come_back_asks_first_and_offers_no_undo() {
        let mut state = with_codex_agent();
        let mut drafts = Drafts::default();
        the_machine_mut(&mut state).harnesses = vec![HarnessInfo {
            kind: HarnessKind::Codex,
            capabilities: vec![Capability::PlanUsage],
        }];
        if let Some(entry) = state.agents.get_mut(&AgentId::new(1)) {
            entry.summary.turns = 3;
        }

        let asked = request_close(&mut state, &mut drafts, AgentId::new(1));
        let dialog = state.ui.dialog.clone();
        close_agent(&mut state, &mut drafts, AgentId::new(1));

        assert!(asked.is_empty());
        assert_eq!(dialog, Some(Dialog::CloseAgent(AgentId::new(1))));
        assert_eq!(state.ui.closed.map(|closed| closed.session), Some(None));
    }

    #[test]
    fn a_harness_with_past_sessions_and_an_agent_without_a_turn_close_at_once() {
        let mut past_sessions = with_codex_agent();
        the_machine_mut(&mut past_sessions).harnesses = vec![HarnessInfo {
            kind: HarnessKind::Codex,
            capabilities: vec![Capability::PastSessions],
        }];
        if let Some(entry) = past_sessions.agents.get_mut(&AgentId::new(1)) {
            entry.summary.turns = 3;
        }
        let mut no_turn = with_codex_agent();
        the_machine_mut(&mut no_turn).harnesses = vec![HarnessInfo {
            kind: HarnessKind::Codex,
            capabilities: Vec::new(),
        }];

        for state in [&mut past_sessions, &mut no_turn] {
            let requests = request_close(state, &mut Drafts::default(), AgentId::new(1));

            assert_eq!(sent_close(&requests), Some(AgentId::new(1)));
        }
        let undo = past_sessions.ui.closed.and_then(|closed| closed.session);
        assert_eq!(undo, Some(SessionId::new("thread-1".to_owned())));
    }

    /// Codex tells its context by itself, and refuses the request with an error.
    #[test]
    fn the_usage_card_of_a_codex_agent_asks_nothing() {
        let mut state = with_codex_agent();

        let requests = toggle_usage(&mut state, AgentId::new(1));

        assert!(requests.is_empty(), "{requests:?}");
        assert_eq!(state.ui.popover, Some(Popover::Usage));
        assert!(!state.agents[&AgentId::new(1)].context_loading);
    }

    #[test]
    fn the_new_agent_form_starts_on_opus_and_auto_without_an_agent_or_a_known_model() {
        let mut state = state_with(Vec::new());
        open_new_agent(&mut state, &mut Drafts::default());
        let Some(form) = state.ui.pages.new_agent() else {
            panic!("expected the new agent page, got {:?}", state.ui.pages);
        };
        assert_eq!(
            (form.model.as_deref(), form.effort, form.mode),
            (Some("opus"), None, Some(PermissionMode::Auto))
        );

        let mut unknown = summary(1, AgentStatus::Idle);
        unknown.model = Some("claude-mythical-1".to_owned());
        let mut state = state_with(vec![unknown]);
        open_new_agent(&mut state, &mut Drafts::default());
        let Some(form) = state.ui.pages.new_agent() else {
            panic!("expected the new agent page, got {:?}", state.ui.pages);
        };
        assert_eq!(form.model.as_deref(), Some("opus"));
        assert_eq!(form.mode, Some(PermissionMode::Default));
    }

    /// Ctrl+N then Enter would otherwise start an agent that runs everything without
    /// asking, in a mode the page never offers.
    #[test]
    fn the_new_agent_form_carries_over_only_a_mode_it_offers_other_than_plan() {
        let carried = |mode| {
            let mut last = summary(1, AgentStatus::Idle);
            last.mode = mode;
            let mut state = state_with(vec![last]);
            open_new_agent(&mut state, &mut Drafts::default());
            match state.ui.pages.new_agent() {
                Some(form) => form.mode,
                None => panic!("expected the new agent page"),
            }
        };

        assert_eq!(
            carried(PermissionMode::BypassPermissions),
            Some(PermissionMode::Auto)
        );
        assert_eq!(carried(PermissionMode::DontAsk), Some(PermissionMode::Auto));
        assert_eq!(carried(PermissionMode::Plan), Some(PermissionMode::Auto));
        assert_eq!(carried(PermissionMode::Auto), Some(PermissionMode::Auto));
    }

    #[test]
    fn opening_the_open_new_agent_page_keeps_its_form() {
        let mut state = state(AgentStatus::Idle);
        let mut drafts = Drafts::default();
        open_new_agent(&mut state, &mut drafts);
        drafts.new_agent.prompt.text = "Fix the flaky test".to_owned();
        with_new_agent_form(&mut state, |form| form.effort = Some(Effort::Max));

        open_new_agent(&mut state, &mut drafts);

        assert_eq!(drafts.new_agent.prompt.text, "Fix the flaky test");
        assert!(matches!(
            state.ui.pages.new_agent(),
            Some(form) if form.effort == Some(Effort::Max)
        ));
    }

    #[test]
    fn the_start_tab_focuses_the_folder_field_until_it_holds_a_folder() {
        let mut empty = state_with(Vec::new());
        let mut empty_drafts = Drafts::default();
        open_new_agent(&mut empty, &mut empty_drafts);
        let mut recent = state(AgentStatus::Idle);
        let mut recent_drafts = Drafts::default();
        open_new_agent(&mut recent, &mut recent_drafts);
        let mut spaces = Drafts::default();
        spaces.folder_mut(FieldOwner::NewAgent).text = "  ".to_owned();

        assert_eq!(start_focus(&empty_drafts), StartField::Folder);
        assert_eq!(
            recent_drafts.folder(FieldOwner::NewAgent),
            "/work/project-1"
        );
        assert_eq!(start_focus(&recent_drafts), StartField::Message);
        assert_eq!(start_focus(&spaces), StartField::Folder);
    }

    #[test]
    fn the_start_tab_beside_profiles_focuses_the_field_its_folder_calls_for() {
        let mut state = state_with(Vec::new());
        let mut drafts = Drafts::default();
        open_new_agent(&mut state, &mut drafts);
        let before = start_focus(&drafts);
        drafts.folder_mut(FieldOwner::NewAgent).text = "/work/calc".to_owned();

        profiles::open_profiles(&mut state, None);
        let both_open = state.ui.pages.new_agent().is_some() && state.ui.pages.profiles().is_some();
        pages::close(&mut state, PageKey::Profiles);

        assert_eq!(before, StartField::Folder);
        assert!(both_open, "the new agent page stays open beside Profiles");
        assert!(state.ui.pages.new_agent().is_some());
        assert_eq!(start_focus(&drafts), StartField::Message);
    }

    /// Ctrl+N then opens the page as it was, not empty.
    #[test]
    fn ctrl_k_leaves_the_new_agent_page_open_with_what_it_holds() {
        let mut state = state(AgentStatus::Idle);
        let mut drafts = Drafts::default();
        open_new_agent(&mut state, &mut drafts);
        drafts.folder_mut(FieldOwner::NewAgent).text = "/work/calc".to_owned();
        drafts.new_agent.prompt.text = "Fix the flaky test".to_owned();

        toggle_switcher(&mut state, &mut drafts);
        open_new_agent(&mut state, &mut drafts);

        assert!(state.ui.pages.new_agent().is_some());
        assert_eq!(
            (
                drafts.folder(FieldOwner::NewAgent),
                drafts.new_agent.prompt.text.as_str()
            ),
            ("/work/calc", "Fix the flaky test")
        );
    }

    #[test]
    fn each_opening_of_the_new_agent_page_lists_the_sessions_again() {
        let mut state = state(AgentStatus::Idle);
        open_new_agent(&mut state, &mut Drafts::default());
        let first = needed_requests(&mut state);
        apply_response(
            &mut state,
            &mut Drafts::default(),
            Method::SessionsList,
            Purpose::Sessions,
            Ok(ResponseBody::Sessions {
                sessions: Vec::new(),
                totals: None,
            }),
            MACHINE,
        );
        pages::close(&mut state, PageKey::NewAgent);

        open_new_agent(&mut state, &mut Drafts::default());
        let second = needed_requests(&mut state);

        let lists = |requests: &[Outgoing]| {
            requests
                .iter()
                .filter(|outgoing| outgoing.request == Request::SessionsList)
                .count()
        };
        assert_eq!((lists(&first), lists(&second)), (1, 1));
    }

    fn past_session(id: &str, title: &str, folder: &str, minutes_ago: u64) -> PastSession {
        PastSession {
            id: SessionId::new(id.to_owned()),
            title: title.to_owned(),
            folder: PathBuf::from(folder),
            last_activity: Timestamp::from_unix_millis(10_000_000 - minutes_ago * 60_000),
            turns: 4,
            first_prompt: None,
            profile: ProfileId::DEFAULT,
        }
    }

    #[test]
    fn a_session_only_a_fork_names_is_one_to_resume() {
        let mut fork = summary(1, AgentStatus::Idle);
        fork.session = Some(SessionId::new("lexer".to_owned()));
        fork.session_use = SessionUse::Fork;
        let mut state = state_with(vec![fork]);
        the_machine_mut(&mut state).sessions = Loadable::Loaded(vec![past_session(
            "lexer",
            "Speed up the lexer",
            "/work/parser",
            30,
        )]);

        let listed: Vec<&str> = resumable_sessions(&state, "", None)
            .iter()
            .map(|session| session.id.as_str())
            .collect();

        assert_eq!(listed, ["lexer"]);
    }

    #[test]
    fn the_session_search_filters_by_title_and_folder_and_resumes_the_highlighted_one() {
        let mut running = summary(1, AgentStatus::Idle);
        running.session = Some(SessionId::new("running".to_owned()));
        let mut state = state_with(vec![running]);
        let mut drafts = Drafts::default();
        open_new_agent(&mut state, &mut drafts);
        the_machine_mut(&mut state).sessions = Loadable::Loaded(vec![
            past_session("lexer", "Speed up the lexer", "/work/parser", 30),
            past_session("running", "Fix the parser", "/work/parser", 5),
            past_session("docs", "Rewrite the error page", "/work/docs-site", 60),
            past_session("columns", "Parser columns", "/work/tools", 10),
        ]);
        let ids = |state: &AppState, query: &str| -> Vec<String> {
            resumable_sessions(state, query, None)
                .iter()
                .map(|session| session.id.as_str().to_owned())
                .collect()
        };

        assert_eq!(ids(&state, ""), ["columns", "lexer", "docs"]);
        assert_eq!(ids(&state, "PARSER"), ["columns", "lexer"]);
        assert_eq!(ids(&state, "docs-site"), ["docs"]);
        assert!(ids(&state, "nothing like it").is_empty());

        session_query(&mut drafts, "parser".to_owned(), Instant::now());
        session_move(&state, &mut drafts, Direction::Down);
        session_move(&state, &mut drafts, Direction::Down);
        let requests = session_pick(&mut state, &drafts, None);

        assert_eq!(
            requests.first().map(|outgoing| &outgoing.request),
            Some(&Request::SessionsResume(SessionResumeParams {
                session: SessionId::new("lexer".to_owned()),
                profile: ProfileId::DEFAULT,
            }))
        );
        session_query(&mut drafts, "nothing like it".to_owned(), Instant::now());
        assert_eq!(drafts.new_agent.sessions.highlighted, 0);
    }

    #[test]
    fn the_pointer_moves_the_session_highlight_within_the_listed_sessions() {
        let mut state = state_with(Vec::new());
        let mut drafts = Drafts::default();
        open_new_agent(&mut state, &mut drafts);
        the_machine_mut(&mut state).sessions = Loadable::Loaded(vec![
            past_session("lexer", "Speed up the lexer", "/work/parser", 30),
            past_session("docs", "Rewrite the error page", "/work/docs-site", 60),
            past_session("columns", "Parser columns", "/work/tools", 10),
        ]);

        session_point(&state, &mut drafts, 2);
        assert_eq!(drafts.new_agent.sessions.highlighted, 2);
        session_move(&state, &mut drafts, Direction::Up);
        assert_eq!(drafts.new_agent.sessions.highlighted, 1);

        // A row the narrowed list no longer has: the pointer was on the old list.
        session_query(&mut drafts, "parser".to_owned(), Instant::now());
        session_point(&state, &mut drafts, 1);
        session_point(&state, &mut drafts, 2);
        assert_eq!(drafts.new_agent.sessions.highlighted, 1);

        let requests = session_pick(&mut state, &drafts, None);
        assert_eq!(
            requests.first().map(|outgoing| &outgoing.request),
            Some(&Request::SessionsResume(SessionResumeParams {
                session: SessionId::new("lexer".to_owned()),
                profile: ProfileId::DEFAULT,
            }))
        );
    }

    #[test]
    fn the_context_loads_from_the_opening_of_the_usage_card_to_its_answer() {
        let mut state = state(AgentStatus::Idle);
        let loading = |state: &AppState| {
            state
                .agents
                .get(&agent())
                .is_some_and(|entry| entry.context_loading)
        };

        let requests = toggle_usage(&mut state, agent());
        assert!(loading(&state));

        let Some(Outgoing { purpose, .. }) = requests.into_iter().next() else {
            panic!("expected a context usage request");
        };
        apply_response(
            &mut state,
            &mut Drafts::default(),
            Method::AgentContextUsage,
            purpose,
            Err(cockpit_client::RequestError::Disconnected),
            MACHINE,
        );
        assert!(!loading(&state));
    }

    #[test]
    fn loading_older_items_asks_before_the_first_one() {
        let mut state = state(AgentStatus::Idle);
        if let Some(entry) = state.agents.get_mut(&agent()) {
            entry.transcript.merge_page(HistoryPage {
                items: vec![TranscriptItem {
                    id: ItemId::new(50),
                    parent: None,
                    body: ItemBody::Notice {
                        text: "compacted".to_owned(),
                        detail: None,
                        kind: NoticeKind::Plain,
                    },
                }],
                older_items: OlderItems::Exist,
                ancestors: Vec::new(),
            });
        }

        let requests = load_older(&mut state, agent());

        let Some(Outgoing {
            request: Request::AgentHistory(params),
            ..
        }) = requests.first()
        else {
            panic!("expected a history request, got {requests:?}");
        };
        assert_eq!(params.before, Some(ItemId::new(50)));
        assert!(load_older(&mut state, agent()).is_empty());
    }

    #[test]
    fn selecting_another_agent_closes_the_stop_dialog_of_the_first() {
        let mut state = state_with(vec![
            summary(1, AgentStatus::Working),
            summary(2, AgentStatus::Working),
        ]);
        state.ui.dialog = Some(Dialog::StopAgent(agent()));

        select_agent(&mut state, agent());
        let same_agent = state.ui.dialog.clone();
        select_agent(&mut state, AgentId::new(2));

        assert_eq!(same_agent, Some(Dialog::StopAgent(agent())));
        assert_eq!(state.ui.dialog, None);
    }

    #[test]
    fn the_stop_dialog_closes_once_its_agent_has_no_turn_left() {
        let mut state = state_with(vec![summary(1, AgentStatus::Working)]);
        state.ui.dialog = Some(Dialog::StopAgent(agent()));

        follow_stop_dialog(&mut state);
        let while_working = state.ui.dialog.clone();
        state.agents.get_mut(&agent()).unwrap().summary.status = AgentStatus::Idle;
        follow_stop_dialog(&mut state);

        assert_eq!(while_working, Some(Dialog::StopAgent(agent())));
        assert_eq!(state.ui.dialog, None);
    }

    #[test]
    fn the_stop_dialog_closes_once_only_a_subagent_waits_that_cannot_stop() {
        for (task, stays) in [(None, false), (Some("session-2"), true)] {
            let mut state = acp_state_with_a_waiting_subagent(task);
            state.ui.dialog = Some(Dialog::StopAgent(agent()));

            follow_stop_dialog(&mut state);

            assert_eq!(state.ui.dialog.is_some(), stays);
        }
    }

    #[test]
    fn the_stop_dialog_stops_the_agent_and_keeps_the_choice_of_asking_again() {
        let mut state = state_with(vec![summary(1, AgentStatus::Working)]);
        state.ui.dialog = Some(Dialog::StopAgent(agent()));

        let sent = stop_from_dialog(&mut state, agent(), EscStop::AtOnce);

        assert!(matches!(
            sent.as_slice(),
            [Outgoing {
                request: Request::AgentInterrupt(AgentParams { agent: stopped }),
                ..
            }] if *stopped == agent()
        ));
        assert_eq!(state.ui.dialog, None);
        assert_eq!(state.prefs.chat.esc_stop, EscStop::AtOnce);
    }

    /// The program's own menus hold its settings: a row here would say that it has none.
    #[test]
    fn the_menu_of_an_acp_agent_has_no_row_for_the_settings_of_the_app() {
        let mut state = acp_state("opencode acp", vec![summary(1, AgentStatus::Idle)]);
        state.ui.selected = Some(agent());
        let mut drafts = Drafts::default();

        open_menu(&mut state, &mut drafts, "");
        let entries = open_palette_entries(&state, &drafts, agent());

        assert!(entries.contains(&PaletteEntry::Action(MenuAction::Rename)));
        for setting in [MenuAction::Model, MenuAction::Effort, MenuAction::Mode] {
            assert!(
                !entries.contains(&PaletteEntry::Action(setting)),
                "{setting:?}"
            );
        }
    }

    #[test]
    fn an_export_names_the_program_of_an_acp_agent() {
        let mut state = acp_state("opencode acp", vec![summary(1, AgentStatus::Idle)]);
        let mut drafts = Drafts::default();
        let answer = TranscriptItem {
            id: ItemId::new(1),
            parent: None,
            body: ItemBody::AssistantText {
                markdown: "Done.".to_owned(),
                sent_at: None,
            },
        };
        state
            .agents
            .get_mut(&agent())
            .unwrap()
            .transcript
            .append(answer);

        let entry = MenuPick::Action(MenuAction::ExportConversation);
        let picked = pick_entry(&mut state, &mut drafts, agent(), entry);

        let copied = "# Agent 1\n\n## opencode\n\nDone.\n".to_owned();
        assert_eq!(picked.window, Some(WindowAction::Copy(copied)));
    }
}
