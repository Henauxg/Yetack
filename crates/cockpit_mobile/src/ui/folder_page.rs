//! The folder a new agent starts in, or a conversation goes to: a path to type, the folders inside
//! it, which its machine lists, and the recent folders.

use std::path::Path;

use cockpit_app::machine::MachineId;
use cockpit_app::path_style::PathStyle;
use cockpit_app::state::folder_field::{self, FieldOwner, FolderRow};
use cockpit_app::state::new_agent_form::{self, RecentFolders, RecentRow};
use cockpit_app::state::open_file::UP_ROW;
use cockpit_app::state::{AppState, FolderList, Loadable, projects};
use cockpit_app::{format, path_style};
use dioxus::prelude::*;

use super::composer;
use super::growing::use_growing;
use super::icons::{Icon, IconKind};
use super::new_agent::FolderPath;
use super::parts::{AppBar, Lead};
use super::presence::use_last;
use crate::phone::{Clock, Phone};

const FIELD_ID: &str = "folder-field";

/// The folders drawn at once, and with each part after them.
const FIRST_ROWS: usize = 40;
const MORE_ROWS: usize = 200;

/// The widths of the rows that stand for folders on their way.
const LOADING_ROWS: [&str; 4] = ["34%", "22%", "46%", "28%"];

/// What the page shows of the form whose folder it picks.
#[derive(Debug, Clone, PartialEq)]
struct FolderForm {
    machine: MachineId,
    /// The machine's name.
    name: String,
    folders_unknown: bool,
    recent: RecentFolders,
    list: Option<FolderList>,
}

impl FolderForm {
    fn of(state: &AppState, owner: FieldOwner) -> Option<Self> {
        let machine = folder_field::machine(state, owner)?;
        let known = state.machines.get(machine);
        let new_agent = state.ui.pages.new_agent();
        let recent = match new_agent.filter(|_| owner == FieldOwner::NewAgent) {
            Some(form) => RecentFolders::of(state, form),
            None => RecentFolders::known(state, machine, None),
        };
        Some(Self {
            machine,
            name: known.map_or_else(String::new, |known| known.daemon.machine.clone()),
            folders_unknown: known.is_some_and(|known| known.folders_unknown),
            recent,
            list: folder_field::list(state, owner).cloned(),
        })
    }
}

#[component]
pub fn FolderPage(owner: FieldOwner) -> Element {
    let phone: Phone = use_context();
    let form = FolderForm::of(&phone.state.read(), owner);
    let typed = use_hook(|| phone.drafts.peek().folder(owner).to_owned());
    use_effect(|| composer::focus_field(FIELD_ID.to_owned()));
    let Some(form) = use_last(form) else {
        return rsx! {};
    };
    let FolderForm {
        machine,
        name,
        folders_unknown,
        recent,
        list,
    } = form;
    let heading = format!("Folder on {name}");
    rsx! {
        AppBar { title: "{heading}", lead: Lead::Back }
        form {
            class: "folder-form",
            // The keyboard's own button takes the folder typed.
            onsubmit: move |event| {
                event.prevent_default();
                phone.back();
            },
            input {
                id: FIELD_ID,
                class: "text-field mono",
                r#type: "text",
                inputmode: "url",
                enterkeyhint: "done",
                autocapitalize: "off",
                autocomplete: "off",
                "autocorrect": "off",
                spellcheck: "false",
                aria_label: "{heading}",
                placeholder: "Type the folder's path",
                initial_value: "{typed}",
                oninput: move |event: FormEvent| type_folder(phone, owner, event.value()),
            }
            if folders_unknown {
                p { class: "form-hint", "{folder_field::FOLDERS_UNKNOWN}" }
            }
        }
        main { class: "page-scroll folder-lists",
            if let Some(list) = list {
                Folders { owner, machine, list }
            }
            Recent { owner, recent, machine: name }
        }
    }
}

/// A folder of the list, as its row shows it.
#[derive(Debug, Clone, PartialEq)]
struct ListedFolder {
    name: String,
    /// The project a new agent started there joins. A conversation that moves keeps its own.
    project: Option<String>,
}

/// The rows of the field's list, in the order `folder_field::take` counts them.
fn listed(
    state: &AppState,
    owner: FieldOwner,
    machine: MachineId,
    style: PathStyle,
    list: &FolderList,
    text: &str,
) -> Vec<ListedFolder> {
    let inside = list.folder.to_string_lossy();
    let rows = folder_field::rows(style, list, text).into_iter();
    rows.map(|row| match row {
        FolderRow::Up => ListedFolder {
            name: UP_ROW.to_owned(),
            project: None,
        },
        FolderRow::Folder(entry) => {
            let folder = style.join(&inside, &entry.name);
            let project = (owner == FieldOwner::NewAgent)
                .then(|| projects::for_new_agent(state, machine, Path::new(&folder)))
                .flatten();
            ListedFolder {
                name: entry.name.clone(),
                project: project.map(|key| projects::look(state, &key).name),
            }
        }
    })
    .collect()
}

/// The folders inside the folder that the field names, or those its last name matches.
#[component]
fn Folders(owner: FieldOwner, machine: MachineId, list: FolderList) -> Element {
    let phone: Phone = use_context();
    let loading = matches!(list.listing, Loadable::NotRequested | Loadable::Loading);
    let (rows, notes) = {
        let state = phone.state.read();
        let drafts = phone.drafts.read();
        let text = drafts.folder(owner);
        let style = folder_field::style(&state, owner);
        (
            listed(&state, owner, machine, style, &list, text),
            folder_field::list_notes(style, &list, text),
        )
    };
    let drawn = use_growing(rows.len(), FIRST_ROWS, MORE_ROWS);
    rsx! {
        h2 { class: "sheet-title", "Folders" }
        for (index , row) in rows.into_iter().take(drawn).enumerate() {
            button {
                key: "{row.name}",
                class: "choice appear",
                r#type: "button",
                // The field keeps the focus, and the keyboard stays up.
                onmousedown: composer::keep_focus,
                onclick: move |_| take_row(phone, owner, index),
                span { class: "choice-mark", Icon { kind: IconKind::Folder, size: 20 } }
                span { class: "choice-name mono", "{row.name}" }
                if let Some(project) = row.project {
                    span { class: "row-aside", "{project}" }
                }
            }
        }
        if loading {
            div { role: "status", aria_label: "Loading the folders",
                for width in LOADING_ROWS {
                    LoadingRow { key: "{width}", width }
                }
            }
        }
        for note in notes {
            p { key: "{note}", class: "sheet-empty", "{note}" }
        }
    }
}

#[component]
fn Recent(owner: FieldOwner, recent: RecentFolders, machine: String) -> Element {
    let phone: Phone = use_context();
    let Clock(now) = use_context();
    let heading = recent.heading();
    let placeholders = recent.placeholders();
    let loading_widths = LOADING_ROWS.into_iter().cycle().take(placeholders);
    if recent.rows.is_empty() && placeholders == 0 {
        return match &recent.project {
            Some(project) => rsx! {
                h2 { class: "sheet-title", "{heading}" }
                p { class: "sheet-empty", {new_agent_form::no_recent_folder(project, &machine)} }
            },
            None => rsx! {},
        };
    }
    rsx! {
        h2 { class: "sheet-title", "{heading}" }
        for RecentRow { folder , used , .. } in recent.rows {
            {
                let shown = path_style::shown(&folder);
                let picked = shown.clone();
                rsx! {
                    button {
                        key: "{shown}",
                        class: "choice appear",
                        r#type: "button",
                        onclick: move |_| {
                            let folder = picked.clone();
                            phone.update_form(|own, state, drafts| match owner {
                                FieldOwner::Relocate(agent) => {
                                    own.take_relocate_folder(state, drafts, agent, folder);
                                }
                                FieldOwner::NewAgent
                                | FieldOwner::Task(_)
                                | FieldOwner::TerminalFolder => {
                                    own.take_new_agent_folder(state, drafts, folder);
                                }
                            });
                        },
                        span { class: "choice-mark", Icon { kind: IconKind::Clock, size: 20 } }
                        FolderPath { folder }
                        span { class: "row-aside", {format::ago(used, now())} }
                    }
                }
            }
        }
        if placeholders > 0 {
            div { role: "status", aria_label: "Loading the recent folders",
                for (index , width) in loading_widths.enumerate() {
                    LoadingRow { key: "{index}", width }
                }
            }
        }
    }
}

#[component]
fn LoadingRow(width: &'static str) -> Element {
    rsx! {
        div { class: "choice", aria_hidden: true,
            span { class: "skeleton", style: "width: {width}" }
        }
    }
}

/// Keeps the text typed, and lists the folder it names when that changes.
fn type_folder(phone: Phone, owner: FieldOwner, text: String) {
    let mut drafts = phone.drafts;
    let typed = folder_field::type_folder(&phone.state.peek(), &mut drafts.write(), owner, text);
    if let Some(text) = typed.text {
        composer::write_field(FIELD_ID.to_owned(), text, None);
    }
    if typed.follow {
        phone.update_form(|_, state, drafts| {
            folder_field::follow(state, drafts, owner);
        });
    }
}

/// Completes the path with the folder of the row at `index`, and lists what is inside.
fn take_row(phone: Phone, owner: FieldOwner, index: usize) {
    let mut text = None;
    phone.update_form(|_, state, drafts| {
        text = folder_field::take(state, drafts, owner, Some(index));
    });
    if let Some(text) = text {
        composer::write_field(FIELD_ID.to_owned(), text, None);
    }
}
