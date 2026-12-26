//! The keyboard shortcuts of R4-parts, resolved against the state. The page's script decides
//! which key presses reach here (`bridge`), so typing in a field is never taken over.

use cockpit_protocol::{
    AgentId, AllowOnce, ApprovalDecision, ItemId, PlanDecision, PromptDelivery,
};
use serde::Deserialize;

use super::actions::{self, Direction, Step};
use super::app_state::{AgentEntry, AppState};
use super::docks::Dock;
use super::drafts::Drafts;
use super::find::{self, FindPane};
use super::pages::PageKey;
use super::requests::Outgoing;
use super::transcript::{Waiting, WaitingKind};
use super::ui_state::{Dialog, PaletteOrigin, Popover, Travel};
use super::utf16_offset::Utf16Offset;
use super::{
    agent_map, blocks_view, composer, file_quotes, file_reread, file_tree, open_file, profiles,
    quotes, reopen_files, terminals, to_handle,
};
use crate::keymap::{Chord, Command, HeldModifiers};
use crate::prefs::EscStop;

/// `KeyboardEvent.key` values.
const KEY_ESCAPE: &str = "Escape";
pub(super) const KEY_ENTER: &str = "Enter";
const KEY_TAB: &str = "Tab";
pub(super) const KEY_UP: &str = "ArrowUp";
pub(super) const KEY_DOWN: &str = "ArrowDown";
pub(super) const KEY_LEFT: &str = "ArrowLeft";
pub(super) const KEY_RIGHT: &str = "ArrowRight";
/// Reloads the page in the webview: the page script takes it everywhere, whatever runs it.
pub const PAGE_RELOAD_KEY: &str = "F5";

/// The letters that answer an approval or a plan.
pub(super) const KEY_YES: &str = "y";
pub(super) const KEY_NO: &str = "n";
pub const ANSWER_KEYS: [&str; 2] = [KEY_YES, KEY_NO];

/// A key press the page's script passes on.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct KeyPress {
    pub key: String,
    pub ctrl: bool,
    pub shift: bool,
    pub alt: bool,
    pub meta: bool,
    pub target: KeyTarget,
    /// The composer's text when the key went to it, which may hold a keystroke the draft has not
    /// received yet.
    #[serde(default)]
    pub composer_text: String,
    /// The pane the focus is in, whose find Ctrl+F opens and Esc closes.
    #[serde(default)]
    pub pane: FindPane,
    /// The page's selection, with a command's shortcut: Ctrl+F looks for it.
    #[serde(default)]
    pub selection: String,
    /// The key went to a find's field: Esc there closes the find.
    #[serde(default)]
    pub in_find: bool,
    /// A dialog of the app's own covers the shared views, as one of `UiState::dialog` would. The
    /// app sets it, not the page. Esc under it goes to [`escape_under_cover`].
    #[serde(skip)]
    pub covered: bool,
    /// The page the key went to, as its tab names it (`PageKey::to_page`): the focus is in one of
    /// the docks' pages.
    #[serde(default)]
    pub page: Option<String>,
    /// The approval, question or plan whose waiting card in the chat has the focus.
    #[serde(default)]
    pub card: Option<ItemId>,
}

impl KeyPress {
    /// The page the key went to.
    pub fn in_page(&self) -> Option<PageKey> {
        self.page.as_deref().and_then(PageKey::from_page)
    }

    pub fn is_escape(&self) -> bool {
        self.key == KEY_ESCAPE
    }
}

/// Esc with nothing left open: the selected agent's turn stops, at once or after the dialog that
/// Settings asks for. An agent with no turn to stop is left alone.
fn stop_on_escape(state: &mut AppState) -> Vec<Outgoing> {
    let Some(agent) = state.ui.selected else {
        return Vec::new();
    };
    if !actions::has_turn(state, agent) || composer::stop_refusal(state, agent).is_some() {
        return Vec::new();
    }
    match state.prefs.chat.esc_stop {
        EscStop::Ask => {
            state.ui.dialog = Some(Dialog::StopAgent(agent));
            Vec::new()
        }
        EscStop::AtOnce => actions::interrupt(state, agent),
    }
}

/// Runs the command a shortcut is bound to. The page script passes a shortcut on only where its
/// command reaches (`Command::reach`).
fn run(
    state: &mut AppState,
    drafts: &mut Drafts,
    command: Command,
    press: &KeyPress,
) -> Vec<Outgoing> {
    let target = press.target;
    let no_dialog = state.ui.dialog.is_none() && !press.covered && press.page.is_none();
    match command {
        Command::Switcher => actions::toggle_switcher(state, drafts),
        Command::NewAgent => actions::open_new_agent(state, drafts),
        Command::OpenFile if !press.covered => open_file::toggle(state, drafts),
        Command::FilesPane => file_tree::toggle_pane(state),
        Command::Terminal => {
            terminals::toggle_pane(state);
        }
        Command::Blocks => blocks_view::toggle(state),
        Command::AgentMap => agent_map::toggle(state),
        Command::Find if no_dialog => find::open(state, drafts, press.pane, &press.selection),
        // Asks to close the selected agent, and confirms when asked.
        Command::CloseAgent => {
            return match (&state.ui.dialog, state.ui.selected) {
                (Some(Dialog::CloseAgent(agent)), _) => actions::close_agent(state, drafts, *agent),
                (None, Some(agent)) if no_dialog => actions::request_close(state, drafts, agent),
                (Some(_) | None, _) => Vec::new(),
            };
        }
        Command::MarkToHandle if no_dialog => return to_handle::cycle_selected(state),
        Command::Rename if no_dialog => actions::rename_key(state, drafts),
        // The page script takes the talk key itself, for its press and its release.
        Command::Talk => {}
        Command::ReloadFile => {
            if let Some(agent) = state.ui.selected {
                file_reread::reread(state, agent);
                if let Some(entry) = state.agents.get_mut(&agent) {
                    file_tree::refresh(&mut entry.tree);
                    entry.git.refresh();
                }
            }
        }
        // It shows the files over a page, so an open page does not hold it back.
        Command::ReopenFiles if state.ui.dialog.is_none() && !press.covered => {
            reopen_files::reopen(state);
        }
        Command::FileBack if no_dialog && target == KeyTarget::Page => {
            actions::travel_selected(state, Travel::Back)
        }
        Command::FileForward if no_dialog && target == KeyTarget::Page => {
            actions::travel_selected(state, Travel::Forward)
        }
        // From anywhere but a text field other than the composer.
        Command::MoveUp if no_dialog && target != KeyTarget::Field => {
            return actions::move_selected(state, Direction::Up);
        }
        Command::MoveDown if no_dialog && target != KeyTarget::Field => {
            return actions::move_selected(state, Direction::Down);
        }
        Command::OpenFile
        | Command::Find
        | Command::MarkToHandle
        | Command::Rename
        | Command::MoveUp
        | Command::MoveDown
        | Command::ReopenFiles
        | Command::FileBack
        | Command::FileForward => {}
    }
    Vec::new()
}

/// Where the key went.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum KeyTarget {
    Composer,
    /// Another text field: only the shortcuts with Ctrl, and Esc.
    Field,
    /// No text field has the focus.
    Page,
}

pub fn handle_key(state: &mut AppState, drafts: &mut Drafts, press: &KeyPress) -> Vec<Outgoing> {
    let command = press.ctrl || press.meta;
    let held = HeldModifiers {
        ctrl: command,
        alt: press.alt,
        shift: press.shift,
    };
    let bound = Chord::of(&press.key, held).and_then(|chord| state.prefs.keys.command(&chord));
    if let Some(bound) = bound {
        return run(state, drafts, bound, press);
    }
    // Esc closes what is open first. Only then does it stop a busy agent, and by default after a
    // dialog, so that an Esc meant to close something never cuts a turn short.
    if press.key == KEY_ESCAPE {
        if press.covered {
            escape_under_cover(state, drafts);
            return Vec::new();
        }
        // In a pop-out window's page, Esc closes the menu that window draws, else what is open
        // in the page: what the main window shows stays.
        if let Some(page) = press.in_page()
            && let Some(Dock::Window(id)) = state.ui.pages.dock_of(&page)
        {
            if state.ui.popover_window() == Some(id) {
                state.ui.close_popover();
            } else {
                state.ui.close_page_step(page);
            }
            return Vec::new();
        }
        // The comment field closes first, and alone: a dialog behind it stays.
        let shown = file_quotes::shown_field(state, drafts);
        if quotes::cancel(drafts, shown) {
            return Vec::new();
        }
        // In a page, Esc closes what is open there, and never the page nor a turn.
        if let Some(page) = press.in_page() {
            if !state.ui.close_all() {
                state.ui.close_page_step(page);
            }
            return Vec::new();
        }
        keep_palette_dismissed(state, drafts);
        // What the pages hold stays: Esc there closes it (`KeyPress.page`).
        if state.ui.close_overlays() {
            return Vec::new();
        }
        // In a text field, such as a search, Esc never stops an agent. A find's own field closes
        // its find.
        if press.target == KeyTarget::Field {
            if press.in_find {
                find::close_on_escape(state, press.pane);
            }
            return Vec::new();
        }
        if find::close_on_escape(state, press.pane) {
            return Vec::new();
        }
        return stop_on_escape(state);
    }
    // The map takes its keys from anywhere in its page.
    if let Some(page @ PageKey::AgentMap(_)) = press.in_page() {
        if command || press.alt {
            return Vec::new();
        }
        state.ui.pages.focus(page);
        return agent_map::press(state, &press.key);
    }
    // The chat's keys stay out of a page.
    if press.page.is_some() {
        return Vec::new();
    }
    // Alt+Enter in the composer queues the message until the turn ends.
    let queues = press.alt && !command && !press.shift && press.key == KEY_ENTER;
    if queues
        && press.target == KeyTarget::Composer
        && state.ui.dialog.is_none()
        && !press.covered
        && let Some(agent) = state.ui.selected
    {
        let typed = Some(press.composer_text.clone());
        return actions::send_prompt(state, drafts, agent, typed, PromptDelivery::Queue);
    }
    if command || press.alt {
        return Vec::new();
    }
    let Some(agent) = state.ui.selected else {
        return Vec::new();
    };
    match press.target {
        KeyTarget::Composer => composer_key(state, drafts, agent, press),
        KeyTarget::Page if state.ui.dialog.is_none() && !press.covered => {
            page_key(state, drafts, agent, press)
        }
        KeyTarget::Page | KeyTarget::Field => Vec::new(),
    }
}

/// Esc while a dialog of the app's own covers the shared views. What closes before a dialog closes
/// first, as under one of the shared dialogs: the comment field, then an overlay that closes
/// alone. Otherwise every overlay closes, and the app's dialog with them: returns whether it does.
pub fn escape_under_cover(state: &mut AppState, drafts: &mut Drafts) -> bool {
    let shown = file_quotes::shown_field(state, drafts);
    if quotes::cancel(drafts, shown) {
        return false;
    }
    keep_palette_dismissed(state, drafts);
    if state.ui.close_one_step() {
        return false;
    }
    state.ui.close_all();
    true
}

/// Closes the palette of the "/" word being typed, for the rest of that word.
pub fn dismiss_typed_palette(state: &mut AppState, drafts: &mut Drafts) {
    keep_palette_dismissed(state, drafts);
    state
        .ui
        .popover
        .take_if(|open| *open == Popover::Palette(PaletteOrigin::Typed));
}

/// A palette opened by typing stays closed for the rest of its "/" word.
fn keep_palette_dismissed(state: &AppState, drafts: &mut Drafts) {
    if state.ui.popover == Some(Popover::Palette(PaletteOrigin::Typed))
        && let (Some(agent), Some(word)) = (state.ui.selected, drafts.palette.word)
    {
        drafts.palette_dismissed.insert(agent, word.start);
    }
}

/// A key outside text fields: it answers the waiting card, or with nothing waiting, Enter
/// presses the sign-in card's "Send the message again".
fn page_key(
    state: &mut AppState,
    drafts: &mut Drafts,
    agent: AgentId,
    press: &KeyPress,
) -> Vec<Outgoing> {
    let waits = state
        .agents
        .get(&agent)
        .is_some_and(|entry| entry.transcript.waiting().is_some());
    if !waits && press.key == KEY_ENTER {
        return profiles::send_again(state, agent);
    }
    card_key(state, drafts, agent, press).unwrap_or_default()
}

fn composer_key(
    state: &mut AppState,
    drafts: &mut Drafts,
    agent: AgentId,
    press: &KeyPress,
) -> Vec<Outgoing> {
    if state.ui.popover == Some(Popover::Palette(PaletteOrigin::Typed)) {
        match press.key.as_str() {
            // Shift+Enter adds a line, which the page does itself.
            KEY_ENTER if press.shift => return Vec::new(),
            KEY_UP => actions::palette_move(state, drafts, agent, Direction::Up),
            KEY_DOWN => actions::palette_move(state, drafts, agent, Direction::Down),
            // Opened by typing, the palette lists commands alone. A pick puts one in the
            // composer, which already has the focus the pick asks the window for.
            KEY_ENTER | KEY_TAB => {
                sync_composer_text(state, drafts, agent, &press.composer_text);
                let typed_open = state.ui.popover == Some(Popover::Palette(PaletteOrigin::Typed));
                let loading = state
                    .agents
                    .get(&agent)
                    .is_some_and(AgentEntry::commands_loading);
                // The commands on their way go before the reloads listed already.
                if typed_open && loading {
                    return Vec::new();
                }
                if typed_open && actions::palette_has_entries(state, drafts, agent) {
                    let picked = if press.key == KEY_TAB {
                        actions::palette_complete(state, drafts, agent)
                    } else {
                        actions::palette_pick(state, drafts, agent, None)
                    };
                    return picked.requests;
                }
                // With no command to pick, Enter sends the message as typed.
                if typed_open && press.key == KEY_ENTER {
                    state.ui.popover = None;
                }
            }
            _ => {}
        }
        // The text the key saw closed the palette: only Enter goes on, to send it.
        if press.key != KEY_ENTER {
            return Vec::new();
        }
    }
    if press.composer_text.is_empty() {
        match card_key(state, drafts, agent, press) {
            Some(answered) => return answered,
            None if press.key != KEY_ENTER => return Vec::new(),
            None => {}
        }
    }
    if press.key == KEY_ENTER && !press.shift {
        let typed = Some(press.composer_text.clone());
        return actions::send_prompt(state, drafts, agent, typed, PromptDelivery::Steer);
    }
    Vec::new()
}

/// The draft can lag a keystroke behind the composer: a key that acts on the typed text first
/// gives the draft the text the key saw. The same text leaves the palette's highlight in place.
fn sync_composer_text(state: &mut AppState, drafts: &mut Drafts, agent: AgentId, text: &str) {
    let draft = drafts.draft(agent).map(|draft| draft.text.as_str());
    if draft == Some(text) {
        return;
    }
    // A key press carries no caret: the end of the text stands in for it.
    let caret = Utf16Offset::end_of(text);
    if let Some(change) = actions::composer_input(state, drafts, agent, text.to_owned(), caret) {
        actions::change_palette(state, agent, change);
    }
}

/// Y and N answer an approval or a plan. 1 to 9 pick an option of the question on screen, Left
/// and Right show another question, and Enter sends the answers or shows the next question.
/// They answer the card that has the focus, else the last card to wait. `None` when the key does
/// nothing to that card.
fn card_key(
    state: &AppState,
    drafts: &mut Drafts,
    agent: AgentId,
    press: &KeyPress,
) -> Option<Vec<Outgoing>> {
    let key = press.key.as_str();
    let letter = key.to_lowercase();
    let transcript = &state.agents.get(&agent)?.transcript;
    let waiting = match press.card {
        Some(card) => transcript.waiting_at(card),
        None => transcript.waiting(),
    }?;
    match (waiting.kind, letter.as_str()) {
        (WaitingKind::Approval | WaitingKind::Plan, letter) => {
            letter_answer(agent, waiting, letter)
        }
        (WaitingKind::Question, _) if key == KEY_ENTER => {
            actions::enter_on_question(state, drafts, agent, waiting.item)
        }
        (WaitingKind::Question, _) if key == KEY_LEFT || key == KEY_RIGHT => {
            let step = if key == KEY_RIGHT {
                Step::Next
            } else {
                Step::Previous
            };
            actions::step_question(state, drafts, agent, waiting.item, step);
            Some(Vec::new())
        }
        (WaitingKind::Question, digit) => {
            let number = digit.parse::<usize>().ok()?;
            actions::pick_by_number(state, drafts, agent, waiting.item, number);
            Some(Vec::new())
        }
    }
}

/// Of Y and N, those that answer a card that waits.
pub fn answer_letters(waiting: &Waiting) -> Vec<&'static str> {
    let mut letters = ANSWER_KEYS.to_vec();
    letters.retain(|letter| takes_letter(waiting, letter));
    letters
}

/// Y never picks for good what the program does not allow just once.
fn takes_letter(waiting: &Waiting, letter: &str) -> bool {
    match waiting.kind {
        WaitingKind::Approval if letter == KEY_YES => waiting.allow_once == AllowOnce::Offered,
        WaitingKind::Approval | WaitingKind::Plan => ANSWER_KEYS.contains(&letter),
        WaitingKind::Question => false,
    }
}

/// What Y or N answers to a card that waits. `None` when the card takes no such answer.
pub(super) fn letter_answer(
    agent: AgentId,
    waiting: Waiting,
    letter: &str,
) -> Option<Vec<Outgoing>> {
    if !takes_letter(&waiting, letter) {
        return None;
    }
    let Waiting { pending, kind, .. } = waiting;
    let yes = letter == KEY_YES;
    match kind {
        WaitingKind::Approval => {
            let decision = if yes {
                ApprovalDecision::Allow
            } else {
                ApprovalDecision::Deny
            };
            Some(actions::answer_approval(agent, pending, decision))
        }
        WaitingKind::Plan => {
            let decision = if yes {
                PlanDecision::AcceptEdits
            } else {
                PlanDecision::KeepPlanning
            };
            Some(actions::answer_plan(agent, pending, decision))
        }
        WaitingKind::Question => None,
    }
}

#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};
    use std::slice;

    use cockpit_protocol::{
        AgentDetails, AgentStatus, Answer, AnswerState, Approval, AskedQuestion, Base64,
        CommandKind, Decline, FreeText, Image, ImageMediaType, ItemBody, ItemId, Method, PendingId,
        Question, QuestionOption, Request, Requirement, Selection, SignInWait, SlashCommand,
        TranscriptItem,
    };
    use serde_json::Value;

    use super::*;
    use crate::state::SettingsView;
    use crate::state::agent_map::MapMenu;
    use crate::state::app_state::{ConnectionState, Loadable};
    use crate::state::file_quotes::LinePick;
    use crate::state::fixtures::{
        acp_state_with_a_waiting_subagent, state_with, summary, the_machine_mut,
    };
    use crate::state::pages::{self, Page};
    use crate::state::projects::RuleKind;
    use crate::state::ui_state::Dialog;

    fn press(key: &str, target: KeyTarget) -> KeyPress {
        KeyPress {
            key: key.to_owned(),
            ctrl: false,
            shift: false,
            alt: false,
            meta: false,
            target,
            composer_text: String::new(),
            pane: FindPane::Chat,
            selection: String::new(),
            covered: false,
            in_find: false,
            page: None,
            card: None,
        }
    }

    /// A key that went to the page of `key`.
    fn in_page(page: PageKey, key: &str, target: KeyTarget) -> KeyPress {
        KeyPress {
            page: Some(page.to_page()),
            ..press(key, target)
        }
    }

    fn ctrl(key: &str) -> KeyPress {
        KeyPress {
            ctrl: true,
            ..press(key, KeyTarget::Field)
        }
    }

    fn state(status: AgentStatus, body: Option<ItemBody>) -> AppState {
        let mut state = state_with(vec![summary(1, status)]);
        the_machine_mut(&mut state).connection = ConnectionState::Connected;
        state.ui.selected = Some(AgentId::new(1));
        if let (Some(body), Some(entry)) = (body, state.agents.get_mut(&AgentId::new(1))) {
            entry.transcript.append(TranscriptItem {
                id: ItemId::new(3),
                parent: None,
                body,
            });
        }
        state
    }

    fn approval() -> ItemBody {
        approval_with(AllowOnce::Offered)
    }

    fn approval_with(allow_once: AllowOnce) -> ItemBody {
        ItemBody::Approval(Approval {
            pending: PendingId::new("request-3".to_owned()),
            tool: "Bash".to_owned(),
            summary: "cargo test".to_owned(),
            input: Value::Null,
            edit: None,
            reason: None,
            answer: AnswerState::Waiting,
            tool_call: None,
            always: Vec::new(),
            allow_once,
        })
    }

    fn question() -> ItemBody {
        questions(1)
    }

    /// A card of `count` one-choice questions, each with the options "Unit" and "All".
    fn questions(count: usize) -> ItemBody {
        let asked = AskedQuestion {
            header: "Scope".to_owned(),
            text: "Which tests?".to_owned(),
            options: vec![
                QuestionOption {
                    label: "Unit".to_owned(),
                    description: String::new(),
                },
                QuestionOption {
                    label: "All".to_owned(),
                    description: String::new(),
                },
            ],
            selection: Selection::Single,
            requirement: Requirement::Required,
            free_text: FreeText::Accepted,
            default_answer: None,
        };
        ItemBody::Question(Question {
            pending: PendingId::new("request-3".to_owned()),
            questions: vec![asked; count],
            answer: AnswerState::Waiting,
            decline: Decline::Unavailable,
        })
    }

    fn sent_answer(requests: &[Outgoing]) -> Option<&Answer> {
        match &requests.first()?.request {
            Request::AgentAnswer(params) => Some(&params.answer),
            _ => None,
        }
    }

    #[test]
    fn the_map_takes_its_keys_and_y_answers_its_selected_subagents_approval() {
        use cockpit_protocol::{
            Subagent, SubagentRun, SubagentStatus, Timestamp, ToolCall, ToolCallStatus,
        };

        use crate::state::agent_map::MapRow;

        let mut drafts = Drafts::default();
        let mut state = state(AgentStatus::NeedsYou, None);
        let subagent = ItemId::new(2);
        let call = ToolCall {
            tool: "Agent".to_owned(),
            summary: "Clean up".to_owned(),
            kind: None,
            input: Value::Null,
            status: ToolCallStatus::Running,
            output: None,
            exit_code: None,
            edit: None,
        };
        if let Some(entry) = state.agents.get_mut(&AgentId::new(1)) {
            entry.transcript.append(TranscriptItem {
                id: subagent,
                parent: None,
                body: ItemBody::Subagent(call),
            });
            entry.transcript.append(TranscriptItem {
                id: ItemId::new(3),
                parent: Some(subagent),
                body: approval(),
            });
            entry.details = Loadable::Loaded(AgentDetails {
                subagents: vec![Subagent {
                    item: subagent,
                    parent: None,
                    description: "Clean up".to_owned(),
                    agent_type: None,
                    run: SubagentRun::Foreground,
                    status: SubagentStatus::NeedsYou,
                    started_at: Timestamp::from_unix_millis(0),
                    ended_at: None,
                    tokens: None,
                    tool_calls: 1,
                    last_tool: None,
                    error: None,
                    turn: 1,
                    task: None,
                }],
                ..AgentDetails::default()
            });
        }

        let map = PageKey::AgentMap(AgentId::new(1));
        let selected = |state: &AppState| agent_map::shown_map(state).map(|view| view.selected);

        handle_key(&mut state, &mut drafts, &ctrl("m"));
        let on_the_agent = handle_key(&mut state, &mut drafts, &in_page(map, "y", KeyTarget::Page));
        handle_key(
            &mut state,
            &mut drafts,
            &press("ArrowDown", KeyTarget::Composer),
        );
        let outside_the_map = selected(&state);
        handle_key(
            &mut state,
            &mut drafts,
            &in_page(map, "ArrowDown", KeyTarget::Field),
        );
        let answered = handle_key(&mut state, &mut drafts, &in_page(map, "y", KeyTarget::Page));

        assert!(on_the_agent.is_empty(), "the agent's row has no card");
        assert_eq!(
            outside_the_map,
            Some(MapRow::Agent),
            "a key outside the map's page leaves it alone"
        );
        assert_eq!(selected(&state), Some(MapRow::Subagent(subagent)));
        if let Some(entry) = state.agents.get_mut(&AgentId::new(1)) {
            entry.transcript.append(TranscriptItem {
                id: ItemId::new(4),
                parent: Some(subagent),
                body: approval_with(AllowOnce::Unavailable),
            });
        }
        let not_once = handle_key(&mut state, &mut drafts, &in_page(map, "y", KeyTarget::Page));
        assert!(not_once.is_empty(), "the program takes no such answer");
        assert!(matches!(
            sent_answer(&answered),
            Some(Answer::Approval(answer)) if answer.decision == ApprovalDecision::Allow
        ));
        handle_key(&mut state, &mut drafts, &ctrl("m"));
        assert_eq!(agent_map::shown_map(&state), None);
    }

    /// Option+Left moves by word in the message on macOS: there, Alt+Left goes nowhere.
    #[test]
    fn alt_left_goes_back_in_the_file_view_from_the_page_only() {
        let mut state = state(AgentStatus::Idle, None);
        let mut drafts = Drafts::default();
        let agent = AgentId::new(1);
        actions::open_file(&mut state, agent, "a.rs".into(), None);
        actions::open_file(&mut state, agent, "b.rs".into(), None);
        let alt_left = |target| KeyPress {
            alt: true,
            ..press("ArrowLeft", target)
        };
        let shown = |state: &AppState| state.ui.file_view(agent).map(|view| view.path.clone());

        handle_key(&mut state, &mut drafts, &alt_left(KeyTarget::Composer));
        let from_the_message = shown(&state);
        handle_key(&mut state, &mut drafts, &alt_left(KeyTarget::Page));
        let from_the_page = shown(&state);

        assert_eq!(from_the_message, Some("b.rs".into()));
        assert_eq!(from_the_page, Some("a.rs".into()));
    }

    #[test]
    fn ctrl_shift_t_reopens_a_closed_file_from_the_message_and_not_under_a_dialog() {
        let mut state = state(AgentStatus::Working, None);
        let mut drafts = Drafts::default();
        let agent = AgentId::new(1);
        actions::open_file(&mut state, agent, PathBuf::from("a.rs"), None);
        actions::close_tab(&mut state, agent, Path::new("a.rs"));
        let keys = KeyPress {
            shift: true,
            target: KeyTarget::Composer,
            ..ctrl("T")
        };

        state.ui.dialog = Some(Dialog::StopAgent(agent));
        handle_key(&mut state, &mut drafts, &keys);
        let under_a_dialog = state.ui.file_view(agent).is_some();
        state.ui.dialog = None;
        handle_key(&mut state, &mut drafts, &keys);

        assert!(!under_a_dialog);
        assert!(state.ui.file_view(agent).is_some());
    }

    #[test]
    fn ctrl_k_opens_the_switcher_and_ctrl_n_the_new_agent_page() {
        let mut drafts = Drafts::default();
        let mut state = state(AgentStatus::Idle, None);

        handle_key(&mut state, &mut drafts, &ctrl("k"));
        assert!(matches!(state.ui.dialog, Some(Dialog::Switcher)));

        handle_key(&mut state, &mut drafts, &ctrl("N"));
        assert!(state.ui.pages.new_agent().is_some());

        // The new agent page open does not keep the switcher from opening.
        state.ui.close_dialog();
        handle_key(&mut state, &mut drafts, &ctrl("k"));
        assert!(matches!(state.ui.dialog, Some(Dialog::Switcher)));
        assert!(state.ui.pages.new_agent().is_some());
    }

    #[test]
    fn escape_closes_what_is_open_then_asks_before_it_stops_a_working_agent() {
        let mut drafts = Drafts::default();
        let mut state = state(AgentStatus::Working, None);
        state.ui.popover = Some(Popover::Usage);
        let mut escape = |state: &mut AppState, target| {
            handle_key(state, &mut drafts, &press(KEY_ESCAPE, target))
        };

        let closing = escape(&mut state, KeyTarget::Page);
        let popover_after = state.ui.popover;
        let asking = escape(&mut state, KeyTarget::Composer);
        let dialog_after = state.ui.dialog.clone();
        let keeping = escape(&mut state, KeyTarget::Page);

        assert!(closing.is_empty());
        assert_eq!(popover_after, None);
        assert!(asking.is_empty());
        assert_eq!(dialog_after, Some(Dialog::StopAgent(AgentId::new(1))));
        assert!(
            keeping.is_empty(),
            "Esc on the dialog keeps the agent working"
        );
        assert_eq!(state.ui.dialog, None);
    }

    #[test]
    fn escape_does_nothing_while_only_a_subagent_waits_that_cannot_stop() {
        let agent = AgentId::new(1);
        for (task, asks) in [(None, false), (Some("session-2"), true)] {
            let mut drafts = Drafts::default();
            let mut state = acp_state_with_a_waiting_subagent(task);
            state.ui.selected = Some(agent);

            let sent = handle_key(&mut state, &mut drafts, &press(KEY_ESCAPE, KeyTarget::Page));

            assert!(sent.is_empty());
            assert_eq!(state.ui.dialog, asks.then_some(Dialog::StopAgent(agent)));
        }
    }

    /// The page that moves a conversation: Esc closes its dropdown, and then neither the page nor
    /// the agent's turn.
    #[test]
    fn escape_closes_the_move_pages_dropdown_and_leaves_the_page_and_the_turn() {
        use cockpit_protocol::SessionId;

        use crate::state::{RelocateAction, RelocateMenu};

        let mut drafts = Drafts::default();
        let mut state = state(AgentStatus::Working, None);
        let agent = AgentId::new(1);
        if let Some(entry) = state.agents.get_mut(&agent) {
            entry.summary.session = Some(SessionId::new("session-1".to_owned()));
        }
        crate::state::relocate::open(&mut state, &mut drafts, agent, RelocateAction::Fork);
        crate::state::relocate::toggle_menu(&mut state, RelocateMenu::Profile, agent);
        let page = PageKey::Relocate(agent);
        let mut escape = |state: &mut AppState| {
            handle_key(
                state,
                &mut drafts,
                &in_page(page, KEY_ESCAPE, KeyTarget::Field),
            )
        };

        let first = escape(&mut state);
        let menu_after = state.ui.pages.relocate(agent).map(|form| form.menu);
        let second = escape(&mut state);

        assert!(first.is_empty() && second.is_empty());
        assert_eq!(menu_after, Some(None));
        assert!(
            state.ui.pages.relocate(agent).is_some(),
            "Esc never closes a page"
        );
        assert_eq!(state.ui.dialog, None, "nor asks to stop the working agent");
    }

    /// A dialog of the app's own covers the views as a shared one does: Esc closes what shows
    /// above it first, then it, and never stops the agent.
    #[test]
    fn escape_under_the_apps_own_dialog_closes_it_and_never_stops_the_agent() {
        let mut drafts = Drafts::default();
        let mut state = state(AgentStatus::Working, None);
        state.ui.popover = Some(Popover::Usage);
        let covered = KeyPress {
            covered: true,
            ..press(KEY_ESCAPE, KeyTarget::Page)
        };

        let through_handle_key = handle_key(&mut state, &mut drafts, &covered);
        state.ui.popover = Some(Popover::Usage);
        let closes = escape_under_cover(&mut state, &mut drafts);
        let closes_again = escape_under_cover(&mut state, &mut drafts);

        assert!(through_handle_key.is_empty());
        assert!(closes);
        assert_eq!(state.ui.popover, None);
        assert!(
            closes_again,
            "nothing else is open: the app's dialog closes"
        );
        assert_eq!(
            state.ui.dialog, None,
            "Esc asks nothing of the working agent"
        );
    }

    #[test]
    fn under_the_apps_own_dialog_the_comment_field_closes_first_and_keys_answer_no_card() {
        let mut drafts = Drafts::default();
        let mut state = state(AgentStatus::NeedsYou, Some(approval()));
        let passage = quotes::Passage {
            anchor: quotes::QuotePlace::Chat(quotes::QuoteAnchor {
                item: ItemId::new(3),
                start: Utf16Offset::new(0),
                end: Utf16Offset::new(4),
            }),
            raw: "word".to_owned(),
            text: "word".to_owned(),
            code: false,
        };
        quotes::start(&mut drafts, AgentId::new(1), passage);
        let covered = |key: &str| KeyPress {
            covered: true,
            ..press(key, KeyTarget::Page)
        };

        let closes = escape_under_cover(&mut state, &mut drafts);
        let answered = handle_key(&mut state, &mut drafts, &covered(KEY_YES));
        let close_asked = handle_key(
            &mut state,
            &mut drafts,
            &KeyPress {
                covered: true,
                shift: true,
                ..ctrl("W")
            },
        );

        assert!(!closes, "the comment field closes alone");
        assert_eq!(drafts.quote_editor, None);
        assert!(answered.is_empty());
        assert!(close_asked.is_empty());
        assert_eq!(
            state.ui.dialog, None,
            "Ctrl+W under the dialog asks nothing"
        );
        let uncovered = KeyPress {
            shift: true,
            ..ctrl("W")
        };
        handle_key(&mut state, &mut drafts, &uncovered);
        assert_eq!(state.ui.dialog, Some(Dialog::CloseAgent(AgentId::new(1))));
    }

    /// Ctrl+O leaves another dialog open, and the app's own is one.
    #[test]
    fn ctrl_o_under_the_apps_own_dialog_opens_nothing() {
        let mut drafts = Drafts::default();
        let mut state = state(AgentStatus::Idle, None);
        let covered = KeyPress {
            covered: true,
            ..ctrl("o")
        };

        handle_key(&mut state, &mut drafts, &covered);
        let covered_dialog = state.ui.dialog.clone();
        handle_key(&mut state, &mut drafts, &ctrl("o"));

        assert_eq!(covered_dialog, None);
        assert!(matches!(state.ui.dialog, Some(Dialog::OpenFile(_))));
    }

    #[test]
    fn ctrl_f_opens_the_chat_find_on_the_selection() {
        let mut drafts = Drafts::default();
        let mut state = state(AgentStatus::Idle, None);
        let find = KeyPress {
            selection: "lexer.rs".to_owned(),
            ..ctrl("f")
        };

        handle_key(&mut state, &mut drafts, &find);

        assert!(find::is_open(&state, FindPane::Chat, AgentId::new(1)));
        let query = drafts.finds.get(FindPane::Chat, AgentId::new(1));
        assert_eq!(query.map(|draft| draft.query.as_str()), Some("lexer.rs"));

        // Behind a dialog, Ctrl+F opens nothing.
        let mut state = self::state(AgentStatus::Idle, None);
        state.ui.dialog = Some(Dialog::Switcher);
        handle_key(&mut state, &mut drafts, &find);
        assert!(!find::is_open(&state, FindPane::Chat, AgentId::new(1)));
    }

    #[test]
    fn escape_closes_the_find_before_it_stops_a_working_agent() {
        let mut drafts = Drafts::default();
        let mut state = state(AgentStatus::Working, None);
        find::open(&mut state, &mut drafts, FindPane::Chat, "");

        // In another text field, such as the files pane's search, Esc leaves the find open.
        handle_key(
            &mut state,
            &mut drafts,
            &press(KEY_ESCAPE, KeyTarget::Field),
        );
        assert!(find::is_open(&state, FindPane::Chat, AgentId::new(1)));

        handle_key(
            &mut state,
            &mut drafts,
            &press(KEY_ESCAPE, KeyTarget::Composer),
        );
        assert!(!find::is_open(&state, FindPane::Chat, AgentId::new(1)));
        assert_eq!(state.ui.dialog, None);

        handle_key(
            &mut state,
            &mut drafts,
            &press(KEY_ESCAPE, KeyTarget::Composer),
        );
        assert_eq!(state.ui.dialog, Some(Dialog::StopAgent(AgentId::new(1))));
    }

    #[test]
    fn escape_in_the_find_closes_an_open_comment_first_and_never_stops_the_agent() {
        let mut drafts = Drafts::default();
        let mut state = state(AgentStatus::Working, None);
        find::open(&mut state, &mut drafts, FindPane::Chat, "");
        let passage = quotes::Passage {
            anchor: quotes::QuotePlace::Chat(quotes::QuoteAnchor {
                item: ItemId::new(3),
                start: Utf16Offset::new(0),
                end: Utf16Offset::new(4),
            }),
            raw: "word".to_owned(),
            text: "word".to_owned(),
            code: false,
        };
        quotes::start(&mut drafts, AgentId::new(1), passage);
        let escape = KeyPress {
            in_find: true,
            ..press(KEY_ESCAPE, KeyTarget::Field)
        };

        handle_key(&mut state, &mut drafts, &escape);
        let comment_closed = drafts.quote_editor.is_none();
        let find_kept = find::is_open(&state, FindPane::Chat, AgentId::new(1));
        handle_key(&mut state, &mut drafts, &escape);
        let find_closed = !find::is_open(&state, FindPane::Chat, AgentId::new(1));
        handle_key(&mut state, &mut drafts, &escape);

        assert!(comment_closed && find_kept && find_closed);
        assert_eq!(state.ui.dialog, None);
    }

    #[test]
    fn escape_stops_a_busy_agent_at_once_when_settings_say_so() {
        let mut drafts = Drafts::default();
        let mut state = state(AgentStatus::NeedsYou, None);
        state.prefs.chat.esc_stop = EscStop::AtOnce;

        let sent = handle_key(&mut state, &mut drafts, &press(KEY_ESCAPE, KeyTarget::Page));

        let methods: Vec<Method> = sent
            .iter()
            .map(|outgoing| outgoing.request.method())
            .collect();
        assert_eq!(methods, [Method::AgentInterrupt]);
        assert_eq!(state.ui.dialog, None);
    }

    #[test]
    fn escape_leaves_an_idle_agent_alone() {
        let mut drafts = Drafts::default();
        let mut state = state(AgentStatus::Idle, None);

        let sent = handle_key(&mut state, &mut drafts, &press(KEY_ESCAPE, KeyTarget::Page));

        assert!(sent.is_empty());
        assert_eq!(state.ui.dialog, None);
    }

    #[test]
    fn enter_and_tab_in_a_typed_palette_insert_the_command_and_send_nothing() {
        let agent = AgentId::new(1);
        for key in [KEY_ENTER, KEY_TAB] {
            let mut drafts = Drafts::default();
            let mut state = state(AgentStatus::Idle, None);
            if let Some(entry) = state.agents.get_mut(&agent) {
                entry.details = Loadable::Loaded(AgentDetails::default());
                entry.commands = vec![SlashCommand {
                    name: "review".to_owned(),
                    description: "Review the changes on the branch".to_owned(),
                    kind: CommandKind::Skill,
                }];
            }
            let typed = actions::composer_input(
                &state,
                &mut drafts,
                agent,
                "/rev".to_owned(),
                Utf16Offset::new(4),
            );
            if let Some(change) = typed {
                actions::change_palette(&mut state, agent, change);
            }
            let enter = KeyPress {
                composer_text: "/rev".to_owned(),
                ..press(key, KeyTarget::Composer)
            };

            let requests = handle_key(&mut state, &mut drafts, &enter);

            assert!(requests.is_empty(), "{key} sends nothing");
            let text = drafts.draft(agent).map(|draft| draft.text.as_str());
            assert_eq!(text, Some("/review "), "{key}");
            assert_eq!(state.ui.popover, None, "{key}");
        }
    }

    /// Shift+Enter adds a line, as it does without the palette: it picks no command.
    #[test]
    fn shift_enter_in_a_typed_palette_picks_nothing() {
        let agent = AgentId::new(1);
        let mut drafts = Drafts::default();
        let mut state = state(AgentStatus::Idle, None);
        if let Some(entry) = state.agents.get_mut(&agent) {
            entry.details = Loadable::Loaded(AgentDetails::default());
            entry.commands = vec![SlashCommand {
                name: "review".to_owned(),
                description: "Review the changes on the branch".to_owned(),
                kind: CommandKind::Skill,
            }];
        }
        let typed = actions::composer_input(
            &state,
            &mut drafts,
            agent,
            "/rev".to_owned(),
            Utf16Offset::new(4),
        );
        if let Some(change) = typed {
            actions::change_palette(&mut state, agent, change);
        }
        let shift_enter = KeyPress {
            shift: true,
            composer_text: "/rev".to_owned(),
            ..press(KEY_ENTER, KeyTarget::Composer)
        };

        let requests = handle_key(&mut state, &mut drafts, &shift_enter);

        assert!(requests.is_empty(), "nothing is sent");
        let text = drafts.draft(agent).map(|draft| draft.text.as_str());
        assert_eq!(text, Some("/rev"), "the text stays as typed");
    }

    /// The draft can lag a keystroke behind the field: "/re" in the draft and "/ren" in the field
    /// must pick "rename-branch", not "review".
    #[test]
    fn enter_in_a_typed_palette_picks_from_the_text_the_key_saw() {
        let agent = AgentId::new(1);
        let command = |name: &str| SlashCommand {
            name: name.to_owned(),
            description: String::new(),
            kind: CommandKind::Command,
        };
        let pick = |field: &str, down: bool| {
            let mut drafts = Drafts::default();
            let mut state = state(AgentStatus::Idle, None);
            if let Some(entry) = state.agents.get_mut(&agent) {
                entry.details = Loadable::Loaded(AgentDetails::default());
                entry.commands = vec![command("review"), command("rename-branch")];
            }
            let typed = actions::composer_input(
                &state,
                &mut drafts,
                agent,
                "/re".to_owned(),
                Utf16Offset::new(3),
            );
            if let Some(change) = typed {
                actions::change_palette(&mut state, agent, change);
            }
            if down {
                handle_key(
                    &mut state,
                    &mut drafts,
                    &press(KEY_DOWN, KeyTarget::Composer),
                );
            }
            let enter = KeyPress {
                composer_text: field.to_owned(),
                ..press(KEY_ENTER, KeyTarget::Composer)
            };
            let requests = handle_key(&mut state, &mut drafts, &enter);
            let text = drafts.draft(agent).map(|draft| draft.text.clone());
            (requests.is_empty(), text)
        };

        assert_eq!(
            pick("/ren", false),
            (true, Some("/rename-branch ".to_owned()))
        );
        // The same text keeps the highlight the keys moved.
        assert_eq!(
            pick("/re", true),
            (true, Some("/rename-branch ".to_owned()))
        );
    }

    #[test]
    fn escape_keeps_the_palette_closed_for_the_rest_of_its_slash_word() {
        let mut drafts = Drafts::default();
        let mut state = state(AgentStatus::Idle, None);
        let agent = AgentId::new(1);
        let type_text = |state: &mut AppState, drafts: &mut Drafts, text: &str| {
            let caret = Utf16Offset::end_of(text);
            let change = actions::composer_input(state, drafts, agent, text.to_owned(), caret);
            if let Some(change) = change {
                actions::change_palette(state, agent, change);
            }
            state.ui.popover
        };

        let opened = type_text(&mut state, &mut drafts, "run /re");
        handle_key(
            &mut state,
            &mut drafts,
            &press(KEY_ESCAPE, KeyTarget::Composer),
        );
        let same_word = type_text(&mut state, &mut drafts, "run /rev");
        let next_word = type_text(&mut state, &mut drafts, "run /rev then /co");

        let typed = Some(Popover::Palette(PaletteOrigin::Typed));
        assert_eq!((opened, same_word, next_word), (typed, None, typed));
    }

    fn with_review_commands(state: &mut AppState) {
        let command = |name: &str, description: &str, kind| SlashCommand {
            name: name.to_owned(),
            description: description.to_owned(),
            kind,
        };
        if let Some(entry) = state.agents.get_mut(&AgentId::new(1)) {
            entry.details = Loadable::Loaded(AgentDetails::default());
            entry.commands = vec![
                command(
                    "review",
                    "Review the changes on the branch",
                    CommandKind::Skill,
                ),
                command(
                    "mcp",
                    "Manage MCP servers, tools, etc.",
                    CommandKind::Command,
                ),
            ];
        }
    }

    /// Types `text` with the caret at its end.
    fn typed(state: &mut AppState, drafts: &mut Drafts, agent: AgentId, text: &str) {
        typed_at(state, drafts, agent, text, Utf16Offset::end_of(text));
    }

    fn typed_at(
        state: &mut AppState,
        drafts: &mut Drafts,
        agent: AgentId,
        text: &str,
        caret: Utf16Offset,
    ) {
        if let Some(change) = actions::composer_input(state, drafts, agent, text.to_owned(), caret)
        {
            actions::change_palette(state, agent, change);
        }
    }

    fn enter(text: &str) -> KeyPress {
        KeyPress {
            composer_text: text.to_owned(),
            ..press(KEY_ENTER, KeyTarget::Composer)
        }
    }

    #[test]
    fn a_caret_just_before_a_slash_opens_no_palette_and_enter_sends_the_text() {
        let agent = AgentId::new(1);
        let mut drafts = Drafts::default();
        let mut state = state(AgentStatus::Idle, None);
        with_review_commands(&mut state);
        let text = "fix /mcp";

        typed_at(&mut state, &mut drafts, agent, text, Utf16Offset::new(4));
        let opened = state.ui.popover;
        let requests = handle_key(&mut state, &mut drafts, &enter(text));

        let draft = drafts.draft(agent).map(|draft| draft.text.as_str());
        assert_eq!((opened, requests.len(), draft), (None, 1, Some("")));
    }

    #[test]
    fn enter_on_a_slash_word_no_command_matches_sends_the_message() {
        let agent = AgentId::new(1);
        let mut drafts = Drafts::default();
        let mut state = state(AgentStatus::Idle, None);
        with_review_commands(&mut state);
        let text = "clean up /tmp";

        typed(&mut state, &mut drafts, agent, text);
        let opened = state.ui.popover;
        let requests = handle_key(&mut state, &mut drafts, &enter(text));

        assert_eq!(opened, Some(Popover::Palette(PaletteOrigin::Typed)));
        assert!(matches!(
            requests.first().map(|outgoing| &outgoing.request),
            Some(Request::AgentPrompt(params)) if params.prompt.text == text
        ));
        assert_eq!(state.ui.popover, None);
    }

    #[test]
    fn enter_on_a_slash_word_waits_while_the_commands_load() {
        let agent = AgentId::new(1);
        let mut drafts = Drafts::default();
        let mut state = state(AgentStatus::Idle, None);

        typed(&mut state, &mut drafts, agent, "/rev");
        let loading = state.agents.get(&agent).map(AgentEntry::commands_loading);
        let requests = handle_key(&mut state, &mut drafts, &enter("/rev"));

        assert_eq!(loading, Some(true));
        assert!(requests.is_empty());
        let draft = drafts.draft(agent).map(|draft| draft.text.as_str());
        assert_eq!(draft, Some("/rev"));
    }

    #[test]
    fn enter_on_a_word_a_reload_matches_waits_while_the_commands_load() {
        let agent = AgentId::new(1);
        let mut drafts = Drafts::default();
        let mut state = state(AgentStatus::Idle, None);

        // Typed on the way to "/review": the reloads match it before the commands arrive.
        typed(&mut state, &mut drafts, agent, "/re");
        let requests = handle_key(&mut state, &mut drafts, &enter("/re"));

        assert!(requests.is_empty());
        let draft = drafts.draft(agent).map(|draft| draft.text.as_str());
        assert_eq!(draft, Some("/re"));
    }

    #[test]
    fn tab_completes_a_reload_and_enter_runs_it() {
        let agent = AgentId::new(1);
        let press_on = |key: &str| {
            let mut drafts = Drafts::default();
            let mut state = state(AgentStatus::Idle, None);
            with_review_commands(&mut state);
            typed(&mut state, &mut drafts, agent, "/reload-s");
            let key_press = KeyPress {
                composer_text: "/reload-s".to_owned(),
                ..press(key, KeyTarget::Composer)
            };
            let requests = handle_key(&mut state, &mut drafts, &key_press);
            let methods: Vec<Method> = requests
                .iter()
                .map(|outgoing| outgoing.request.method())
                .collect();
            let draft = drafts.draft(agent).map(|draft| draft.text.clone());
            (methods, draft)
        };

        let tab = press_on(KEY_TAB);
        let enter = press_on(KEY_ENTER);

        assert_eq!(tab, (Vec::new(), Some("/reload-skills ".to_owned())));
        assert_eq!(
            enter,
            (vec![Method::AgentReloadSkills], Some(String::new()))
        );
    }

    #[test]
    fn a_slash_word_inside_a_message_matches_command_names_alone() {
        let agent = AgentId::new(1);
        let mut drafts = Drafts::default();
        let mut state = state(AgentStatus::Idle, None);
        with_review_commands(&mut state);
        // "etc" is in the description of /mcp.
        let text = "look at /etc";

        typed(&mut state, &mut drafts, agent, text);
        let requests = handle_key(&mut state, &mut drafts, &enter(text));

        let draft = drafts.draft(agent).map(|draft| draft.text.as_str());
        assert_eq!((requests.len(), draft), (1, Some("")));
    }

    #[test]
    fn a_message_of_one_slash_word_matches_command_descriptions_too() {
        let agent = AgentId::new(1);
        let mut drafts = Drafts::default();
        let mut state = state(AgentStatus::Idle, None);
        with_review_commands(&mut state);

        typed(&mut state, &mut drafts, agent, "/etc");
        let requests = handle_key(&mut state, &mut drafts, &enter("/etc"));

        let draft = drafts.draft(agent).map(|draft| draft.text.as_str());
        assert_eq!((requests.len(), draft), (0, Some("/mcp ")));
    }

    #[test]
    fn escape_keeps_a_comment_whose_file_does_not_show() {
        let mut drafts = Drafts::default();
        let mut state = state_with(vec![summary(1, AgentStatus::Idle)]);
        the_machine_mut(&mut state).connection = ConnectionState::Connected;
        let agent = AgentId::new(1);
        state.ui.selected = Some(agent);
        let file = Path::new("src/tz.rs");
        let lines = file_quotes::text_lines("let zone;\n");
        let passage = file_quotes::lines_passage(file, &lines, LinePick::one(1)).unwrap();
        quotes::start(&mut drafts, agent, passage);
        quotes::type_comment(&mut drafts, "Name it".to_owned());

        handle_key(&mut state, &mut drafts, &press(KEY_ESCAPE, KeyTarget::Page));
        let kept = drafts.quote_editor.is_some();
        actions::open_file(&mut state, agent, file.to_owned(), Some(1));
        handle_key(
            &mut state,
            &mut drafts,
            &press(KEY_ESCAPE, KeyTarget::Field),
        );

        assert!(kept, "the text typed is not lost unseen");
        assert_eq!(drafts.quote_editor, None);
    }

    #[test]
    fn escape_closes_the_shown_comment_field_alone_and_leaves_another_agents_field() {
        let mut drafts = Drafts::default();
        let mut state = state_with(vec![
            summary(1, AgentStatus::Idle),
            summary(2, AgentStatus::Idle),
        ]);
        the_machine_mut(&mut state).connection = ConnectionState::Connected;
        state.ui.selected = Some(AgentId::new(1));
        let passage = quotes::Passage {
            anchor: quotes::QuotePlace::Chat(quotes::QuoteAnchor {
                item: ItemId::new(3),
                start: Utf16Offset::new(0),
                end: Utf16Offset::new(4),
            }),
            raw: "word".to_owned(),
            text: "word".to_owned(),
            code: false,
        };
        quotes::start(&mut drafts, AgentId::new(2), passage.clone());
        state.ui.popover = Some(Popover::Model);

        handle_key(&mut state, &mut drafts, &press(KEY_ESCAPE, KeyTarget::Page));
        let other_field_kept = drafts.quote_editor.is_some();
        let popover_closed = state.ui.popover.is_none();
        quotes::start(&mut drafts, AgentId::new(1), passage);
        state.ui.popover = Some(Popover::Model);
        handle_key(
            &mut state,
            &mut drafts,
            &press(KEY_ESCAPE, KeyTarget::Field),
        );

        assert!(other_field_kept, "the hidden field of agent 2 stays");
        assert!(popover_closed, "Esc closes what shows");
        assert_eq!(drafts.quote_editor, None);
        assert_eq!(
            state.ui.popover,
            Some(Popover::Model),
            "the shown field closes first, and alone"
        );
    }

    #[test]
    fn escape_on_one_agent_leaves_the_palette_of_another_agent_alone() {
        let mut drafts = Drafts::default();
        let mut state = state_with(vec![
            summary(1, AgentStatus::Idle),
            summary(2, AgentStatus::Idle),
        ]);
        the_machine_mut(&mut state).connection = ConnectionState::Connected;
        state.ui.selected = Some(AgentId::new(1));

        typed(&mut state, &mut drafts, AgentId::new(1), "/re");
        handle_key(
            &mut state,
            &mut drafts,
            &press(KEY_ESCAPE, KeyTarget::Composer),
        );
        actions::select_agent(&mut state, AgentId::new(2));
        typed(&mut state, &mut drafts, AgentId::new(2), "/");

        assert_eq!(
            state.ui.popover,
            Some(Popover::Palette(PaletteOrigin::Typed))
        );
    }

    #[test]
    fn each_agent_keeps_the_slash_word_escape_closed() {
        let (first, second) = (AgentId::new(1), AgentId::new(2));
        let mut drafts = Drafts::default();
        let mut state = state_with(vec![
            summary(1, AgentStatus::Idle),
            summary(2, AgentStatus::Idle),
        ]);
        the_machine_mut(&mut state).connection = ConnectionState::Connected;
        let escape = press(KEY_ESCAPE, KeyTarget::Composer);

        state.ui.selected = Some(first);
        typed(&mut state, &mut drafts, first, "/re");
        handle_key(&mut state, &mut drafts, &escape);
        actions::select_agent(&mut state, second);
        typed(&mut state, &mut drafts, second, "/co");
        handle_key(&mut state, &mut drafts, &escape);
        actions::select_agent(&mut state, first);
        typed(&mut state, &mut drafts, first, "/rev");

        assert_eq!(state.ui.popover, None);
    }

    #[test]
    fn a_slash_word_closed_with_escape_and_sent_leaves_the_next_message_its_palette() {
        let agent = AgentId::new(1);
        let mut drafts = Drafts::default();
        let mut state = state(AgentStatus::Idle, None);

        typed(&mut state, &mut drafts, agent, "/xyz");
        handle_key(
            &mut state,
            &mut drafts,
            &press(KEY_ESCAPE, KeyTarget::Composer),
        );
        let sent = handle_key(&mut state, &mut drafts, &enter("/xyz"));
        typed(&mut state, &mut drafts, agent, "/");

        assert_eq!(sent.len(), 1);
        assert_eq!(
            state.ui.popover,
            Some(Popover::Palette(PaletteOrigin::Typed))
        );
    }

    #[test]
    fn escape_closes_the_palette_whatever_opened_it() {
        let mut drafts = Drafts::default();
        let mut state = state(AgentStatus::Idle, None);
        let agent = AgentId::new(1);
        let escape = press(KEY_ESCAPE, KeyTarget::Field);

        actions::toggle_palette(&mut state, &mut drafts, agent);
        handle_key(&mut state, &mut drafts, &escape);
        let after_button = state.ui.popover;
        let typed = actions::composer_input(
            &state,
            &mut drafts,
            agent,
            "/".to_owned(),
            Utf16Offset::new(1),
        );
        if let Some(change) = typed {
            actions::change_palette(&mut state, agent, change);
        }
        handle_key(&mut state, &mut drafts, &escape);

        assert_eq!(after_button, None);
        assert_eq!(state.ui.popover, None);
    }

    /// A subagent asks too: its card is the last to wait, and has its answer picked.
    #[test]
    fn enter_on_a_question_card_answers_it_rather_than_the_last_one() {
        let mut drafts = Drafts::default();
        let mut state = state(AgentStatus::NeedsYou, Some(question()));
        let last = PendingId::new("request-4".to_owned());
        let ItemBody::Question(asked) = question() else {
            panic!("a question card");
        };
        let later = Question {
            pending: last.clone(),
            ..asked
        };
        actions::pick_option(&mut drafts, &later, 0, 0);
        if let Some(entry) = state.agents.get_mut(&AgentId::new(1)) {
            entry.transcript.append(TranscriptItem {
                id: ItemId::new(4),
                parent: None,
                body: ItemBody::Question(later),
            });
        }
        let on_first = |key: &str| KeyPress {
            card: Some(ItemId::new(3)),
            ..press(key, KeyTarget::Page)
        };
        let answered = |requests: &[Outgoing]| match &requests.first()?.request {
            Request::AgentAnswer(params) => Some(params.pending.clone()),
            _ => None,
        };

        let picked = handle_key(&mut state, &mut drafts, &on_first("2"));
        let on_the_card = handle_key(&mut state, &mut drafts, &on_first(KEY_ENTER));
        let elsewhere = handle_key(&mut state, &mut drafts, &press(KEY_ENTER, KeyTarget::Page));

        assert_eq!(picked, []);
        assert_eq!(
            answered(&on_the_card),
            Some(PendingId::new("request-3".to_owned()))
        );
        assert_eq!(answered(&elsewhere), Some(last));
    }

    /// A field under another name would read as no card, and the key would answer the last one.
    #[test]
    fn the_page_names_the_card_that_has_the_focus() {
        let line = r#"{"key":"y","ctrl":false,"shift":false,"alt":false,"meta":false,
            "target":"page","card":7}"#;

        let press: KeyPress = serde_json::from_str(line).unwrap();

        assert_eq!(press.card, Some(ItemId::new(7)));
    }

    #[test]
    fn y_and_n_answer_the_card_with_the_focus_and_nothing_from_a_question() {
        let ItemBody::Approval(first) = approval() else {
            panic!("an approval card");
        };
        let last = PendingId::new("request-4".to_owned());
        let later = ItemBody::Approval(Approval {
            pending: last.clone(),
            ..first
        });
        let pressed = |on: ItemBody, card: Option<ItemId>, key: &str| {
            let mut state = state(AgentStatus::NeedsYou, Some(on));
            if let Some(entry) = state.agents.get_mut(&AgentId::new(1)) {
                entry.transcript.append(TranscriptItem {
                    id: ItemId::new(4),
                    parent: None,
                    body: later.clone(),
                });
            }
            let press = KeyPress {
                card,
                ..press(key, KeyTarget::Page)
            };
            let sent = handle_key(&mut state, &mut Drafts::default(), &press);
            sent.into_iter()
                .filter_map(|outgoing| match outgoing.request {
                    Request::AgentAnswer(params) => Some(params.pending),
                    _ => None,
                })
                .collect::<Vec<PendingId>>()
        };
        let first = PendingId::new("request-3".to_owned());
        let on_first = Some(ItemId::new(3));

        for key in [KEY_YES, KEY_NO] {
            assert_eq!(pressed(approval(), on_first, key), slice::from_ref(&first));
            assert_eq!(pressed(question(), on_first, key), []);
            assert_eq!(pressed(question(), None, key), slice::from_ref(&last));
        }
    }

    #[test]
    fn escape_does_not_stop_an_agent_that_waits_for_you() {
        let mut drafts = Drafts::default();
        let mut waiting = state(AgentStatus::NeedsYou, Some(question()));
        let mut idle = state(AgentStatus::Idle, None);

        // The question's "Other" field is a field like any other.
        let from_field = handle_key(
            &mut waiting,
            &mut drafts,
            &press(KEY_ESCAPE, KeyTarget::Field),
        );
        let from_page = handle_key(
            &mut waiting,
            &mut drafts,
            &press(KEY_ESCAPE, KeyTarget::Page),
        );
        let from_composer = handle_key(
            &mut idle,
            &mut drafts,
            &press(KEY_ESCAPE, KeyTarget::Composer),
        );

        assert!(from_field.is_empty());
        assert!(from_page.is_empty());
        assert!(from_composer.is_empty());
    }

    #[test]
    fn escape_in_a_field_closes_a_menu_then_a_dialog_and_stops_nothing() {
        let mut drafts = Drafts::default();
        let mut state = state(AgentStatus::Working, None);
        state.ui.popover = Some(Popover::Model);

        let menu = handle_key(
            &mut state,
            &mut drafts,
            &press(KEY_ESCAPE, KeyTarget::Field),
        );
        actions::toggle_switcher(&mut state, &mut drafts);
        let dialog = handle_key(
            &mut state,
            &mut drafts,
            &press(KEY_ESCAPE, KeyTarget::Field),
        );
        let stop = handle_key(
            &mut state,
            &mut drafts,
            &press(KEY_ESCAPE, KeyTarget::Field),
        );

        assert!(menu.is_empty() && dialog.is_empty());
        assert_eq!((state.ui.popover, &state.ui.dialog), (None, &None));
        assert!(stop.is_empty());
    }

    #[test]
    fn y_and_n_answer_an_approval_from_the_page_or_an_empty_composer() {
        let mut drafts = Drafts::default();
        let mut state = state(AgentStatus::NeedsYou, Some(approval()));

        let allowed = handle_key(&mut state, &mut drafts, &press("y", KeyTarget::Page));
        let denied = handle_key(&mut state, &mut drafts, &press("N", KeyTarget::Composer));

        assert!(matches!(
            sent_answer(&allowed),
            Some(Answer::Approval(answer)) if answer.decision == ApprovalDecision::Allow
        ));
        assert!(matches!(
            sent_answer(&denied),
            Some(Answer::Approval(answer)) if answer.decision == ApprovalDecision::Deny
        ));
    }

    #[test]
    fn y_leaves_an_approval_the_program_does_not_allow_just_once() {
        let mut drafts = Drafts::default();
        let mut state = state(
            AgentStatus::NeedsYou,
            Some(approval_with(AllowOnce::Unavailable)),
        );

        let waiting = state
            .selected()
            .and_then(|entry| entry.transcript.waiting());
        let letters = waiting.as_ref().map(answer_letters);
        let allowed = handle_key(&mut state, &mut drafts, &press("y", KeyTarget::Page));
        let denied = handle_key(&mut state, &mut drafts, &press("n", KeyTarget::Page));

        assert_eq!(letters, Some(vec!["n"]), "the page types the y");
        assert!(allowed.is_empty());
        assert!(matches!(
            sent_answer(&denied),
            Some(Answer::Approval(answer)) if answer.decision == ApprovalDecision::Deny
        ));
    }

    /// The Settings page, focused, with its field that adds a rule open.
    fn settings_adding_a_rule(state: &mut AppState) {
        pages::open(
            state,
            Page::Settings(SettingsView {
                adding_rule: Some(RuleKind::Folder),
                ..Default::default()
            }),
        );
    }

    fn adding_rule(state: &AppState) -> bool {
        state
            .ui
            .pages
            .settings()
            .is_some_and(|view| view.adding_rule.is_some())
    }

    #[test]
    fn escape_in_the_chat_leaves_a_page_out_of_sight_alone_and_asks_to_stop() {
        let mut drafts = Drafts::default();
        let mut state = state_with(vec![
            summary(1, AgentStatus::Idle),
            summary(2, AgentStatus::Working),
        ]);
        state.ui.selected = Some(AgentId::new(1));
        agent_map::open_on_agent(&mut state, AgentId::new(1));
        if let Some(view) = state.ui.pages.map_mut(AgentId::new(1)) {
            view.menu = Some(MapMenu {
                item: ItemId::new(4),
                x: 10,
                y: 20,
            });
        }
        actions::select_agent(&mut state, AgentId::new(2));

        handle_key(
            &mut state,
            &mut drafts,
            &press(KEY_ESCAPE, KeyTarget::Composer),
        );

        assert!(
            state
                .ui
                .pages
                .map(AgentId::new(1))
                .is_some_and(|view| view.menu.is_some()),
            "the other agent's map keeps its menu"
        );
        assert_eq!(state.ui.dialog, Some(Dialog::StopAgent(AgentId::new(2))));
    }

    #[test]
    fn escape_under_the_apps_own_dialog_closes_it_before_what_a_page_holds() {
        let mut drafts = Drafts::default();
        let mut state = state(AgentStatus::Idle, None);
        settings_adding_a_rule(&mut state);

        let closes = escape_under_cover(&mut state, &mut drafts);

        assert!(closes, "the app's dialog closes");
        assert!(adding_rule(&state), "the page beside it keeps its field");
    }

    #[test]
    fn escape_in_the_chat_closes_a_popover_and_leaves_what_the_page_beside_it_holds() {
        let mut drafts = Drafts::default();
        let mut state = state(AgentStatus::Working, None);
        settings_adding_a_rule(&mut state);
        state.ui.popover = Some(Popover::Usage);
        let escape = press(KEY_ESCAPE, KeyTarget::Composer);

        handle_key(&mut state, &mut drafts, &escape);
        let popover_after_first = state.ui.popover;
        let dialog_after_first = state.ui.dialog.clone();
        handle_key(&mut state, &mut drafts, &escape);

        assert_eq!(popover_after_first, None);
        assert_eq!(dialog_after_first, None, "the popover closes alone");
        assert_eq!(state.ui.dialog, Some(Dialog::StopAgent(AgentId::new(1))));
        assert!(adding_rule(&state), "the page keeps its field");
    }

    #[test]
    fn escape_in_a_window_closes_its_menu_then_what_its_page_holds() {
        let mut drafts = Drafts::default();
        let mut state = state(AgentStatus::Working, None);
        settings_adding_a_rule(&mut state);
        pages::move_to_window(&mut state, PageKey::Settings, None, None);
        state.ui.popover = Some(Popover::PageTabMenu {
            page: PageKey::Settings,
            x: 10,
            y: 10,
        });
        let escape = in_page(PageKey::Settings, KEY_ESCAPE, KeyTarget::Page);

        handle_key(&mut state, &mut drafts, &escape);
        let field_after_first = adding_rule(&state);
        handle_key(&mut state, &mut drafts, &escape);
        handle_key(&mut state, &mut drafts, &escape);

        assert!(field_after_first, "the menu closes alone");
        assert_eq!(state.ui.popover, None);
        assert!(!adding_rule(&state));
        assert!(state.ui.pages.contains(&PageKey::Settings));
        assert_eq!(state.ui.dialog, None, "Esc in a page never stops a turn");
    }

    #[test]
    fn escape_in_a_window_leaves_what_the_main_window_shows() {
        let mut drafts = Drafts::default();
        let mut state = state(AgentStatus::Working, None);
        settings_adding_a_rule(&mut state);
        pages::move_to_window(&mut state, PageKey::Settings, None, None);
        state.ui.popover = Some(Popover::Usage);
        let escape = in_page(PageKey::Settings, KEY_ESCAPE, KeyTarget::Page);

        handle_key(&mut state, &mut drafts, &escape);

        assert!(!adding_rule(&state), "the window's page closes its field");
        assert_eq!(state.ui.popover, Some(Popover::Usage));
    }

    #[test]
    fn close_agents_shortcut_in_a_page_closes_nothing() {
        let mut drafts = Drafts::default();
        let mut state = state(AgentStatus::Idle, None);
        pages::open(&mut state, Page::Settings(Default::default()));
        let shortcut = KeyPress {
            ctrl: true,
            shift: true,
            ..in_page(PageKey::Settings, "w", KeyTarget::Page)
        };

        let sent = handle_key(&mut state, &mut drafts, &shortcut);

        assert!(sent.is_empty());
        assert!(state.agents.contains_key(&AgentId::new(1)));
        assert_eq!(state.ui.dialog, None);
        assert!(state.ui.closed.is_none());
    }

    #[test]
    fn keys_in_a_page_leave_the_chat_alone() {
        let mut drafts = Drafts::default();
        let mut state = state(AgentStatus::NeedsYou, Some(approval()));
        pages::open(&mut state, Page::Settings(Default::default()));

        let in_settings = in_page(PageKey::Settings, "y", KeyTarget::Page);
        assert!(handle_key(&mut state, &mut drafts, &in_settings).is_empty());
        // Another agent's map does not take the keys either.
        let other_map = in_page(PageKey::AgentMap(AgentId::new(2)), "y", KeyTarget::Page);
        assert!(handle_key(&mut state, &mut drafts, &other_map).is_empty());
    }

    #[test]
    fn letters_in_a_composer_with_text_are_typing() {
        let mut drafts = Drafts::default();
        let mut state = state(AgentStatus::NeedsYou, Some(approval()));
        let typing = KeyPress {
            composer_text: "no, ".to_owned(),
            ..press("y", KeyTarget::Composer)
        };

        assert!(handle_key(&mut state, &mut drafts, &typing).is_empty());
        assert!(handle_key(&mut state, &mut drafts, &press("y", KeyTarget::Field)).is_empty());
    }

    #[test]
    fn numbers_pick_and_enter_sends_a_question_answer() {
        let mut drafts = Drafts::default();
        let mut state = state(AgentStatus::NeedsYou, Some(question()));

        handle_key(&mut state, &mut drafts, &press("2", KeyTarget::Page));
        let requests = handle_key(
            &mut state,
            &mut drafts,
            &press(KEY_ENTER, KeyTarget::Composer),
        );

        assert!(matches!(
            sent_answer(&requests),
            Some(Answer::Question { answers }) if answers.first().is_some_and(|answer| answer.selected == ["All"])
        ));
    }

    #[test]
    fn enter_that_shows_the_next_question_sends_nothing_from_the_composer() {
        let mut drafts = Drafts::default();
        let mut state = state(AgentStatus::NeedsYou, Some(questions(2)));
        let image = Image {
            media_type: ImageMediaType::Png,
            data: Base64::new("iVBORw0KGgo=".to_owned()),
        };
        actions::add_image(&mut drafts, AgentId::new(1), image).unwrap();

        let sent = handle_key(
            &mut state,
            &mut drafts,
            &press(KEY_ENTER, KeyTarget::Composer),
        );

        assert!(sent.is_empty());
        let shown = drafts.questions.values().next().map(|draft| draft.shown);
        assert_eq!(shown, Some(1));
    }

    #[test]
    fn enter_sends_the_composer_text_and_shift_enter_does_not() {
        let mut drafts = Drafts::default();
        let mut state = state(AgentStatus::Idle, None);
        let typed = KeyPress {
            composer_text: "Run the linter".to_owned(),
            ..press(KEY_ENTER, KeyTarget::Composer)
        };
        let new_line = KeyPress {
            shift: true,
            ..typed.clone()
        };

        assert!(handle_key(&mut state, &mut drafts, &new_line).is_empty());
        let sent = handle_key(&mut state, &mut drafts, &typed);
        assert!(matches!(
            sent.first().map(|outgoing| &outgoing.request),
            Some(Request::AgentPrompt(params)) if params.prompt.text == "Run the linter"
        ));
    }

    #[test]
    fn enter_steers_a_working_agent_and_alt_enter_queues() {
        let mut drafts = Drafts::default();
        let mut state = state(AgentStatus::Working, None);
        let delivery = |state: &mut AppState, drafts: &mut Drafts, alt| {
            let press = KeyPress {
                alt,
                composer_text: "Also the docs".to_owned(),
                ..press(KEY_ENTER, KeyTarget::Composer)
            };
            match handle_key(state, drafts, &press).first() {
                Some(Outgoing {
                    request: Request::AgentPrompt(params),
                    ..
                }) => Some(params.delivery),
                _ => None,
            }
        };

        assert_eq!(
            delivery(&mut state, &mut drafts, false),
            Some(PromptDelivery::Steer)
        );
        assert_eq!(
            delivery(&mut state, &mut drafts, true),
            Some(PromptDelivery::Queue)
        );
    }

    #[test]
    fn alt_up_and_alt_down_move_the_selected_agent_except_from_a_field_or_a_dialog() {
        let mut drafts = Drafts::default();
        let mut state = state_with(vec![
            summary(1, AgentStatus::Idle),
            summary(2, AgentStatus::Idle),
        ]);
        // Equal positions list the newer agent first: agent 1 is at the bottom.
        state.ui.selected = Some(AgentId::new(1));
        the_machine_mut(&mut state).connection = ConnectionState::Connected;
        let alt = |key: &str, target| KeyPress {
            alt: true,
            ..press(key, target)
        };

        let from_field = handle_key(&mut state, &mut drafts, &alt(KEY_UP, KeyTarget::Field));
        let from_composer = handle_key(&mut state, &mut drafts, &alt(KEY_UP, KeyTarget::Composer));
        let from_page = handle_key(&mut state, &mut drafts, &alt(KEY_DOWN, KeyTarget::Page));
        actions::toggle_switcher(&mut state, &mut drafts);
        let behind_a_dialog = handle_key(&mut state, &mut drafts, &alt(KEY_DOWN, KeyTarget::Page));

        let method =
            |requests: &[Outgoing]| requests.first().map(|outgoing| outgoing.request.method());
        assert!(from_field.is_empty());
        assert_eq!(method(&from_composer), Some(Method::AgentMove));
        assert_eq!(method(&from_page), Some(Method::AgentMove));
        assert!(behind_a_dialog.is_empty());
    }

    #[test]
    fn f2_opens_the_rows_title_field_and_moves_it_from_the_headers() {
        use crate::state::TitlePlace;

        let mut drafts = Drafts::default();
        let mut state = state(AgentStatus::Idle, None);
        let place = |state: &AppState| state.ui.title_edit.as_ref().map(|edit| edit.place);

        handle_key(&mut state, &mut drafts, &press("F2", KeyTarget::Page));
        let from_page = place(&state);
        state.ui.title_edit = None;
        actions::start_rename(&mut state, &mut drafts, AgentId::new(1));
        handle_key(&mut state, &mut drafts, &press("F2", KeyTarget::Field));
        let from_header = place(&state);
        state.ui.title_edit = None;
        actions::toggle_switcher(&mut state, &mut drafts);
        handle_key(&mut state, &mut drafts, &press("F2", KeyTarget::Page));

        assert_eq!(from_page, Some(TitlePlace::Sidebar));
        assert_eq!(from_header, Some(TitlePlace::Sidebar));
        assert_eq!(place(&state), None, "nothing behind a dialog");
    }

    #[test]
    fn f5_reads_the_shown_file_again_from_anywhere() {
        use std::path::{Path, PathBuf};

        use crate::state::app_state::{FileRead, FoundAmong, Reread};

        let mut drafts = Drafts::default();
        let mut state = state(AgentStatus::Idle, None);
        let agent = AgentId::new(1);
        actions::open_file(&mut state, agent, PathBuf::from("notes.md"), None);
        let path = Path::new("notes.md");
        let text = FileRead::unedited("one\n");
        actions::show_read_file(
            &mut state,
            agent,
            path,
            path,
            text,
            None,
            FoundAmong::ListedFiles,
        );

        handle_key(&mut state, &mut drafts, &press("F5", KeyTarget::Field));

        let freshness = &state.agents[&agent].file_freshness;
        assert!(freshness.values().any(|file| file.reread == Reread::Wanted));
    }

    #[test]
    fn a_changed_shortcut_runs_its_command_and_the_old_one_nothing() {
        let mut drafts = Drafts::default();
        let mut state = state(AgentStatus::Idle, None);
        state
            .prefs
            .keys
            .set(Command::Switcher, "Ctrl+j".parse().unwrap())
            .unwrap();

        handle_key(&mut state, &mut drafts, &ctrl("k"));
        let old = state.ui.dialog.clone();
        handle_key(&mut state, &mut drafts, &ctrl("J"));

        assert_eq!(old, None);
        assert!(matches!(state.ui.dialog, Some(Dialog::Switcher)));
    }

    #[test]
    fn ctrl_shift_w_asks_to_close_the_selected_agent_and_confirms_when_asked() {
        let mut drafts = Drafts::default();
        let mut state = state(AgentStatus::Working, None);
        let close = KeyPress {
            shift: true,
            key: "W".to_owned(),
            ..ctrl("w")
        };

        let asked = handle_key(&mut state, &mut drafts, &close);
        let dialog = state.ui.dialog.clone();
        let confirmed = handle_key(&mut state, &mut drafts, &close);

        assert!(asked.is_empty());
        assert_eq!(dialog, Some(Dialog::CloseAgent(AgentId::new(1))));
        assert!(matches!(
            confirmed.first().map(|outgoing| &outgoing.request),
            Some(Request::AgentClose(params)) if params.agent == AgentId::new(1)
        ));
        assert!(state.agents.is_empty());
    }

    #[test]
    fn key_targets_parse_from_the_script() {
        let targets: Vec<KeyTarget> =
            serde_json::from_str(r#"["composer","field","page"]"#).unwrap();

        assert_eq!(
            targets,
            [KeyTarget::Composer, KeyTarget::Field, KeyTarget::Page]
        );
    }

    #[test]
    fn page_keys_do_nothing_behind_a_dialog() {
        let mut drafts = Drafts::default();
        let mut state = state(AgentStatus::NeedsYou, Some(approval()));
        actions::toggle_switcher(&mut state, &mut drafts);

        assert!(handle_key(&mut state, &mut drafts, &press("y", KeyTarget::Page)).is_empty());
    }

    /// An agent whose turn found no login: its message, then the turn's end.
    fn sign_in_turn_state(wait: SignInWait) -> AppState {
        use std::time::Duration;

        use cockpit_protocol::{
            CostUsd, HistoryPage, OlderItems, TokenUsage, TurnEnd, TurnOutcome, UserMessage,
        };

        let mut state = state(AgentStatus::Idle, None);
        let entry = state.agents.get_mut(&AgentId::new(1)).unwrap();
        entry.summary.sign_in_wait = wait;
        let items = [
            ItemBody::UserMessage(UserMessage {
                text: "Export the invoices".to_owned(),
                images: Vec::new(),
                sent_at: None,
                origin: None,
            }),
            ItemBody::TurnEnd(TurnEnd {
                duration: Duration::from_millis(900),
                cost: CostUsd::new(0.0),
                usage: TokenUsage::default(),
                outcome: TurnOutcome::NotSignedIn,
                error: Some("The profile is not signed in".to_owned()),
                ended_at: None,
            }),
        ];
        let items = items
            .into_iter()
            .zip(10..)
            .map(|(body, id)| TranscriptItem {
                id: ItemId::new(id),
                parent: None,
                body,
            });
        entry.transcript.merge_page(HistoryPage {
            items: items.collect(),
            older_items: OlderItems::None,
            ancestors: Vec::new(),
        });
        state
    }

    #[test]
    fn enter_outside_text_fields_sends_the_message_again_once_signed_in() {
        let mut drafts = Drafts::default();
        let mut waiting = sign_in_turn_state(SignInWait::Waiting);
        let mut signed_in = sign_in_turn_state(SignInWait::NotWaiting);
        let mut in_composer = sign_in_turn_state(SignInWait::NotWaiting);
        let mut in_field = sign_in_turn_state(SignInWait::NotWaiting);
        let enter = |target| press(KEY_ENTER, target);

        let while_waiting = handle_key(&mut waiting, &mut drafts, &enter(KeyTarget::Page));
        let sent = handle_key(&mut signed_in, &mut drafts, &enter(KeyTarget::Page));
        let again = handle_key(&mut signed_in, &mut drafts, &enter(KeyTarget::Page));
        let from_composer = handle_key(&mut in_composer, &mut drafts, &enter(KeyTarget::Composer));
        let from_field = handle_key(&mut in_field, &mut drafts, &enter(KeyTarget::Field));

        assert_eq!(while_waiting, []);
        assert!(matches!(
            sent.as_slice(),
            [Outgoing { request: Request::AgentPrompt(params), .. }]
                if params.prompt.text == "Export the invoices"
        ));
        assert_eq!(again, [], "the message goes once");
        assert_eq!(from_composer, []);
        assert_eq!(from_field, []);
    }
}
