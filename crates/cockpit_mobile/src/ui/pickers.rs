//! The menus that slide up from the bottom: the agents list's, the agent page's model, mode and
//! slash button, and a terminal's.

use cockpit_app::format;
use cockpit_app::prefs::ProfileColor;
use cockpit_app::state::AppState;
use cockpit_app::state::actions::{self, MenuAction, MenuPick, WindowAction};
use cockpit_app::state::agent_badge::AgentBadge;
use cockpit_app::state::agent_options::{self, AgentOptions};
use cockpit_app::state::model_menu::{self, ModelMenu};
use cockpit_app::state::product::Product;
use cockpit_app::state::stop_session::STOP;
use cockpit_app::state::terminal_tab_menu::{self, TerminalTabItem};
use cockpit_app::state::terminals::{self, DockedTerminal};
use cockpit_protocol::{AgentId, AgentOption, CommandKind, MAX_TITLE_CHARS};
use dioxus::prelude::*;

use super::add_profile::{self, ProgramRows};
use super::agent_menu::{self, AgentMenu, AgentRowMenu, RenameForm};
use super::agent_project::{self, AgentProjects, NewProjectForm};
use super::agents::AgentBadgeView;
use super::ask_sheet::{AskClose, AskStop, CLOSE_TITLE};
use super::copy_profiles::CopyTargets;
use super::dictation::{self, AskDownload, AskService, DictationLanguages};
use super::icons::{HarnessLogo, Icon, IconKind};
use super::mcp::McpServerMenu;
use super::model_servers::{AskRemoveServer, ServerRows};
use super::new_agent_sheets::{self, FormChoices};
use super::parts::{Button, ButtonKind};
use super::presence::{use_last, use_presence};
use super::profiles::{AskRemoveProfile, ProfilesMachines, ProfilesMenu};
use super::projects::{self, AskDeleteProject, NewRule};
use super::relocate_sheets::{self, RelocateChoices};
use super::settings::{self, LockTimes};
use super::subagent_page::SubagentMenu;
use super::working_folder::{self, WorkingFolder};
use super::{attachments, composer, model_servers, profiles};
use crate::agents_view;
use crate::composer_view::{self, MenuRow};
use crate::message_images::MessageTo;
use crate::phone::Phone;
use crate::phone_state::{Grouping, Picker, Screen};
use crate::platform::Platform;

#[component]
pub fn PickerSheet() -> Element {
    let phone: Phone = use_context();
    let picker = phone.phone.read().shown_picker(&phone.state.read());
    let Some(shown) = use_presence(picker) else {
        return rsx! {};
    };
    let title = match shown.value {
        Picker::NewAgent(menu) => new_agent_sheets::title(menu),
        Picker::Project => "Project",
        Picker::Machine => "Machine",
        Picker::Grouping => "Group the agents",
        Picker::Model(_) => "Model",
        Picker::Mode(_) => "Permission mode",
        Picker::Commands(agent) => {
            actions::menu_name(actions::has_commands(&phone.state.read(), agent))
        }
        Picker::Terminal(_) => "Terminal menu",
        Picker::TerminalName(_) => TerminalTabItem::Rename.label(),
        Picker::Agent(_) | Picker::AgentRow(_) => "Agent",
        Picker::AgentProject(_) => agent_project::TITLE,
        Picker::NewProject(_) => agent_project::NEW_TITLE,
        Picker::StopSession(_) => STOP,
        Picker::CloseAgent(_) => CLOSE_TITLE,
        Picker::Rename(_) => "Rename",
        Picker::ProjectRule(_) => projects::RULE_TITLE,
        Picker::DeleteProject(_) => projects::DELETE_TITLE,
        Picker::ProfilesMachine => "Machine",
        Picker::Profiles => "Profiles",
        Picker::CopyTarget => "Copy to",
        Picker::ProfileProgram => add_profile::PROGRAM_TITLE,
        Picker::ModelServer => model_servers::TITLE,
        Picker::RemoveProfile(..) => profiles::REMOVE_TITLE,
        Picker::RemoveModelServer(..) => model_servers::REMOVE_TITLE,
        Picker::WorkingFolder(_) => working_folder::TITLE,
        Picker::Relocate(_, menu) => relocate_sheets::title(menu),
        Picker::McpServer(_) => "Server",
        Picker::Subagent(..) => "Subagent",
        Picker::DictationLanguage => dictation::LANGUAGE_TITLE,
        Picker::DictationDownload | Picker::DictationService => "Dictation",
        Picker::LockAfter => settings::TIMES_TITLE,
    };
    rsx! {
        div {
            key: "{shown.opening}",
            class: if shown.leaving { "sheet-layer leaving" } else { "sheet-layer" },
            inert: shown.leaving.then_some(true),
            button {
                class: "scrim",
                "data-back": true,
                aria_label: "Close the menu",
                onclick: move |_| phone.back(),
            }
            // A key counts on the root of a loop alone: a menu that another takes the place of comes
            // up afresh.
            for picker in [shown.value] {
                Sheet { key: "{picker:?}", picker, title }
            }
        }
    }
}

#[component]
fn Sheet(picker: Picker, title: &'static str) -> Element {
    rsx! {
        div { class: "sheet", role: "dialog", aria_label: title,
            div { class: "sheet-grip", aria_hidden: true }
            match picker {
                Picker::Commands(agent) => rsx! { CommandMenu { agent } },
                Picker::Agent(agent) => rsx! { AgentMenu { agent } },
                Picker::AgentRow(agent) => rsx! { AgentRowMenu { agent } },
                Picker::NewProject(agent) => rsx! { NewProjectForm { agent } },
                Picker::StopSession(agent) => rsx! { AskStop { agent } },
                Picker::CloseAgent(agent) => rsx! { AskClose { agent } },
                Picker::Rename(agent) => rsx! { RenameForm { agent } },
                Picker::ProjectRule(id) => rsx! { NewRule { id } },
                Picker::DeleteProject(id) => rsx! { AskDeleteProject { id } },
                Picker::RemoveProfile(machine, profile) => rsx! {
                    AskRemoveProfile { machine, profile }
                },
                Picker::RemoveModelServer(machine, server) => rsx! {
                    AskRemoveServer { machine, server }
                },
                Picker::WorkingFolder(agent) => rsx! { WorkingFolder { agent } },
                Picker::McpServer(agent) => rsx! { McpServerMenu { agent } },
                Picker::Subagent(agent, item) => rsx! { SubagentMenu { agent, item } },
                Picker::Terminal(shown) => rsx! { TerminalMenu { shown } },
                Picker::TerminalName(shown) => rsx! { TerminalName { shown } },
                Picker::DictationDownload => rsx! { AskDownload {} },
                Picker::DictationService => rsx! { AskService {} },
                picker => rsx! {
                    h2 { class: "sheet-title", "{title}" }
                    div { class: "sheet-items",
                        match picker {
                            Picker::NewAgent(menu) => rsx! { FormChoices { menu } },
                            Picker::Relocate(agent, menu) => rsx! { RelocateChoices { agent, menu } },
                            Picker::Project => rsx! { ProjectChoices {} },
                            Picker::AgentProject(agent) => rsx! { AgentProjects { agent } },
                            Picker::Machine => rsx! { MachineChoices {} },
                            Picker::ProfilesMachine => rsx! { ProfilesMachines {} },
                            Picker::Profiles => rsx! { ProfilesMenu {} },
                            Picker::CopyTarget => rsx! { CopyTargets {} },
                            Picker::ProfileProgram => rsx! { ProgramRows {} },
                            Picker::ModelServer => rsx! { ServerRows {} },
                            Picker::Grouping => rsx! { GroupingChoices {} },
                            Picker::Model(agent) => rsx! { ModelChoices { agent } },
                            Picker::Mode(agent) => rsx! { ModeChoices { agent } },
                            Picker::DictationLanguage => rsx! { DictationLanguages {} },
                            Picker::LockAfter => rsx! { LockTimes {} },
                            Picker::Commands(_)
                            | Picker::Agent(_)
                            | Picker::AgentRow(_)
                            | Picker::NewProject(_)
                            | Picker::StopSession(_)
                            | Picker::CloseAgent(_)
                            | Picker::Rename(_)
                            | Picker::ProjectRule(_)
                            | Picker::DeleteProject(_)
                            | Picker::RemoveProfile(..)
                            | Picker::RemoveModelServer(..)
                            | Picker::WorkingFolder(_)
                            | Picker::McpServer(_)
                            | Picker::Subagent(..)
                            | Picker::Terminal(_)
                            | Picker::TerminalName(_)
                            | Picker::DictationDownload
                            | Picker::DictationService => rsx! {},
                        }
                    }
                },
            }
        }
    }
}

#[component]
fn ProjectChoices() -> Element {
    let phone: Phone = use_context();
    let choices = agents_view::project_choices(&phone.state.read(), &phone.phone.read());
    rsx! {
        for (at, choice) in choices.into_iter().enumerate() {
            ChoiceRow {
                key: "{at}",
                name: choice.name.clone(),
                mark: if choice.key.is_some() { Mark::Swatch(choice.color) } else { Mark::None },
                count: choice.count,
                chosen: choice.chosen,
                onclick: move |()| phone.change_phone(|own| {
                    own.project = choice.key.clone();
                    own.picker = None;
                }),
            }
        }
        div { class: "sheet-divider" }
        agent_menu::MenuRow {
            icon: IconKind::Pencil,
            label: "Edit the projects",
            onclick: move |()| phone.open(Screen::Projects),
        }
    }
}

#[component]
fn MachineChoices() -> Element {
    let phone: Phone = use_context();
    let choices = agents_view::machine_choices(&phone.state.read(), &phone.phone.read());
    rsx! {
        for (at, choice) in choices.into_iter().enumerate() {
            ChoiceRow {
                key: "{at}",
                name: choice.name.clone(),
                mark: if choice.key.is_some() { Mark::Server } else { Mark::None },
                count: choice.count,
                chosen: choice.chosen,
                onclick: move |()| phone.change_phone(|own| {
                    own.machine = choice.key;
                    own.picker = None;
                }),
            }
        }
    }
}

#[component]
fn GroupingChoices() -> Element {
    use strum::VariantArray;

    let phone: Phone = use_context();
    let chosen = Grouping::of(&phone.state.read());
    rsx! {
        for &grouping in Grouping::VARIANTS {
            ChoiceRow {
                key: "{grouping:?}",
                name: grouping.label(),
                mark: Mark::None,
                chosen: grouping == chosen,
                onclick: move |()| phone.update(|state, own| {
                    grouping.apply(state);
                    own.picker = None;
                }),
            }
        }
    }
}

/// The agent's model, then its effort. A pick changes the running agent at once.
#[component]
fn ModelChoices(agent: AgentId) -> Element {
    let phone: Phone = use_context();
    let options = AgentOptions::of(&phone.state.read(), agent);
    if let Some(options) = options {
        return rsx! {
            OwnOptions { agent, options: options.model }
        };
    }
    let (menu, model, effort) = {
        let state = phone.state.read();
        let Some(entry) = state.agents.get(&agent) else {
            return rsx! {};
        };
        let summary = &entry.summary;
        let menu = ModelMenu::of_agent(&state, summary);
        (menu, summary.model.clone(), summary.effort)
    };
    let current = model
        .as_deref()
        .and_then(|model| menu.chosen(model))
        .map(|choice| choice.model.clone());
    let efforts = menu.efforts(model.as_deref());
    let two_rows = model_menu::takes_two_rows(&efforts);
    rsx! {
        if let Some(note) = menu.listing_note() {
            div { class: "sheet-empty", role: "status", "{note}" }
        }
        for choice in menu.models {
            ChoiceRow {
                key: "{choice.model}",
                name: choice.label.clone(),
                mark: Mark::None,
                chosen: current.as_ref() == Some(&choice.model),
                onclick: move |()| phone.change(|_, own| {
                    own.picker = None;
                    actions::set_model(agent, choice.model.clone())
                }),
            }
        }
        if !efforts.is_empty() {
            h2 { class: "sheet-title divided", "Effort" }
            div {
                class: if two_rows { "segmented effort-row two-rows" } else { "segmented effort-row" },
                role: "group",
                aria_label: "Effort",
                for level in efforts {
                    button {
                        key: "{format::effort_short_label(level)}",
                        class: if effort == Some(level) { "segment chosen" } else { "segment" },
                        r#type: "button",
                        aria_pressed: effort == Some(level),
                        aria_label: format::effort_label(level),
                        onclick: move |_| phone.change(|_, _| actions::set_effort(agent, level)),
                        "{format::effort_short_label(level)}"
                    }
                }
            }
        }
    }
}

/// What the agent's own program lets the user choose, but its mode.
#[component]
fn OwnOptions(agent: AgentId, options: Vec<AgentOption>) -> Element {
    let phone: Phone = use_context();
    if options.is_empty() {
        let program: Product = phone.product(agent);
        return rsx! {
            div { class: "sheet-empty", role: "status", "{agent_options::nothing_to_choose(program)}" }
        };
    }
    rsx! {
        for (at , option) in options.into_iter().enumerate() {
            // The sheet's own title is above the model.
            if at > 0 || !option.chooses_model() {
                h2 { class: "sheet-title divided", "{option.name}" }
            }
            OwnChoices { agent, closes: option.chooses_model(), option }
        }
    }
}

/// The values of one of the program's own options. A pick changes it at once.
#[component]
fn OwnChoices(agent: AgentId, option: AgentOption, closes: bool) -> Element {
    let phone: Phone = use_context();
    rsx! {
        for choice in agent_options::choices(&option) {
            if let Some(heading) = &choice.heading {
                h2 { class: "sheet-title", "{heading}" }
            }
            ChoiceRow {
                name: choice.name.clone(),
                sub: choice.description.clone(),
                mark: Mark::None,
                chosen: choice.chosen,
                onclick: {
                    let id = option.id.clone();
                    move |()| {
                        let (id, value) = (id.clone(), choice.value.clone());
                        phone.change(move |_, own| {
                            if closes {
                                own.picker = None;
                            }
                            agent_options::choose(agent, id, value)
                        });
                    }
                },
            }
        }
    }
}

/// The agent's permission mode, with what each does. A pick changes the running agent at once.
#[component]
fn ModeChoices(agent: AgentId) -> Element {
    let phone: Phone = use_context();
    let options = AgentOptions::of(&phone.state.read(), agent);
    if let Some(options) = options {
        return rsx! {
            if let Some(mode) = options.mode {
                OwnChoices { agent, option: mode, closes: true }
                div { class: "sheet-empty", "{agent_options::OWN_MODES}" }
            }
        };
    }
    let Some((harness, current)) = phone
        .state
        .read()
        .agents
        .get(&agent)
        .map(|entry| (entry.summary.harness, entry.summary.mode))
    else {
        return rsx! {};
    };
    let modes = model_menu::modes(harness, Some(current));
    rsx! {
        for mode in modes {
            ChoiceRow {
                key: "{format::mode_label(harness, mode)}",
                name: format::mode_label(harness, mode),
                sub: format::mode_description(harness, mode).to_owned(),
                mark: Mark::Icon(composer::mode_icon(mode)),
                chosen: mode == current,
                onclick: move |()| phone.change(|_, own| {
                    own.picker = None;
                    actions::set_mode(agent, mode)
                }),
            }
        }
    }
}

/// The slash button's menu: a filter, the actions, then the agent's commands and skills. A
/// command goes at the start of the message, ready for what follows it; the others go at once.
#[component]
fn CommandMenu(agent: AgentId) -> Element {
    let phone: Phone = use_context();
    let commands = actions::has_commands(&phone.state.read(), agent);
    let Some(rows) = composer_view::menu_rows(&phone.state.read(), &phone.drafts.read(), agent)
    else {
        return rsx! {};
    };
    rsx! {
        label { class: "sheet-filter",
            Icon { kind: IconKind::Search, size: 18 }
            input {
                class: "sheet-filter-input",
                r#type: "text",
                aria_label: actions::menu_filter_name(commands),
                placeholder: actions::MENU_FILTER_PLACEHOLDER,
                // Follows the keyboard alone: a render that lags behind typing would put an older
                // filter back.
                initial_value: "",
                oninput: move |event: FormEvent| {
                    let mut drafts = phone.drafts;
                    actions::palette_filter(&mut drafts.write(), event.value());
                },
            }
        }
        div { class: "sheet-items",
            if rows.is_empty() {
                div { class: "sheet-empty", "{actions::NOTHING_MATCHES}" }
            }
            // Keyed by position: Claude Code may list two commands under one name.
            for (at, row) in rows.into_iter().enumerate() {
                CommandMenuRow {
                    key: "{at}",
                    row,
                    onpick: move |entry| pick_entry(phone, agent, entry, false),
                }
            }
        }
    }
}

/// A terminal's menu: the desktop's rows, but for the move to another dock.
#[component]
fn TerminalMenu(shown: DockedTerminal) -> Element {
    let phone: Phone = use_context();
    let DockedTerminal { agent, terminal } = shown;
    let menu = {
        let state = phone.state.read();
        let items = terminal_tab_menu::items(&state, agent, terminal);
        items.map(|items| {
            let heading = terminal_tab_menu::heading(&state, agent, terminal);
            (heading, terminal_name(&state, shown), items)
        })
    };
    // A menu that leaves with its terminal goes on showing its rows.
    let Some((heading, name, items)) = use_last(menu) else {
        return rsx! {};
    };
    let rows = items
        .into_iter()
        .filter(|item| !matches!(item, TerminalTabItem::MoveTo(_)));
    rsx! {
        h2 { class: "sheet-title ellipsis", title: "{name}", "{heading}: {name}" }
        div { class: "sheet-items",
            for item in rows {
                TerminalMenuRow { key: "{item.key()}", shown, item }
            }
        }
    }
}

fn terminal_name(state: &AppState, shown: DockedTerminal) -> String {
    state
        .agents
        .get(&shown.agent)
        .and_then(|entry| entry.terminals.tab(shown.terminal))
        .map(|tab| tab.label().to_owned())
        .unwrap_or_default()
}

#[component]
fn TerminalMenuRow(shown: DockedTerminal, item: TerminalTabItem) -> Element {
    let phone: Phone = use_context();
    let platform: Platform = use_context();
    let DockedTerminal { agent, terminal } = shown;
    let (icon, sub) = match item {
        TerminalTabItem::Share | TerminalTabItem::StopSharing => (IconKind::Eye, item.title()),
        TerminalTabItem::Rename => (IconKind::Pencil, ""),
        TerminalTabItem::CopyId => (IconKind::Copy, ""),
        TerminalTabItem::Pin | TerminalTabItem::Unpin | TerminalTabItem::MoveTo(_) => {
            (IconKind::Pin, "")
        }
        TerminalTabItem::Close(_) => (IconKind::Close, "Ends its shell"),
    };
    let pick = move |_| {
        if item == TerminalTabItem::CopyId {
            platform.copy(terminal_tab_menu::id_text(terminal));
        }
        phone.change(|state, own| {
            own.picker = None;
            match item {
                TerminalTabItem::Rename => {
                    own.picker = Some(Picker::TerminalName(shown));
                    Vec::new()
                }
                TerminalTabItem::Close(_) => own.close_terminal(state, agent, terminal),
                _ => terminal_tab_menu::run(state, agent, terminal, item),
            }
        });
    };
    rsx! {
        button {
            class: if matches!(item, TerminalTabItem::Close(_)) { "choice danger divided" } else { "choice" },
            r#type: "button",
            onclick: pick,
            span { class: "choice-mark", Icon { kind: icon, size: 20 } }
            span { class: "choice-text",
                span { class: "choice-name", "{item.label()}" }
                if !sub.is_empty() {
                    span { class: "choice-sub", "{sub}" }
                }
            }
        }
    }
}

const TERMINAL_NAME_ID: &str = "terminal-name";

/// Names a terminal. An empty name gives the shell's own title back.
#[component]
fn TerminalName(shown: DockedTerminal) -> Element {
    let phone: Phone = use_context();
    let DockedTerminal { agent, terminal } = shown;
    let opened_with = use_hook(|| {
        let state = phone.state.peek();
        let tab = state.agents.get(&agent);
        tab.and_then(|entry| entry.terminals.tab(terminal))
            .map(|tab| tab.shown_title().to_owned())
            .unwrap_or_default()
    });
    let mut typed = use_signal(|| opened_with.clone());
    let text = opened_with.clone();
    use_effect(|| composer::focus_field(TERMINAL_NAME_ID.to_owned()));
    rsx! {
        form {
            class: "sheet-form",
            onsubmit: move |event| {
                event.prevent_default();
                phone.change(|state, own| {
                    own.picker = None;
                    terminals::start_rename(state, agent, terminal);
                    terminals::finish_rename(state, agent, terminal, &opened_with, &typed.peek())
                });
            },
            label { class: "l", r#for: TERMINAL_NAME_ID, "The terminal's name" }
            input {
                id: TERMINAL_NAME_ID,
                class: "text-field",
                r#type: "text",
                maxlength: "{MAX_TITLE_CHARS}",
                autocapitalize: "off",
                initial_value: "{text}",
                oninput: move |event: FormEvent| typed.set(event.value()),
            }
            p { class: "choice-sub", "Without a name, it shows its shell's title." }
            Button { kind: ButtonKind::Primary, submits: true, {TerminalTabItem::Rename.label()} }
        }
    }
}

/// Acts on a row of the slash button's menu, and closes the menu.
/// `typed`: the list of a "/" word, whose message has the focus and the caret already.
pub(super) fn pick_entry(phone: Phone, agent: AgentId, entry: MenuPick, typed: bool) {
    let command = matches!(entry, MenuPick::Command(_)) && !typed;
    let mut window = None;
    phone.change_with_drafts(|state, drafts| {
        let picked = actions::pick_entry(state, drafts, agent, entry);
        window = picked.window;
        picked.requests
    });
    phone.change_phone(|own| own.picker = None);
    if window == Some(WindowAction::ChooseImages) {
        attachments::choose_images(phone, MessageTo::Agent(agent));
    }
    if command {
        composer::focus_message(agent);
    }
}

/// A row of the slash button's menu, or of the list of a "/" word being typed.
#[component]
pub fn CommandMenuRow(row: MenuRow, onpick: EventHandler<MenuPick>) -> Element {
    let pick = row.pick();
    let onclick = move |_| {
        if let Some(entry) = pick.clone() {
            onpick.call(entry);
        }
    };
    match row {
        MenuRow::Section(section) => rsx! {
            h2 { class: "sheet-title", "{section.title()}" }
        },
        MenuRow::Action { action, disabled } => rsx! {
            button { class: "choice", r#type: "button", disabled, onclick,
                span { class: "choice-mark",
                    Icon { kind: action_icon(action), size: 20 }
                }
                span { class: "choice-name", "{action.label()}" }
            }
        },
        MenuRow::Command {
            name,
            description,
            kind,
        } => rsx! {
            CommandChoice { name, description, kind: actions::kind_label(kind), disabled: false, onclick }
        },
        MenuRow::Reload { reload, disabled } => rsx! {
            CommandChoice {
                name: reload.name(),
                description: reload.description(),
                kind: actions::kind_label(CommandKind::Command),
                disabled,
                onclick,
            }
        },
        MenuRow::Loading => rsx! {
            div { class: "sheet-empty", role: "status",
                span { class: "spinner", aria_hidden: true }
                "{actions::COMMANDS_LOADING}…"
            }
        },
    }
}

/// A command's row: its name, what it does, and whether it is a skill.
#[component]
fn CommandChoice(
    name: String,
    description: String,
    kind: &'static str,
    disabled: bool,
    onclick: EventHandler<MouseEvent>,
) -> Element {
    rsx! {
        button {
            class: "choice command-choice",
            r#type: "button",
            disabled,
            onclick: move |event| onclick.call(event),
            span { class: "choice-text",
                span { class: "choice-name command-name", title: "/{name}", "/{name}" }
                if !description.is_empty() {
                    span { class: "choice-sub", "{description}" }
                }
            }
            span { class: "command-kind", "{kind}" }
        }
    }
}

/// The icon of an action of the slash button's menu, as the mockups draw it. The phone lists
/// only those with an icon of their own.
fn action_icon(action: MenuAction) -> IconKind {
    match action {
        MenuAction::ClearConversation => IconKind::Undo,
        MenuAction::CompactConversation => IconKind::Collapse,
        MenuAction::AttachImage => IconKind::Plus,
        MenuAction::ExportConversation
        | MenuAction::Rename
        | MenuAction::SetEmoji
        | MenuAction::SendLater
        | MenuAction::OpenFile
        | MenuAction::CloseAgent
        | MenuAction::PerformanceInfo
        | MenuAction::Model
        | MenuAction::Effort
        | MenuAction::Mode => IconKind::List,
    }
}

/// What a row of a menu shows before its name.
#[derive(Debug, Clone, PartialEq)]
pub enum Mark {
    None,
    Server,
    Icon(IconKind),
    /// A project's color.
    Swatch(Option<ProfileColor>),
    Profile(AgentBadge),
    Program(Product),
}

#[component]
pub fn MarkView(mark: Mark) -> Element {
    let drawn = match mark {
        Mark::None => return rsx! {},
        Mark::Server => rsx! {
            Icon { kind: IconKind::Server, size: 16 }
        },
        Mark::Icon(kind) => rsx! {
            Icon { kind, size: 18 }
        },
        Mark::Swatch(Some(color)) => rsx! {
            span { class: "swatch", style: "--project: {color.css()}" }
        },
        Mark::Swatch(None) => rsx! {
            span { class: "swatch none" }
        },
        Mark::Profile(badge) => rsx! {
            AgentBadgeView { badge, big: true }
        },
        Mark::Program(program) if program.logo_path().is_some() => rsx! {
            HarnessLogo { program }
        },
        Mark::Program(_) => rsx! {
            Icon { kind: IconKind::Terminal, size: 18 }
        },
    };
    rsx! {
        span { class: "choice-mark", {drawn} }
    }
}

#[component]
pub fn ChoiceRow(
    name: String,
    /// What the choice does, under its name.
    sub: Option<String>,
    /// The same, for words that do not all look alike.
    detail: Option<Element>,
    mark: Mark,
    count: Option<usize>,
    /// A word at the right, such as why it cannot be chosen.
    aside: Option<String>,
    #[props(default)] disabled: bool,
    chosen: bool,
    onclick: EventHandler<()>,
) -> Element {
    rsx! {
        button {
            class: if chosen { "choice chosen" } else { "choice" },
            r#type: "button",
            aria_pressed: chosen,
            disabled,
            onclick: move |_| onclick.call(()),
            MarkView { mark }
            match detail.or_else(|| sub.map(|sub| rsx! { "{sub}" })) {
                Some(detail) => rsx! {
                    span { class: "choice-text",
                        span { class: "choice-name", "{name}" }
                        span { class: "choice-sub", {detail} }
                    }
                },
                None => rsx! {
                    span { class: "choice-name", "{name}" }
                },
            }
            if let Some(aside) = aside {
                span { class: "row-aside", "{aside}" }
            }
            if let Some(count) = count {
                span { class: "count", "{count}" }
            }
            span { class: "choice-check",
                if chosen {
                    Icon { kind: IconKind::Check, size: 18 }
                }
            }
        }
    }
}
