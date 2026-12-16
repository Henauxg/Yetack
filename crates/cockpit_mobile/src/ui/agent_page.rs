//! An agent's page: its chat, and the composer under it, with the bar of an agent that exited.

use std::collections::BTreeMap;

use cockpit_app::format;
use cockpit_app::state::actions;
use cockpit_app::state::call_stage::{CallStage, StepState};
use cockpit_app::state::cards::RequestAnswer;
use cockpit_protocol::{AgentId, AnswerState, NoticeKind};
use dioxus::prelude::*;

use super::cards::{ApprovalStepView, PlanCard, QuestionCard, SignInCard};
use super::composer::Composer;
use super::exited_bar::ExitedBarView;
use super::icons::{Icon, IconKind};
use super::markdown::Markdown;
use super::parts::{AppBar, Empty, Fold, Lead};
use crate::chat_view::{
    self, CallLine, ChatView, CountedEdits, FoldKey, HistoryLine, Step, StepShape,
};
use crate::phone::{Clock, Phone};

/// The parts the user opened or folded, against what each shows by itself.
type Decided = Signal<BTreeMap<FoldKey, bool>>;

#[component]
pub fn AgentPage(agent: AgentId) -> Element {
    let phone: Phone = use_context();
    let Clock(now) = use_context();
    let decided: Decided = use_signal(BTreeMap::new);
    let mut counted = use_hook(|| CopyValue::new(CountedEdits::new()));
    // The chat is built again only when what it shows from changes: other agents' events and the
    // clock's seconds leave it as it is.
    let source = use_memo(move || chat_view::source(&phone.state.read(), agent, now()));
    let view = use_memo(move || {
        source.read();
        chat_view::view(
            &phone.state.peek(),
            agent,
            *now.peek(),
            &mut counted.write(),
        )
    });
    let Some(view) = view() else {
        return rsx! {
            AppBar { title: String::new(), lead: Lead::Back }
            main { class: "page-scroll",
                Empty {
                    icon: IconKind::Info,
                    title: "The agent is gone",
                    text: "It closed, or its server no longer lists it.",
                }
            }
        };
    };
    let ChatView {
        title,
        status,
        status_class,
        place,
        history,
        steps,
        working,
    } = view;
    let status_word = format::status_label(status);
    rsx! {
        AppBar {
            title,
            lead: Lead::Back,
            sub: rsx! {
                span { class: "status-pill {status_class}",
                    span { class: "status-dot", aria_hidden: true }
                    "{status_word}"
                }
                span { class: "place", "{place}" }
            },
        }
        // The scroll runs in reverse: the chat opens at its end, and stays there as steps come.
        main { class: "chat-scroll",
            div { class: "chat",
                HistoryView { agent, history }
                for step in steps {
                    StepView { key: "{step.id.get()}", agent, step, decided }
                }
                if working {
                    WorkingLine { agent }
                }
            }
        }
        ExitedBarView { agent }
        Composer { agent }
    }
}

/// The line of a turn that works, with its time, which follows the clock.
#[component]
fn WorkingLine(agent: AgentId) -> Element {
    let phone: Phone = use_context();
    let Clock(now) = use_context();
    let words = chat_view::working_words(&phone.state.read(), agent, now());
    rsx! {
        div { class: "working-line appear",
            span { class: "spinner", aria_hidden: true }
            "{words}"
        }
    }
}

#[component]
fn HistoryView(agent: AgentId, history: HistoryLine) -> Element {
    let phone: Phone = use_context();
    let older = move |_| phone.change(|state, _| actions::load_older(state, agent));
    match history {
        HistoryLine::Start => rsx! {},
        HistoryLine::Loading => rsx! {
            div { class: "history-note appear", "Loading the messages…" }
        },
        HistoryLine::Older => rsx! {
            button {
                class: "history-note older appear",
                r#type: "button",
                onclick: older,
                "Show older messages"
            }
        },
        HistoryLine::OlderFailed(reason) => rsx! {
            div { class: "history-failed appear",
                span { "Older messages did not load: {reason}" }
                button { class: "history-note older", r#type: "button", onclick: older, "Retry" }
            }
        },
        HistoryLine::Failed(reason) => rsx! {
            div { class: "history-failed appear",
                span { "The messages did not load: {reason}" }
                button {
                    class: "history-note older",
                    r#type: "button",
                    onclick: move |_| phone.update(|state, _| actions::retry_history(state, agent)),
                    "Retry"
                }
            }
        },
    }
}

#[component]
fn StepView(agent: AgentId, step: Step, decided: Decided) -> Element {
    let Step {
        id,
        shape,
        linked_below,
    } = step;
    let linked = if linked_below { " linked-below" } else { "" };
    match shape {
        StepShape::User { text, images, time } => rsx! {
            div { class: "user-message",
                div { class: "user-bubble",
                    "{text}"
                    if let Some(images) = images {
                        span { class: "bubble-images", "{images}" }
                    }
                }
                if let Some(time) = time {
                    span { class: "message-time", "{time}" }
                }
            }
        },
        StepShape::Says { markdown, folder } => rsx! {
            div { class: "step agent-says{linked}",
                span { class: "step-dot", aria_hidden: true }
                Markdown { markdown, folder }
            }
        },
        StepShape::Thought => rsx! {
            LineStep { state: StepState::Plain, linked, words: "Thought" }
        },
        StepShape::Call(call) => rsx! {
            CallView { fold: FoldKey::Call(id), call, linked, decided }
        },
        StepShape::Run {
            fold,
            words,
            failed,
            state,
            opens,
            steps,
        } => {
            let open = decided.read().get(&fold).copied().unwrap_or(opens);
            let class = step_class(state);
            rsx! {
                div { class: "step {class} work-run step-call{linked}",
                    span { class: "step-dot", aria_hidden: true }
                    button {
                        class: "tool-head",
                        r#type: "button",
                        aria_expanded: open,
                        onclick: move |_| {
                            decided.write().insert(fold, !open);
                        },
                        span { class: "work-words", "{words}" }
                        if failed > 0 {
                            span { class: "work-failed", "{failed} failed" }
                        }
                        Chevron { open }
                    }
                    Fold { open,
                        div { class: "run-steps",
                            for step in steps {
                                StepView { key: "{step.id.get()}", agent, step, decided }
                            }
                        }
                    }
                }
            }
        }
        StepShape::Notice { text, kind } => {
            let class = notice_class(kind);
            rsx! {
                div { class: "notice-line {class}",
                    if kind == NoticeKind::TaskDone {
                        span { class: "notice-icon", Icon { kind: IconKind::Check, size: 15 } }
                    }
                    "{text}"
                }
            }
        }
        StepShape::Approval(step) => rsx! {
            ApprovalStepView { agent, step, linked }
        },
        StepShape::Plan(plan) => {
            let class = card_step_class(plan.state.waiting());
            rsx! {
                div { class: "{class}{linked}",
                    span { class: "step-dot", aria_hidden: true }
                    PlanCard { agent, plan }
                }
            }
        }
        StepShape::Question { question, sent } => {
            let class = card_step_class(question.answer == AnswerState::Waiting);
            rsx! {
                div { class: "{class}{linked}",
                    span { class: "step-dot", aria_hidden: true }
                    QuestionCard { agent, item: id, question, sent }
                }
            }
        }
        StepShape::SignIn { waits } => {
            let class = card_step_class(waits);
            rsx! {
                div { class: "{class}{linked}",
                    span { class: "step-dot", aria_hidden: true }
                    SignInCard { agent }
                }
            }
        }
        StepShape::TurnEnd { text, failed } => {
            let class = if failed {
                "turn-end failed"
            } else {
                "turn-end"
            };
            rsx! {
                div { class, "{text}" }
            }
        }
    }
}

/// A step that is one line of words, which no tap opens.
#[component]
fn LineStep(state: StepState, linked: &'static str, words: &'static str) -> Element {
    let class = step_class(state);
    rsx! {
        div { class: "step {class} step-call{linked}",
            span { class: "step-dot", aria_hidden: true }
            div { class: "tool-head",
                span { class: "tool-meta", "{words}" }
            }
        }
    }
}

#[component]
fn CallView(fold: FoldKey, call: CallLine, linked: &'static str, decided: Decided) -> Element {
    let CallLine {
        name,
        meta,
        file,
        changes,
        stage,
        allowed,
        input,
        output,
    } = call;
    let foldable = input.is_some() || output.is_some();
    let open = foldable && decided.read().get(&fold).copied().unwrap_or(false);
    let class = step_class(StepState::from(stage));
    rsx! {
        div { class: "step {class} step-call{linked}",
            span { class: "step-dot", aria_hidden: true }
            button {
                class: "tool-head",
                r#type: "button",
                disabled: !foldable,
                aria_expanded: foldable.then_some(open),
                onclick: move |_| {
                    decided.write().insert(fold, !open);
                },
                span { class: "tool-name", "{name}" }
                if let Some(file) = file {
                    span { class: "path-link", "{file}" }
                }
                if let Some(changes) = changes {
                    span { class: "line-changes",
                        span { class: "added", "+{changes.added}" }
                        " "
                        span { class: "removed", "-{changes.removed}" }
                    }
                }
                if let Some(meta) = meta {
                    span { class: "call-description", "{meta}" }
                }
                if allowed {
                    span {
                        class: "answer-tag",
                        title: RequestAnswer::Allowed.title(),
                        Icon { kind: IconKind::Check, size: 13 }
                        "{RequestAnswer::Allowed.word()}"
                    }
                }
                if stage == CallStage::Running {
                    span { class: "running-word", "running" }
                }
                if foldable {
                    Chevron { open }
                }
            }
            Fold { open,
                div { class: "io",
                    if let Some(input) = input {
                        div {
                            span { class: "k", "IN" }
                            span { class: "v", "{input}" }
                        }
                    }
                    if let Some(output) = output {
                        div {
                            span { class: "k", "OUT" }
                            span { class: "v", "{output}" }
                        }
                    }
                }
            }
        }
    }
}

/// A chevron that turns down as its part opens.
#[component]
fn Chevron(open: bool) -> Element {
    let class = if open { "chev open" } else { "chev" };
    rsx! {
        span { class, Icon { kind: IconKind::ChevronRight, size: 16 } }
    }
}

/// A card's step: its dot waits in amber until the card is answered.
fn card_step_class(waiting: bool) -> &'static str {
    if waiting {
        "step step-waiting card-step"
    } else {
        "step step-plain card-step"
    }
}

fn step_class(state: StepState) -> &'static str {
    match state {
        StepState::Plain => "step-plain",
        StepState::Running => "step-running",
        StepState::Done => "step-done",
        StepState::Failed => "step-failed",
        StepState::Waiting => "step-waiting",
    }
}

fn notice_class(kind: NoticeKind) -> &'static str {
    match kind {
        NoticeKind::Plain => "plain",
        NoticeKind::Message => "message",
        NoticeKind::TaskDone => "task-done",
        NoticeKind::TaskFailed => "task-failed",
        NoticeKind::TaskStopped => "task-stopped",
    }
}
