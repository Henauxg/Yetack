//! The `/` palette above the composer. Typing `/` opens it on the commands and skills alone,
//! filtered by the composer's text. The slash button opens it as a menu: actions on the
//! conversation, the model settings, then the commands, filtered by a field of its own.
//!
//! A page's prompt has one too (the new agent page's first message, a task's prompt), on the
//! commands of another agent, and so does a quote's comment, on its agent's ([`field_palette`]).

use cockpit_app::path_style::{self, PathStyle};
use cockpit_app::state::actions::{
    self, CommandMatch, Direction, MenuAction, MenuSection, PaletteEntry, SettingChoice, Step,
    WindowAction,
};
use cockpit_app::state::field_palette::{self, Field, KeyResult, PaletteKey, SourcePlace, Written};
use cockpit_app::state::prompt_box::PromptField;
use cockpit_app::state::reload::Reload;
use cockpit_app::state::tasks::{self, Place};
use cockpit_app::state::{AgentEntry, AppState, Drafts, PaletteOrigin, Utf16Offset};
use cockpit_protocol::{AgentId, AgentStatus, CommandKind, SlashCommand};
use dioxus::prelude::*;

use crate::bridge::{
    self, ATTACH_INPUT_ID, COMPOSER_ID, HIGHLIGHTED_CLASS, HIGHLIGHTED_ENTRY_ID, PALETTE_FILTER_ID,
};
use crate::connection::Cockpit;
use crate::ui::COMMENT_FIELD_ID;
use crate::ui::dialogs::{PointerMoves, use_pointer_moves};
use crate::ui::icons::{Icon, IconKind};
use crate::ui::prompt_box::prompt_field_id;

/// The key of the placeholder rows, apart from the entries' numbers and the sections' titles.
const LOADING_KEY: &str = "loading";

/// The widths of the placeholder rows' two lines while the commands load, one pair per row.
const LOADING_ROWS: [(&str, &str); 3] = [("34%", "72%"), ("48%", "60%"), ("28%", "66%")];

/// Where a palette's pick goes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PaletteHost {
    /// The agent's composer.
    Agent(AgentId),
    /// A page's prompt, or a quote's comment.
    Field(Field),
}

#[derive(Debug, Clone, PartialEq)]
enum Row {
    Section(MenuSection),
    /// The commands section while the commands are on their way.
    CommandsLoading,
    /// `index` counts the entries, the commands included, for the highlight.
    Action {
        index: usize,
        action: MenuAction,
        disabled: bool,
    },
    Setting {
        index: usize,
        action: MenuAction,
        choices: Vec<SettingChoice>,
        /// Why it has none.
        note: Option<String>,
    },
    Command {
        index: usize,
        command: SlashCommand,
    },
    Reload {
        index: usize,
        reload: Reload,
        disabled: bool,
    },
}

/// The palette's rows. The one the slash button opens puts a title over each section.
fn rows(
    state: &AppState,
    entry: &AgentEntry,
    query: &str,
    how: CommandMatch,
    origin: PaletteOrigin,
) -> Vec<Row> {
    let exited = entry.summary.status == AgentStatus::Exited;
    let entries = actions::palette_entries(state, entry, query, how, origin);
    let mut rows = Vec::with_capacity(entries.len() + 3);
    let mut section = None;
    for (index, palette_entry) in entries.into_iter().enumerate() {
        if origin == PaletteOrigin::Button && section != Some(palette_entry.section()) {
            section = Some(palette_entry.section());
            rows.push(Row::Section(palette_entry.section()));
        }
        let row = match palette_entry {
            PaletteEntry::Command(command) => Row::Command {
                index,
                command: command.clone(),
            },
            PaletteEntry::Reload(reload) => Row::Reload {
                index,
                reload,
                disabled: exited,
            },
            PaletteEntry::Action(action) if action.is_setting() => Row::Setting {
                index,
                action,
                choices: actions::setting_choices(state, &entry.summary, action),
                note: actions::setting_note(state, &entry.summary, action),
            },
            PaletteEntry::Action(action) => Row::Action {
                index,
                action,
                disabled: exited && action.needs_running_agent(),
            },
        };
        rows.push(row);
    }
    if entry.commands_loading() {
        rows.push(Row::CommandsLoading);
    }
    rows
}

/// Acts on the entry at `index`, or on the highlighted one, then does what only the window can.
fn act(cockpit: Cockpit, agent: AgentId, index: Option<usize>) {
    let mut window = None;
    cockpit.change_with_drafts(|state, drafts| {
        let picked = actions::palette_pick(state, drafts, agent, index);
        window = picked.window;
        picked.requests
    });
    match window {
        Some(WindowAction::ChooseImages) => bridge::click(ATTACH_INPUT_ID),
        Some(WindowAction::Copy(text)) => bridge::copy_to_clipboard(text),
        Some(WindowAction::FocusComposer) => bridge::focus_field(COMPOSER_ID),
        None => {}
    }
}

/// Picks a command into the host's text.
fn pick(cockpit: Cockpit, host: PaletteHost, index: Option<usize>) {
    match host {
        PaletteHost::Agent(agent) => act(cockpit, agent, index),
        PaletteHost::Field(field) => {
            pick_in_field(cockpit, field, index);
        }
    }
}

/// The key a field's open palette takes: Up, Down, Enter and Tab alone, and Esc.
pub fn palette_key_of(event: &KeyboardEvent) -> Option<PaletteKey> {
    let modifiers = event.modifiers();
    let plain = !(modifiers.ctrl() || modifiers.alt() || modifiers.meta() || modifiers.shift());
    match event.key() {
        Key::ArrowUp if plain => Some(PaletteKey::Up),
        Key::ArrowDown if plain => Some(PaletteKey::Down),
        Key::Enter if plain => Some(PaletteKey::Enter),
        Key::Tab if plain => Some(PaletteKey::Tab),
        Key::Escape => Some(PaletteKey::Escape),
        _ => None,
    }
}

/// The text field `field` names.
fn field_id(field: Field) -> String {
    match field {
        Field::Prompt(prompt) => prompt_field_id(prompt),
        Field::Comment => COMMENT_FIELD_ID.to_owned(),
    }
}

/// Opens `field`'s palette on a "/" word typed just before a key: the page script's message for
/// the word may come after the key.
pub fn open_on_typed_word(cockpit: Cockpit, field: Field) {
    let opened = cockpit.with_drafts(|state, drafts| {
        if field_palette::open(drafts, field).is_some() {
            return None;
        }
        let text = field_palette::text(drafts, field)?.to_owned();
        field_palette::typed(state, drafts, field, &text, Utf16Offset::end_of(&text))
    });
    if let Some(agent) = opened {
        cockpit.change(|state| field_palette::ask_commands(state, agent));
    }
}

/// A key pressed in the field `field_id` while `field`'s palette is open: it moves the highlight,
/// puts the command in the field, or closes the palette. True when Enter has no command to pick,
/// and the field does what Enter does there.
pub fn press_in_palette(cockpit: Cockpit, field: Field, key: PaletteKey, field_id: &str) -> bool {
    let result =
        cockpit.with_drafts(|state, drafts| field_palette::press(state, drafts, field, key));
    match result {
        KeyResult::Taken => false,
        KeyResult::Written(Written { text, caret }) => {
            bridge::set_field_text_at(field_id, text, Some(caret));
            false
        }
        KeyResult::Submit => true,
    }
}

/// Puts the command at `index`, or the highlighted one, in `field`. False when no command is
/// there.
fn pick_in_field(cockpit: Cockpit, field: Field, index: Option<usize>) -> bool {
    let written =
        cockpit.with_drafts(|state, drafts| field_palette::pick(state, drafts, field, index));
    let Some(Written { text, caret }) = written else {
        return false;
    };
    let id = field_id(field);
    bridge::set_field_text_at(&id, text, Some(caret));
    bridge::focus_field(&id);
    true
}

/// The highlighted entry of the host's palette.
fn highlighted_entry(drafts: &Drafts, host: PaletteHost) -> Option<usize> {
    match host {
        PaletteHost::Agent(_) => Some(drafts.palette.highlighted),
        PaletteHost::Field(field) => {
            field_palette::open(drafts, field).map(|open| open.filter.highlighted)
        }
    }
}

/// Left or Right in the menu's filter: on a setting the keys moved to, they change it and the
/// caret stays; elsewhere they move the caret.
fn step_setting(cockpit: Cockpit, agent: AgentId, step: Step, event: &KeyboardEvent) {
    let stepped =
        cockpit.with_drafts(|state, drafts| actions::palette_step(state, drafts, agent, step));
    if let Some(requests) = stepped {
        event.prevent_default();
        cockpit.change(|_| requests);
    }
}

/// The highlighted row's id, which keeps it in view.
fn row_id(highlighted: bool) -> Option<&'static str> {
    highlighted.then_some(HIGHLIGHTED_ENTRY_ID)
}

/// The pointer's part in the highlight, which the rows share.
#[derive(Clone, Copy)]
struct PalettePointer {
    moves: PointerMoves,
    /// The entry the pointer highlighted last, until the scroll effect sees it. It is in view
    /// already: scrolling to it would move the list under the pointer.
    pointed: CopyValue<Option<usize>>,
}

impl PalettePointer {
    /// The pointer moved over the entry at `index`: it takes the highlight.
    fn point(mut self, cockpit: Cockpit, host: PaletteHost, index: usize, event: &MouseEvent) {
        // Writing the drafts renders their readers: only a new entry does.
        let highlighted = highlighted_entry(&cockpit.drafts.peek(), host);
        if self.moves.moved(event) && highlighted != Some(index) {
            let took = cockpit.with_drafts(|state, drafts| {
                match host {
                    PaletteHost::Agent(agent) => {
                        actions::palette_point(state, drafts, agent, index);
                    }
                    PaletteHost::Field(field) => field_palette::point(state, drafts, field, index),
                }
                highlighted_entry(drafts, host) == Some(index)
            });
            if took {
                self.pointed.set(Some(index));
            }
        }
    }
}

#[component]
pub fn Palette(agent: AgentId, origin: PaletteOrigin) -> Element {
    let cockpit: Cockpit = use_context();
    let highlighted = use_memo(move || cockpit.drafts.read().palette.highlighted);
    let moves = use_pointer_moves();
    let mut pointed = use_hook(|| CopyValue::new(None));
    use_context_provider(|| PalettePointer { moves, pointed });
    use_effect(move || {
        let index = highlighted();
        if pointed.replace(None) != Some(index) {
            bridge::reveal(HIGHLIGHTED_ENTRY_ID);
        }
    });
    let (rows, query, commands) = {
        let state = cockpit.state.read();
        let drafts = cockpit.drafts.read();
        let Some(entry) = state.agents.get(&agent) else {
            return rsx! {};
        };
        let query = drafts.palette.query.clone();
        let how = actions::command_match(&drafts.palette);
        let rows = rows(&state, entry, &query, how, origin);
        (rows, query, actions::has_commands(&state, agent))
    };
    let highlighted = highlighted();
    let menu = origin == PaletteOrigin::Button;
    let runs = rows
        .iter()
        .any(|row| matches!(row, Row::Reload { index, .. } if *index == highlighted));
    rsx! {
        div {
            class: if menu { "popover palette palette-menu" } else { "popover palette" },
            role: "dialog",
            aria_label: if menu { actions::menu_name(commands) } else { MenuSection::Commands.title() },
            div { class: "palette-head",
                if menu {
                    Icon { kind: IconKind::Search, size: 14 }
                    MenuFilter { agent, commands }
                } else {
                    span { class: "mono muted", "/" }
                    TypedFilter { query, field: COMPOSER_ID.to_owned() }
                }
            }
            div { class: "palette-list scroll",
                if rows.is_empty() {
                    span { class: "palette-empty",
                        if menu { "{actions::NOTHING_MATCHES}" } else { "No command or skill matches." }
                    }
                }
                for row in rows {
                    match row {
                        Row::Section(section) => rsx! {
                            span { key: "{section.title()}", class: "palette-section", "{section.title()}" }
                        },
                        Row::CommandsLoading => rsx! {
                            CommandsLoading { key: "{LOADING_KEY}" }
                        },
                        Row::Action { index, action, disabled } => rsx! {
                            ActionRow { key: "{index}", agent, index, action, disabled, highlighted: index == highlighted }
                        },
                        Row::Setting { index, action, choices, note } => rsx! {
                            SettingRow { key: "{index}", agent, index, action, choices, note, highlighted: index == highlighted }
                        },
                        // Keyed by position: Claude Code may list two commands under one name.
                        Row::Command { index, command } => rsx! {
                            CommandRow { key: "{index}", host: PaletteHost::Agent(agent), index, command, highlighted: index == highlighted }
                        },
                        Row::Reload { index, reload, disabled } => rsx! {
                            ReloadRow { key: "{index}", agent, index, reload, disabled, highlighted: index == highlighted }
                        },
                    }
                }
            }
            span { class: "palette-foot",
                if menu {
                    "Up and Down to move, Left and Right to change a setting, Enter to pick, Esc to close"
                } else if runs {
                    "Up and Down to move, Enter to run, Esc to close"
                } else {
                    "Up and Down to move, Enter to insert, Esc to close"
                }
            }
        }
    }
}

/// Shows the `/` word of the text `field` holds. Opened by typing, the palette leaves the focus in
/// that field, whose text filters it: this field only mirrors it, and gives the focus back, since a
/// field the app writes as you type would lose keystrokes.
#[component]
fn TypedFilter(query: String, field: String) -> Element {
    rsx! {
        input {
            class: "palette-input",
            r#type: "text",
            aria_label: "Filter commands",
            placeholder: "Type to filter commands and skills",
            readonly: true,
            tabindex: "-1",
            value: "{query}",
            onfocus: move |_| bridge::focus_field(&field),
        }
    }
}

/// The menu's own filter, which takes the focus when the menu opens.
#[component]
fn MenuFilter(agent: AgentId, commands: bool) -> Element {
    let cockpit: Cockpit = use_context();
    rsx! {
        input {
            id: PALETTE_FILTER_ID,
            class: "palette-input",
            r#type: "text",
            aria_label: actions::menu_filter_name(commands),
            placeholder: actions::MENU_FILTER_PLACEHOLDER,
            // Follows the keyboard alone: a render that lags behind typing would put an older
            // filter back.
            initial_value: "",
            onmounted: move |event| async move {
                // The menu may have closed already: nothing to focus then.
                let _ = event.data().set_focus(true).await;
            },
            oninput: move |event: FormEvent| {
                cockpit.with_drafts(|_, drafts| actions::palette_filter(drafts, event.value()));
            },
            onkeydown: move |event: KeyboardEvent| match event.key() {
                // The keys move the highlight, and the filter's caret stays: a text field's Up
                // and Down would take it to the start or the end.
                Key::ArrowDown => {
                    event.prevent_default();
                    cockpit.with_drafts(|state, drafts| actions::palette_move(state, drafts, agent, Direction::Down));
                }
                Key::ArrowUp => {
                    event.prevent_default();
                    cockpit.with_drafts(|state, drafts| actions::palette_move(state, drafts, agent, Direction::Up));
                }
                Key::ArrowLeft => step_setting(cockpit, agent, Step::Previous, &event),
                Key::ArrowRight => step_setting(cockpit, agent, Step::Next, &event),
                Key::Enter => act(cockpit, agent, None),
                _ => {}
            },
        }
    }
}

#[component]
fn ActionRow(
    agent: AgentId,
    index: usize,
    action: MenuAction,
    disabled: bool,
    highlighted: bool,
) -> Element {
    let cockpit: Cockpit = use_context();
    let pointer: PalettePointer = use_context();
    let hint = action.prompt();
    rsx! {
        button {
            id: row_id(highlighted),
            class: if highlighted { "palette-action {HIGHLIGHTED_CLASS}" } else { "palette-action" },
            disabled,
            onmousemove: move |event: MouseEvent| pointer.point(cockpit, PaletteHost::Agent(agent), index, &event),
            title: if disabled { "The agent exited: resume it first" },
            onclick: move |_| act(cockpit, agent, Some(index)),
            span { "{action.label()}" }
            if let Some(hint) = hint {
                span { class: "mono palette-hint", "{hint}" }
            }
        }
    }
}

#[component]
fn SettingRow(
    agent: AgentId,
    index: usize,
    action: MenuAction,
    choices: Vec<SettingChoice>,
    note: Option<String>,
    highlighted: bool,
) -> Element {
    let cockpit: Cockpit = use_context();
    let pointer: PalettePointer = use_context();
    rsx! {
        div {
            id: row_id(highlighted),
            class: if highlighted { "palette-setting {HIGHLIGHTED_CLASS}" } else { "palette-setting" },
            onmousemove: move |event: MouseEvent| pointer.point(cockpit, PaletteHost::Agent(agent), index, &event),
            span { "{action.label()}" }
            if let Some(note) = note {
                span { class: "palette-note", title: "{note}", "{note}" }
            } else {
                div { class: "segmented", role: "group", aria_label: action.label(),
                    for (choice_index, choice) in choices.into_iter().enumerate() {
                        button {
                            key: "{choice_index}",
                            class: if choice.chosen { "segment chosen" } else { "segment" },
                            aria_pressed: choice.chosen,
                            title: choice.title,
                            onclick: move |_| {
                                cockpit.change_with_drafts(|state, drafts| {
                                    drafts.palette.highlighted = index;
                                    actions::choose_setting(state, agent, action, choice_index)
                                });
                                // The button took the focus: the keys go back to the filter.
                                bridge::focus_field(PALETTE_FILTER_ID);
                            },
                            "{choice.label}"
                        }
                    }
                }
            }
        }
    }
}

#[component]
fn CommandsLoading() -> Element {
    rsx! {
        div {
            span { class: "palette-section",
                "{MenuSection::Commands.title()}"
                span { class: "spinner", role: "status", aria_label: actions::COMMANDS_LOADING }
            }
            for (row, (name_width, description_width)) in LOADING_ROWS.into_iter().enumerate() {
                div { key: "{row}", class: "palette-skeleton", aria_hidden: true,
                    span { class: "skeleton skeleton-line", style: "width: {name_width}" }
                    span { class: "skeleton skeleton-line", style: "width: {description_width}" }
                }
            }
        }
    }
}

#[component]
fn CommandRow(
    host: PaletteHost,
    index: usize,
    command: SlashCommand,
    highlighted: bool,
) -> Element {
    let cockpit: Cockpit = use_context();
    let pointer: PalettePointer = use_context();
    rsx! {
        button {
            id: row_id(highlighted),
            class: if highlighted { "palette-item {HIGHLIGHTED_CLASS}" } else { "palette-item" },
            title: if command.description.is_empty() { format!("/{}", command.name) } else { format!("/{}: {}", command.name, command.description) },
            onmousemove: move |event: MouseEvent| pointer.point(cockpit, host, index, &event),
            onclick: move |_| pick(cockpit, host, Some(index)),
            span { class: "palette-item-head",
                span { class: "mono palette-name", "/{command.name}" }
                span { class: "palette-kind", {actions::kind_label(command.kind)} }
            }
            if !command.description.is_empty() {
                span { class: "palette-description", "{command.description}" }
            }
        }
    }
}

/// A reload, which a pick sends at once, as a command row.
#[component]
fn ReloadRow(
    agent: AgentId,
    index: usize,
    reload: Reload,
    disabled: bool,
    highlighted: bool,
) -> Element {
    let cockpit: Cockpit = use_context();
    let pointer: PalettePointer = use_context();
    rsx! {
        button {
            id: row_id(highlighted),
            class: if highlighted { "palette-item {HIGHLIGHTED_CLASS}" } else { "palette-item" },
            disabled,
            title: if disabled { "The agent exited: resume it first" },
            onmousemove: move |event: MouseEvent| pointer.point(cockpit, PaletteHost::Agent(agent), index, &event),
            onclick: move |_| act(cockpit, agent, Some(index)),
            span { class: "palette-item-head",
                span { class: "mono palette-name", "/{reload.name()}" }
                span { class: "palette-kind", {actions::kind_label(CommandKind::Command)} }
            }
            span { class: "palette-description", "{reload.description()}" }
        }
    }
}

/// The "/" palette of a text field: over a page's prompt, whose commands may be another agent's
/// (when that agent runs in another folder, the foot says whose, since the new agent's own list
/// may differ), or under a quote's comment, inside its card.
#[component]
pub fn FieldPalette(field: Field) -> Element {
    let cockpit: Cockpit = use_context();
    let host = PaletteHost::Field(field);
    let highlighted =
        use_memo(move || highlighted_entry(&cockpit.drafts.read(), host).unwrap_or_default());
    let moves = use_pointer_moves();
    let mut pointed = use_hook(|| CopyValue::new(None));
    use_context_provider(|| PalettePointer { moves, pointed });
    use_effect(move || {
        let index = highlighted();
        if pointed.replace(None) != Some(index) {
            bridge::reveal(HIGHLIGHTED_ENTRY_ID);
        }
    });
    let state = cockpit.state.read();
    let drafts = cockpit.drafts.read();
    let Some(open) = field_palette::open(&drafts, field) else {
        return rsx! {};
    };
    let query = open.filter.query.clone();
    let source = open.source;
    let commands: Vec<SlashCommand> = field_palette::entries(&state, &drafts, field)
        .into_iter()
        .cloned()
        .collect();
    let loading = field_palette::loading(&state, &drafts, field);
    // A task that runs in an existing agent lists that agent's commands, once picked.
    let awaits_agent = match field {
        Field::Prompt(PromptField::Task(tab)) => {
            tasks::form(&state, tab).is_some_and(|form| form.place == Place::Agent)
        }
        Field::Prompt(PromptField::NewAgent) | Field::Comment => false,
    };
    let elsewhere = source
        .filter(|source| source.place == SourcePlace::OtherFolder)
        .and_then(|source| state.agents.get(&source.agent))
        .map(BorrowedFrom::new);
    let highlighted = highlighted();
    rsx! {
        div {
            class: match field {
                Field::Prompt(_) => "popover palette in-dialog",
                Field::Comment => "palette in-comment",
            },
            role: "dialog",
            aria_label: "Commands and skills",
            // Esc closes the palette alone, and the page or the comment stays.
            "data-takes-escape": "true",
            // The focus stays in the field, whose blur closes the palette.
            onmousedown: move |event: MouseEvent| event.prevent_default(),
            div { class: "palette-head",
                span { class: "mono muted", "/" }
                TypedFilter { query, field: field_id(field) }
            }
            div { class: "palette-list scroll",
                if source.is_none() && awaits_agent {
                    span { class: "palette-empty", "Pick the agent first: the list shows its commands." }
                } else if source.is_none() {
                    span { class: "palette-empty",
                        "No agent of this profile has run on this machine yet, so there is no list of commands. A command you type still works once the agent starts."
                    }
                } else if commands.is_empty() && !loading {
                    span { class: "palette-empty", "No command or skill matches." }
                }
                for (index, command) in commands.into_iter().enumerate() {
                    CommandRow { key: "{index}", host, index, command, highlighted: index == highlighted }
                }
                if loading {
                    CommandsLoading { key: "{LOADING_KEY}" }
                }
            }
            span { class: "palette-foot",
                if let Some(from) = elsewhere {
                    span { class: "palette-source",
                        span { class: "palette-source-mark", aria_hidden: true }
                        "The agent has not started yet, so these are the commands of "
                        b { "{from.title}" }
                        ", in "
                        span { class: "mono", title: "{from.folder}", "{from.folder_name}" }
                        ". Its own may differ once it starts."
                    }
                }
                "Up and Down to move, Enter to insert, Esc to close"
            }
        }
    }
}

/// The agent in another folder whose commands the new agent page's palette lists.
struct BorrowedFrom {
    title: String,
    folder: String,
    /// The folder's last name, which tells it apart in a line.
    folder_name: String,
}

impl BorrowedFrom {
    /// The folder follows the path rules of the daemon's machine, which may not be the app's.
    fn new(entry: &AgentEntry) -> Self {
        let folder = path_style::shown(&entry.summary.folder);
        let folder_name = PathStyle::of(&entry.summary.folder)
            .file_name(&folder)
            .unwrap_or(&folder)
            .to_owned();
        Self {
            title: entry.summary.title.clone(),
            folder,
            folder_name,
        }
    }
}

#[cfg(test)]
mod tests {
    use cockpit_app::state::fixtures::codex_state_on_an_older_daemon;
    use cockpit_app::state::{Loadable, summary};
    use cockpit_protocol::AgentDetails;

    use super::*;

    #[test]
    fn only_the_menu_has_sections_and_loading_rows_come_last() {
        let state = AppState::new();
        let mut entry = AgentEntry::new(summary(1, AgentStatus::Idle));
        entry.details = Loadable::Loaded(AgentDetails::default());
        entry.commands = vec![SlashCommand {
            name: "review".to_owned(),
            description: "Review the changes on the branch".to_owned(),
            kind: CommandKind::Skill,
        }];
        let sections = |rows: &[Row]| -> Vec<MenuSection> {
            rows.iter()
                .filter_map(|row| match row {
                    Row::Section(section) => Some(*section),
                    _ => None,
                })
                .collect()
        };

        let typed = rows(
            &state,
            &entry,
            "",
            CommandMatch::Anywhere,
            PaletteOrigin::Typed,
        );
        let menu = rows(
            &state,
            &entry,
            "",
            CommandMatch::Anywhere,
            PaletteOrigin::Button,
        );
        entry.commands_requested = true;
        let reloading = rows(
            &state,
            &entry,
            "",
            CommandMatch::Anywhere,
            PaletteOrigin::Button,
        );

        assert!(matches!(
            typed.as_slice(),
            [
                Row::Command { index: 0, .. },
                Row::Reload { index: 1, .. },
                Row::Reload { index: 2, .. }
            ]
        ));
        assert_eq!(
            sections(&menu),
            [
                MenuSection::Context,
                MenuSection::Model,
                MenuSection::Commands
            ]
        );
        assert!(matches!(menu.last(), Some(Row::Reload { .. })));
        assert!(matches!(reloading.last(), Some(Row::CommandsLoading)));
    }

    #[test]
    fn an_exited_agent_lists_the_reloads_turned_off() {
        let state = AppState::new();
        let running = AgentEntry::new(summary(1, AgentStatus::Idle));
        let exited = AgentEntry::new(summary(2, AgentStatus::Exited));
        let disabled = |entry: &AgentEntry| -> Vec<bool> {
            rows(
                &state,
                entry,
                "reload",
                CommandMatch::Anywhere,
                PaletteOrigin::Typed,
            )
            .iter()
            .filter_map(|row| match row {
                Row::Reload { disabled, .. } => Some(*disabled),
                _ => None,
            })
            .collect()
        };

        assert_eq!(disabled(&running), [false, false]);
        assert_eq!(disabled(&exited), [true, true]);
    }

    #[test]
    fn a_program_without_commands_has_a_menu_of_actions_alone() {
        let state = codex_state_on_an_older_daemon(vec![summary(1, AgentStatus::Idle)]);
        let entry = state.agents.values().next().unwrap();

        let menu = rows(
            &state,
            entry,
            "",
            CommandMatch::Anywhere,
            PaletteOrigin::Button,
        );

        assert!(menu.iter().all(|row| matches!(
            row,
            Row::Action { .. }
                | Row::Setting { .. }
                | Row::Section(MenuSection::Context | MenuSection::Model)
        )));
        assert!(menu.iter().any(|row| matches!(
            row,
            Row::Action {
                action: MenuAction::ClearConversation,
                disabled: false,
                ..
            }
        )));
    }
}
