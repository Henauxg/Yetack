//! The cards that wait for your answer in the chat: an approval, a plan, the agent's questions and
//! the sign-in of a profile, and the line of a request once answered.

use std::collections::BTreeSet;
use std::time::{Duration, Instant};

use cockpit_app::machine::MachineId;
use cockpit_app::render::{self, DiffRow, LineKind};
use cockpit_app::state::cards::{self, RequestAnswer};
use cockpit_app::state::code_sign_in::{self, CodeSignIn};
use cockpit_app::state::sign_in_card::{self, Emphasis, StatusTone, TextPart};
use cockpit_app::state::{QuestionDraft, SentAnswer, actions, model_servers, profiles};
use cockpit_protocol::{
    AgentId, AllowOnce, AnswerState, ApprovalDecision, Decline, ItemId, PlanDecision, ProfileId,
    Question, Selection,
};
use dioxus::prelude::*;

use super::dictation::{self, ListeningBar, MicButton, SpokenText};
use super::icons::{Icon, IconKind};
use super::markdown::Markdown;
use super::parts::{self, CommandBox, FileNameLink, Fold};
use super::presence::use_presence;
use crate::chat_view::{ApprovalStep, ApprovalView, CardState, EditDiff, PlanView, RequestLine};
use crate::dictation::Field;
use crate::phone::{Clock, Phone};
use crate::platform::Platform;

/// For this long after a pick shows the next question, the options take no tap: a quick second
/// tap would land on an option of a question not yet read. The panel's fade lasts about as long.
const NEXT_QUESTION_GUARD: Duration = Duration::from_millis(350);

/// The amber pill of a card that waits for you. It fades once the answer went.
#[component]
fn WaitingPill(shown: bool) -> Element {
    rsx! {
        span {
            class: if shown { "waiting-pill" } else { "waiting-pill gone" },
            aria_hidden: !shown,
            "{cards::WAITING}"
        }
    }
}

fn card_class(kind: &str, waiting: bool) -> String {
    if waiting {
        format!("card {kind} waiting")
    } else {
        format!("card {kind}")
    }
}

#[component]
pub fn ApprovalCard(agent: AgentId, approval: ApprovalView) -> Element {
    let phone: Phone = use_context();
    let ApprovalView {
        pending,
        heading,
        asked,
        input,
        edit,
        reason,
        allow_once,
        always,
        sent,
    } = approval;
    let always_pending = pending.clone();
    let answer = move |decision: ApprovalDecision| {
        let pending = pending.clone();
        move |_| {
            let pending = pending.clone();
            phone.change(|_, _| actions::answer_approval(agent, pending, decision));
        }
    };
    rsx! {
        div { class: card_class("approval-card", true),
            div { class: "card-head",
                Icon { kind: IconKind::Warning, size: 16 }
                span { class: "card-title", "{heading}" }
                WaitingPill { shown: !sent }
            }
            if !asked.is_empty() {
                code { class: "approval-command", "{asked}" }
            }
            if let Some(input) = input {
                pre { class: "approval-input", "{input}" }
            }
            // What is allowed shows before it is allowed.
            if let Some(edit) = edit {
                div { class: "approval-edit",
                    FileNameLink { agent, file: edit.file }
                    match edit.diff {
                        EditDiff::Rows { rows, more } => rsx! {
                            div { class: "diff-box",
                                if rows.is_empty() && more == 0 {
                                    div { class: "lines-not-shown", "{cards::NO_CHANGE}" }
                                }
                                for (at , row) in rows.into_iter().enumerate() {
                                    DiffRowView { key: "{at}", row }
                                }
                                if more > 0 {
                                    div { class: "lines-not-shown", "{render::lines_not_shown(more)}" }
                                }
                            }
                        },
                        EditDiff::TooLarge => rsx! {
                            div { class: "diff-box",
                                div { class: "lines-not-shown", "{render::TOO_LARGE_TO_SHOW}" }
                            }
                        },
                    }
                }
            }
            if let Some(reason) = reason {
                span { class: "card-note", "{reason}" }
            }
            div { class: "card-actions stretch",
                if allow_once == AllowOnce::Offered {
                    button {
                        class: "button primary",
                        r#type: "button",
                        disabled: sent,
                        onclick: answer(ApprovalDecision::Allow),
                        "{cards::ALLOW_ONCE}"
                    }
                }
                for choice in always {
                    {
                        let pending = always_pending.clone();
                        let id = choice.id.clone();
                        rsx! {
                            button {
                                key: "{choice.id.as_str()}",
                                class: "button always-choice",
                                r#type: "button",
                                disabled: sent,
                                onclick: move |_| {
                                    let (pending, id) = (pending.clone(), id.clone());
                                    phone.change(|_, _| actions::answer_always(agent, pending, id));
                                },
                                "{choice.name}"
                            }
                        }
                    }
                }
                button {
                    class: "button",
                    r#type: "button",
                    disabled: sent,
                    onclick: answer(ApprovalDecision::Deny),
                    "{cards::DENY}"
                }
            }
        }
    }
}

/// An approval's step: its card while it waits, which folds away once answered, and its line,
/// drawn in the same place whatever the step was, so that it never mounts twice.
#[component]
pub fn ApprovalStepView(agent: AgentId, step: ApprovalStep, linked: &'static str) -> Element {
    // A line that takes the place of a card fades in; one drawn answered shows at once.
    let drawn_with_card = use_hook(|| !matches!(step, ApprovalStep::Answered(_)));
    let line = step.line().cloned();
    let (card, open) = match step {
        ApprovalStep::Waiting(card) => (Some(card), true),
        ApprovalStep::Leaving { card, .. } => (Some(card), false),
        ApprovalStep::Answered(_) => (None, false),
    };
    // The state may let the leaving card go before its fold has closed: the fold keeps the card
    // it last drew.
    let mut last_card = use_hook(|| CopyValue::new(None::<ApprovalView>));
    if let Some(card) = &card {
        last_card.set(Some(card.clone()));
    }
    let card = card.or_else(|| last_card.peek().clone());
    rsx! {
        Fold { open, instant: true,
            if let Some(card) = card {
                div { class: "step step-waiting card-step{linked}",
                    span { class: "step-dot", aria_hidden: true }
                    ApprovalCard { agent, approval: card }
                }
            }
        }
        if let Some(request) = line {
            RequestLineView { agent, request, linked, arriving: drawn_with_card }
        }
    }
}

/// One row of an edit's diff: a line, or the unchanged lines left out.
#[component]
fn DiffRowView(row: DiffRow) -> Element {
    match row {
        DiffRow::Folded { lines } => {
            let text = render::unchanged_lines(lines);
            rsx! {
                div { class: "diff-row folded", "{text}" }
            }
        }
        DiffRow::Line(line) => {
            let (class, sign) = match line.kind {
                LineKind::Context => ("diff-row", " "),
                LineKind::Added => ("diff-row added", "+"),
                LineKind::Removed => ("diff-row removed", "-"),
            };
            let text: String = line
                .segments
                .iter()
                .map(|segment| segment.text.as_str())
                .collect();
            rsx! {
                div { class,
                    span { class: "diff-sign", aria_hidden: true, "{sign}" }
                    span { class: "diff-text", "{text}" }
                }
            }
        }
    }
}

/// A request the agent no longer waits on: its tool, what became of it, and what it asked, which
/// a tap shows whole. `arriving`: it takes the place of a card answered a moment ago.
#[component]
fn RequestLineView(
    agent: AgentId,
    request: RequestLine,
    linked: &'static str,
    arriving: bool,
) -> Element {
    let phone: Phone = use_context();
    let mut open = use_signal(|| false);
    let RequestLine {
        tool,
        answer,
        detail,
    } = request;
    let foldable = !detail.asked.is_empty() || detail.said.is_some();
    let shown = open() && foldable;
    let (state, sign) = match answer {
        RequestAnswer::Allowed => ("step-done", Some(IconKind::Check)),
        RequestAnswer::Denied => ("step-failed", Some(IconKind::Close)),
        RequestAnswer::Withdrawn => ("step-plain", None),
    };
    rsx! {
        div { class: if arriving { "step {state} step-call{linked} appear" } else { "step {state} step-call{linked}" },
            span { class: "step-dot", aria_hidden: true }
            button {
                class: "tool-head",
                r#type: "button",
                disabled: !foldable,
                aria_expanded: foldable.then_some(shown),
                onclick: move |_| open.toggle(),
                span { class: "tool-name", title: "{tool}", "{tool}" }
                span { class: "answer-tag", title: answer.title(phone.product(agent)),
                    if let Some(sign) = sign {
                        Icon { kind: sign, size: 13 }
                    }
                    "{answer.word()}"
                }
                span { class: "call-description", "{detail.line}" }
                if foldable {
                    span { class: if shown { "chev open" } else { "chev" },
                        Icon { kind: IconKind::ChevronRight, size: 16 }
                    }
                }
            }
            Fold { open: shown,
                div { class: "io",
                    if !detail.asked.is_empty() {
                        div {
                            span { class: "k", "IN" }
                            span { class: "v", "{detail.asked}" }
                        }
                    }
                    if let Some(said) = detail.said {
                        div {
                            span { class: "k" }
                            span { class: "v", "{said}" }
                        }
                    }
                }
            }
        }
    }
}

#[component]
pub fn PlanCard(agent: AgentId, item: ItemId, plan: PlanView) -> Element {
    let phone: Phone = use_context();
    let PlanView {
        pending,
        markdown,
        folder,
        state,
    } = plan;
    let waiting = state.waiting();
    let sent = matches!(state, CardState::Waiting { sent: true });
    let outcome = match state {
        CardState::Ended { outcome } => Some(outcome),
        CardState::Waiting { .. } => None,
    };
    let decide = move |decision: PlanDecision| {
        let pending = pending.clone();
        move |_| {
            let pending = pending.clone();
            phone.change(|_, _| actions::answer_plan(agent, pending, decision));
        }
    };
    rsx! {
        div { class: card_class("plan-card", waiting),
            div { class: "card-head",
                Icon { kind: IconKind::List, size: 16 }
                span { class: "card-title", "{cards::plan_heading(phone.product(agent))}" }
                WaitingPill { shown: waiting && !sent }
            }
            div { class: "quotable", "data-quote-item": "{item.get()}",
                Markdown { agent, markdown, folder }
            }
            Fold { open: waiting, instant: true,
                div { class: "card-actions column",
                    for (decision , class) in [
                        (PlanDecision::AcceptEdits, "button primary"),
                        (PlanDecision::AskBeforeEdits, "button"),
                        (PlanDecision::KeepPlanning, "button quiet"),
                    ]
                    {
                        button {
                            key: "{cards::plan_choice(decision)}",
                            class,
                            r#type: "button",
                            disabled: sent,
                            onclick: decide(decision),
                            "{cards::plan_choice(decision)}"
                        }
                    }
                }
            }
            if let Some(outcome) = outcome {
                span { class: "card-note appear", "{outcome}" }
            }
        }
    }
}

#[component]
pub fn QuestionCard(
    agent: AgentId,
    item: ItemId,
    question: Question,
    sent: Option<SentAnswer>,
    refusal: Option<String>,
) -> Element {
    let waiting = question.answer == AnswerState::Waiting;
    // Only a card answered while on screen folds into its line: one drawn answered shows at once.
    let drawn_waiting = use_hook(|| waiting);
    rsx! {
        Fold { open: waiting, instant: true,
            WaitingQuestion { agent, item, question: question.clone(), sent, refusal }
        }
        Fold { open: !waiting, instant: !drawn_waiting,
            EndedQuestion { question }
        }
    }
}

/// A question that waits: one tab per question, its options, an "Other" field, and the buttons.
/// The questions' panels share one place, so the card keeps the height of the tallest.
#[component]
fn WaitingQuestion(
    agent: AgentId,
    item: ItemId,
    question: Question,
    sent: Option<SentAnswer>,
    refusal: Option<String>,
) -> Element {
    let phone: Phone = use_context();
    let for_draft = question.clone();
    // Its own draft alone: typing elsewhere leaves the card as it is.
    let draft = use_memo(move || phone.drafts.read().question(&for_draft).into_owned());
    // Once answered, the card folds shut as it was: the state has let its draft go.
    let mut last = use_hook(|| CopyValue::new((QuestionDraft::default(), None::<SentAnswer>)));
    let (draft, sent_answer) = if question.answer == AnswerState::Waiting {
        let live = (draft(), sent);
        last.set(live.clone());
        live
    } else {
        last.peek().clone()
    };
    let sent = sent_answer.is_some();
    let moved_at = use_signal(|| None::<Instant>);
    let count = question.questions.len();
    let shown = actions::shown_question(&question, &draft);
    let answered = (0..count).filter(|&asked| draft.has_answer(asked)).count();
    let complete = actions::question_answers(&question, &draft).is_some();
    let next = actions::next_question(&question, &draft).and_then(|next| {
        let asked = question.questions.get(next)?;
        Some((next, cards::tab_label(asked, next)))
    });
    let send_label = if sent_answer == Some(SentAnswer::Answer) {
        cards::SENDING
    } else {
        cards::send_answers_label(count)
    };
    let decline_label = if sent_answer == Some(SentAnswer::Decline) {
        cards::DECLINING
    } else {
        cards::DECLINE
    };
    let for_tabs = question.clone();
    let for_next = question.clone();
    rsx! {
        div { class: "card question-card waiting",
            div { class: "card-head",
                Icon { kind: IconKind::Info, size: 16 }
                span { class: "card-title", "{cards::question_heading(phone.product(agent), &question)}" }
                if count > 1 {
                    span { class: "question-count", "{answered} of {count} answered" }
                }
            }
            if count > 1 {
                div { class: "question-tabs", role: "tablist",
                    for (index , tab) in question.questions.iter().enumerate() {
                        {
                            let done = draft.has_answer(index);
                            let question = for_tabs.clone();
                            let label = cards::tab_label(tab, index);
                            rsx! {
                                button {
                                    key: "{index}",
                                    class: if index == shown { "question-tab current" } else { "question-tab" },
                                    r#type: "button",
                                    role: "tab",
                                    aria_selected: index == shown,
                                    onclick: move |_| {
                                        let mut drafts = phone.drafts;
                                        actions::show_question(&mut drafts.write(), &question, index);
                                    },
                                    span { class: "tab-label", title: "{label}", "{label}" }
                                    span { class: if done { "tab-marks done" } else { "tab-marks" },
                                        span { class: "tab-dot", aria_hidden: true }
                                        span { class: "tab-check",
                                            Icon { kind: IconKind::Check, size: 13 }
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }
            div { class: "question-panels",
                for (index , asked) in question.questions.iter().enumerate() {
                    QuestionPanel {
                        key: "{index}",
                        agent,
                        question: question.clone(),
                        index,
                        shown: index == shown,
                        picks: draft.picks.get(index).cloned().unwrap_or_default(),
                        other: draft.other.get(index).cloned().unwrap_or_default(),
                        multiple: asked.selection == Selection::Multiple,
                        sent,
                        moved_at,
                    }
                }
            }
            RefusalRow { refusal }
            div { class: "card-actions stretch",
                if count > 1 {
                    button {
                        class: "button next-question",
                        r#type: "button",
                        disabled: next.is_none(),
                        onclick: move |_| {
                            if let Some((next, _)) = next {
                                let mut drafts = phone.drafts;
                                actions::show_question(&mut drafts.write(), &for_next, next);
                            }
                        },
                        match &next {
                            Some((_, label)) => rsx! {
                                span { class: "next-label", "Next: {label}" }
                            },
                            None => rsx! { "Next" },
                        }
                    }
                }
                button {
                    class: if complete { "button primary" } else { "button" },
                    r#type: "button",
                    disabled: !complete || sent,
                    onclick: move |_| {
                        phone.keep_dictation();
                        phone.change_with_drafts(|state, drafts| {
                            actions::submit_question(state, drafts, agent, item)
                        });
                    },
                    "{send_label}"
                }
                if question.decline != Decline::Unavailable {
                    button {
                        class: "button decline",
                        r#type: "button",
                        disabled: sent,
                        onclick: move |_| {
                            phone.change(|state, _| actions::decline_question(state, agent, item));
                        },
                        "{decline_label}"
                    }
                }
            }
        }
    }
}

/// The line that says why the last answer was refused. A line there as its card is drawn shows at
/// once.
#[component]
fn RefusalRow(refusal: Option<String>) -> Element {
    let refused_at_mount = use_hook(|| refusal.is_some());
    let Some(shown) = use_presence(refusal) else {
        return rsx! {};
    };
    let fold = parts::fold_class(&shown, refused_at_mount);
    rsx! {
        div { class: "refusal-fold {fold}", inert: shown.leaving.then_some(true),
            div { class: "fold-clip",
                span { class: "card-refusal", role: "alert",
                    "{cards::refusal_words(&shown.value)}"
                }
            }
        }
    }
}

/// One question's text and options. Every panel stays in the page, one over the other, and only
/// the shown one is seen and takes taps.
#[component]
fn QuestionPanel(
    agent: AgentId,
    question: Question,
    index: usize,
    shown: bool,
    picks: BTreeSet<usize>,
    other: String,
    multiple: bool,
    sent: bool,
    moved_at: Signal<Option<Instant>>,
) -> Element {
    let phone: Phone = use_context();
    let Some(asked) = question.questions.get(index).cloned() else {
        return rsx! {};
    };
    let mark = if multiple {
        "option-mark box"
    } else {
        "option-mark"
    };
    // A single choice sends the pick alone: the "Other" text counts only without one.
    let other_counts = !other.trim().is_empty() && (multiple || picks.is_empty());
    let for_other = question.clone();
    let spoken = Field::Answer {
        agent,
        pending: question.pending.clone(),
        asked: index,
    };
    let dictated = dictation::use_dictated(phone, &spoken);
    let hidden = spoken.clone();
    use_effect(use_reactive!(|shown| {
        // Another question's tab covers the words and the way to end them.
        let listens = phone.dictation.peek().session_of(&hidden).is_some();
        if !shown && listens {
            phone.keep_dictation();
        }
    }));
    rsx! {
        div {
            class: if shown { "question-panel shown" } else { "question-panel" },
            inert: (!shown).then_some(true),
            aria_hidden: !shown,
            p { class: "question-text",
                "{asked.text}"
                if let Some(kind) = cards::question_kind(&asked) {
                    span { class: "question-kind", " {kind}" }
                }
            }
            div { class: "option-list", role: if multiple { "group" } else { "radiogroup" },
                for (option_index , option) in asked.options.iter().enumerate() {
                    {
                        let picked = picks.contains(&option_index);
                        let question = question.clone();
                        rsx! {
                            button {
                                key: "{option_index}",
                                class: if picked { "option-row picked" } else { "option-row" },
                                r#type: "button",
                                role: if multiple { "checkbox" } else { "radio" },
                                aria_checked: picked,
                                disabled: sent,
                                onclick: move |_| {
                                    let guarded = moved_at
                                        .peek()
                                        .is_some_and(|at| at.elapsed() < NEXT_QUESTION_GUARD);
                                    if guarded {
                                        return;
                                    }
                                    let mut drafts = phone.drafts;
                                    let mut drafts = drafts.write();
                                    actions::pick_option(&mut drafts, &question, index, option_index);
                                    let now_shown = actions::shown_question(
                                        &question,
                                        &drafts.question(&question),
                                    );
                                    if now_shown != index {
                                        moved_at.set(Some(Instant::now()));
                                    }
                                },
                                span { class: mark, aria_hidden: true }
                                span { class: "option-text",
                                    span { class: "option-label", "{option.label}" }
                                    if !option.description.is_empty() {
                                        span { class: "option-description", "{option.description}" }
                                    }
                                }
                            }
                        }
                    }
                }
                if let Some(field) = cards::text_field(&asked) {
                    label { class: if other_counts { "option-row other picked" } else { "option-row other" },
                        span { class: mark, aria_hidden: true }
                        SpokenText { field: spoken.clone(), class: "option-other" }
                        input {
                            id: spoken.id(),
                            class: "option-other",
                            r#type: "text",
                            aria_label: field.name,
                            placeholder: field.placeholder,
                            disabled: sent,
                            initial_value: "{other}",
                            hidden: dictated.text,
                            oninput: move |event: FormEvent| {
                                let mut drafts = phone.drafts;
                                actions::set_other_answer(&mut drafts.write(), &for_other, index, event.value());
                            },
                        }
                        if !dictated.tools {
                            MicButton { field: spoken.clone(), disabled: sent }
                        }
                    }
                    Fold { open: dictated.tools,
                        ListeningBar { field: spoken.clone() }
                    }
                }
            }
        }
    }
}

/// A question once answered, declined or withdrawn: one line, and a tap shows each answer.
#[component]
fn EndedQuestion(question: Question) -> Element {
    let mut open = use_signal(|| false);
    let answers = match &question.answer {
        AnswerState::Answered(answers) => answers.clone(),
        AnswerState::Waiting | AnswerState::Cancelled => Vec::new(),
    };
    let shown = open();
    rsx! {
        div { class: "question-ended",
            button {
                class: "tool-head",
                r#type: "button",
                aria_expanded: shown,
                disabled: answers.is_empty(),
                onclick: move |_| open.toggle(),
                span { class: "tool-meta", "{cards::question_outcome(&question)}" }
                if !answers.is_empty() {
                    span { class: if shown { "chev open" } else { "chev" },
                        Icon { kind: IconKind::ChevronRight, size: 16 }
                    }
                }
            }
            Fold { open: shown,
                div { class: "question-answers",
                    for (index , (asked , answer)) in question.questions.iter().zip(&answers).enumerate() {
                        div { key: "{index}", class: "question-answer",
                            span { class: "question-tag", "{cards::tab_label(asked, index)}" }
                            span { "{cards::answer_words(answer)}" }
                        }
                    }
                }
            }
        }
    }
}

/// A sign-in by a code: a button, then the page and the code, or why it failed.
#[component]
fn CodeSignInBox(machine: MachineId, profile: ProfileId) -> Element {
    let phone: Phone = use_context();
    let sign_in = code_sign_in::shown(&phone.state.read(), machine, profile);
    let start = move |_| phone.change(|state, _| code_sign_in::start(state, machine, profile));
    let cancel = move |_| phone.change(|state, _| code_sign_in::cancel(state, machine, profile));
    let steps = use_presence(sign_in.as_ref().and_then(CodeSignIn::code).cloned());
    let words = sign_in.as_ref().map(CodeSignIn::words).unwrap_or_default();
    rsx! {
        if let Some(shown) = &steps {
            div { class: parts::fold_class(shown, false), inert: shown.leaving.then_some(true),
                div { class: "fold-clip",
                    div { class: "code-steps",
                        span { class: "card-note", "Open this page and sign in, here or on another device. Type this code there." }
                        CommandBox { command: shown.value.code.clone() }
                        CodePageButton { url: shown.value.url.clone() }
                    }
                }
            }
        }
        match sign_in {
            None => rsx! {
                button { class: "button primary", r#type: "button", onclick: start, "{code_sign_in::START}" }
            },
            Some(CodeSignIn::Starting | CodeSignIn::Waiting(_)) => rsx! {
                div { class: "signin-status", role: "status",
                    span { class: "spinner", aria_hidden: true }
                    span { class: "signin-words", span { class: "signin-state", "{words}" } }
                    button { class: "button", r#type: "button", onclick: cancel, "Cancel" }
                }
            },
            Some(CodeSignIn::Failed(reason)) => rsx! {
                div { class: "signin-status missing", role: "alert",
                    span { class: "status-dot", aria_hidden: true }
                    span { class: "signin-words",
                        span { class: "signin-state", "{words}" }
                        span { class: "signin-detail", "{reason}" }
                    }
                    button { class: "button", r#type: "button", onclick: start, "Try again" }
                }
            },
        }
    }
}

/// Opens the page of a sign-in in the browser, or shows its address when it cannot.
#[component]
fn CodePageButton(url: String) -> Element {
    let platform: Platform = use_context();
    let mut refused = use_signal(|| false);
    let address = url.clone();
    let open = move |_| {
        if let Err(error) = platform.open_url(&url) {
            tracing::warn!("cannot open the sign-in page: {error}");
            refused.set(true);
        }
    };
    rsx! {
        button { class: "button primary", r#type: "button", onclick: open, "Open the page" }
        if refused() {
            CommandBox { command: address }
        }
    }
}

/// The card of an agent whose turn found no login: how to sign in, whether the profile is signed
/// in now, and the message to send again.
#[component]
pub fn SignInCard(agent: AgentId) -> Element {
    let phone: Phone = use_context();
    let Clock(now) = use_context();
    let (card, status) = {
        let state = phone.state.read();
        let Some(card) = sign_in_card::card(&state, agent) else {
            return rsx! {};
        };
        let status = sign_in_card::status(&state, card.machine, card.profile, now());
        (card, status)
    };
    let machine = card.machine;
    let sends = card.sends;
    rsx! {
        div { class: card_class("signin-card", card.waits),
            div { class: "card-head",
                Icon { kind: IconKind::Person, size: 18 }
                span { class: "card-title", "{card.heading()}" }
            }
            span { class: "card-note", TextParts { parts: card.intro() } }
            span { class: "card-note", TextParts { parts: card.how_to() } }
            if card.waits && card.by_code {
                CodeSignInBox { machine, profile: card.profile }
            } else if let Some(command) = card.command_alone() {
                CommandBox { command }
            }
            if card.waits {
                if let Some(status) = status {
                    div {
                        class: match status.tone {
                            StatusTone::Signed => "signin-status signed",
                            StatusTone::Missing => "signin-status missing",
                            StatusTone::Plain => "signin-status",
                        },
                        span { class: "status-dot", aria_hidden: true }
                        span { class: "signin-words",
                            span { class: "signin-state", "{status.word}" }
                            if !status.detail.is_empty() {
                                span { class: "signin-detail", "{status.detail}" }
                            }
                        }
                        button {
                            class: "button",
                            r#type: "button",
                            disabled: status.checking,
                            onclick: move |_| phone.update(|state, _| profiles::check_again(state, machine)),
                            if status.checking {
                                span { class: "spinner", aria_hidden: true }
                            } else {
                                Icon { kind: IconKind::Reconnect, size: 17 }
                            }
                            "{sign_in_card::CHECK_AGAIN}"
                        }
                    }
                }
                if !card.refused && let Some(command) = card.command.clone() {
                    button {
                        class: "button",
                        r#type: "button",
                        onclick: move |_| {
                            phone.change(|state, own| own.new_terminal_with(state, agent, &command));
                        },
                        Icon { kind: IconKind::Terminal, size: 17 }
                        "Open a terminal"
                    }
                }
            } else {
                div { class: "signin-status signed",
                    span { class: "status-dot", aria_hidden: true }
                    span { class: "signin-words",
                        span { class: "signin-state", "{sign_in_card::SIGNED_IN}" }
                        span { class: "signin-detail", "{card.signed_in_detail()}" }
                    }
                }
            }
            button {
                class: if sends { "button primary" } else { "button" },
                r#type: "button",
                disabled: !sends,
                onclick: move |_| phone.change(|state, _| profiles::send_again(state, agent)),
                "{sign_in_card::SEND_AGAIN}"
            }
            if let Some(note) = card.others_note() {
                span { class: "card-note", "{note}" }
            }
        }
    }
}

/// The card that ends the chat of an agent whose model did not start.
#[component]
pub fn ModelFailedCard(agent: AgentId) -> Element {
    let phone: Phone = use_context();
    let card = model_servers::failure_card(&phone.state.read(), agent);
    let there_at_mount = use_hook(|| card.is_some());
    let Some(shown) = use_presence(card) else {
        return rsx! {};
    };
    let card = shown.value.clone();
    let (machine, server) = (card.machine, card.server);
    rsx! {
        div { class: parts::fold_class(&shown, there_at_mount), inert: shown.leaving.then_some(true),
            div { class: "fold-clip",
                div { class: "card model-failed", role: "alert",
                    div { class: "card-head",
                        Icon { kind: IconKind::Warning, size: 18 }
                        span { class: "card-title", "{card.heading}" }
                    }
                    span { class: "card-note", "{card.reason}" }
                    if !card.output.is_empty() {
                        pre { class: "model-output mono", "{card.output}" }
                    }
                    if let Some(waiting) = &card.waiting {
                        span { class: "card-note", "{waiting}" }
                    }
                    button {
                        class: "button primary",
                        r#type: "button",
                        onclick: move |_| phone.change(|_, _| model_servers::start(machine, server)),
                        "Try again"
                    }
                    if card.can_take_back {
                        button {
                            class: "button",
                            r#type: "button",
                            disabled: card.taking_back,
                            onclick: move |_| phone.change(|state, _| model_servers::take_back(state, agent)),
                            "Edit the message"
                        }
                    }
                }
            }
        }
    }
}

/// A sentence whose names stand out.
#[component]
fn TextParts(parts: Vec<TextPart>) -> Element {
    rsx! {
        for (at, part) in parts.into_iter().enumerate() {
            match part.emphasis {
                Emphasis::Plain => rsx! { span { key: "{at}", "{part.text}" } },
                Emphasis::Strong => rsx! { b { key: "{at}", "{part.text}" } },
                Emphasis::Code => rsx! { code { key: "{at}", class: "card-path", "{part.text}" } },
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;

    use dioxus::dioxus_core::{AttributeValue, Mutation, Mutations};

    use super::*;
    use crate::app::STYLESHEET;

    thread_local! {
        static REFUSAL: RefCell<Option<Signal<Option<String>>>> = const { RefCell::new(None) };
    }

    /// The row alone, first drawn with the reason `at_start`, which the test changes.
    #[component]
    fn RowOnScreen(at_start: Option<String>) -> Element {
        let refusal = use_signal(|| at_start);
        REFUSAL.with(|slot| slot.replace(Some(refusal)));
        rsx! {
            RefusalRow { refusal: refusal() }
        }
    }

    /// The class the row takes in a draw.
    fn row_class(mutations: &Mutations) -> Option<String> {
        mutations.edits.iter().find_map(|edit| match edit {
            Mutation::SetAttribute {
                name: "class",
                value: AttributeValue::Text(class),
                ..
            } => Some(class.clone()),
            _ => None,
        })
    }

    #[test]
    fn a_refusal_drawn_with_its_card_shows_at_once_and_a_new_one_unfolds() {
        let why = || Some("Hours takes a whole number".to_owned());
        let drawn = |at_start| {
            let mut dom = VirtualDom::new_with_props(RowOnScreen, RowOnScreenProps { at_start });
            let class = row_class(&dom.rebuild_to_vec());
            (dom, class)
        };

        let (_shown, with_its_card) = drawn(why());
        let (mut dom, without) = drawn(None);
        let mut refusal = REFUSAL
            .with(|slot| *slot.borrow())
            .expect("the first draw keeps the signal");
        dom.in_runtime(|| refusal.set(why()));
        let refused_later = row_class(&dom.render_immediate_to_vec());

        assert_eq!(
            with_its_card.as_deref(),
            Some("refusal-fold chat-fold instant")
        );
        assert_eq!(without, None);
        assert_eq!(refused_later.as_deref(), Some("refusal-fold chat-fold"));
    }

    /// The card leaves a gap before each of its parts: the row's gap opens and closes with it, or
    /// what is under it would jump.
    #[test]
    fn a_refusal_folds_the_cards_gap_with_it() {
        let rule = |head: &str| {
            STYLESHEET
                .split_once(head)
                .and_then(|(_, rest)| rest.split_once("\n}"))
                .map(|(rule, _)| rule)
                .unwrap_or_default()
        };
        let folds_the_gap = |head| rule(head).contains("margin-top: -10px;");

        assert!(rule("\n.card {").contains("gap: 10px;"));
        assert!(folds_the_gap("@keyframes refusal-unfold {"));
        assert!(folds_the_gap(".refusal-fold.leaving {"));
    }
}
