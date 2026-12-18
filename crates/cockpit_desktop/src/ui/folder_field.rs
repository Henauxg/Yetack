//! The folder field of the new agent page, the Move or Fork page and the terminal folder dialog:
//! the folders of the folder it names, and its keys.

use cockpit_app::format;
use cockpit_app::state::actions::Direction;
use cockpit_app::state::folder_field::{self, FieldOwner, FolderRow};
use cockpit_app::state::{FolderList, Loadable, relocate};
use cockpit_protocol::Completeness;
use dioxus::prelude::*;

use crate::bridge::{self, HIGHLIGHTED_CLASS, HighlightedList};
use crate::connection::Cockpit;
use crate::ui::dialogs::{PointerMoves, use_pointer_moves};
use crate::ui::icons::{Icon, IconKind};
use crate::ui::open_file::{self as open_file_view, UP_ROW};

/// The widths of the rows that stand for the folder field's folders on their way.
const FOLDER_LOADING_ROWS: [&str; 4] = ["34%", "22%", "46%", "28%"];

/// The folders of the folder the field names, in the recent folders' place. `escape` says what Esc
/// does in the dialog.
#[component]
pub(super) fn FolderRows(list: FolderList, owner: FieldOwner, escape: &'static str) -> Element {
    let cockpit: Cockpit = use_context();
    let pointer = use_pointer_moves();
    let (text, highlighted) = {
        let drafts = cockpit.drafts.read();
        let draft = drafts.folder_draft(owner);
        (draft.text.clone(), draft.highlighted)
    };
    let style = folder_field::style(&cockpit.state.peek(), owner);
    let rows = folder_field::rows(style, &list, &text);
    let (_, segment) = style.split(&text);
    let segment = segment.to_owned();
    let folder_rows = rows
        .iter()
        .filter(|row| matches!(row, FolderRow::Folder(_)))
        .count();
    rsx! {
        div { class: "field-group",
            span { class: "field-label", "Folders" }
            div { class: "folder-browse scroll", role: "listbox", aria_label: "Folders",
                for (index, row) in rows.iter().enumerate() {
                    {folder_row(cockpit, pointer, owner, *row, index, highlighted == Some(index))}
                }
                match &list.listing {
                    Loadable::NotRequested | Loadable::Loading => rsx! {
                        for width in FOLDER_LOADING_ROWS {
                            div { class: "open-file-row placeholder", aria_hidden: true,
                                span { class: "skeleton", style: "width: 14px; height: 14px" }
                                span { class: "skeleton skeleton-line", style: "width: {width}" }
                            }
                        }
                    },
                    Loadable::Failed(error) => rsx! {
                        span { class: "list-empty", "{format::sentence(error)}" }
                    },
                    Loadable::Loaded(listing) => rsx! {
                        if folder_rows == 0 {
                            span { class: "list-empty",
                                if segment.is_empty() {
                                    "This folder holds no folder."
                                } else {
                                    "No folder here holds \"{segment}\"."
                                }
                            }
                        }
                        if listing.completeness == Completeness::Truncated {
                            span { class: "list-empty",
                                "This folder holds too many entries: some folders are left out."
                            }
                        }
                    },
                }
            }
            span { class: "folder-note",
                "Tab to complete, Backspace to go up, {escape}"
            }
        }
    }
}

fn folder_row(
    cockpit: Cockpit,
    pointer: PointerMoves,
    owner: FieldOwner,
    row: FolderRow<'_>,
    index: usize,
    highlighted: bool,
) -> Element {
    let class = if highlighted {
        format!("switcher-row open-file-row {HIGHLIGHTED_CLASS}")
    } else {
        "switcher-row open-file-row".to_owned()
    };
    let point = move |event: MouseEvent| {
        // Writing the drafts renders their readers: only a new row does.
        if pointer.moved(&event)
            && cockpit.drafts.peek().folder_draft(owner).highlighted != Some(index)
        {
            cockpit.with_drafts(|state, drafts| folder_field::point(state, drafts, owner, index));
        }
    };
    let click = move |_| {
        take_folder(cockpit, owner, Some(index));
    };
    match row {
        FolderRow::Up => rsx! {
            button { key: "{UP_ROW}", class, onmousemove: point, onclick: click,
                Icon { kind: IconKind::Folder, size: 14 }
                span { class: "open-file-name mono", "{UP_ROW}" }
            }
        },
        FolderRow::Folder(entry) => rsx! {
            button { key: "{entry.name}", class, onmousemove: point, onclick: click,
                {open_file_view::entry_parts(entry)}
            }
        },
    }
}

/// Keeps the typed folder, and lists the folder it names when that changes.
pub(super) fn type_folder(cockpit: Cockpit, owner: FieldOwner, text: String) {
    let typed =
        cockpit.with_drafts(|state, drafts| folder_field::type_folder(state, drafts, owner, text));
    if let Some(text) = typed.text {
        bridge::set_field_text(&bridge::folder_field_id(owner), text);
    }
    if typed.follow {
        cockpit.update_with_drafts(|state, drafts| folder_field::follow(state, drafts, owner));
    }
    folder_changed(cockpit, owner);
}

/// Puts the folder the field names, resolved, in the field, as it goes to the daemon: a `~` shows
/// as the home folder. The form sends it next.
pub(super) fn show_resolved(cockpit: Cockpit, owner: FieldOwner) {
    let shown =
        cockpit.with_drafts(|state, drafts| folder_field::show_resolved(state, drafts, owner));
    if let Some(text) = shown {
        bridge::set_field_text(&bridge::folder_field_id(owner), text);
        folder_changed(cockpit, owner);
    }
}

/// The page that forks or moves a conversation follows its field's text.
fn folder_changed(cockpit: Cockpit, owner: FieldOwner) {
    if let FieldOwner::Relocate(agent) = owner {
        cockpit.update_with_drafts(|state, drafts| relocate::folder_changed(state, drafts, agent));
    }
}

/// The folder field's keys, as the "Open file" dialog's path field has them. Enter takes the
/// highlighted folder, or with none highlighted, runs `submit`: it starts the agent, or forks or
/// moves its conversation.
pub(super) fn folder_key(
    cockpit: Cockpit,
    owner: FieldOwner,
    event: &KeyboardEvent,
    submit: impl FnOnce(),
) {
    if event.modifiers().alt() || event.is_composing() {
        return;
    }
    let direction = match event.key() {
        Key::ArrowDown => Direction::Down,
        Key::ArrowUp => Direction::Up,
        Key::Tab if !event.modifiers().shift() => {
            // With no row to take, Tab moves the focus as usual.
            if take_folder(cockpit, owner, None) {
                event.prevent_default();
            }
            return;
        }
        Key::Enter => {
            event.prevent_default();
            if !take_folder(cockpit, owner, None) {
                submit();
            }
            return;
        }
        // The page's script passes Backspace on only with the caret at the end and nothing
        // selected.
        Key::Backspace => {
            if let Some(text) =
                cockpit.with_drafts(|state, drafts| folder_field::text_above(state, drafts, owner))
            {
                event.prevent_default();
                cockpit.update_with_drafts(|state, drafts| {
                    folder_field::set_text(state, drafts, owner, text.clone())
                });
                folder_changed(cockpit, owner);
                bridge::set_field_text(&bridge::folder_field_id(owner), text);
            }
            return;
        }
        _ => return,
    };
    // The keys move the highlight, and the field's caret stays. The first opens the list.
    event.prevent_default();
    if cockpit.with_drafts(|state, _| folder_field::list(state, owner).is_none()) {
        cockpit.update_with_drafts(|state, drafts| folder_field::follow(state, drafts, owner));
    } else {
        cockpit.with_drafts(|state, drafts| {
            folder_field::move_highlight(state, drafts, owner, direction);
        });
        bridge::scroll_to_highlighted(HighlightedList::DialogOrPage);
    }
}

/// Takes a row, or the highlighted one, and puts the field's new text in it. A click took the
/// focus from the field: it goes back there. Returns whether a row was taken.
fn take_folder(cockpit: Cockpit, owner: FieldOwner, index: Option<usize>) -> bool {
    let mut new_text = None;
    cockpit.update_with_drafts(|state, drafts| {
        new_text = folder_field::take(state, drafts, owner, index);
    });
    let Some(text) = new_text else {
        return false;
    };
    folder_changed(cockpit, owner);
    bridge::set_field_text(&bridge::folder_field_id(owner), text);
    bridge::focus_field_at_end(&bridge::folder_field_id(owner));
    true
}
