//! An agent's files: its folder as a tree, with a search and the filters of what the agent changed
//! and read.

use std::rc::Rc;
use std::time::Duration;

use cockpit_app::state::file_tree::{self, RowKind, TreeFilter};
use cockpit_protocol::AgentId;
use dioxus::prelude::*;

use super::growing::use_growing;
use super::icons::{Icon, IconKind};
use super::parts::{AgentGone, AppBar, Lead, LineCountsView, TapButton};
use super::tabs::TabsButton;
use crate::files_view::{FileRow, FilesView, TreeWatch};
use crate::phone::Phone;

/// How long typing pauses before the search runs.
const SEARCH_PAUSE: Duration = Duration::from_millis(300);
/// The rows drawn at once, about three screens of a phone, and those each pause adds.
const FIRST_ROWS: usize = 80;
const MORE_ROWS: usize = 80;

#[component]
pub fn FilesPage(agent: AgentId) -> Element {
    let phone: Phone = use_context();
    let mut watch = use_hook(|| CopyValue::new(TreeWatch::default()));
    let version = use_memo(move || watch.write().follow(&phone.state.read(), agent));
    let view = use_memo(move || {
        version();
        watch.read().view()
    });
    let text = use_signal(String::new);
    let Some(view) = view() else {
        return rsx! {
            AgentGone { lead: Lead::Back }
        };
    };
    let FilesView {
        title,
        place,
        filter,
        changed,
        read,
        can_collapse,
        reading,
        search,
        rows,
    } = view;
    let refresh = move |()| {
        phone.update(|state, _| {
            if let Some(entry) = state.agents.get_mut(&agent) {
                file_tree::refresh(&mut entry.tree);
            }
        });
    };
    let filters = [
        (TreeFilter::All, "All".to_owned()),
        (TreeFilter::Changed, format!("Changed {changed}")),
        (TreeFilter::Read, format!("Read {read}")),
    ];
    rsx! {
        AppBar {
            title: title.clone(),
            lead: Lead::Back,
            sub: rsx! {
                span { class: "place mono", title: "{place}", "{place}" }
            },
            TapButton {
                icon: IconKind::Reconnect,
                label: "Refresh",
                busy: reading,
                onclick: refresh,
            }
            TapButton {
                icon: IconKind::Collapse,
                label: "Close every folder",
                disabled: !can_collapse,
                onclick: move |()| phone.update(|state, _| file_tree::collapse_all(state, agent)),
            }
            TabsButton { agent }
        }
        SearchField { agent, searched: search, text }
        div { class: "chips", role: "group", aria_label: "Show",
            for (choice , label) in filters {
                button {
                    key: "{choice:?}",
                    class: if choice == filter { "filter-chip chosen" } else { "filter-chip" },
                    r#type: "button",
                    aria_pressed: choice == filter,
                    onclick: move |_| choose_filter(phone, agent, text, choice),
                    "{label}"
                }
            }
        }
        Tree { agent, name: title, rows }
        footer { class: "page-foot words", "{changed} changed, {read} read" }
    }
}

/// The rows, the first ones at once.
#[component]
fn Tree(agent: AgentId, name: String, rows: Vec<Rc<FileRow>>) -> Element {
    let drawn = use_growing(rows.len(), FIRST_ROWS, MORE_ROWS);
    rsx! {
        main { class: "page-scroll files-tree", aria_label: "Files of {name}",
            for row in rows.into_iter().take(drawn) {
                RowView { key: "{row.key}", agent, row }
            }
        }
    }
}

/// Shows what `filter` keeps. The search ends, and one that typing just asked for never starts.
fn choose_filter(phone: Phone, agent: AgentId, mut text: Signal<String>, filter: TreeFilter) {
    text.set(String::new());
    phone.update(|state, _| file_tree::set_filter(state, agent, filter));
}

/// Takes the field's text, and searches for it once typing pauses.
fn type_search(phone: Phone, agent: AgentId, mut text: Signal<String>, typed: String) {
    text.set(typed.clone());
    spawn(async move {
        tokio::time::sleep(SEARCH_PAUSE).await;
        // More typing, or a filter, changed the field meanwhile.
        if *text.peek() == typed {
            phone.update(|state, _| file_tree::set_search(state, agent, &typed));
        }
    });
}

/// The search field, whose `text` reaches the tree once typing pauses. `searched` is the tree's
/// search.
#[component]
fn SearchField(agent: AgentId, searched: String, mut text: Signal<String>) -> Element {
    let phone: Phone = use_context();
    // Spaces typed at the ends are not in the search: they do not count as a change.
    use_effect(use_reactive!(|searched| {
        if text.peek().trim() != searched {
            text.set(searched);
        }
    }));
    rsx! {
        label { class: "sheet-filter files-search",
            Icon { kind: IconKind::Search, size: 18 }
            input {
                class: "sheet-filter-input",
                r#type: "search",
                placeholder: "Find a file",
                aria_label: "Find a file by name",
                spellcheck: false,
                autocomplete: "off",
                autocapitalize: "off",
                value: "{text}",
                oninput: move |event: FormEvent| type_search(phone, agent, text, event.value()),
            }
        }
    }
}

#[component]
fn RowView(agent: AgentId, row: Rc<FileRow>) -> Element {
    let phone: Phone = use_context();
    let depth = row.row.depth;
    match row.row.kind {
        RowKind::Section => {
            return rsx! {
                div { class: "tree-section", "{row.name}" }
            };
        }
        RowKind::Loading => {
            return rsx! {
                div { class: "tree-loading", style: "--depth: {depth}", role: "status", aria_label: "Loading",
                    span { class: "skeleton" }
                }
            };
        }
        RowKind::Note => {
            return rsx! {
                div { class: "tree-note", style: "--depth: {depth}", "{row.name}" }
            };
        }
        RowKind::Folder { .. } | RowKind::File => {}
    }
    let open = match row.row.kind {
        RowKind::Folder { open, .. } => Some(open),
        _ => None,
    };
    let tapped = Rc::clone(&row);
    rsx! {
        button {
            class: row.class(),
            r#type: "button",
            style: "--depth: {depth}",
            aria_expanded: open,
            onclick: move |_| {
                phone.update(|state, own| own.activate_row(state, agent, &tapped.row));
            },
            if row.found_in.is_none() {
                span { class: if open == Some(true) { "chev open" } else { "chev" }, aria_hidden: true,
                    if open.is_some() {
                        Icon { kind: IconKind::ChevronRight, size: 16 }
                    }
                }
            }
            Icon { kind: if open.is_some() { IconKind::Folder } else { IconKind::File }, size: 18 }
            span { class: "tree-name", title: "{row.name}", "{row.name}" }
            if let Some(folders) = &row.found_in {
                span { class: "tree-found-in", title: "{folders}", "{folders}" }
            }
            span { class: "spacer" }
            if let Some(counts) = row.counts() {
                LineCountsView { counts }
            }
            if let Some((class, label)) = row.dot() {
                span { class, role: "img", aria_label: label }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use dioxus::prelude::ScopeId;

    use super::*;
    use crate::demo;
    use crate::phone::testing;

    /// Types in the search field, then taps a filter at once when one is given. Returns what the
    /// tree searches for a second later, and its filter.
    async fn type_then_choose(choice: Option<TreeFilter>) -> (Option<String>, TreeFilter) {
        let (state, own, agent) = demo::opened();
        let mut dom = testing::dom(state, own, || rsx! {});
        dom.rebuild_in_place();
        let phone = testing::phone(&dom);

        dom.in_scope(ScopeId::APP, || {
            let text = Signal::new(String::new());
            type_search(phone, agent, text, "lex".to_owned());
            if let Some(choice) = choice {
                choose_filter(phone, agent, text, choice);
            }
        });
        testing::run_for(&mut dom, Duration::from_secs(1)).await;

        let state = phone.state.peek();
        let tree = &state.agents[&agent].tree;
        let search = tree.search.as_ref().map(|search| search.name.clone());
        (search, tree.filter)
    }

    #[tokio::test(start_paused = true)]
    async fn a_filter_chosen_while_typing_wins_over_the_search() {
        let typed = type_then_choose(None).await;
        let chosen = type_then_choose(Some(TreeFilter::Changed)).await;

        assert_eq!(typed, (Some("lex".to_owned()), TreeFilter::All));
        assert_eq!(chosen, (None, TreeFilter::Changed));
    }
}
