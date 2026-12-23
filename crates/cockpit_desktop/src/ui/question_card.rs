//! The card of a question the agent asks. While it waits, it shows one question at a time behind
//! tabs. Once answered, declined or withdrawn, it folds to one line, and a click on the line shows
//! every question with its answer.

use cockpit_app::state::actions::QuestionEnter;
use cockpit_app::state::{QuestionDraft, SentAnswer, actions, cards};
use cockpit_protocol::{
    AgentId, AnswerState, AskedQuestion, Decline, ItemId, PendingId, Question, QuestionAnswer,
    QuestionOption, Selection,
};
use dioxus::prelude::*;

use crate::bridge;
use crate::connection::Cockpit;
use crate::ui::cards::{WaitingPill, use_answer_sent};
use crate::ui::icons::{Icon, IconKind};
use crate::ui::presence::use_presence;
use crate::ui::voice::{FieldMic, FieldWordsRow, stop_dictation_first};
use crate::voice_desk::VoiceDesk;
use crate::voice_state::Destination;

/// Where a question card shows. The agent map takes the arrows and Enter for itself, so its
/// cards show no key hints. Only the chat's cards take dictation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CardPlace {
    Chat,
    Map,
}

impl CardPlace {
    fn id_prefix(self) -> &'static str {
        match self {
            Self::Chat => "chat",
            Self::Map => "map",
        }
    }
}

/// The id of a waiting question's card.
fn card_id(place: CardPlace, agent: AgentId, item: ItemId) -> String {
    format!(
        "{}-question-{}-{}",
        place.id_prefix(),
        agent.get(),
        item.get()
    )
}

/// The id of the "Other" field of question `asked`, on the chat's card of the question `item`.
pub fn answer_field_id(agent: AgentId, item: ItemId, asked: usize) -> String {
    format!("{}-other-{asked}", card_id(CardPlace::Chat, agent, item))
}

/// The waiting card folds shut as the answered line folds open in its place.
#[component]
pub fn QuestionCard(agent: AgentId, item: ItemId, question: Question, place: CardPlace) -> Element {
    let waiting = question.answer == AnswerState::Waiting;
    // Only a card answered while on screen folds open: a card drawn answered shows at once.
    let drawn_waiting = use_hook(|| waiting);
    let shown_waiting = use_presence(waiting.then(|| question.clone()));
    rsx! {
        if let Some(shown) = shown_waiting {
            div {
                class: if shown.leaving { "question-fold leaving" } else { "question-fold" },
                inert: shown.leaving.then_some(true),
                div { class: "question-fold-clip",
                    WaitingQuestion { agent, item, question: shown.value, place, leaving: shown.leaving }
                }
            }
        }
        if !waiting {
            div { class: if drawn_waiting { "question-fold arriving" } else { "question-fold" },
                div { class: "question-fold-clip",
                    EndedQuestion { question }
                }
            }
        }
    }
}

/// A question that waits for an answer. `leaving` is true while it folds shut after the answer.
#[component]
fn WaitingQuestion(
    agent: AgentId,
    item: ItemId,
    question: Question,
    place: CardPlace,
    leaving: bool,
) -> Element {
    let cockpit: Cockpit = use_context();
    let voice: VoiceDesk = use_context();
    let card_id = card_id(place, agent, item);
    // Only this question's draft: typing in the composer leaves the card alone.
    let live_draft = use_memo(use_reactive((&question.pending,), move |(pending,)| {
        let drafts = cockpit.drafts.read();
        drafts.questions.get(&pending).cloned().unwrap_or_default()
    }))();
    // The answer removes the draft: the card folds shut with the picks it last showed.
    let mut last_draft = use_hook(|| CopyValue::new(live_draft.clone()));
    let draft = if leaving {
        last_draft.peek().clone()
    } else {
        last_draft.set(live_draft.clone());
        live_draft
    };
    // The "Other" fields start from the draft, then follow the keyboard alone: a render that lags
    // behind typing would put an older text back.
    let other_seeds = use_hook(|| draft.other.clone());
    let count = question.questions.len();
    let shown = actions::shown_question(&question, Some(&draft));
    // Showing another question makes the focused element inert when it was in the hidden one.
    // The card takes the focus then, so the keys still answer it, and Enter presses no row.
    let mut last_shown = use_hook(|| CopyValue::new(shown));
    let focus_card = card_id.clone();
    use_effect(use_reactive((&shown,), move |(shown,)| {
        if *last_shown.peek() != shown {
            last_shown.set(shown);
            bridge::focus_out_of_inert(focus_card.clone());
        }
    }));
    let ready = actions::question_answers(&question, Some(&draft)).is_some();
    // The daemon's update that folds the card shut also ends the sending: the button keeps
    // "Sending…" while it folds.
    let live_sent = use_answer_sent(agent, &question.pending, !leaving);
    let mut last_sent = use_hook(|| CopyValue::new(live_sent));
    let sent_answer = if leaving {
        *last_sent.peek()
    } else {
        last_sent.set(live_sent);
        live_sent
    };
    let sent = sent_answer.is_some();
    let refusal = use_refusal(agent, &question.pending);
    let offers_decline = question.decline != Decline::Unavailable;
    let answered = (0..count).filter(|&asked| draft.has_answer(asked)).count();
    let title = cards::question_heading(cockpit.product(agent), &question);
    let next = question
        .questions
        .get(shown + 1)
        .map(|asked| cards::tab_label(asked, shown + 1));
    let options = question
        .questions
        .get(shown)
        .map_or(0, |asked| asked.options.len().min(9));
    let enter = actions::question_enter(&question, Some(&draft));
    let enter_text = match enter {
        Some(QuestionEnter::Show(_)) => "next",
        Some(QuestionEnter::Send) | None => "send",
    };
    // Enter sends nothing while the answer is on its way.
    let enter_works = match enter {
        Some(QuestionEnter::Send) => !sent,
        Some(QuestionEnter::Show(_)) => true,
        None => false,
    };
    let send_label = cards::send_answers_label(count);
    let next_question = question.clone();
    rsx! {
        div {
            id: card_id,
            class: "card question-card waiting",
            tabindex: -1,
            "data-waiting-item": (place == CardPlace::Chat).then(|| item.get().to_string()),
            // Enter anywhere on the card stops a dictation into one of its answers.
            "data-question-item": (place == CardPlace::Chat).then(|| item.get().to_string()),
            div { class: "question-head",
                Icon { kind: IconKind::Question, size: 16 }
                span { class: "question-title", "{title}" }
                WaitingPill { waiting: !sent }
                if count > 1 {
                    span { class: "question-count", "{answered} of {count} answered" }
                }
            }
            if count > 1 {
                div { class: "question-tabs", role: "tablist",
                    for (asked_index, asked) in question.questions.iter().enumerate() {
                        {
                            let question = question.clone();
                            let current = asked_index == shown;
                            let done = draft.has_answer(asked_index);
                            let label = cards::tab_label(asked, asked_index);
                            rsx! {
                                button {
                                    key: "{asked_index}",
                                    class: if current { "question-tab current" } else { "question-tab" },
                                    role: "tab",
                                    aria_selected: current,
                                    onclick: move |_| {
                                        let question = question.clone();
                                        cockpit.with_drafts(|_, drafts| actions::show_question(drafts, &question, asked_index));
                                    },
                                    span { class: "tab-label", title: "{label}", "{label}" }
                                    // Both marks stay, so the change from one to the other fades.
                                    span { class: if done { "tab-mark done" } else { "tab-mark" }, aria_hidden: true,
                                        span { class: "tab-open" }
                                        span { class: "tab-done", Icon { kind: IconKind::Check, size: 12 } }
                                    }
                                }
                            }
                        }
                    }
                }
            }
            div { class: "question-panels",
                for asked_index in 0..count {
                    QuestionPanel {
                        key: "{asked_index}",
                        agent,
                        item,
                        place,
                        question: question.clone(),
                        asked_index,
                        current: asked_index == shown,
                        draft: draft.clone(),
                        other_seed: other_seeds.get(asked_index).cloned().unwrap_or_default(),
                    }
                }
            }
            // The words of a dictation into an "Other" field show under the questions, so that
            // they stay on screen when another question shows.
            if place == CardPlace::Chat {
                for asked in 0..count {
                    FieldWordsRow {
                        key: "{asked}",
                        to: Destination::Answer { agent, item, asked },
                        clip_id: format!("{card_id}-voice-{asked}"),
                    }
                }
            }
            RefusalRow { refusal }
            div { class: "card-actions",
                if let Some(next) = next {
                    button {
                        class: "button next-question",
                        onclick: move |_| {
                            let question = next_question.clone();
                            cockpit.with_drafts(|_, drafts| actions::show_question(drafts, &question, shown + 1));
                        },
                        span { class: "next-label", title: "{next}", "Next: {next}" }
                    }
                }
                button {
                    class: if ready { "button primary" } else { "button disabled" },
                    disabled: !ready || sent,
                    onclick: move |_| {
                        let into_card = |to| matches!(to, Destination::Answer { agent: of, item: on, .. } if of == agent && on == item);
                        if !stop_dictation_first(voice, into_card) {
                            cockpit.change_with_drafts(|state, drafts| actions::submit_question(state, drafts, agent, item));
                        }
                    },
                    SendLabels {
                        sent: sent_answer == Some(SentAnswer::Answer),
                        label: send_label,
                        sending: cards::SENDING,
                    }
                }
                if offers_decline {
                    button {
                        class: "button warning-outline",
                        disabled: sent,
                        onclick: move |_| {
                            cockpit.change(|state| actions::decline_question(state, agent, item));
                        },
                        SendLabels {
                            sent: sent_answer == Some(SentAnswer::Decline),
                            label: cards::DECLINE,
                            sending: cards::DECLINING,
                        }
                    }
                }
                if place == CardPlace::Chat {
                    span { class: "question-keys",
                        if options > 0 {
                            span { class: "key-hint", "1" }
                            "–"
                            span { class: "key-hint", "{options}" }
                            " pick"
                        }
                        if count > 1 {
                            if options > 0 {
                                " · "
                            }
                            span { class: "key-hint", "←" }
                            span { class: "key-hint", "→" }
                            " question"
                        }
                        // The hint keeps its place, faded out, when Enter does nothing, so it can
                        // fade back in.
                        span { class: if enter_works { "question-enter" } else { "question-enter off" }, aria_hidden: !enter_works,
                            if options > 0 || count > 1 {
                                "· "
                            }
                            span { class: "key-hint", "Enter" }
                            " {enter_text}"
                        }
                    }
                }
            }
        }
    }
}

/// Why the daemon refused the last answer to the waiting question.
fn use_refusal(agent: AgentId, pending: &PendingId) -> Option<String> {
    let cockpit: Cockpit = use_context();
    use_memo(use_reactive((&agent, pending), move |(agent, pending)| {
        let state = cockpit.state.read();
        let entry = state.agents.get(&agent)?;
        entry.answers_refused.get(&pending).cloned()
    }))()
}

/// The line that says why the last answer was refused. A line there as it mounts, as when its agent
/// comes on screen, draws at once.
#[component]
fn RefusalRow(refusal: Option<String>) -> Element {
    let refused_at_mount = use_hook(|| refusal.is_some());
    let Some(shown) = use_presence(refusal) else {
        return rsx! {};
    };
    let class = match (shown.leaving, refused_at_mount && shown.opening == 1) {
        (true, _) => "refusal-fold leaving",
        (false, true) => "refusal-fold instant",
        (false, false) => "refusal-fold",
    };
    rsx! {
        div { class, inert: shown.leaving.then_some(true),
            div { class: "refusal-clip",
                span { class: "card-refusal", role: "alert",
                    "{cards::refusal_words(&shown.value)}"
                }
            }
        }
    }
}

/// A button's label, which fades to another while what the button sent is on its way.
#[component]
fn SendLabels(sent: bool, label: &'static str, sending: &'static str) -> Element {
    rsx! {
        span { class: "send-labels",
            span { class: if sent { "off" }, aria_hidden: sent, "{label}" }
            span { class: if !sent { "off" }, aria_hidden: !sent, "{sending}" }
        }
    }
}

/// One question of a waiting card. Every panel stays in the card, and the hidden ones are
/// invisible. The card keeps the height of its tallest question.
#[component]
fn QuestionPanel(
    agent: AgentId,
    item: ItemId,
    place: CardPlace,
    question: Question,
    asked_index: usize,
    current: bool,
    draft: QuestionDraft,
    other_seed: String,
) -> Element {
    let cockpit: Cockpit = use_context();
    let Some(asked) = question.questions.get(asked_index) else {
        return rsx! {};
    };
    let multiple = asked.selection == Selection::Multiple;
    let picks = draft.picks.get(asked_index);
    let typed = draft
        .other
        .get(asked_index)
        .is_some_and(|text| !text.trim().is_empty());
    // A pick replaces the "Other" text of a single-choice question.
    let other_on = typed && (multiple || picks.is_none_or(|picks| picks.is_empty()));
    let mark = if multiple {
        "option-mark box"
    } else {
        "option-mark"
    };
    let role = if multiple { "checkbox" } else { "radio" };
    let other_question = question.clone();
    let dictates = place == CardPlace::Chat;
    rsx! {
        div {
            class: if current { "question-panel current" } else { "question-panel" },
            role: "tabpanel",
            inert: (!current).then_some(true),
            aria_hidden: !current,
            span { class: "question-text",
                "{asked.text}"
                if let Some(kind) = cards::question_kind(asked) {
                    span { class: "question-kind", "{kind}" }
                }
            }
            div { class: "option-list", role: if multiple { "group" } else { "radiogroup" },
                for (option_index, option) in asked.options.iter().enumerate() {
                    {
                        let picked = picks.is_some_and(|picks| picks.contains(&option_index));
                        let question = question.clone();
                        let number = option_index + 1;
                        rsx! {
                            button {
                                key: "{option_index}",
                                class: if picked { "option-row picked" } else { "option-row" },
                                role,
                                aria_checked: picked,
                                onclick: move |_| {
                                    cockpit.with_drafts(|_, drafts| actions::pick_option(drafts, &question, asked_index, option_index));
                                },
                                span { class: mark }
                                span { class: "option-text",
                                    span { class: "option-label", "{option.label}" }
                                    if !option.description.is_empty() {
                                        span { class: "option-description", "{option.description}" }
                                    }
                                }
                                if number <= 9 {
                                    span { class: "option-key mono", "{number}" }
                                }
                            }
                        }
                    }
                }
                if let Some(field) = cards::text_field(asked) {
                    label { class: if other_on { "option-row other picked" } else { "option-row other" },
                        span { class: mark }
                        textarea {
                            id: dictates.then(|| answer_field_id(agent, item, asked_index)),
                            class: "other-field",
                            rows: "1",
                            aria_label: field.name,
                            // The talk key dictates here, and the script names the field by them.
                            "data-answer-item": dictates.then(|| item.get().to_string()),
                            "data-answer-asked": dictates.then(|| asked_index.to_string()),
                            placeholder: field.placeholder,
                            initial_value: "{other_seed}",
                            oninput: {
                                let question = other_question.clone();
                                move |event: FormEvent| {
                                    cockpit.with_drafts(|_, drafts| {
                                        actions::set_other_answer(drafts, &question, asked_index, event.value());
                                    });
                                }
                            },
                            onkeydown: move |event: KeyboardEvent| {
                                if enter_answers(&event.key(), event.modifiers(), event.is_composing()) {
                                    event.prevent_default();
                                    // Held, it would go past the optional questions and send
                                    // the card.
                                    if !event.is_auto_repeating() {
                                        cockpit.change_with_drafts(|state, drafts| {
                                            actions::enter_on_question(state, drafts, agent, item)
                                                .unwrap_or_default()
                                        });
                                    }
                                }
                            },
                        }
                        if dictates {
                            FieldMic { to: Destination::Answer { agent, item, asked: asked_index } }
                        }
                    }
                }
            }
        }
    }
}

/// Whether a key in the "Other" field answers, or shows the next question. As in the composer,
/// Enter does, and Shift+Enter adds a line.
fn enter_answers(key: &Key, modifiers: Modifiers, composing: bool) -> bool {
    *key == Key::Enter && !modifiers.shift() && !modifiers.alt() && !composing
}

/// A question once answered, declined or withdrawn: one line, and a click on it shows every
/// question.
#[component]
fn EndedQuestion(question: Question) -> Element {
    let mut open = use_signal(|| false);
    let answers: &[QuestionAnswer] = match &question.answer {
        AnswerState::Answered(answers) => answers,
        AnswerState::Waiting | AnswerState::Cancelled => &[],
    };
    let answered = matches!(question.answer, AnswerState::Answered(_));
    let what = cards::question_outcome(&question);
    let is_open = open();
    rsx! {
        div { class: if is_open { "question-ended open" } else { "question-ended" },
            button {
                class: "question-ended-line",
                aria_expanded: is_open,
                onclick: move |_| open.toggle(),
                span { class: if answered { "ended-icon answered" } else { "ended-icon" },
                    if answered {
                        Icon { kind: IconKind::Check, size: 14 }
                    } else {
                        Icon { kind: IconKind::Close, size: 14 }
                    }
                }
                span { class: "ended-what", "{what}" }
                span { class: "ended-summary",
                    for (asked_index, asked) in question.questions.iter().enumerate() {
                        span { key: "{asked_index}", class: "ended-pair",
                            if !asked.header.is_empty() {
                                span { class: "ended-header", "{asked.header}" }
                            }
                            if let Some(answer) = answers.get(asked_index) {
                                "{cards::answer_words(answer)}"
                            }
                        }
                    }
                }
                span { class: "ended-chevron", Icon { kind: IconKind::ChevronDown, size: 14 } }
            }
            div { class: "question-ended-fold", inert: (!is_open).then_some(true),
                div { class: "question-ended-clip",
                    div { class: "question-ended-body",
                        for (asked_index, asked) in question.questions.iter().enumerate() {
                            EndedPart {
                                key: "{asked_index}",
                                asked: asked.clone(),
                                index: asked_index,
                                answer: answers.get(asked_index).cloned(),
                            }
                        }
                    }
                }
            }
        }
    }
}

/// One question in an opened ended card: its text, the answer, and the options left out.
#[component]
fn EndedPart(asked: AskedQuestion, index: usize, answer: Option<QuestionAnswer>) -> Element {
    let chosen = |option: &&QuestionOption| {
        answer
            .as_ref()
            .is_some_and(|answer| answer.selected.contains(&option.label))
    };
    let (picked, rest): (Vec<&QuestionOption>, Vec<&QuestionOption>) =
        asked.options.iter().partition(chosen);
    let rest_label = if answer.as_ref().is_some_and(|answer| !answer.is_empty()) {
        "Not picked"
    } else {
        "Options"
    };
    let rest_text = rest
        .iter()
        .map(|option| option.label.as_str())
        .collect::<Vec<_>>()
        .join(" · ");
    let other = answer.as_ref().and_then(|answer| answer.other.as_deref());
    rsx! {
        div { class: "ended-question",
            span { class: "question-tag", title: "{cards::tab_label(&asked, index)}", "{cards::tab_label(&asked, index)}" }
            div { class: "ended-question-body",
                span { class: "question-text",
                    "{asked.text}"
                    if let Some(kind) = cards::question_kind(&asked) {
                        span { class: "question-kind", "{kind}" }
                    }
                }
                for option in picked {
                    div { key: "{option.label}", class: "ended-answer",
                        Icon { kind: IconKind::Check, size: 14 }
                        span { class: "option-label", "{option.label}" }
                        if !option.description.is_empty() {
                            span { class: "option-description", "{option.description}" }
                        }
                    }
                }
                if let Some(other) = other {
                    div { class: "ended-answer",
                        Icon { kind: IconKind::Check, size: 14 }
                        span { class: "option-label own-answer", "“{other}”" }
                        span { class: "option-description", "your own answer" }
                    }
                }
                if let Some(answer) = answer.as_ref().filter(|answer| answer.is_empty()) {
                    span { class: "ended-rest", "{cards::answer_words(answer)}" }
                }
                if !rest.is_empty() {
                    span { class: "ended-rest", "{rest_label}: {rest_text}" }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;

    use dioxus::dioxus_core::{AttributeValue, Mutation, Mutations};

    use super::*;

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

    /// The chat draws its cards again as its agent comes on screen.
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

        assert_eq!(with_its_card.as_deref(), Some("refusal-fold instant"));
        assert_eq!(without, None);
        assert_eq!(refused_later.as_deref(), Some("refusal-fold"));
    }

    #[test]
    fn enter_answers_and_shift_enter_adds_a_line() {
        assert!(enter_answers(&Key::Enter, Modifiers::empty(), false));
        assert!(enter_answers(&Key::Enter, Modifiers::CONTROL, false));
        assert!(!enter_answers(&Key::Enter, Modifiers::SHIFT, false));
        assert!(!enter_answers(&Key::Enter, Modifiers::ALT, false));
        assert!(!enter_answers(&Key::Enter, Modifiers::empty(), true));
        assert!(!enter_answers(&Key::Tab, Modifiers::empty(), false));
    }
}
