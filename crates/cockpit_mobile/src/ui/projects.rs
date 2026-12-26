//! The projects' page, a project's page and its menus: the field of a new rule, and the question
//! before the project is deleted.

use std::path::PathBuf;

use cockpit_app::format;
use cockpit_app::prefs::{ProfileColor, ProjectId, ProjectRule};
use cockpit_app::state::project_cards::{
    self, NO_RULE, ProjectCard, SuggestedRule, kind_label, rule_text,
};
use cockpit_app::state::projects::{self, ProjectKey, RuleKind};
use cockpit_protocol::MAX_TITLE_CHARS;
use dioxus::prelude::*;
use strum::VariantArray;

use super::agent_menu::MenuRow;
use super::ask_sheet::Ask;
use super::composer;
use super::icons::{Icon, IconKind};
use super::new_agent::FolderPath;
use super::parts::{self, AppBar, Button, ButtonKind, Empty, Lead, TapButton};
use super::pickers::{Mark, MarkView};
use super::presence::{use_last, use_presence};
use super::rows::use_rows;
use crate::phone::Phone;
use crate::phone_state::{Picker, Screen};
use crate::project_places::typed_name;

pub const RULE_TITLE: &str = "Add a rule";
pub const DELETE_TITLE: &str = "Delete the project";
const JOINS: &str = "An agent joins it when its folder is in";

const NAME_FIELD_ID: &str = "edited-project-name";
const RULE_FIELD_ID: &str = "project-rule";

fn kind_icon(kind: RuleKind) -> IconKind {
    match kind {
        RuleKind::Repository => IconKind::Branch,
        RuleKind::Folder => IconKind::Folder,
    }
}

#[component]
pub fn ProjectsPage() -> Element {
    let phone: Phone = use_context();
    let cards = use_memo(move || project_cards::cards(&phone.state.read()));
    let (temporary, kept): (Vec<ProjectCard>, Vec<ProjectCard>) =
        cards().into_iter().partition(|card| card.temporary);
    rsx! {
        AppBar { title: "Projects", lead: Lead::Back,
            TapButton {
                icon: IconKind::Plus,
                label: "New project",
                onclick: move |()| phone.update(|state, own| own.new_project(state)),
            }
        }
        main { class: "page-scroll",
            if kept.is_empty() && temporary.is_empty() {
                Empty {
                    icon: IconKind::List,
                    title: "No project yet",
                    text: "A project groups agents. An agent in a git repository proposes one.",
                }
            } else {
                for card in kept {
                    ProjectRow { key: "{card.key}", card }
                }
                if !temporary.is_empty() {
                    h2 { class: "sheet-title divided", "Temporary: they go away with their last agent" }
                }
                for card in temporary {
                    ProjectRow { key: "{card.key}", card }
                }
                p { class: "form-hint page-hint",
                    "These are this phone's projects. The desktop app keeps its own."
                }
            }
        }
    }
}

#[component]
fn ProjectRow(card: ProjectCard) -> Element {
    let phone: Phone = use_context();
    let summary = card.summary();
    let key = card.key;
    rsx! {
        button {
            class: "choice project-row",
            r#type: "button",
            onclick: move |_| phone.change_phone(|own| own.open_project(key.clone())),
            MarkView { mark: Mark::Swatch(Some(card.color)) }
            span { class: "choice-text",
                span { class: "choice-name", "{card.name}" }
                if let Some(summary) = summary {
                    span { class: "choice-sub ellipsis mono", "{summary}" }
                } else {
                    span { class: "choice-sub ellipsis", "{NO_RULE}" }
                }
            }
            span { class: "count", aria_label: format::count(card.agents, "agent", "agents"), "{card.agents}" }
            Icon { kind: IconKind::ChevronRight, size: 16 }
        }
    }
}

#[component]
pub fn ProjectPage() -> Element {
    let phone: Phone = use_context();
    let card = use_memo(move || phone.phone.read().edited_card(&phone.state.read()));
    let open = use_memo(move || phone.phone.read().screens.contains(&Screen::Project));
    let gone = card.read().is_none() && open();
    // A deleted project's page leaves as it was.
    let Some(card) = use_last(card()).filter(|_| !gone) else {
        return rsx! {
            AppBar { title: "Project", lead: Lead::Back }
            main { class: "page-scroll",
                Empty {
                    icon: IconKind::Info,
                    title: "The project is gone",
                    text: "A temporary project goes away with its last agent.",
                }
            }
        };
    };
    rsx! {
        AppBar { title: "{card.name}", lead: Lead::Back }
        main { class: "page-scroll",
            match card.key.clone() {
                ProjectKey::Kept(id) => rsx! {
                    KeptForm { id, card }
                },
                ProjectKey::Repository(_) | ProjectKey::None => rsx! {
                    TemporaryForm { rules: card.rules }
                },
            }
        }
    }
}

#[component]
fn KeptForm(id: ProjectId, card: ProjectCard) -> Element {
    let phone: Phone = use_context();
    let opened = use_hook(|| CopyValue::new(card.name.clone()));
    let fresh = use_hook(|| {
        let phone = phone.phone.peek();
        phone
            .edited_project
            .as_ref()
            .is_some_and(|edited| edited.fresh)
    });
    let typed = use_hook(|| {
        if fresh {
            String::new()
        } else {
            card.name.clone()
        }
    });
    let agents = match card.agents {
        0 => "No agent is in it now.".to_owned(),
        1 => "1 agent is in it now.".to_owned(),
        count => format!("{count} agents are in it now."),
    };
    rsx! {
        div { class: "form",
            label { class: "fl",
                span { class: "l", "Name" }
                input {
                    id: NAME_FIELD_ID,
                    class: "text-field",
                    r#type: "text",
                    autocomplete: "off",
                    maxlength: "{MAX_TITLE_CHARS}",
                    placeholder: "{opened}",
                    initial_value: "{typed}",
                    onmounted: move |_| {
                        if fresh {
                            composer::focus_field(NAME_FIELD_ID.to_owned());
                        }
                    },
                    // Each key saves: Android may leave the page, or end the app, with the field open.
                    oninput: move |event: FormEvent| phone.update(|state, _| {
                        projects::rename(state, id, typed_name(&opened.peek(), &event.value()));
                    }),
                }
            }
            div { class: "fl",
                span { class: "l", "Color" }
                ColorDots {
                    chosen: card.color,
                    onpick: move |color| phone.update(|state, _| projects::set_color(state, id, color)),
                }
            }
            div { class: "fl",
                span { class: "l", "{JOINS}" }
                Rules { id, rules: card.rules }
            }
            p { class: "form-hint", "{agents}" }
            Button {
                kind: ButtonKind::Danger,
                onclick: move |()| phone.change_phone(|own| own.picker = Some(Picker::DeleteProject(id))),
                "{DELETE_TITLE}"
            }
        }
    }
}

#[component]
pub fn ColorDots(chosen: ProfileColor, onpick: EventHandler<ProfileColor>) -> Element {
    rsx! {
        div { class: "color-dots", role: "group", aria_label: "Color",
            for &color in ProfileColor::VARIANTS {
                button {
                    key: "{color.name()}",
                    class: if color == chosen { "color-dot chosen" } else { "color-dot" },
                    r#type: "button",
                    style: "--project: {color.css()}",
                    aria_label: color.name(),
                    aria_pressed: color == chosen,
                    onclick: move |_| onpick.call(color),
                }
            }
        }
    }
}

#[component]
fn Rules(id: ProjectId, rules: Vec<ProjectRule>) -> Element {
    let phone: Phone = use_context();
    let (drawn, first) = use_rows(&rules);
    rsx! {
        div { class: "rules",
            parts::Fold { open: rules.is_empty(), instant: first,
                p { class: "form-hint rule-none",
                    "No rule yet: only the agents you move to it join it."
                }
            }
            for rule in drawn {
                RuleRow {
                    key: "{kind_label(RuleKind::from(&rule))} {rule_text(&rule)}",
                    id,
                    rule: rules.contains(&rule).then_some(rule),
                    instant: first,
                }
            }
            MenuRow {
                icon: IconKind::Plus,
                label: RULE_TITLE,
                onclick: move |()| phone.change_phone(|own| own.picker = Some(Picker::ProjectRule(id))),
            }
        }
    }
}

/// A rule's row, which folds away once the project no longer has the rule.
#[component]
fn RuleRow(id: ProjectId, rule: Option<ProjectRule>, instant: bool) -> Element {
    let phone: Phone = use_context();
    let drawn = use_hook(|| instant);
    let Some(shown) = use_presence(rule) else {
        return rsx! {};
    };
    let class = parts::fold_class(&shown, drawn);
    let rule = shown.value;
    let text = rule_text(&rule).to_owned();
    rsx! {
        div { class, inert: shown.leaving.then_some(true),
            div { class: "fold-clip",
                div { class: "rule",
                    RuleText { rule: rule.clone() }
                    TapButton {
                        icon: IconKind::Close,
                        label: "Remove {text}",
                        onclick: move |()| phone.update(|state, _| {
                            let at = projects::kept(state, id)
                                .and_then(|project| project.rules.iter().position(|one| *one == rule));
                            if let Some(at) = at {
                                projects::remove_rule(state, id, at);
                            }
                        }),
                    }
                }
            }
        }
    }
}

#[component]
fn RuleText(rule: ProjectRule) -> Element {
    let kind = RuleKind::from(&rule);
    rsx! {
        span { class: "choice-mark", Icon { kind: kind_icon(kind), size: 18 } }
        span { class: "choice-text",
            span { class: "rule-text mono", {rule_text(&rule)} }
            span { class: "choice-sub", {kind_label(kind)} }
        }
    }
}

#[component]
fn TemporaryForm(rules: Vec<ProjectRule>) -> Element {
    let phone: Phone = use_context();
    rsx! {
        div { class: "form",
            div { class: "fl",
                span { class: "l", "{JOINS}" }
                div { class: "rules",
                    for rule in rules {
                        div { key: "{rule_text(&rule)}", class: "rule", RuleText { rule } }
                    }
                }
            }
            p { class: "form-hint",
                "Keep it to rename it, color it, or give it more rules. Until then it goes away with its last agent."
            }
            Button {
                kind: ButtonKind::Primary,
                onclick: move |()| phone.update(|state, own| own.keep_project(state)),
                "Keep the project"
            }
        }
    }
}

/// The field of a new rule, over the folders or the repositories where the agents work. A tap on one
/// writes it in the field, where it can still change.
#[component]
pub fn NewRule(id: ProjectId) -> Element {
    let phone: Phone = use_context();
    let mut kind = use_signal(|| RuleKind::Folder);
    let mut text = use_signal(String::new);
    let suggested =
        use_memo(move || project_cards::suggested_rules(&phone.state.read(), id, kind()));
    let empty = use_memo(move || text.read().trim().is_empty());
    let (hint, placeholder) = match kind() {
        RuleKind::Folder => (
            "It holds the folders inside it too. End it with * for every folder that starts this way.",
            "/home/me/work/app",
        ),
        RuleKind::Repository => (
            "Every clone and worktree of it, on every machine.",
            "github.com/acme/app",
        ),
    };
    rsx! {
        h2 { class: "sheet-title", "{RULE_TITLE}" }
        form {
            class: "rule-form",
            onsubmit: move |event| {
                event.prevent_default();
                if !*empty.peek() {
                    phone.update(|state, own| own.add_rule(state, id, *kind.peek(), &text.peek()));
                }
            },
            div { class: "rule-field",
                div { class: "segmented", role: "group", aria_label: "What the rule is about",
                    for one in [RuleKind::Folder, RuleKind::Repository] {
                        button {
                            key: "{kind_label(one)}",
                            class: if one == kind() { "segment chosen" } else { "segment" },
                            r#type: "button",
                            aria_pressed: one == kind(),
                            onclick: move |_| {
                                if one != *kind.peek() {
                                    kind.set(one);
                                    text.set(String::new());
                                }
                            },
                            {kind_label(one)}
                        }
                    }
                }
                // A field of its own for each kind: the other's text means nothing to it.
                for one in [kind()] {
                    input {
                        key: "{kind_label(one)}",
                        id: RULE_FIELD_ID,
                        class: "text-field mono",
                        r#type: "text",
                        inputmode: "url",
                        enterkeyhint: "done",
                        autocapitalize: "off",
                        autocomplete: "off",
                        "autocorrect": "off",
                        spellcheck: "false",
                        aria_label: kind_label(one),
                        placeholder,
                        oninput: move |event: FormEvent| text.set(event.value()),
                    }
                }
                p { class: "form-hint", "{hint}" }
            }
            if !suggested.read().is_empty() {
                h2 { class: "sheet-title divided", "Where your agents work" }
                div { class: "sheet-items",
                    for rule in suggested() {
                        SuggestionRow {
                            key: "{rule.text}",
                            kind: kind(),
                            chosen: *text.read() == rule.text,
                            rule: rule.clone(),
                            onpick: move |()| {
                                composer::write_field(RULE_FIELD_ID.to_owned(), rule.text.clone(), None);
                                text.set(rule.text.clone());
                            },
                        }
                    }
                }
            }
            div { class: "form-buttons sheet-buttons",
                Button { kind: ButtonKind::Plain, grow: true, onclick: move |()| phone.back(), "Cancel" }
                Button {
                    kind: ButtonKind::Primary,
                    grow: true,
                    submits: true,
                    disabled: empty(),
                    "Add"
                }
            }
        }
    }
}

#[component]
fn SuggestionRow(
    kind: RuleKind,
    rule: SuggestedRule,
    chosen: bool,
    onpick: EventHandler<()>,
) -> Element {
    rsx! {
        button {
            class: if chosen { "choice chosen" } else { "choice" },
            r#type: "button",
            aria_pressed: chosen,
            onclick: move |_| onpick.call(()),
            span { class: "choice-mark", Icon { kind: kind_icon(kind), size: 19 } }
            match kind {
                RuleKind::Folder => rsx! {
                    FolderPath { folder: PathBuf::from(&rule.text) }
                },
                RuleKind::Repository => rsx! {
                    span { class: "choice-name mono", "{rule.text}" }
                },
            }
            span { class: "count", {format::count(rule.agents, "agent", "agents")} }
        }
    }
}

#[component]
pub fn AskDeleteProject(id: ProjectId) -> Element {
    let phone: Phone = use_context();
    let question = use_memo(move || project_cards::delete_question(&phone.state.read(), id));
    rsx! {
        Ask {
            title: DELETE_TITLE,
            question: question(),
            does: "Delete",
            onconfirm: move |()| phone.update(|state, own| own.delete_project(state, id)),
        }
    }
}
