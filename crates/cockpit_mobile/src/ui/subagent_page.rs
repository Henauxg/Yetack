//! A subagent's page: what waits for your answer, what it did, the prompt it got and its calls.

use cockpit_app::state::agent_map::{self, StopKind};
use cockpit_app::state::agent_map_rows::{
    MESSAGES_NOT_HELD, NO_CALLS, NO_MESSAGES, PROMPT_NOT_HELD, STOPPED_BY_YOU,
};
use cockpit_app::state::subagent_menu::SubagentItem;
use cockpit_protocol::{AgentId, ItemId};
use dioxus::prelude::*;

use super::agent_menu::MenuRow;
use super::agent_page::{self, Folds, HistoryView, StepView};
use super::cards::{ApprovalCard, PlanCard, QuestionCard};
use super::icons::IconKind;
use super::markdown::Markdown;
use super::parts::{self, AgentGone, AppBar, Chevron, Empty, Lead, TapButton};
use super::presence::{use_last, use_presence};
use super::rows::use_rows;
use super::task_stop::use_rest;
use crate::chat_view::{ApprovalStep, CountedEdits, HistoryLine, Step, StepShape};
use crate::map_view::{self, Child, Ending, Entry, Starter, SubagentBody, SubagentHead};
use crate::phone::{Clock, Phone};
use crate::phone_state::Picker;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Tab {
    Transcript,
    Prompt,
    Calls,
}

#[component]
pub fn SubagentPage(agent: AgentId, item: ItemId) -> Element {
    let phone: Phone = use_context();
    let Clock(now) = use_context();
    let gone = use_memo(move || !phone.state.read().agents.contains_key(&agent));
    let folds = agent_page::use_folds(agent);
    let mut tab = use_signal(|| Tab::Transcript);
    let head = use_memo(move || map_view::head(&phone.state.read(), agent, item, now()));
    let source = use_memo(move || map_view::source(&phone.state.read(), agent, item));
    let mut counted = use_hook(|| CopyValue::new(CountedEdits::new()));
    let body = use_memo(move || {
        source.read();
        let state = phone.state.peek();
        map_view::body(&state, agent, item, *now.peek(), &mut counted.write())
    });
    let listed = use_memo(move || map_view::is_listed(&phone.state.read(), agent, item));
    // The details load again after a reconnection: the page stays as it was meanwhile.
    let last = use_last(head().zip(body()));
    if gone() {
        return rsx! {
            AgentGone { lead: Lead::Back }
        };
    }
    let Some((head, body)) = last.filter(|_| listed() != Some(false)) else {
        return rsx! {
            AppBar { title: "Subagent", lead: Lead::Back }
            main { class: "page-scroll",
                Empty {
                    icon: IconKind::Info,
                    title: "The subagent is gone",
                    text: "Its agent no longer lists it.",
                }
            }
        };
    };
    let SubagentHead {
        title,
        kind,
        status,
        status_class,
        facts,
        starter,
        started,
        stop,
        working,
    } = head;
    let calls = body.entries.iter().filter(|entry| entry.is_call()).count();
    let tabs = [
        (Tab::Transcript, "Transcript".to_owned()),
        (Tab::Prompt, "Prompt".to_owned()),
        (Tab::Calls, format!("Tool calls {calls}")),
    ];
    let shown = tab();
    rsx! {
        AppBar {
            title,
            lead: Lead::Back,
            sub: rsx! {
                span { class: "ellipsis", "{kind}" }
            },
            StopSubagent { agent, item, shown: stop == Some(StopKind::Task) }
            TapButton {
                icon: IconKind::More,
                label: "Menu",
                onclick: move |()| phone.change_phone(|own| {
                    own.picker = Some(Picker::Subagent(agent, item));
                }),
            }
        }
        main { class: "page-scroll",
            div { class: "map-facts {status_class}",
                span { class: "map-state",
                    span { class: "status-dot", aria_hidden: true }
                    "{status}"
                }
                for (at, fact) in facts.into_iter().enumerate() {
                    span { key: "{at}", "{fact}" }
                }
            }
            WaitingCards { agent, steps: body.waiting.clone() }
            div { class: "top-tabs", role: "tablist", aria_label: "Subagent",
                for (kind , label) in tabs {
                    button {
                        key: "{kind:?}",
                        class: if shown == kind { "top-tab chosen" } else { "top-tab" },
                        r#type: "button",
                        role: "tab",
                        aria_selected: shown == kind,
                        onclick: move |_| tab.set(kind),
                        "{label}"
                    }
                }
            }
            for shown in [shown] {
                div { key: "{shown:?}", class: "map-panel appear", role: "tabpanel",
                    match shown {
                        Tab::Transcript => rsx! {
                            StartedBy { agent, starter: starter.clone(), started: started.clone() }
                            Transcript { agent, body: body.clone(), working: working.clone(), folds }
                        },
                        Tab::Prompt => rsx! {
                            match body.prompt.clone() {
                                Some(markdown) => rsx! {
                                    Markdown { agent, markdown, folder: body.folder.clone() }
                                },
                                None => rsx! {
                                    p { class: "map-note", "{PROMPT_NOT_HELD}" }
                                    HistoryView { agent, history: body.history.clone() }
                                },
                            }
                        },
                        Tab::Calls => rsx! {
                            Calls { agent, body: body.clone(), folds }
                        },
                    }
                }
            }
        }
    }
}

/// The square that stops a subagent alone, with those it started.
#[component]
fn StopSubagent(agent: AgentId, item: ItemId, shown: bool) -> Element {
    let phone: Phone = use_context();
    let (asked, rest) = use_rest();
    let Some(shown) = use_presence(shown.then_some(())) else {
        return rsx! {};
    };
    rsx! {
        button {
            class: if shown.leaving { "tap map-stop leaving" } else { "tap map-stop appear" },
            r#type: "button",
            aria_label: SubagentItem::Stop(StopKind::Task).title(true),
            disabled: asked,
            inert: shown.leaving.then_some(true),
            onclick: move |_| {
                rest.call(());
                phone.change(|state, _| agent_map::stop(state, agent, item));
            },
            span { class: "stop-square", aria_hidden: true }
        }
    }
}

/// Who started it, a tap on whose name opens its page, and when.
#[component]
fn StartedBy(agent: AgentId, starter: Starter, started: String) -> Element {
    let phone: Phone = use_context();
    rsx! {
        p { class: "map-from",
            "Started by "
            match starter.item {
                Some(item) => rsx! {
                    button {
                        class: "link-button",
                        r#type: "button",
                        onclick: move |_| phone.update(|state, own| own.follow_subagent(state, agent, item)),
                        "{starter.name}"
                    }
                },
                None => rsx! { "{starter.name}" },
            }
            " {started}"
        }
    }
}

/// The cards that wait for your answer. One answered folds away: the transcript has it from then on.
#[component]
fn WaitingCards(agent: AgentId, steps: Vec<Step>) -> Element {
    let now: Vec<ItemId> = steps.iter().map(|step| step.id).collect();
    let (keys, instant) = use_rows(&now);
    rsx! {
        for key in keys {
            WaitingCard {
                key: "{key.get()}",
                agent,
                step: steps.iter().find(|step| step.id == key).cloned(),
                instant,
            }
        }
    }
}

#[component]
fn WaitingCard(agent: AgentId, step: Option<Step>, instant: bool) -> Element {
    let instant = use_hook(|| instant);
    let Some(shown) = use_presence(step) else {
        return rsx! {};
    };
    let class = parts::fold_class(&shown, instant);
    let item = shown.value.id;
    rsx! {
        div { class, inert: shown.leaving.then_some(true),
            div { class: "fold-clip",
                div { class: "map-card",
                    match shown.value.shape {
                        StepShape::Approval(ApprovalStep::Waiting(approval)) => rsx! {
                            ApprovalCard { agent, approval }
                        },
                        StepShape::Plan(plan) => rsx! {
                            PlanCard { agent, item, plan }
                        },
                        StepShape::Question { question, sent, refusal } => rsx! {
                            QuestionCard { agent, item, question, sent, refusal }
                        },
                        _ => rsx! {},
                    }
                }
            }
        }
    }
}

#[component]
fn Transcript(
    agent: AgentId,
    body: SubagentBody,
    working: Option<String>,
    folds: Folds,
) -> Element {
    let SubagentBody {
        folder,
        entries,
        held,
        history,
        ending,
        ..
    } = body;
    rsx! {
        if !held {
            NotHeld { agent, history }
        } else if entries.is_empty() {
            p { class: "map-note", "{NO_MESSAGES}" }
        }
        for entry in entries {
            EntryView { key: "{entry.step.id.get()}", agent, entry, folds }
        }
        if let Some(working) = working {
            div { class: "working-line appear",
                span { class: "spinner", aria_hidden: true }
                "{working}"
            }
        }
        match ending {
            Some(Ending::Result(markdown)) => rsx! {
                section { class: "map-result",
                    h2 { "Result" }
                    Markdown { agent, markdown, folder }
                }
            },
            Some(Ending::Failed(error)) => rsx! {
                p { class: "map-error", "{error}" }
            },
            Some(Ending::Stopped) => rsx! {
                p { class: "map-note", "{STOPPED_BY_YOU}" }
            },
            None => rsx! {},
        }
    }
}

#[component]
fn Calls(agent: AgentId, body: SubagentBody, folds: Folds) -> Element {
    let calls: Vec<Entry> = body.entries.into_iter().filter(Entry::is_call).collect();
    rsx! {
        if !body.held {
            NotHeld { agent, history: body.history }
        } else if calls.is_empty() {
            p { class: "map-note", "{NO_CALLS}" }
        }
        for entry in calls {
            EntryView { key: "{entry.step.id.get()}", agent, entry, folds }
        }
    }
}

/// The subagent's messages are older than the ones the app holds: a tap loads more.
#[component]
fn NotHeld(agent: AgentId, history: HistoryLine) -> Element {
    rsx! {
        p { class: "map-note", "{MESSAGES_NOT_HELD}" }
        HistoryView { agent, history }
    }
}

#[component]
fn EntryView(agent: AgentId, entry: Entry, folds: Folds) -> Element {
    let Entry { step, child } = entry;
    match child {
        Some(child) => rsx! {
            ChildCall { agent, item: step.id, child, linked_below: step.linked_below }
        },
        None => rsx! {
            StepView { agent, step, folds }
        },
    }
}

/// The call that started another subagent, which opens its page.
#[component]
fn ChildCall(agent: AgentId, item: ItemId, child: Child, linked_below: bool) -> Element {
    let phone: Phone = use_context();
    let state = agent_page::step_class(child.state);
    let linked = agent_page::linked_class(linked_below);
    rsx! {
        div { class: "step {state} step-call{linked}",
            span { class: "step-dot", aria_hidden: true }
            button {
                class: "tool-head",
                r#type: "button",
                onclick: move |_| phone.update(|state, own| own.follow_subagent(state, agent, item)),
                span { class: "tool-name", "Agent" }
                span { class: "map-child",
                    span { class: "ellipsis", "{child.title}" }
                    span { class: "map-numbers", "{child.words}" }
                }
                Chevron { open: false }
            }
        }
    }
}

/// The menu of a subagent's page.
#[component]
pub fn SubagentMenu(agent: AgentId, item: ItemId) -> Element {
    let phone: Phone = use_context();
    let held = use_memo(move || map_view::holds_call(&phone.state.read(), agent, item));
    let stops_turn = use_memo(move || {
        map_view::stop_kind(&phone.state.read(), agent, item) == Some(StopKind::Turn)
    });
    let stop = SubagentItem::Stop(StopKind::Turn);
    rsx! {
        div { class: "sheet-items",
            MenuRow {
                icon: IconKind::Message,
                label: "Show in chat",
                blocked: (!held()).then(|| SubagentItem::ShowInChat.title(false)),
                onclick: move |()| phone.update(|state, own| own.show_subagent_call(state, agent, item)),
            }
            if stops_turn() {
                MenuRow {
                    icon: IconKind::Close,
                    label: stop.label(),
                    note: stop.title(true),
                    danger: true,
                    onclick: move |()| phone.change(|state, own| {
                        own.picker = None;
                        agent_map::stop(state, agent, item)
                    }),
                }
            }
        }
    }
}
