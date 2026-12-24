//! The cards that wait for your answer: an approval and a plan. A question has its own card, in
//! `question_card`.

use std::path::PathBuf;

use cockpit_app::render::{Diff, Language, MAX_RENDERED_LINES, diff_lines};
use cockpit_app::state::{SentAnswer, actions, cards};
use cockpit_protocol::{
    AgentId, AllowOnce, AnswerState, Approval, ApprovalDecision, EditTexts, ItemId, PendingId,
    Plan, PlanDecision,
};
use dioxus::prelude::*;

use crate::connection::Cockpit;
use crate::ui::code::{LineMarks, LineNumbers, diff_row, lines_not_shown, too_large_to_show};
use crate::ui::icons::{Icon, IconKind};
use crate::ui::markdown::MarkdownView;
use crate::ui::presence::Presence;

/// The waiting card's answer on its way: the daemon has not refused it, and its update has not
/// come. A memo, so a change elsewhere in the state does not draw the card again. An
/// answered card does not read the state, so a long chat's cards do not run on every change.
pub(super) fn use_answer_sent(
    agent: AgentId,
    pending: &PendingId,
    waiting: bool,
) -> Option<SentAnswer> {
    let cockpit: Cockpit = use_context();
    use_memo(use_reactive(
        (&agent, pending, &waiting),
        move |(agent, pending, waiting)| {
            if !waiting {
                return None;
            }
            let state = cockpit.state.read();
            let entry = state.agents.get(&agent)?;
            entry.answers_sent.get(&pending).copied()
        },
    ))()
}

/// The amber "Waiting for you" pill of a card's head, which fades out once answered.
#[component]
pub(super) fn WaitingPill(waiting: bool) -> Element {
    rsx! {
        Presence { open: waiting,
            span { class: "waiting-pill", "{cards::WAITING}" }
        }
    }
}

fn card_class(waiting: bool, kind: &str) -> String {
    if waiting {
        format!("card {kind} waiting")
    } else {
        format!("card {kind}")
    }
}

#[component]
pub fn ApprovalCard(
    agent: AgentId,
    folder: PathBuf,
    approval: Approval,
    /// Its item in the chat, whose keys answer the card that has the focus.
    #[props(default)]
    chat_item: Option<ItemId>,
    /// The request was answered a moment ago and its card shrinks away. It keeps the look it had
    /// once its answer went, so that its content does not change height as it starts to shrink.
    #[props(default)]
    leaving: bool,
) -> Element {
    let cockpit: Cockpit = use_context();
    let waiting = approval.answer == AnswerState::Waiting;
    let sent = use_answer_sent(agent, &approval.pending, waiting).is_some();
    let (waiting, sent) = if leaving {
        (true, true)
    } else {
        (waiting, sent)
    };
    let heading = cards::approval_heading(cockpit.product(agent), &approval, &folder);
    let diff: Diff = approval
        .edit
        .as_ref()
        .map(|edit| {
            diff_lines(
                &edit.old_text,
                &edit.new_text,
                Language::from_path(&edit.path),
                2,
                1,
                MAX_RENDERED_LINES,
            )
        })
        .unwrap_or_default();
    let created = approval
        .edit
        .as_ref()
        .is_some_and(|edit| edit.old_text.is_empty());
    let numbers = if created {
        LineNumbers::Shown
    } else {
        LineNumbers::Hidden
    };
    let too_large = approval
        .edit
        .as_ref()
        .is_some_and(|edit| edit.texts == EditTexts::TooLarge);
    let outcome = if leaving {
        None
    } else {
        cards::approval_outcome(&approval)
    };
    let pending = approval.pending.clone();
    let allow_pending = pending.clone();
    let asked = cards::approval_text(&approval);
    let input = cards::approval_input(&approval);
    rsx! {
        div {
            class: card_class(waiting, "approval-card"),
            tabindex: (waiting && chat_item.is_some()).then_some(-1),
            "data-waiting-item": chat_item.filter(|_| waiting).map(|item| item.get().to_string()),
            div { class: "card-head",
                Icon { kind: IconKind::Warning, size: 16 }
                span { "{heading}" }
                WaitingPill { waiting: waiting && !sent }
            }
            if approval.edit.is_none() && !asked.is_empty() {
                code { class: "approval-command mono", "{asked}" }
            }
            if let Some(input) = input {
                pre { class: "approval-input mono scroll", "{input}" }
            }
            // Every row up to the cap, and past it a line that says how much is left out: what is
            // allowed must show before it is allowed.
            if !diff.rows.is_empty() {
                div { class: "diff-box approval-diff",
                    div { class: "approval-diff-lines scroll-x",
                        div { class: "diff-rows",
                            for row in diff.rows.iter() {
                                {diff_row(row, numbers, LineMarks::marked(None))}
                            }
                        }
                    }
                    {lines_not_shown(diff.more)}
                }
            }
            if too_large {
                div { class: "diff-box approval-diff", {too_large_to_show()} }
            }
            if let Some(reason) = &approval.reason {
                span { class: "card-note", "{reason}" }
            }
            if waiting {
                div { class: "card-actions",
                    if approval.allow_once == AllowOnce::Offered {
                        button {
                            class: "button primary",
                            disabled: sent,
                            onclick: move |_| {
                                let pending = allow_pending.clone();
                                cockpit.change(|_| actions::answer_approval(agent, pending, ApprovalDecision::Allow));
                            },
                            span { class: "key-hint", "Y" }
                            "{cards::ALLOW_ONCE}"
                        }
                    }
                    for choice in approval.always.clone() {
                        {
                            let pending = pending.clone();
                            let id = choice.id.clone();
                            rsx! {
                                button {
                                    key: "{choice.id.as_str()}",
                                    class: "button always-choice",
                                    title: "{choice.name}",
                                    disabled: sent,
                                    onclick: move |_| {
                                        let (pending, id) = (pending.clone(), id.clone());
                                        cockpit.change(|_| actions::answer_always(agent, pending, id));
                                    },
                                    span { class: "always-name", "{choice.name}" }
                                }
                            }
                        }
                    }
                    button {
                        class: "button warning-outline",
                        disabled: sent,
                        onclick: move |_| {
                            let pending = pending.clone();
                            cockpit.change(|_| actions::answer_approval(agent, pending, ApprovalDecision::Deny));
                        },
                        span { class: "key-hint", "N" }
                        "{cards::DENY}"
                    }
                }
            }
            if let Some(outcome) = outcome {
                span { class: "card-note", "{outcome}" }
            }
        }
    }
}

#[component]
pub fn PlanCard(
    agent: AgentId,
    folder: PathBuf,
    plan: Plan,
    item: Option<ItemId>,
    /// Its item in the chat, whose keys answer the card that has the focus.
    #[props(default)]
    chat_item: Option<ItemId>,
) -> Element {
    let cockpit: Cockpit = use_context();
    let waiting = plan.answer == AnswerState::Waiting;
    let sent = use_answer_sent(agent, &plan.pending, waiting).is_some();
    let program = cockpit.product(agent);
    let heading = cards::plan_heading(program);
    let outcome = cards::plan_outcome(program, &plan.answer);
    let decide = move |decision: PlanDecision| {
        let pending = plan.pending.clone();
        move |_: MouseEvent| {
            let pending = pending.clone();
            cockpit.change(|_| actions::answer_plan(agent, pending, decision));
        }
    };
    rsx! {
        div {
            class: card_class(waiting, "plan-card"),
            tabindex: (waiting && chat_item.is_some()).then_some(-1),
            "data-waiting-item": chat_item.filter(|_| waiting).map(|item| item.get().to_string()),
            div { class: "card-head",
                Icon { kind: IconKind::List, size: 16 }
                span { "{heading}" }
                WaitingPill { waiting: waiting && !sent }
            }
            MarkdownView { agent, folder, markdown: plan.markdown.clone(), item }
            if waiting {
                div { class: "card-actions",
                    button { class: "button primary", disabled: sent, onclick: decide(PlanDecision::AcceptEdits),
                        span { class: "key-hint", "Y" }
                        "{cards::plan_choice(PlanDecision::AcceptEdits)}"
                    }
                    button { class: "button", disabled: sent, onclick: decide(PlanDecision::AskBeforeEdits),
                        "{cards::plan_choice(PlanDecision::AskBeforeEdits)}"
                    }
                    button { class: "button warning-outline", disabled: sent, onclick: decide(PlanDecision::KeepPlanning),
                        span { class: "key-hint", "N" }
                        "{cards::plan_choice(PlanDecision::KeepPlanning)}"
                    }
                }
            }
            if let Some(outcome) = outcome {
                span { class: "card-note", "{outcome}" }
            }
        }
    }
}
