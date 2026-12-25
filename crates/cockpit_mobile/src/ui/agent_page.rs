//! An agent's page: its chat, and the composer under it, with the bar of an agent that exited.

use std::collections::BTreeMap;

use cockpit_app::format;
use cockpit_app::state::agent_activity::WorkLine;
use cockpit_app::state::call_stage::{CallStage, StepState};
use cockpit_app::state::cards::RequestAnswer;
use cockpit_app::state::{AgentEntry, CARD_EXIT, actions};
use cockpit_protocol::{AgentId, AnswerState, ItemId, NoticeKind};
use dioxus::prelude::*;

use super::agent_menu::MenuButton;
use super::cards::{ApprovalStepView, ModelFailedCard, PlanCard, QuestionCard, SignInCard};
use super::chat_scroll::{self, ChatScroll};
use super::composer::Composer;
use super::exited_bar::ExitedBarView;
use super::icons::{Icon, IconKind};
use super::images::Thumbnails;
use super::markdown::Markdown;
use super::move_bar::MoveBar;
use super::parts::{self, AgentGone, AppBar, Chevron, FileNameLink, Fold, Lead};
use super::presence::{use_last, use_presence};
use super::quotes::{QuoteField, QuoteLayer};
use super::tabs::TabsButton;
use super::task_stop::use_task_stop;
use super::waiting::{MessagesOnTheirWay, WaitingMessages};
use crate::chat_view::{
    self, CallLine, ChatView, CountedEdits, FoldKey, HistoryLine, Step, StepShape,
};
use crate::phone::{Clock, Phone};
use crate::{message_images, quotes_view};

/// Which parts of the chat are open.
#[derive(Clone, Copy, PartialEq)]
pub struct Folds {
    /// The parts the user opened or folded, against what each shows by itself.
    decided: Signal<BTreeMap<FoldKey, bool>>,
    /// The entry with the passage being commented: the page marks a passage only while its entry
    /// shows, so it opens the parts that hold it.
    commented: Memo<Option<ItemId>>,
}

impl Folds {
    /// Whether `fold` is open. `opens`: it shows by itself. `holds`: it holds an entry.
    fn open(self, fold: FoldKey, opens: bool, holds: impl Fn(ItemId) -> bool) -> bool {
        let commented = self.commented.read().is_some_and(holds);
        commented || self.decided.read().get(&fold).copied().unwrap_or(opens)
    }

    fn decide(mut self, fold: FoldKey, open: bool) {
        self.decided.write().insert(fold, open);
    }
}

/// The folds of a page that shows `agent`'s messages.
pub fn use_folds(agent: AgentId) -> Folds {
    let phone: Phone = use_context();
    Folds {
        decided: use_signal(BTreeMap::new),
        commented: use_memo(move || quotes_view::commented_item(&phone.drafts.read(), agent)),
    }
}

/// `leaving`: the page plays its exit. One that leaves with its agent, which the user closed, goes on
/// showing its chat.
#[component]
pub fn AgentPage(agent: AgentId, leaving: bool) -> Element {
    let phone: Phone = use_context();
    let Clock(now) = use_context();
    let folds = use_folds(agent);
    use_cards_leave(phone, agent);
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
    let last = use_last(view());
    let Some(view) = view().or(last.filter(|_| leaving)) else {
        return rsx! {
            AgentGone { lead: Lead::Back }
        };
    };
    let ChatView {
        title,
        status,
        status_class,
        place,
        history,
        steps,
        work_line,
        new,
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
            TabsButton { agent }
            MenuButton { agent }
        }
        ChatScroll { agent, new,
            div { class: "chat",
                HistoryView { agent, history }
                for step in steps {
                    StepView { key: "{step.id.get()}", agent, step, folds }
                }
                MessagesOnTheirWay { agent }
                WorkingLine { line: work_line }
                ModelFailedCard { agent }
                QuoteLayer { agent, chat: chat_scroll::scroll_id(agent) }
            }
        }
        WaitingMessages { agent }
        ExitedBarView { agent }
        MoveBar { agent }
        QuoteField { agent, file: None }
        Composer { agent }
    }
}

/// Drops the card of a request answered a moment ago once it has folded away: no event may come
/// to do it, as while the call it allowed runs.
fn use_cards_leave(phone: Phone, agent: AgentId) {
    let leaving = use_memo(move || {
        let state = phone.state.read();
        let entry = state.agents.get(&agent);
        entry.map(AgentEntry::cards_leaving_ids).unwrap_or_default()
    });
    use_effect(move || {
        if !leaving.read().is_empty() {
            spawn(async move {
                tokio::time::sleep(CARD_EXIT).await;
                phone.update(|state, _| {
                    if let Some(entry) = state.agents.get_mut(&agent) {
                        entry.drop_cards_left();
                    }
                });
            });
        }
    });
}

/// The line of a turn that works or of a program that starts, with its time, which follows the
/// clock.
///
/// A start folds in and out, since it can end with nothing in its place. A working line comes and
/// goes at once: the end of its turn takes its place. A start there as the page is drawn shows at
/// once.
#[component]
fn WorkingLine(line: Option<WorkLine>) -> Element {
    let Clock(now) = use_context();
    let there_at_mount = use_hook(|| line.is_some());
    let starts = |line: &WorkLine| line.is_start();
    let drawn = use_presence(line).filter(|shown| !shown.leaving || starts(&shown.value));
    let Some(shown) = drawn else {
        return rsx! {};
    };
    let fold = if starts(&shown.value) {
        parts::fold_class(&shown, there_at_mount)
    } else {
        "chat-fold instant"
    };
    let words = shown.value.text(now());
    rsx! {
        div { class: "work-fold {fold}", inert: shown.leaving.then_some(true),
            div { class: "fold-clip",
                div { class: "working-line appear",
                    span { class: "spinner", aria_hidden: true }
                    "{words}"
                }
            }
        }
    }
}

#[component]
pub fn HistoryView(agent: AgentId, history: HistoryLine) -> Element {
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
pub fn StepView(agent: AgentId, step: Step, folds: Folds) -> Element {
    let Step {
        id,
        shape,
        linked_below,
        new_above,
    } = step;
    let linked = linked_class(linked_below);
    let shape = match shape {
        StepShape::User {
            text,
            folder,
            images,
            time,
        } => rsx! {
            div { id: chat_scroll::entry_id(agent, id), class: "user-message",
                if images > 0 {
                    MessageImages { agent, item: id }
                }
                if !text.is_empty() {
                    div { class: "user-bubble",
                        div { class: "quotable", "data-quote-item": "{id.get()}",
                            Markdown { agent, markdown: text, folder }
                        }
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
                div { class: "quotable", "data-quote-item": "{id.get()}",
                    Markdown { agent, markdown, folder }
                }
            }
        },
        StepShape::Thought => rsx! {
            LineStep { state: StepState::Plain, linked, words: "Thought" }
        },
        StepShape::Call(call) => rsx! {
            CallView { agent, item: id, call, linked, folds }
        },
        StepShape::Run {
            fold,
            words,
            failed,
            state,
            opens,
            steps,
        } => {
            let open = folds.open(fold, opens, |item| holds(&steps, item));
            let class = step_class(state);
            rsx! {
                div { class: "step {class} work-run step-call{linked}",
                    span { class: "step-dot", aria_hidden: true }
                    button {
                        class: "tool-head",
                        r#type: "button",
                        aria_expanded: open,
                        onclick: move |_| {
                            folds.decide(fold, !open);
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
                                StepView { key: "{step.id.get()}", agent, step, folds }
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
                    PlanCard { agent, item: id, plan }
                }
            }
        }
        StepShape::Question {
            question,
            sent,
            refusal,
        } => {
            let class = if question.answer == AnswerState::Waiting {
                card_step_class(true)
            } else {
                "step step-plain card-step answered"
            };
            rsx! {
                div { class: "{class}{linked}",
                    span { class: "step-dot", aria_hidden: true }
                    QuestionCard { agent, item: id, question, sent, refusal }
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
    };
    rsx! {
        if new_above {
            div { class: "new-divider appear", role: "separator", "New" }
        }
        {shape}
    }
}

/// The images of a message, above its bubble. A message never changes, so they are taken from the
/// state once, and the builds of the chat copy none of their bytes.
#[component]
fn MessageImages(agent: AgentId, item: ItemId) -> Element {
    let phone: Phone = use_context();
    let images = use_hook(|| message_images::sent(&phone.state.peek(), agent, item));
    rsx! {
        Thumbnails { images }
    }
}

/// Whether `item` is among `steps`, or in a run of theirs.
fn holds(steps: &[Step], item: ItemId) -> bool {
    steps.iter().any(|step| {
        let inner = match &step.shape {
            StepShape::Run { steps, .. } => holds(steps, item),
            _ => false,
        };
        step.id == item || inner
    })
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
fn CallView(
    agent: AgentId,
    item: ItemId,
    call: CallLine,
    linked: &'static str,
    folds: Folds,
) -> Element {
    let phone: Phone = use_context();
    let fold = FoldKey::Call(item);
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
    let open = foldable && folds.open(fold, false, |held| held == item);
    let stop = use_presence((stage == CallStage::Running).then_some(()));
    let class = step_class(StepState::from(stage));
    let label = match &file {
        Some(file) => format!("{name} {}", file.name),
        None => name.clone(),
    };
    rsx! {
        div { id: chat_scroll::entry_id(agent, item), class: "step {class} step-call{linked}",
            span { class: "step-dot", aria_hidden: true }
            div { class: "call-row",
                div { class: "tool-head",
                    // The whole line folds, but for the file's name, which opens the file: a button
                    // cannot hold another one.
                    if foldable {
                        button {
                            class: "tool-cover",
                            r#type: "button",
                            aria_label: "{label}",
                            aria_expanded: open,
                            onclick: move |_| {
                                folds.decide(fold, !open);
                            },
                        }
                    }
                    span { class: "tool-name", "{name}" }
                    if let Some(file) = file {
                        FileNameLink { agent, file }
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
                            title: RequestAnswer::Allowed.title(phone.product(agent)),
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
                if let Some(stop) = stop {
                    StopCall { agent, item, leaving: stop.leaving }
                }
            }
            Fold { open,
                div { class: "io quotable", "data-quote-item": "{item.get()}",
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

/// Stops a running call alone: the agent gets it as stopped, and goes on. It shows nothing for a
/// call that is no task, and for a program that cannot stop a task.
#[component]
fn StopCall(agent: AgentId, item: ItemId, leaving: bool) -> Element {
    let phone: Phone = use_context();
    let (asked, stop) = use_task_stop(agent);
    // A call that ended is no task any more, and its button leaves with the task it had.
    let mut last = use_hook(|| CopyValue::new(None));
    let task = use_memo(move || actions::call_task(&phone.state.read(), agent, item));
    if let Some(task) = task() {
        last.set(Some(task));
    }
    let Some(task) = last.cloned() else {
        return rsx! {};
    };
    rsx! {
        button {
            class: if leaving { "call-stop leaving" } else { "call-stop appear" },
            r#type: "button",
            aria_label: "Stop this call",
            disabled: asked,
            inert: leaving.then_some(true),
            onclick: move |_| stop.call(task.clone()),
            span { class: "stop-square", aria_hidden: true }
            "Stop"
        }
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

pub fn linked_class(linked_below: bool) -> &'static str {
    if linked_below { " linked-below" } else { "" }
}

pub fn step_class(state: StepState) -> &'static str {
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

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::time::{Instant, UNIX_EPOCH};

    use cockpit_app::state::product::Product;
    use cockpit_protocol::Timestamp;
    use dioxus::dioxus_core::{AttributeValue, Mutation, Mutations};

    use super::*;
    use crate::app::STYLESHEET;
    use crate::demo;
    use crate::phone::testing;

    const WORKING: Option<WorkLine> = Some(WorkLine::Working { since: None });

    thread_local! {
        static CHAT_END: RefCell<Option<Signal<Option<WorkLine>>>> = const { RefCell::new(None) };
    }

    fn starting() -> Option<WorkLine> {
        Some(WorkLine::Starting {
            program: Product::Opencode,
            since: Timestamp::from_unix_millis(1_000),
        })
    }

    /// The end of a chat, first drawn with `at_start`, which the test changes.
    #[component]
    fn EndOnScreen(at_start: Option<WorkLine>) -> Element {
        use_context_provider(|| Clock(Signal::new(UNIX_EPOCH)));
        let line = use_signal(|| at_start);
        CHAT_END.with(|slot| slot.replace(Some(line)));
        rsx! {
            WorkingLine { line: line() }
        }
    }

    /// Draws `lines` one after the other. Returns the class each draw gave the line's fold, `None`
    /// for a draw that gave it none.
    fn fold_classes(at_start: Option<WorkLine>, lines: &[Option<WorkLine>]) -> Vec<Option<String>> {
        let mut dom = VirtualDom::new_with_props(EndOnScreen, EndOnScreenProps { at_start });
        let mut drawn = vec![fold_class(&dom.rebuild_to_vec())];
        let mut end = CHAT_END
            .with(|slot| *slot.borrow())
            .expect("the first draw keeps the signal");
        for &line in lines {
            dom.in_runtime(|| end.set(line));
            drawn.push(fold_class(&dom.render_immediate_to_vec()));
        }
        drawn
    }

    fn fold_class(mutations: &Mutations) -> Option<String> {
        mutations.edits.iter().find_map(|edit| match edit {
            Mutation::SetAttribute {
                name: "class",
                value: AttributeValue::Text(class),
                ..
            } => class.strip_prefix("work-fold ").map(str::to_owned),
            _ => None,
        })
    }

    // The line's exit waits on a Tokio timer.
    #[tokio::test]
    async fn a_start_folds_in_and_out() {
        let later = fold_classes(None, &[starting(), None]);
        let with_the_page = fold_classes(starting(), &[]);

        let class = |class: &str| Some(class.to_owned());
        assert_eq!(
            later,
            [None, class("chat-fold"), class("chat-fold leaving")]
        );
        assert_eq!(with_the_page, [class("chat-fold instant")]);
    }

    #[tokio::test]
    async fn a_working_line_takes_a_starts_place_at_once() {
        let classes = fold_classes(None, &[starting(), WORKING]);

        let class = |class: &str| Some(class.to_owned());
        assert_eq!(
            classes,
            [None, class("chat-fold"), class("chat-fold instant")]
        );
    }

    /// The chat leaves a gap before each of its parts: the line's gap opens and closes with it, or
    /// the chat would jump.
    #[test]
    fn a_start_folds_the_chats_gap_with_it() {
        let rule = |head: &str| {
            STYLESHEET
                .split_once(head)
                .and_then(|(_, rest)| rest.split_once("\n}"))
                .map(|(rule, _)| rule)
                .unwrap_or_default()
        };
        let folds_the_gap = |head| rule(head).contains("margin-top: -8px;");

        assert!(rule("\n.chat {").contains("gap: 8px;"));
        assert!(folds_the_gap("@keyframes work-unfold {"));
        assert!(folds_the_gap(".work-fold.leaving {"));
    }

    #[tokio::test]
    async fn an_answered_card_leaves_without_another_event() {
        let (mut state, own, agent) = demo::opened();
        let entry = state.agents.get_mut(&agent).unwrap();
        entry.cards_leaving.insert(ItemId::new(1), Instant::now());
        let mut dom = testing::dom(state, own, || {
            let phone: Phone = use_context();
            let agent = phone.state.peek().ui.selected.unwrap();
            use_cards_leave(phone, agent);
            rsx! {}
        });
        dom.rebuild_in_place();
        let phone = testing::phone(&dom);

        let left = || phone.state.peek().agents[&agent].cards_leaving.is_empty();
        assert!(!left(), "the card stays while it folds");
        testing::run_until(&mut dom, left).await;
    }
}
