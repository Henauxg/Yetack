//! The composer under an agent's chat: the message and its images, when the agent reads it, the
//! slash button's menu, the model and the mode, and Send or Stop.

use cockpit_app::format;
use cockpit_app::machine::MachineId;
use cockpit_app::state::composer::{EndButton, STOP_AFTER_SEND};
use cockpit_app::state::{Utf16Offset, actions, agent_options, model_menu};
use cockpit_protocol::{AgentId, HarnessKind, PermissionMode, PromptDelivery};
use dioxus::prelude::*;

use super::attachments::{AttachButton, AttachmentList};
use super::dictation::{self, ListeningBar, MicButton, SpokenText};
use super::icons::{Icon, IconKind};
use super::parts::Fold;
use super::quotes::QuoteRows;
use super::slash_list::SlashList;
use crate::composer_view::{self, ComposerView, Holds};
use crate::dictation::Field;
use crate::message_images::MessageTo;
use crate::phone::Phone;
use crate::phone_state::Picker;
use crate::quotes_view;

/// Writes the text it receives into the field it names, and puts the caret where it says, else at
/// the end. The
/// field keeps the focus, so the keyboard stays up.
const FIELD_TEXT_SCRIPT: &str = include_str!("composer_field_text.js");

/// Gives the field it receives the focus, at the end of its text, which opens the keyboard. The
/// page under a menu stays inert until the render that closes the menu. An inert field takes no
/// focus, so the script waits up to ten frames.
const FOCUS_SCRIPT: &str = include_str!("composer_focus.js");

/// The id of `agent`'s message field.
pub fn field_id(agent: AgentId) -> String {
    Field::Message(agent).id()
}

/// Puts the caret in `agent`'s message, for what follows a command the menu wrote there.
pub fn focus_message(agent: AgentId) {
    focus_field(field_id(agent));
}

/// Gives the focus to the field `id` names, which opens the keyboard.
pub fn focus_field(id: String) {
    if let Err(error) = document::eval(FOCUS_SCRIPT).send(id) {
        tracing::warn!("cannot focus a field: {error}");
    }
}

/// Writes `text` into the field `id` names, with the caret at `caret`, else at the end.
pub fn write_field(id: String, text: String, caret: Option<Utf16Offset>) {
    if let Err(error) = document::eval(FIELD_TEXT_SCRIPT).send((id, text, caret)) {
        tracing::warn!("cannot write a field: {error}");
    }
}

#[component]
pub fn Composer(agent: AgentId) -> Element {
    let phone: Phone = use_context();
    let commenting = use_memo(move || quotes_view::field(&phone.drafts.read(), agent).is_some());
    let mut delivery = use_signal(|| PromptDelivery::Steer);
    // The number of the button's last send while it rests, so that the timer of an earlier send
    // does not cut a later send's rest short.
    let mut just_sent = use_signal(|| None::<u32>);
    let mut sends = use_signal(|| 0_u32);
    let field_id = field_id(agent);
    // The field follows the draft only when the app writes it, as a send does: a render that lags
    // behind typing would put an older text back.
    let writes = use_memo(move || phone.drafts.read().composer_writes(agent));
    let written_id = field_id.clone();
    use_effect(move || {
        writes();
        let drafts = phone.drafts.peek();
        let text = drafts.draft(agent).map(|draft| draft.text.clone());
        write_field(
            written_id.clone(),
            text.unwrap_or_default(),
            drafts.written_caret(agent),
        );
    });
    let field = Field::Message(agent);
    let dictated = dictation::use_dictated(phone, &field);
    let covered = field.clone();
    use_effect(move || {
        // The comment field takes the place where the words show.
        let listens = phone.dictation.peek().session_of(&covered).is_some();
        if commenting() && listens {
            phone.keep_dictation();
        }
    });
    let view = composer_view::view(
        &phone.state.read(),
        &phone.drafts.read(),
        agent,
        Holds {
            just_sent: just_sent().is_some(),
            attaching: phone.phone.read().is_attaching(MessageTo::Agent(agent)),
        },
    );
    let Some(ComposerView {
        placeholder,
        end,
        stop_refusal,
        resting,
        can_send,
        steers,
        model,
        program,
        options,
        mode,
        exited,
    }) = view
    else {
        return rsx! {};
    };
    let cannot_stop = stop_refusal.is_some();
    let press = move |_| {
        if resting {
            return;
        }
        // The phone has no tooltip to say why.
        if let Some(reason) = &stop_refusal {
            phone.update(|state, _| state.ui.inform(reason.clone()));
            return;
        }
        if end == EndButton::Stop {
            phone.change(|state, _| actions::interrupt(state, agent));
            return;
        }
        let chosen = delivery();
        let send = sends().wrapping_add(1);
        sends.set(send);
        just_sent.set(Some(send));
        phone.change_with_drafts(|state, drafts| {
            actions::send_prompt(state, drafts, agent, None, chosen)
        });
        delivery.set(PromptDelivery::Steer);
        spawn(async move {
            tokio::time::sleep(STOP_AFTER_SEND).await;
            if *just_sent.peek() == Some(send) {
                just_sent.set(None);
            }
        });
    };
    let pick = move |picker: Picker| phone.change_phone(move |own| own.picker = Some(picker));
    let open_menu = move |_| {
        phone.change_with_drafts(|state, drafts| actions::start_menu(state, drafts, agent));
        pick(Picker::Commands(agent));
    };
    let harness = program.harness();
    // The label and the icon of the mode button: none for a program that lists no mode.
    let mode_button = match &options {
        Some(options) => {
            let own = options.mode.as_ref();
            own.map(|own| (agent_options::current_name(own), IconKind::Bolt))
        }
        None => Some((
            format::mode_label(harness, mode).to_owned(),
            mode_icon(mode),
        )),
    };
    let speaker = program.named();
    let steered = match harness {
        HarnessKind::ClaudeCode => "At its next step",
        HarnessKind::Codex => "At once",
        // The choice does not show.
        HarnessKind::Acp => "After this turn",
    };
    let commands = actions::has_commands(&phone.state.read(), agent);
    rsx! {
        // The comment field takes its place, and it keeps its message meanwhile.
        div {
            class: if commenting() { "composer-dock away" } else { "composer-dock" },
            inert: commenting().then_some(true),
            // A command picked there would change the text the words go into.
            if !dictated.tools {
                SlashList { agent }
            }
            div { class: "composer-wrap",
                div {
                    class: "composer",
                    class: if exited { "exited" },
                    class: if dictated.tools { "listening" },
                    QuoteRows { agent }
                    AttachmentList { to: MessageTo::Agent(agent) }
                    textarea {
                        id: "{field_id}",
                        class: "composer-input",
                        rows: "1",
                        aria_label: "Message",
                        placeholder,
                        disabled: exited,
                        hidden: dictated.text,
                        oninput: move |event: FormEvent| {
                            let mut drafts = phone.drafts;
                            let mut drafts = drafts.write();
                            drafts.draft_mut(agent).text = event.value();
                            drafts.draft_typed(agent);
                        },
                    }
                    SpokenText { field: field.clone(), class: "composer-input" }
                    Fold { open: steers && !dictated.tools,
                        div { class: "segmented steer", role: "group", aria_label: "When {speaker} reads it",
                            for (choice , words) in [
                                (PromptDelivery::Steer, steered),
                                (PromptDelivery::Queue, "After this turn"),
                            ]
                            {
                                button {
                                    key: "{words}",
                                    class: if delivery() == choice { "segment chosen" } else { "segment" },
                                    r#type: "button",
                                    aria_pressed: delivery() == choice,
                                    onmousedown: keep_focus,
                                    onclick: move |_| delivery.set(choice),
                                    "{words}"
                                }
                            }
                        }
                    }
                    if dictated.tools {
                        ListeningBar { field: field.clone() }
                    }
                    // Hidden, the tools go on reading the images picked.
                    div { class: "composer-tools", hidden: dictated.tools,
                        AttachButton { to: MessageTo::Agent(agent), disabled: exited }
                        button {
                            class: "tap",
                            r#type: "button",
                            aria_label: actions::menu_name(commands),
                            onclick: open_menu,
                            Icon { kind: if commands { IconKind::Slash } else { IconKind::Dots }, size: 20 }
                        }
                        button {
                            class: "menu-button model",
                            r#type: "button",
                            title: "{model}",
                            aria_label: "Model: {model}",
                            onclick: move |_| {
                                phone.update(|state, _| model_menu::opened(state, MachineId::of(agent)));
                                pick(Picker::Model(agent));
                            },
                            span { class: "menu-label", "{model}" }
                            Icon { kind: IconKind::ChevronDown, size: 14 }
                        }
                        span { class: "spacer" }
                        if let Some((label, icon)) = mode_button {
                            button {
                                class: "menu-button mode",
                                r#type: "button",
                                aria_label: "Mode: {label}",
                                onclick: move |_| pick(Picker::Mode(agent)),
                                Icon { kind: icon, size: 15 }
                                span { class: "menu-label", "{label}" }
                            }
                        }
                        MicButton { field, disabled: exited }
                        // One button, so that Send and Stop change in place.
                        button {
                            class: match (end, resting) {
                                (EndButton::Stop, _) if cannot_stop => "send-button stop resting",
                                (EndButton::Stop, _) => "send-button stop",
                                (_, true) => "send-button resting",
                                (_, false) if can_send => "send-button",
                                (_, false) => "send-button resting",
                            },
                            r#type: "button",
                            aria_label: if end == EndButton::Stop { "Stop the agent" } else { "Send the message" },
                            // A resting button stays enabled and ignores the tap, as on the desktop.
                            disabled: end != EndButton::Stop && !can_send && !resting,
                            aria_disabled: resting || cannot_stop,
                            // Stop lets the focus go: Android would open a closed keyboard again.
                            onmousedown: move |event| {
                                if end != EndButton::Stop {
                                    keep_focus(event);
                                }
                            },
                            onclick: press,
                            span { class: "stop-square", aria_hidden: true }
                            span { class: "send-glyph", aria_hidden: true,
                                Icon { kind: IconKind::ArrowUp, size: 20 }
                            }
                        }
                    }
                }
            }
        }
    }
}

/// Leaves the focus where it is: a tap on a button would take it off the message, and the
/// keyboard would close.
pub(super) fn keep_focus(event: MouseEvent) {
    event.prevent_default();
}

/// The icon of a mode, as the desktop draws it.
pub fn mode_icon(mode: PermissionMode) -> IconKind {
    match mode {
        PermissionMode::Default | PermissionMode::DontAsk => IconKind::Shield,
        PermissionMode::AcceptEdits => IconKind::Pencil,
        PermissionMode::Plan => IconKind::List,
        PermissionMode::Auto | PermissionMode::BypassPermissions => IconKind::Bolt,
    }
}

#[cfg(test)]
mod tests {
    use std::any::Any;
    use std::rc::Rc;

    use cockpit_protocol::AgentStatus;
    use dioxus::dioxus_core::{AttributeValue, ElementId, Mutation};
    use dioxus::html::{
        PlatformEventData, SerializedHtmlEventConverter, SerializedMouseData, set_event_converter,
    };

    use super::*;
    use crate::demo;
    use crate::phone::testing;

    #[expect(non_snake_case, reason = "a component")]
    fn SelectedAgentsComposer() -> Element {
        let phone: Phone = use_context();
        let agent = phone.state.peek().ui.selected.unwrap();
        rsx! {
            Composer { agent }
        }
    }

    /// The element that `label` names.
    fn labelled(edits: &[Mutation], label: &str) -> Option<ElementId> {
        edits.iter().find_map(|edit| match edit {
            Mutation::SetAttribute {
                name: "aria-label",
                value: AttributeValue::Text(text),
                id,
                ..
            } if text == label => Some(*id),
            _ => None,
        })
    }

    /// Whether a press on the button `label` names, with an empty message to an agent that is
    /// `status`, leaves the focus on the message.
    fn press_keeps_focus(status: AgentStatus, label: &str) -> bool {
        let (mut state, own, agent) = demo::opened();
        state.agents.get_mut(&agent).unwrap().summary.status = status;
        let mut dom = testing::dom(state, own, SelectedAgentsComposer);
        let button = labelled(&dom.rebuild_to_vec().edits, label).unwrap();
        set_event_converter(Box::new(SerializedHtmlEventConverter));
        let data = PlatformEventData::new(Box::<SerializedMouseData>::default());
        let press = Event::new(Rc::new(data) as Rc<dyn Any>, true);

        dom.runtime()
            .handle_event("mousedown", press.clone(), button);

        !press.default_action_enabled()
    }

    #[test]
    fn stop_lets_go_of_the_message_and_send_keeps_it() {
        assert!(!press_keeps_focus(AgentStatus::Working, "Stop the agent"));
        assert!(press_keeps_focus(AgentStatus::Idle, "Send the message"));
    }
}
