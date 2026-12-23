//! The menu of an agent's folder: the forks and the moves of its conversation, and its git.

use cockpit_app::state::git::{MenuBranch, MenuGit};
use cockpit_app::state::{RelocateAction, relocate};
use cockpit_protocol::AgentId;
use dioxus::prelude::*;

use super::icons::IconKind;
use super::new_agent::FolderPath;
use super::parts::use_copy;
use super::pickers::{ChoiceRow, Mark};
use crate::phone::Phone;
use crate::platform::Platform;

pub const TITLE: &str = "Working folder";

/// A row that opens the page of a fork or a move.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct RelocateRow {
    action: RelocateAction,
    blocked: Option<&'static str>,
}

#[component]
pub fn WorkingFolder(agent: AgentId) -> Element {
    let phone: Phone = use_context();
    let view = use_memo(move || {
        let state = phone.state.read();
        let entry = state.agents.get(&agent)?;
        let rows: Vec<RelocateRow> = [RelocateAction::Fork, RelocateAction::Move]
            .into_iter()
            .filter(|&action| relocate::offered(&state, agent, action))
            .map(|action| RelocateRow {
                action,
                blocked: relocate::blocked(&state, agent, action),
            })
            .collect();
        Some((entry.summary.folder.clone(), rows, MenuGit::of(entry)))
    });
    let Some((folder, rows, git)) = view() else {
        return rsx! {};
    };
    rsx! {
        h2 { class: "sheet-title", "{TITLE}" }
        div { class: "sheet-folder", FolderPath { folder } }
        div { class: "sheet-items",
            for RelocateRow { action , blocked } in rows {
                {
                    let (icon, name, does) = match action {
                        RelocateAction::Fork => {
                            (IconKind::Fork, "Fork to…", "A copy goes on beside this one")
                        }
                        RelocateAction::Move => {
                            (IconKind::Move, "Move to…", "Another folder, profile or machine")
                        }
                    };
                    rsx! {
                        ChoiceRow {
                            key: "{name}",
                            name,
                            sub: blocked.unwrap_or(does),
                            mark: Mark::Icon(icon),
                            disabled: blocked.is_some(),
                            chosen: false,
                            onclick: move |()| phone.update_form(|own, state, drafts| {
                                own.open_relocate(state, drafts, agent, action);
                            }),
                        }
                    }
                }
            }
            match git {
                MenuGit::Unavailable => rsx! {},
                MenuGit::Reading => rsx! {
                    h2 { class: "sheet-title divided", "Git" }
                    p { class: "sheet-empty", role: "status", "Reading the branch…" }
                },
                MenuGit::Outside => rsx! {
                    h2 { class: "sheet-title divided", "Git" }
                    p { class: "sheet-empty", "This folder is not in a git repository." }
                },
                MenuGit::Branch(branch) => rsx! {
                    h2 { class: "sheet-title divided", "Git" }
                    GitRows { agent, branch }
                },
            }
        }
    }
}

#[component]
fn GitRows(agent: AgentId, branch: MenuBranch) -> Element {
    let phone: Phone = use_context();
    let platform: Platform = use_context();
    let MenuBranch {
        branch,
        name,
        uncommitted,
        github,
        ..
    } = branch;
    let detached = name.is_none();
    let (copied, copy) = use_copy(name.unwrap_or_default());
    let on_github = github.is_some();
    rsx! {
        ChoiceRow {
            name: if copied { "Copied" } else { "Copy the branch name" },
            mark: Mark::Icon(if copied { IconKind::Check } else { IconKind::Copy }),
            aside: branch,
            disabled: detached,
            chosen: false,
            onclick: move |()| copy.call(()),
        }
        ChoiceRow {
            name: "Show the uncommitted files",
            mark: Mark::Icon(IconKind::File),
            aside: uncommitted.clone().unwrap_or_else(|| "none".to_owned()),
            disabled: uncommitted.is_none(),
            chosen: false,
            onclick: move |()| phone.update(|state, own| own.open_uncommitted(state, agent)),
        }
        ChoiceRow {
            name: "Open the branch on GitHub",
            mark: Mark::Icon(IconKind::Branch),
            aside: (!on_github).then(|| "not there".to_owned()),
            disabled: !on_github,
            chosen: false,
            onclick: move |()| {
                let Some(page) = &github else {
                    return;
                };
                let opened = platform.open_url(page);
                phone.update(|state, own| {
                    own.picker = None;
                    if let Err(error) = opened {
                        state.ui.report(format!("The browser did not open: {error}"));
                    }
                });
            },
        }
    }
}
